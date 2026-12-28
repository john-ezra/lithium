//! A project's environment as every app edits it: one draft of the private files the project's checkouts keep, with
//! exceptions on the checkout being edited, and a project secret typed into a masked field and sent straight to the
//! file it is saved in, never entering the draft. The daemon of the checkout's machine reads and writes the files; an
//! app sends what [`Environment::step`] asks, draws the rows, and takes the keys.
//!
//! `T` is the app's ticket, under which the daemon's answer comes back.

mod input;

pub use input::{Asks, Input, InputRow};

use super::projects::ProjectHeld;
use super::{Fit, Line, Mark};
use crate::data::{EnvironmentAction, EnvironmentChoices, ProjectEnvironment};
use crate::keys::{Hint, Press};
use crate::machine::{Machine, ProjectAt};
use crate::pairing::THIS_MACHINE;
use crate::response::Response;
use crate::response::machines::MachinesResponse;
use crate::review::secret::SecretInput;
use std::collections::BTreeSet;

/// What choosing a row of the environment, or a key on it, does.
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

/// What the daemon was asked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    Inspect,
    Save,
    Secret,
}

impl Operation {
    pub fn of(action: &EnvironmentAction) -> Self {
        match action {
            EnvironmentAction::Inspect => Operation::Inspect,
            EnvironmentAction::Save { .. } => Operation::Save,
            EnvironmentAction::Secret { .. } => Operation::Secret,
        }
    }
}

/// What came of an edit.
#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    /// Ask the checkout's daemon this, through [`crate::client::Client::project_environment`] or its like, and hand
    /// the ticket to [`Environment::sent`].
    Send(EnvironmentAction),
    /// What shows changed whole, so the rows show from their first.
    Anew,
    /// Nothing more to do.
    Done,
    /// The environment closes, back to the projects page.
    Close,
    /// Said under the rows.
    Said(&'static str),
}

pub struct Environment<T> {
    /// The checkout the page opened on, which the projects page marks again as it closes.
    opened: ProjectAt,
    target: ProjectAt,
    /// The name of the checkout's machine, or none for this machine where it has no name of its own.
    machine: Option<String>,
    picking: bool,
    pending: Option<(T, Operation)>,
    status: Option<Box<ProjectEnvironment>>,
    choices: EnvironmentChoices,
    paths: Vec<String>,
    input: Option<Input>,
    note: Option<&'static str>,
}

fn toggle<V: Ord>(set: &mut BTreeSet<V>, item: V) {
    if !set.remove(&item) {
        set.insert(item);
    }
}

/// A reason a daemon gave, on one line, as an app shows it.
pub(super) fn reason_shown(fit: &dyn Fit, reason: &str) -> String {
    match fit.one_line(reason) {
        reason if reason.is_empty() => "the reason given shows as nothing".to_owned(),
        reason => reason,
    }
}

impl<T: Copy + Eq> Environment<T> {
    /// The environment of the checkout at `target`, opened from the projects page's row of `opened`, on the machine
    /// named. What it holds is asked for by [`Edit::Open`].
    pub fn new(opened: ProjectAt, target: ProjectAt, machine: Option<String>) -> Self {
        Self {
            opened,
            target,
            machine,
            picking: false,
            pending: None,
            status: None,
            choices: EnvironmentChoices::default(),
            paths: Vec::new(),
            input: None,
            note: None,
        }
    }

    pub fn opened(&self) -> ProjectAt {
        self.opened
    }

    pub fn target(&self) -> ProjectAt {
        self.target
    }

    fn machine(&self) -> &str {
        self.machine.as_deref().unwrap_or(THIS_MACHINE)
    }

    /// The ticket its daemon has yet to answer, which an app stops hearing as the page closes.
    pub fn pending(&self) -> Option<T> {
        self.pending.map(|(ticket, _)| ticket)
    }

    pub fn waiting_for(&self, ticket: T) -> bool {
        self.pending() == Some(ticket)
    }

    /// What [`Step::Send`] asked went under `ticket`.
    pub fn sent(&mut self, ticket: T, operation: Operation) {
        self.pending = Some((ticket, operation));
    }

