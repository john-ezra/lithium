use super::{Act, Answer, Context, Line, Mark, Response, Ticket};
use crate::fit::{one_line, shown_reason, wrapped};
use lithium_client::data::{Configuration, Configure};
use lithium_client::response::machines::MachinesResponse;
use opentui::input::{KeyCode, KeyEvent, Modifiers};
use opentui::prelude::App;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Provider(&'static str),
    Filter(&'static str),
    Toggle(&'static str, usize),
    Back,
    Refresh,
    Create,
    Use,
    Submit,
    Instructions(usize),
    Clear,
    Edit,
    Skill(usize),
    Disconnect,
}

#[derive(Default)]
pub struct AgentSettings {
    pub(super) filter: Option<&'static str>,
    pending: Option<Ticket>,
    status: Option<Configuration>,
    error: Option<String>,
    pub(super) input: Option<String>,
}

impl AgentSettings {
    pub fn run(&mut self, app: &App, action: Action, cx: &mut dyn Context) {
        if self.pending.is_some() {
            return;
        }
        self.error = None;
        let source = self.status.as_ref().and_then(|s| s.source.as_ref());
        let request = match action {
            Action::Back => {
                self.filter = None;
                return;
            }
            Action::Filter(provider) => {
                self.filter = Some(provider);
                return;
            }
            Action::Provider(provider) => {
                let Some(status) = &self.status else { return };
                Configure::Provider { provider: provider.into(), enabled: !status.providers.contains_key(provider) }
            }
            Action::Toggle(provider, index) => {
                let Some(name) = source.and_then(|f| f.skills.get(index)) else { return };
                let Some(excluded) = self.status.as_ref().and_then(|s| s.providers.get(provider)) else { return };
                Configure::Skill { provider: provider.into(), name: name.clone(), enabled: excluded.contains(name) }
            }
            Action::Refresh => Configure::Status,
            Action::Create => Configure::Create,
            Action::Disconnect => Configure::Disconnect,
            Action::Use => {
                self.input = Some(String::new());
                return;
            }
            Action::Submit => {
                let Some(path) = self.input.take() else { return };
                Configure::Use(path)
            }
            Action::Clear => Configure::Instructions(None),
            Action::Instructions(index) => {
                let Some(folder) = source else { return };
                let Some(name) = folder.documents.get(index) else { return };
                Configure::Instructions((folder.instructions.as_ref() != Some(name)).then(|| name.clone()))
            }
            Action::Edit | Action::Skill(_) => {
                let Some(folder) = source else { return };
                let root = Path::new(&folder.path);
                let file = match action {
                    Action::Skill(i) => {
                        folder.skills.get(i).map(|name| root.join("skills").join(name).join("SKILL.md"))
                    }
                    _ => folder.instructions.as_ref().map(|name| root.join(name)),
                };
                if let Some(file) = file {
                    crate::opener::edit(app, file, 1);
                }
                return;
            }
        };
        let ticket = cx.daemons().configure_agents(request);
        cx.hear(ticket);
        self.pending = Some(ticket);
    }

    pub(super) fn typed(&mut self, key: &KeyEvent, back: bool) -> Option<super::SettingsChoice> {
        let typed = self.input.as_mut()?;
        match key.code {
            _ if back || key.matches("escape") => self.input = None,
            KeyCode::Backspace => drop(typed.pop()),
            _ if key.matches("ctrl+u") => typed.clear(),
            KeyCode::Char(c) if (key.modifiers.without_locks() & !Modifiers::SHIFT).is_empty() => typed.push(c),
            KeyCode::Enter if !typed.is_empty() => {
                return Some(super::SettingsChoice::Act(Act::Configure(Action::Submit)));
            }
            _ => {}
        }
        None
    }

    pub(super) fn heard(&mut self, app: &App, ticket: Ticket, answer: &Answer) -> bool {
        if self.pending != Some(ticket) {
            return false;
        }
        self.pending = None;
        match answer {
            Answer::Response(Response::Machines(MachinesResponse::Configuration(status))) => {
                self.status = Some(status.clone())
            }
            Answer::Response(Response::Refused(why) | Response::Machines(MachinesResponse::Unanswered(why))) => {
                self.error = Some(shown_reason(app, why))
            }
            _ => self.error = Some("Connection lost. Refresh to check.".into()),
        }
        true
    }

    pub(super) fn lines(&self, app: &App, lines: &mut Vec<Line>, width: usize) {
        if let Some(input) = &self.input {
            lines.push(Line::Heading("Existing folder on this machine".into()));
            lines.push(Line::Said("Enter an absolute path or start with ~/".into()));
            lines.extend(wrapped(app, &format!("{input}▏"), width).into_iter().map(Line::Said));
            return;
        }
        if let Some(error) = &self.error {
            lines.extend(wrapped(app, error, width).into_iter().map(Line::Said));
        }
        if self.pending.is_some() {
            lines.push(Line::Said("Reading configuration…".into()));
        }
        let Some(status) = &self.status else {
            if self.pending.is_none() {
                lines.push(choice(Action::Refresh, "Retry", "", false));
            }
            return;
        };
        for notice in &status.notices {
            lines.extend(wrapped(app, &one_line(app, notice), width).into_iter().map(Line::Said));
        }
        let Some(folder) = &status.source else {
            lines.push(Line::Heading("Set up on this machine".into()));
            lines.push(choice(Action::Create, "Create configuration", &one_line(app, &status.default_folder), false));
            lines.push(choice(Action::Use, "Use existing folder", "Keep files where they are", false));
            return;
        };
        if let Some(provider) = self.filter
            && let Some(excluded) = status.providers.get(provider)
        {
            lines.push(Line::Heading(format!("Skills for {}", super::provider_name(provider))));
            lines.push(Line::Said("New skills are included automatically.".into()));
            for (i, name) in folder.skills.iter().enumerate() {
                let enabled = !excluded.contains(name);
                lines.push(choice(
                    Action::Toggle(provider, i),
                    &one_line(app, name),
                    if enabled { "Included" } else { "Excluded" },
                    enabled,
                ));
            }
            lines.push(choice(Action::Back, "Back", "Agent configuration", false));
            return;
        }
        lines.push(Line::Heading("Source on this machine".into()));
        lines.extend(wrapped(app, &one_line(app, &folder.path), width).into_iter().map(Line::Said));
        lines.push(choice(Action::Refresh, "Refresh", "Check files", false));
        lines.push(choice(Action::Use, "Change folder", "Use an existing folder", false));
        lines.push(choice(Action::Disconnect, "Disconnect", "Keep source files", false));
        lines.push(Line::Heading("Shared instructions".into()));
        if folder.instructions.is_none() && !status.notices.is_empty() {
            lines.push(choice(Action::Clear, "Clear instructions", "Use skills alone", false));
        }
        if folder.documents.is_empty() {
            lines.push(Line::Said("Add AGENTS.md to the source folder and refresh.".into()));
        }
        for (i, name) in folder.documents.iter().enumerate() {
            let chosen = folder.instructions.as_ref() == Some(name);
            lines.push(choice(
                Action::Instructions(i),
                &one_line(app, name),
                if chosen { "Selected · Enter to clear" } else { "Select" },
                chosen,
            ));
        }
        if folder.instructions.is_some() {
            lines.push(choice(Action::Edit, "Edit instructions", "Open in editor", false));
        }
        lines.push(Line::Heading("Use in Lithium sessions".into()));
        lines.push(Line::Said("Share instructions and skill descriptions with selected providers.".into()));
        for provider in ["claude", "codex", "antigravity"] {
            let name = super::provider_name(provider);
            let enabled = status.providers.get(provider);
            lines.push(choice(
                Action::Provider(provider),
                name,
                if enabled.is_some() { "On" } else { "Off" },
                enabled.is_some(),
            ));
            if let Some(excluded) = enabled {
                let count = folder.skills.iter().filter(|s| !excluded.contains(*s)).count();
                lines.push(choice(
                    Action::Filter(provider),
                    &format!("{name} skills"),
                    &format!("{count} of {} included", folder.skills.len()),
                    false,
                ));
            }
        }
        lines.push(Line::Heading(format!("Skills · {}", folder.skills.len())));
        if folder.skills.is_empty() {
            lines.push(Line::Said("Add skills/<name>/SKILL.md and refresh.".into()));
        }
        for (i, name) in folder.skills.iter().enumerate() {
            lines.push(choice(Action::Skill(i), &one_line(app, name), "Open in editor", false));
        }
    }
}

fn choice(action: Action, name: &str, said: &str, chosen: bool) -> Line {
    Line::Choice { mark: Mark::Act(Act::Configure(action)), name: name.into(), said: said.into(), chosen }
}
