//! A single draft for the project, with exceptions on the checkout being edited.
//! Secrets go directly to the saved destination and never enter the draft.

mod input;
#[cfg(test)]
mod tests;

use super::{
    Act, Answer, Context, Hint, Line, Machine, Mark, ProjectAt, ProjectHeld, Response, Settings, SettingsValues, Ticket,
};
use crate::fit::{columns, cut_start, one_line, shown_reason, wrapped};
use input::Input;
use lithium_client::data::{EnvironmentAction, EnvironmentChoices, ProjectEnvironment};
use lithium_client::response::machines::MachinesResponse;
use opentui::input::KeyEvent;
use opentui::prelude::App;
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edit {
    Open(ProjectAt),
    Checkout,
    Participant(usize),
    File(usize),
    Local(usize),
    Add,
    Secret,
    Submit,
    Save,
    Refresh,
    Back,
}

#[derive(Clone, Copy)]
enum Operation {
    Inspect,
    Save,
    Secret,
}

pub(super) struct Environment {
    opened: ProjectAt,
    target: ProjectAt,
    machine: String,
    picking: bool,
    pending: Option<(Ticket, Operation)>,
    status: Option<Box<ProjectEnvironment>>,
    choices: EnvironmentChoices,
    paths: Vec<String>,
    input: Option<Input>,
    note: Option<&'static str>,
}

impl Settings {
    pub(super) fn close_environment(&mut self, cx: &mut dyn Context) {
        if let Some(editor) = self.environment.take() {
            if let Some((ticket, _)) = editor.pending {
                cx.stop_hearing(ticket);
            }
            self.cursor = Some(Act::Environment(Edit::Open(editor.opened)));
        }
    }

    pub(super) fn edit_environment(&mut self, edit: Edit, cx: &mut dyn Context) {
        if let Edit::Open(target) = edit {
            let opened = self.environment.as_ref().map_or(target, |e| e.opened);
            self.window.to_first();
            self.cursor = Some(Act::Environment(Edit::Refresh));
            self.environment = Some(Environment {
                opened,
                target,
                machine: if target.machine == Machine::HERE {
                    cx.daemons()
                        .machines_listed()
                        .and_then(|g| g.local_name.clone())
                        .unwrap_or_else(|| lithium_client::pairing::THIS_MACHINE.to_owned())
                } else {
                    cx.model().machine_name(target.machine)
                },
                picking: false,
                pending: None,
                status: None,
                choices: EnvironmentChoices::default(),
                paths: Vec::new(),
                input: None,
                note: None,
            });
        }
        let Some(editor) = &mut self.environment else { return };
        if edit == Edit::Back {
            if editor.input.take().is_some() {
                return;
            }
            if std::mem::take(&mut editor.picking) {
                self.cursor = Some(Act::Environment(Edit::Checkout));
                return;
            }
            return self.close_environment(cx);
        }
        if editor.pending.is_some() {
            return;
        }
        if !cx.daemons().machines().has(editor.target.machine) {
            editor.input = None;
            return self.tell("This checkout is no longer available.");
        }
        if editor.lost_connection(cx) {
            return self.tell("Connection lost. Reopen this checkout after reconnecting.");
        }
        editor.note = None;
        match editor.edit(edit, &mut self.cursor) {
            Ok(Some(action)) => {
                let operation = match action {
                    EnvironmentAction::Inspect => Operation::Inspect,
                    EnvironmentAction::Save { .. } => Operation::Save,
                    EnvironmentAction::Secret { .. } => Operation::Secret,
                };
                let machine = cx.daemons().machines().paired_name(editor.target.machine);
                let ticket = cx.daemons().project_environment(machine, editor.target.id, action);
                editor.pending = Some((ticket, operation));
                cx.hear(ticket);
            }
            Ok(None) if editor.picking || editor.typing() => self.window.to_first(),
            Ok(None) => {}
            Err(why) => self.tell(why),
        }
    }
}