    /// The daemon's answer, or none where the link dropped first. Says what to tell where it is not the environment.
    pub fn heard(&mut self, answer: Option<&Response>, fit: &dyn Fit) -> Option<String> {
        let (_, operation) = self.pending.take()?;
        let status = match answer {
            Some(Response::Machines(MachinesResponse::Environment(status)))
                if status.here.project == self.target.id =>
            {
                status.clone()
            }
            Some(Response::Refused(why) | Response::Machines(MachinesResponse::Unanswered(why))) => {
                return Some(reason_shown(fit, why));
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

    /// Whether closing it would lose something: what is typed, or a draft not saved.
    pub fn editing(&self) -> bool {
        self.typing() || self.dirty()
    }

    pub fn typing(&self) -> bool {
        self.input.is_some()
    }

    /// What is typed is let go where the link is no longer `up`, to this machine's daemon and the checkout's. Says
    /// whether it was.
    pub fn lost(&mut self, up: bool) -> bool {
        if self.typing() && !up {
            self.input = None;
            return true;
        }
        false
    }

    /// A key, with the row under the cursor: what it edits, where it is one of the page's own. While something is
    /// typed, the rest go to it. `back` is the key that goes back wherever it is bound.
    pub fn key(&mut self, press: &Press, back: bool, cursor: Option<Edit>) -> Option<Edit> {
        if back || press.matches("escape") {
            return Some(Edit::Back);
        }
        if let Some(input) = &mut self.input {
            if press.matches("enter") {
                return Some(Edit::Submit);
            }
            input.key(press);
        } else if !self.picking && self.pending.is_none() {
            if press.matches("ctrl+s") && self.dirty() {
                return Some(Edit::Save);
            }
            if let Some(Edit::File(index)) = cursor
                && self.status.as_ref().is_some_and(|s| s.grouped)
                && press.matches("l")
            {
                return Some(Edit::Local(index));
            }
        }
        None
    }

    pub fn paste(&mut self, text: &str) {
        if let Some(input) = &mut self.input {
            input.paste(text);
        }
    }

    /// What is asked to be typed, where it is typed in a field of the app's own rather than taken key by key.
    pub fn asks(&self) -> Option<Asks> {
        self.input.as_ref().map(Input::asks)
    }

    /// The text of the field the app types in, set before [`Edit::Submit`]. The secret's value is never set so.
    pub fn set_typed(&mut self, text: &str) {
        if let Some(input) = &mut self.input {
            input.set_typed(text);
        }
    }

    /// The masked value, while it is asked.
    pub fn secret(&self) -> Option<&SecretInput> {
        match &self.input {
            Some(Input::Value { value, .. }) => Some(value),
            _ => None,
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

    /// Does what the edit says, moving `cursor` where it lands. `listed` says whether the group still lists the
    /// checkout's machine, and `up` whether the links to this machine's daemon and the checkout's are up.
    pub fn step(&mut self, edit: Edit, listed: bool, up: bool, cursor: &mut Option<Edit>) -> Step {
        if edit == Edit::Back {
            if self.input.take().is_some() {
                return Step::Done;
            }
            if std::mem::take(&mut self.picking) {
                *cursor = Some(Edit::Checkout);
                return Step::Done;
            }
            return Step::Close;
        }
        if self.pending.is_some() {
            return Step::Done;
        }
        if !listed {
            self.input = None;
            return Step::Said("This checkout is no longer available.");
        }
        if self.lost(up) {
            return Step::Said("Connection lost. Reopen this checkout after reconnecting.");
        }
        self.note = None;
        match self.edit(edit, cursor) {
            Ok(Some(action)) => Step::Send(action),
            Ok(None) if self.picking || self.typing() => Step::Anew,
            Ok(None) => Step::Done,
            Err(why) => Step::Said(why),
        }
    }

    fn edit(&mut self, edit: Edit, cursor: &mut Option<Edit>) -> Result<Option<EnvironmentAction>, &'static str> {
        if self.dirty() && matches!(edit, Edit::Checkout | Edit::Secret | Edit::Refresh) {
            return Err("Save or discard your changes first.");
        }
        if matches!(edit, Edit::Open(_) | Edit::Refresh) {
            return Ok(Some(EnvironmentAction::Inspect));
        }
        if edit == Edit::Checkout {
            self.picking = true;
            *cursor = Some(Edit::Open(self.target));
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

    /// The project of the checkout, among those the projects page shows.
    pub fn project<'a>(&self, held: &'a [ProjectHeld]) -> Option<&'a ProjectHeld> {
        held.iter().find(|project| project.checkouts.iter().any(|checkout| checkout.at == self.target))
    }

    pub fn title(&self, held: &[ProjectHeld], fit: &dyn Fit) -> String {
        let title = match &self.input {
            Some(Input::Path(_)) => "Add file",
            Some(_) => "Add secret",
            _ if self.picking => "Choose a checkout",
            _ => "Environment",
        };
        let name = self.project(held).map_or("", |project| project.name.as_str());
        if self.target.machine == Machine::HERE && self.machine.is_none() {
            return format!("{title} · {name}");
        }
        format!("{title} · {name} on {}", fit.one_line(self.machine()))
    }

    pub fn hints(&self, cursor: Option<Edit>) -> Vec<Hint> {
        if let Some(input) = &self.input {
            return vec![
                Hint::control("enter", input.enter()),
                Hint::control("esc", "cancel"),
                Hint::control("ctrl+u", "clear"),
            ];
        }
        if self.pending.is_some() {
            return vec![Hint::own("esc", "back")];
        }
        let mut hints = Vec::new();
        if let Some(edit) = cursor {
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
                hints.push(Hint::control("l", if local { "undo local" } else { "keep local" }));
            }
        }
        if self.dirty() {
            hints.push(Hint::control("ctrl+s", "save"));
        }
        hints.push(if self.dirty() { Hint::control("esc", "discard changes") } else { Hint::own("esc", "back") });
        hints.push(Hint::own("↑↓", "move"));
        hints
    }

    /// What is asked to be typed, row by row, while it is asked and the environment is known.
    pub fn asking(&self) -> Option<Vec<InputRow<'_>>> {
        if self.picking || self.pending.is_some() {
            return None;
        }
        Some(self.input.as_ref()?.rows(self.status.as_deref()?, self.machine()))
    }

    /// The page's rows while nothing is typed, of the project among `held`. A file's name and what is said of it are
    /// each one line, which an app cuts to fit.
    pub fn lines<A: From<Edit>>(&self, held: &[ProjectHeld], fit: &dyn Fit) -> Vec<Line<A>> {
        let choice = |edit: Edit, name: &str, said: &str, chosen| Line::Choice {
            mark: Mark::Act(edit.into()),
            name: fit.one_line(name),
            said: fit.one_line(said),
            chosen,
        };
        let mut lines = Vec::new();
        let project = self.project(held);
        if self.picking
            && let Some(project) = project
        {
            for checkout in &project.checkouts {
                let chosen = self.target == checkout.at;
                lines.push(choice(Edit::Open(checkout.at), &checkout.machine, &checkout.folder, chosen));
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
        if project.is_some_and(|project| project.checkouts.len() > 1) {
            lines.push(choice(Edit::Checkout, "Checkout", self.machine(), false));
        }
        let dirty = self.dirty();
        if dirty {
            lines.push(choice(Edit::Save, "Save changes", "Unsaved changes", false));
        } else {
            lines.push(choice(Edit::Refresh, "Refresh", "Check files and sync status", false));
        }
        let Some(status) = &self.status else { return lines };
        lines.push(choice(Edit::Secret, "Add secret", "Save a value in an ignored .env file", false));
        lines.push(choice(Edit::Add, "Add file", "Enter a path in the project", false));
        if status.grouped {
            lines.push(Line::Heading("Participating machines".into()));
            for (i, checkout) in status.checkouts.iter().enumerate() {
                let name = checkout.machine.as_deref().unwrap_or(self.machine());
                let detail = if !checkout.available {
                    "Unavailable"
                } else if checkout.id == status.here {
                    "This checkout"
                } else {
                    ""
                };
                let chosen = self.choices.shared.participants.contains(&checkout.id);
                lines.push(choice(Edit::Participant(i), name, detail, chosen));
            }
        }
        lines.push(Line::Heading("Private files".into()));
        let help = if status.grouped {
            "Selected files are shared across participating machines. A local copy stays on this machine."
        } else {
            "Selected files are included in new worktrees on this machine."
        };
        lines.extend(fit.wrapped(help).into_iter().map(Line::Said));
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
            lines.push(choice(Edit::File(i), path, &detail, local || shared));
        }
        lines
    }

    fn submit(&mut self, cursor: &mut Option<Edit>) -> Result<Option<EnvironmentAction>, &'static str> {
        let Some(status) = &self.status else { return Ok(None) };
        let Some(input) = &mut self.input else { return Ok(None) };
        match input {
            Input::Path(path) => {
                if path.trim().is_empty() {
                    return Err("Enter a relative file path.");
                }
                let path = std::mem::take(path);
                self.include(path.clone());
                let index = self.paths.iter().position(|p| p == &path).unwrap_or_else(|| {
                    self.paths.push(path);
                    self.paths.len() - 1
                });
                *cursor = Some(Edit::File(index));
                self.input = None;
            }
            Input::Name(name) => {
                if name.trim().is_empty() {
                    return Err("Enter a variable name.");
                }
                self.input = Some(Input::File { name: std::mem::take(name), file: String::new() });
            }
            Input::File { name, file } => {
                self.input = Some(Input::Value {
                    name: std::mem::take(name),
                    file: if file.is_empty() { ".env".into() } else { std::mem::take(file) },
                    value: SecretInput::default(),
                });
            }
            Input::Value { name, file, value } => {
                if value.is_empty() || value.issue().is_some() {
                    return Err("Enter a single line for the value.");
                }
                let action = EnvironmentAction::Secret {
                    checkout: status.here.clone(),
                    expected: status.choices.clone(),
                    file: std::mem::take(file),
                    name: std::mem::take(name),
                    value: value.take(),
                };
                self.input = None;
                return Ok(Some(action));
            }
        }
        Ok(None)
    }
}
