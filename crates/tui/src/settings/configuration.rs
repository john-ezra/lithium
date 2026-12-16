mod instructions;
mod preview;
use super::{Act, Answer, Context, Line, Mark, Response, Ticket};
use crate::fit::{one_line, shown_reason, wrapped};
use lithium_client::data::{Configuration, Configure};
use lithium_client::response::machines::MachinesResponse;
use opentui::input::{KeyCode, KeyEvent, Modifiers};
use opentui::prelude::App;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filter {
    Provider(&'static str),
    Machine(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Preview(preview::Page),
    Share(usize),
    Provider(&'static str),
    Filter(Filter),
    Toggle(Filter, usize),
    Back,
    Refresh,
    Create,
    Use,
    Submit,
    Instructions(usize),
    ReviewInstructions(usize),
    NativeInstructions(bool),
    Clear,
    Edit,
    Skill(usize),
    Disconnect,
}

pub(super) struct FolderInput {
    pub(super) path: String,
    creating: bool,
}

#[derive(Default)]
pub struct AgentSettings {
    pub(super) review: Option<usize>,
    pub(super) preview: Option<preview::Preview>,
    pub(super) filter: Option<Filter>,
    pending: Option<Ticket>,
    status: Option<Configuration>,
    pub(super) error: Option<String>,
    pub(super) input: Option<FolderInput>,
}

impl AgentSettings {
    pub fn run(&mut self, app: &App, action: Action, cx: &mut dyn Context) {
        if self.pending.is_some() {
            return;
        }
        self.error = None;
        let source = self.status.as_ref().and_then(|s| s.source.as_ref());
        let request = match action {
            Action::Preview(page) => return self.show(page, cx),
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
            Action::Share(i) => {
                let Some(dest) = self.status.as_ref().and_then(|s| s.destinations.get(i)) else { return };
                Configure::Share { machine: dest.machine.clone(), enabled: !dest.enabled }
            }
            Action::Toggle(Filter::Machine(i), index) => {
                let Some(dest) = self.status.as_ref().and_then(|s| s.destinations.get(i)) else { return };
                let Some(name) = source.and_then(|f| f.skills.get(index)) else { return };
                Configure::MachineSkill {
                    machine: dest.machine.clone(),
                    name: name.clone(),
                    enabled: dest.excluded.contains(name),
                }
            }
            Action::Toggle(Filter::Provider(provider), index) => {
                let Some(name) = source.and_then(|f| f.skills.get(index)) else { return };
                let Some(excluded) = self.status.as_ref().and_then(|s| s.providers.get(provider)) else { return };
                Configure::Skill { provider: provider.into(), name: name.clone(), enabled: excluded.contains(name) }
            }
            Action::Refresh => Configure::Status,
            Action::Disconnect => Configure::Disconnect,
            Action::Create | Action::Use => {
                let creating = action == Action::Create;
                let path = if creating {
                    let Some(status) = &self.status else { return };
                    status.default_folder.clone()
                } else {
                    String::new()
                };
                self.input = Some(FolderInput { path, creating });
                return;
            }
            Action::Submit => {
                let Some(input) = self.input.take() else { return };
                if input.creating { Configure::CreateAt(input.path) } else { Configure::Use(input.path) }
            }
            Action::ReviewInstructions(i) => {
                self.review = (self.review != Some(i)).then_some(i);
                return;
            }
            Action::NativeInstructions(enabled) => {
                let Some(i) = self.review else { return };
                let Some(preview) = self.status.as_ref().and_then(|s| s.native_instructions.get(i)) else { return };
                Configure::NativeInstructions { preview: Box::new(preview.clone()), enabled }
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
                    if file.canonicalize().is_ok_and(|resolved| resolved == file) && file.is_file() {
                        crate::opener::edit(app, file, 1);
                    } else {
                        self.error = Some("The file moved or changed. Refresh the library before editing.".into());
                    }
                }
                return;
            }
        };
        let ticket = cx.daemons().configure_agents(request);
        cx.hear(ticket);
        self.pending = Some(ticket);
    }

    pub(super) fn typed(&mut self, key: &KeyEvent, back: bool) -> Option<super::SettingsChoice> {
        let typed = &mut self.input.as_mut()?.path;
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
        if self.preview.as_mut().is_some_and(|p| p.heard(ticket, answer)) {
            return true;
        }
        if self.pending != Some(ticket) {
            return false;
        }
        self.pending = None;
        match answer {
            Answer::Response(Response::Machines(MachinesResponse::Configuration(status))) => {
                self.status = Some(status.as_ref().clone())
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
            let (heading, help) = if input.creating {
                ("Create a library", "Creates AGENTS.md, skills/ and docs/ in a new or empty folder.")
            } else {
                ("Use an existing library", "Choose your library folder. Your files stay in place.")
            };
            lines.push(Line::Heading(heading.into()));
            lines.extend(wrapped(app, help, width).into_iter().map(Line::Said));
            lines.push(Line::Said("Enter an absolute path or start with ~/".into()));
            lines.extend(wrapped(app, &format!("{}▏", input.path), width).into_iter().map(Line::Said));
            return;
        }
        if let Some(preview) = &self.preview {
            return preview.lines(app, lines, width);
        }
        if self.pending.is_some() {
            lines.push(Line::Said("Reading configuration…".into()));
        }
        let Some(status) = &self.status else {
            if self.pending.is_none() {
                lines.push(choice(Action::Refresh, "Retry", "", false));
                lines.push(preview::start());
            }
            return;
        };
        for notice in &status.notices {
            lines.extend(wrapped(app, &one_line(app, notice), width).into_iter().map(Line::Said));
        }
        let Some(folder) = &status.source else {
            lines.push(Line::Heading("Library on this machine".into()));
            lines.push(choice(Action::Create, "Create a library", &one_line(app, &status.default_folder), false));
            lines.push(choice(Action::Use, "Use an existing folder", "Keep files where they are", false));
            lines.push(preview::start());
            return;
        };
        if let Some(machine) = &status.received_from {
            lines.push(Line::Heading(format!("Offline copy from {}", one_line(app, machine))));
            lines.extend(wrapped(app, &one_line(app, &folder.path), width).into_iter().map(Line::Said));
            lines.push(choice(Action::Refresh, "Refresh", "Check for changes", false));
            lines.push(Line::Said("Manage sharing on the source machine.".into()));
            lines.push(preview::start());
            if let Some(doc) = &folder.instructions {
                lines.push(Line::Said(format!("Instructions · {}", one_line(app, doc))));
            }
            for (provider, excluded) in &status.providers {
                lines.push(Line::Heading(super::provider_name(provider).to_string()));
                for name in &folder.skills {
                    if !excluded.contains(name) {
                        lines.push(Line::Said(one_line(app, name)))
                    }
                }
            }
            return;
        }
        if let Some(i) = self.review
            && let Some(preview) = status.native_instructions.get(i)
        {
            return instructions::review(app, lines, width, i, preview);
        }
        if let Some(filter @ Filter::Machine(i)) = self.filter
            && let Some(dest) = status.destinations.get(i)
        {
            lines.push(Line::Heading(format!("Share with {}", one_line(app, &dest.machine))));
            lines.push(choice(Action::Back, "Back", "Agent configuration", false));
            lines.extend(wrapped(app,"The selected instructions, docs/ and included skill folders go to this machine over the encrypted link. It uses the same providers and keeps an offline copy.",width).into_iter().map(Line::Said));
            lines.push(choice(
                Action::Share(i),
                if dest.enabled { "Stop sharing" } else { "Start sharing" },
                &one_line(app, &dest.status),
                dest.enabled,
            ));
            lines.push(choice(Action::Refresh, "Refresh", "Check sync", false));
            lines.push(Line::Heading("Skills on this machine".into()));
            lines.push(Line::Said("New skills are included automatically.".into()));
            for (index, name) in folder.skills.iter().enumerate() {
                let available = status.providers.values().any(|excluded| !excluded.contains(name));
                let included = !dest.excluded.contains(name);
                let label = if !included {
                    "Excluded"
                } else if !available {
                    "No provider"
                } else {
                    "Included"
                };
                lines.push(choice(Action::Toggle(filter, index), &one_line(app, name), label, included && available));
            }
            return;
        }
        if let Some(filter @ Filter::Provider(provider)) = self.filter
            && let Some(excluded) = status.providers.get(provider)
        {
            lines.push(Line::Heading(format!("Skills for {}", super::provider_name(provider))));
            lines.push(Line::Said("New skills are included automatically.".into()));
            for (i, name) in folder.skills.iter().enumerate() {
                let enabled = !excluded.contains(name);
                lines.push(choice(
                    Action::Toggle(filter, i),
                    &one_line(app, name),
                    if enabled { "Included" } else { "Excluded" },
                    enabled,
                ));
            }
            lines.push(choice(Action::Back, "Back", "Agent configuration", false));
            return;
        }
        lines.push(Line::Heading("Library on this machine".into()));
        lines.extend(wrapped(app, &one_line(app, &folder.path), width).into_iter().map(Line::Said));
        lines.push(choice(Action::Refresh, "Refresh", "Check files", false));
        lines.push(choice(Action::Use, "Change folder", "Use an existing folder", false));
        lines.push(choice(Action::Disconnect, "Disconnect", "Keep library files", false));
        lines.push(preview::start());
        if folder.unavailable {
            return;
        }
        lines.push(Line::Heading("Shared instructions".into()));
        if folder.instructions.is_none() && !status.notices.is_empty() {
            lines.push(choice(Action::Clear, "Clear instructions", "Use skills alone", false));
        }
        if folder.documents.is_empty() {
            lines.push(Line::Said("Add AGENTS.md to the library and refresh.".into()));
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
        instructions::choices(app, lines, width, &status.native_instructions);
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
                    Action::Filter(Filter::Provider(provider)),
                    &format!("{name} skills"),
                    &format!("{count} of {} included", folder.skills.len()),
                    false,
                ));
            }
        }
        if !status.destinations.is_empty() {
            lines.push(Line::Heading("Linked machines".into()));
            for (i, dest) in status.destinations.iter().enumerate() {
                lines.push(choice(
                    Action::Filter(Filter::Machine(i)),
                    &one_line(app, &dest.machine),
                    &one_line(app, &dest.status),
                    dest.enabled,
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