fn toggle<T: Ord>(set: &mut BTreeSet<T>, item: T) {
    if !set.remove(&item) {
        set.insert(item);
    }
}

impl Environment {
    pub(super) fn waiting_for(&self, ticket: Ticket) -> bool {
        self.pending.is_some_and(|(asked, _)| asked == ticket)
    }

    pub(super) fn heard(&mut self, app: &App, answer: Answer) -> Option<String> {
        let (_, operation) = self.pending.take()?;
        let status = match answer {
            Answer::Response(Response::Machines(MachinesResponse::Environment(status)))
                if status.here.project == self.target.id =>
            {
                status
            }
            Answer::Response(Response::Refused(why) | Response::Machines(MachinesResponse::Unanswered(why))) => {
                return Some(shown_reason(app, &why));
            }
            _ => return Some("Connection lost. Refresh to check the current environment.".into()),
        };
        self.note = match operation {
            Operation::Inspect => None,
            Operation::Secret => Some("Secret saved."),
            Operation::Save => Some("Environment saved."),
        };
        self.choices = status.choices.clone();
        let mut names = self.choices.shared.files.clone();
        names.extend(self.choices.local.iter().cloned());
        self.paths = names.iter().cloned().collect();
        self.paths.extend(status.candidates.iter().filter(|path| !names.contains(*path)).cloned());
        self.status = Some(status);
        None
    }

    fn dirty(&self) -> bool {
        self.status.as_ref().is_some_and(|current| self.choices != current.choices)
    }

    pub(super) fn editing(&self) -> bool {
        self.typing() || self.dirty()
    }

    pub(super) fn typing(&self) -> bool {
        self.input.is_some()
    }

    pub(super) fn lost_connection(&mut self, cx: &mut dyn Context) -> bool {
        if self.typing()
            && (!cx.model().up(Machine::HERE)
                || !cx.model().up(self.target.machine)
                || !cx.daemons().machines().has(self.target.machine))
        {
            self.input = None;
            return true;
        }
        false
    }

    pub(super) fn key(&mut self, key: &KeyEvent, back: bool, cursor: Option<Act>) -> Option<Edit> {
        if back || key.matches("escape") {
            return Some(Edit::Back);
        }
        if let Some(input) = &mut self.input {
            if key.matches("enter") {
                return Some(Edit::Submit);
            }
            input.key(key);
        } else if !self.picking && self.pending.is_none() {
            if key.matches("ctrl+s") && self.dirty() {
                return Some(Edit::Save);
            }
            if let Some(Act::Environment(Edit::File(index))) = cursor
                && self.status.as_ref().is_some_and(|s| s.grouped)
                && key.matches("l")
            {
                return Some(Edit::Local(index));
            }
        }
        None
    }

    pub(super) fn paste(&mut self, text: &str) {
        if let Some(input) = &mut self.input {
            input.paste(text);
        }
    }

    fn include(&mut self, path: String) {
        let Some(status) = &self.status else { return };
        if !status.grouped {
            self.choices.local.insert(path);
            return;
        }
        if self.choices.shared.participants.is_empty()
            && status.checkouts.iter().any(|at| at.available && at.id == status.here)
        {
            self.choices.shared.participants.insert(status.here.clone());
        }
        if self.choices.shared.participants.contains(&status.here) {
            self.choices.local.remove(&path);
        }
        self.choices.shared.files.insert(path);
    }

    fn edit(&mut self, edit: Edit, cursor: &mut Option<Act>) -> Result<Option<EnvironmentAction>, &'static str> {
        if self.dirty() && matches!(edit, Edit::Checkout | Edit::Secret | Edit::Refresh) {
            return Err("Save the changes first, or press Esc to cancel.");
        }
        if matches!(edit, Edit::Open(_) | Edit::Refresh) {
            return Ok(Some(EnvironmentAction::Inspect));
        }
        if edit == Edit::Checkout {
            self.picking = true;
            *cursor = Some(Act::Environment(Edit::Open(self.target)));
            return Ok(None);
        }
        let Some(status) = &self.status else { return Ok(None) };
        match edit {
            Edit::Participant(i) => {
                if let Some(checkout) = status.checkouts.get(i) {
                    if !checkout.available && !self.choices.shared.participants.contains(&checkout.id) {
                        return Err("Choose an enabled machine that can host work.");
                    }
                    toggle(&mut self.choices.shared.participants, checkout.id.clone());
                }
            }
            Edit::File(i) | Edit::Local(i) => {
                if let Some(path) = self.paths.get(i).cloned() {
                    let local = matches!(edit, Edit::Local(_)) || !status.grouped;
                    if local {
                        toggle(&mut self.choices.local, path);
                    } else if !self.choices.shared.files.remove(&path) {
                        self.include(path);
                    }
                }
            }
            Edit::Add => self.input = Some(Input::Path(String::new())),
            Edit::Secret => self.input = Some(Input::Name(String::new())),
            Edit::Submit => return self.submit(cursor),
            Edit::Save if self.dirty() => {
                return Ok(Some(EnvironmentAction::Save {
                    expected: status.choices.clone(),
                    choices: self.choices.clone(),
                }));
            }
            _ => {}
        }
        Ok(None)
    }

    fn project<'a>(&self, held: &'a SettingsValues) -> Option<&'a ProjectHeld> {
        held.projects.iter().find(|project| project.checkouts.iter().any(|checkout| checkout.at == self.target))
    }

    pub(super) fn title(&self, app: &App, held: &SettingsValues) -> String {
        let title = match &self.input {
            Some(Input::Path(_)) => "Add file",
            Some(_) => "Add secret",
            _ if self.picking => "Choose a checkout",
            _ => "Environment",
        };
        let name = self.project(held).map_or("", |project| project.name.as_str());
        if self.target.machine == Machine::HERE && self.machine == lithium_client::pairing::THIS_MACHINE {
            return format!("{title} · {name}");
        }
        format!("{title} · {name} on {}", one_line(app, &self.machine))
    }

    pub(super) fn hints(&self, cursor: Option<Act>) -> Vec<Hint> {
        if let Some(input) = &self.input {
            return vec![Hint::own("enter", input.enter()), Hint::own("esc", "cancel"), Hint::own("ctrl+u", "clear")];
        }
        if self.pending.is_some() {
            return vec![Hint::own("esc", "back")];
        }
        let mut hints = Vec::new();
        if let Some(Act::Environment(edit)) = cursor {
            let enter = match edit {
                Edit::Participant(_) => "toggle",
                Edit::File(i) if self.status.as_ref().is_some_and(|s| s.grouped) => {
                    if self.paths.get(i).is_some_and(|p| self.choices.shared.files.contains(p)) {
                        "stop sharing"
                    } else {
                        "share"
                    }
                }
                Edit::File(_) => "toggle",
                Edit::Save => "save",
                Edit::Refresh => "refresh",
                _ => "open",
            };
            hints.push(Hint::own("enter", enter));
            if let Edit::File(i) = edit
                && self.status.as_ref().is_some_and(|s| s.grouped)
            {
                let local = self.paths.get(i).is_some_and(|path| self.choices.local.contains(path));
                hints.push(Hint::own("l", if local { "undo local" } else { "keep local" }));
            }
        }
        if self.dirty() {
            hints.push(Hint::own("ctrl+s", "save"));
        }
        hints.push(Hint::own("esc", if self.dirty() { "cancel" } else { "back" }));
        hints.push(Hint::own("↑↓", "move"));
        hints
    }

    pub(super) fn lines(&self, app: &App, held: &SettingsValues, width: usize, cursor: Option<Act>) -> Vec<Line> {
        let choice = |edit, name: &str, said: &str, chosen| Line::Choice {
            mark: Mark::Act(Act::Environment(edit)),
            name: cut_start(app, &one_line(app, name), (width / 2).max(16)),
            said: one_line(app, said),
            chosen,
        };
        let mut lines = Vec::new();
        let project = self.project(held);
        if self.picking
            && let Some(project) = project
        {
            for checkout in &project.checkouts {
                lines.push(choice(
                    Edit::Open(checkout.at),
                    &checkout.machine,
                    &checkout.folder,
                    self.target == checkout.at,
                ));
            }
            return lines;
        }
        if let Some(note) = self.note {
            lines.push(Line::Said(note.into()));
        }
        if let Some((_, operation)) = self.pending {
            let progress = match operation {
                Operation::Inspect => "Checking the environment…",
                Operation::Secret => "Saving secret…",
                Operation::Save => "Saving changes…",
            };
            return vec![Line::Said(progress.into())];
        }
        if let Some(status) = &self.status
            && let Some(input) = &self.input
        {
            return input.lines(app, width, status, &self.machine);
        }
        if project.is_some_and(|project| project.checkouts.len() > 1) {
            lines.push(choice(Edit::Checkout, "Checkout", &self.machine, false));
        }
        let dirty = self.dirty();
        if dirty {
            lines.push(choice(Edit::Save, "Save changes", "Esc cancels this draft", false));
        } else {
            lines.push(choice(Edit::Refresh, "Refresh", "Check files and sync status", false));
        }
        let Some(status) = &self.status else { return lines };
        lines.push(choice(Edit::Secret, "Add secret", "Save a value in an ignored .env file", false));
        lines.push(choice(Edit::Add, "Add file", "Enter a path in the project", false));
        if status.grouped {
            lines.push(Line::Heading("Participating machines".into()));
            for (i, checkout) in status.checkouts.iter().enumerate() {
                let name = checkout.machine.as_deref().unwrap_or(&self.machine);
                let detail = if !checkout.available {
                    "Unavailable"
                } else if checkout.id == status.here {
                    "This checkout"
                } else {
                    ""
                };
                lines.push(choice(
                    Edit::Participant(i),
                    name,
                    detail,
                    self.choices.shared.participants.contains(&checkout.id),
                ));
            }
        }
        lines.push(Line::Heading("Private files".into()));
        let help = if status.grouped {
            "Enter shares a file. L keeps a separate copy on this machine."
        } else {
            "Selected files are included in new worktrees on this machine."
        };
        lines.extend(wrapped(app, help, width).into_iter().map(Line::Said));
        if self.paths.is_empty() {
            lines.push(Line::Said("No ignored files found.".into()));
        }
        for (i, path) in self.paths.iter().enumerate() {
            let local = self.choices.local.contains(path);
            let shared = self.choices.shared.files.contains(path);
            let scope = match (local, shared) {
                (true, true) if dirty || !status.status.contains_key(path) => "Local here · Shared elsewhere",
                (true, true) => "Shared elsewhere",
                (true, false) if !dirty && status.status.contains_key(path) => "",
                (true, false) => "Local",
                (false, true) if self.choices.shared.participants.is_empty() => "Select a machine",
                (false, true) if !self.choices.shares(&status.here, path) => "Shared elsewhere",
                (false, true) => "Shared",
                _ => "Not included",
            };
            let mut detail = scope.to_owned();
            if !dirty && let Some(state) = status.status.get(path) {
                if !detail.is_empty() {
                    detail.push_str(" · ");
                }
                detail.push_str(state);
            }
            if cursor == Some(Act::Environment(Edit::File(i)))
                && (columns(app, path) > width / 2 || columns(app, &detail) + 6 > width / 2)
            {
                let full = one_line(app, &format!("{path} · {detail}"));
                lines.extend(wrapped(app, &full, width).into_iter().map(Line::Said));
            }
            lines.push(choice(Edit::File(i), path, &detail, local || shared));
        }
        lines
    }
}
