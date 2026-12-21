mod conflict;
mod machines;
mod native;
mod peers;
mod preview;
mod status;
use super::{Act, Answer, Context, Line, Mark, Response, Ticket};
use crate::fit::{one_line, shown_reason, wrapped};
use lithium_client::data::{Configuration, Configure};
use lithium_client::machine::Machine;
use lithium_client::response::machines::MachinesResponse;
use machines::Target;
use opentui::input::{KeyCode, KeyEvent, Modifiers};
use opentui::prelude::App;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Open,
    Select(Machine),
    Group(machines::Edit),
    Peers(peers::Edit),
    Conflict(conflict::Page),
    Delete(Option<usize>),
    Restore(usize, Option<usize>),
    Preview(preview::Page),
    Native(native::Page),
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

pub(super) const STOP_SHARING: Action = Action::Group(machines::Edit::Stop);

pub(super) struct FolderInput {
    pub(super) path: String,
    creating: bool,
}

#[derive(Default)]
pub struct AgentSettings {
    target: Target,
    previous: Option<Box<machines::Group>>,
    skill_path: Option<usize>,
    conflict_file: Option<usize>,
    managing_items: bool,
    pub(super) peer_plan: Option<lithium_client::data::PeerPlan>,
    pub(super) draft: Option<native::Draft>,
    pub(super) preview: Option<preview::Preview>,
    pending: Option<Ticket>,
    status: Option<Configuration>,
    pub(super) error: Option<String>,
    pub(super) input: Option<FolderInput>,
}

impl AgentSettings {
    pub fn run(&mut self, app: &App, action: Action, cx: &mut dyn Context) {
        match action {
            Action::Open => {
                *self = Self::default();
                if cx.daemons().machines_listed().is_some_and(|g| !g.can_create_group || !g.members.is_empty()) {
                    self.target = Target::Group(Box::new(machines::Group::open(cx)));
                    return;
                }
            }
            Action::Group(edit) => return self.group_action(edit, cx),
            Action::Select(machine) if !self.enter(machine, cx) => return,
            _ => {}
        }
        if matches!(self.target, Target::Group(_)) || self.pending.is_some() {
            return;
        }
        self.error = None;
        if !cx.daemons().machines().has(self.machine())
            || matches!(&self.target, Target::Selected(dest) if
            !cx.daemons().skill_destinations().iter().any(|now| now.machine == dest.machine && now.id == dest.id))
        {
            self.error = Some("Machine unavailable. Go back and choose a machine.".into());
            return;
        }
        let source = self.status.as_ref().and_then(|s| s.source.as_ref());
        let request = match action {
            Action::Delete(_) | Action::Restore(..) => {
                let Some(request) = self.removal(action) else { return };
                request
            }
            Action::Conflict(page) => {
                let Some(request) = self.resolve(app, page, cx) else { return };
                Configure::Resolve(Box::new(request))
            }
            Action::Peers(edit) => {
                let Some(request) = self.edit_peers(edit) else { return };
                request
            }
            Action::Native(page) => {
                let Some(action) = self.native(page) else { return };
                Configure::NativeSkills(Box::new(action))
            }
            Action::Preview(page) => {
                let Some(action) = self.show(page, cx) else { return };
                Configure::Import(Box::new(action))
            }
            Action::Group(_) => unreachable!(),
            Action::Open | Action::Select(_) | Action::Refresh => Configure::Status,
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
                if let Some(preview) = &mut self.preview {
                    preview.choose_library(input);
                    return;
                }
                if input.creating { Configure::CreateAt(input.path) } else { Configure::Use(input.path) }
            }
            Action::Clear => Configure::Instructions(None),
            Action::Instructions(index) => {
                let Some(folder) = source else { return };
                let Some(name) = folder.documents.get(index) else { return };
                Configure::Instructions((folder.instructions.as_ref() != Some(name)).then(|| name.clone()))
            }
            Action::Edit | Action::Skill(_) => {
                if self.target.remote().is_some() {
                    if let Action::Skill(i) = action {
                        self.skill_path = (self.skill_path != Some(i)).then_some(i);
                    }
                    return;
                }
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
        self.skill_path = None;
        let ticket = cx.daemons().configure_agents(self.target.remote().map(str::to_owned), request);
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

    pub(super) fn heard(&mut self, app: &App, ticket: Ticket, answer: &Answer, cx: &mut dyn Context) -> bool {
        if self.group_answer(app, ticket, answer, cx) {
            return true;
        }
        if self.preview.as_mut().is_some_and(|p| p.heard(ticket, answer)) {
            return true;
        }
        if self.pending != Some(ticket) {
            return false;
        }
        self.pending = None;
        match answer {
            Answer::Response(Response::Machines(MachinesResponse::Configuration(status))) => {
                if matches!(&self.target, Target::Selected(t) if !t.accepts(status)) {
                    self.error = Some("Machine changed. Go back and refresh.".into());
                    self.status = None;
                } else {
                    self.status = Some(status.as_ref().clone());
                }
            }
            Answer::Response(Response::Refused(why) | Response::Machines(MachinesResponse::Unanswered(why))) => {
                self.error = Some(shown_reason(app, why))
            }
            _ => self.error = Some("Connection lost. Refresh to check.".into()),
        }
        true
    }

    pub(super) fn lines(&self, app: &App, lines: &mut Vec<Line>, width: usize, can_run: bool) {
        if let Target::Group(group) = &self.target {
            return group.lines(app, lines, width);
        }
        let remote = self.target.remote();
        let report = self.status.as_ref().and_then(|s| s.report.as_ref());
        let distribution = report.and_then(|r| r.distribution.as_ref()).filter(|d| d.source.is_some());
        let library_machine = matches!(&self.target, Target::Selected(t) if distribution.is_some_and(|d| t.source(d)));
        let enabled = matches!(&self.target, Target::Selected(t) if distribution.is_some_and(|d| t.enabled(d)));
        if let Some(input) = &self.input {
            let (heading, help) = if self.preview.is_some() {
                let heading = if input.creating { "Set up a library" } else { "Existing library" };
                (heading, "Choose where to import. No files or settings will change until you approve.")
            } else if input.creating {
                (
                    "Create a library",
                    "Set up AGENTS.md and skills/ here, or enter another folder. Existing files stay in place.",
                )
            } else {
                ("Set skill directory", "Enter your library folder or its skills/ directory. Your files stay in place.")
            };
            lines.push(Line::Heading(heading.into()));
            lines.extend(wrapped(app, help, width).into_iter().map(Line::Said));
            if enabled {
                lines.extend(
                    wrapped(
                        app,
                        "Lithium will receive group updates in this folder. Your local edits stay here.",
                        width,
                    )
                    .into_iter()
                    .map(Line::Said),
                );
            }
            let help = match remote {
                Some(name) => format!("Use an absolute path or ~/ on {}.", one_line(app, name)),
                None => "Enter an absolute path or start with ~/".into(),
            };
            lines.extend(wrapped(app, &help, width).into_iter().map(Line::Said));
            lines.extend(wrapped(app, &format!("{}▏", input.path), width).into_iter().map(Line::Said));
            return;
        }
        if let Some(preview) = &self.preview {
            return preview.lines(app, self.status.as_ref(), lines, width, &self.target);
        }
        if self.pending.is_some() {
            lines.push(Line::Said("Reading configuration…".into()));
        }
        let Some(status) = &self.status else {
            if self.pending.is_none() {
                lines.push(choice(Action::Refresh, "Retry", "", false));
                if remote.is_none() {
                    lines.push(preview::start());
                }
            }
            return;
        };
        if let Some(why) = status.unsupported() {
            lines.push(Line::Said(shown_reason(app, why)));
            return;
        }
        if let Some(draft) = &self.draft {
            return draft.lines(app, status, lines, width, &self.target);
        }
        for notice in &status.notices {
            lines.extend(wrapped(app, &one_line(app, notice), width).into_iter().map(Line::Said));
        }
        let heading = if remote.is_some() { "Library" } else { "Library on this machine" };
        let Some(folder) = &status.source else {
            lines.push(Line::Heading(heading.into()));
            if library_machine {
                lines.push(choice(STOP_SHARING, "Stop sharing", "Keep local files", false));
                return;
            }
            lines.push(choice(Action::Use, "Use an existing folder", "Keep files where they are", false));
            lines.push(choice(Action::Create, "Create a library", &one_line(app, &status.default_folder), false));
            if !enabled {
                lines.push(preview::start());
            }
            return;
        };
        if let (Some(peers), Some(draft)) = (&status.peers, &self.peer_plan) {
            if let Some(review) = &status.conflict {
                return conflict::lines(app, lines, width, review, self.conflict_file, can_run, &self.target);
            }
            if self.managing_items {
                return peers::present(app, lines, peers);
            }
            return peers::lines(app, lines, width, folder, peers, (!enabled).then_some(draft));
        }
        lines.push(Line::Heading(heading.into()));
        lines.extend(wrapped(app, &one_line(app, &folder.path), width).into_iter().map(Line::Said));
        if self.choosing_directory()
            && let Target::Selected(target) = &self.target
            && !target.worker
            && !distribution.is_some_and(|d| target.source(d))
            && !folder.unavailable
        {
            lines.push(choice(
                Action::Group(machines::Edit::Review(self.machine())),
                "Use for group",
                "Review enabled machines",
                false,
            ));
        }
        if self.choosing_directory() {
            if !enabled {
                lines.push(choice(Action::Use, "Change folder", "Use an existing folder", false));
            } else if library_machine {
                lines.extend(
                    wrapped(app, "Stop sharing to choose a different folder on this machine.", width)
                        .into_iter()
                        .map(Line::Said),
                );
                lines.push(choice(STOP_SHARING, "Stop sharing", "Keep files and links", false));
            }
            return;
        }
        lines.push(choice(Action::Refresh, "Refresh", "Check files", false));
        if !enabled {
            lines.push(choice(Action::Use, "Change folder", "Use an existing folder", false));
        } else if library_machine {
            lines.push(choice(STOP_SHARING, "Stop sharing", "Keep files or change folder", false));
        } else {
            lines.push(Line::Said("Receives updates from the group library. Local edits stay here.".into()));
        }
        if let Some(peers) = &status.peers
            && (enabled || distribution.is_none())
        {
            lines.push(peers::start(peers));
        }
        if !enabled {
            lines.push(choice(Action::Disconnect, "Disconnect", "Keep library files", false));
        }
        lines.push(preview::start());
        if folder.unavailable {
            return;
        }
        lines.push(Line::Heading("Global file".into()));
        if !enabled && status.peers.as_ref().is_some_and(|p| p.plan.is_some()) {
            lines.extend(
                wrapped(app, "Changing the global file stops peer updates until you review sharing again.", width)
                    .into_iter()
                    .map(Line::Said),
            );
        }
        let present = folder.instructions.as_ref().is_some_and(|name| folder.documents.contains(name));
        if !enabled && !present && !status.notices.is_empty() {
            lines.push(choice(Action::Clear, "Clear selection", "Use skills alone", false));
        }
        if !enabled && folder.documents.is_empty() {
            lines.push(Line::Said("Add AGENTS.md to the library and refresh.".into()));
        }
        if enabled {
            lines.push(Line::Said(one_line(app, folder.instructions.as_deref().unwrap_or("No global file"))));
        } else {
            for (i, name) in folder.documents.iter().enumerate() {
                let chosen = folder.instructions.as_ref() == Some(name);
                lines.push(choice(
                    Action::Instructions(i),
                    &one_line(app, name),
                    if chosen { "Selected · Enter to clear" } else { "Select" },
                    chosen,
                ));
            }
        }
        if present && remote.is_none() {
            lines.push(choice(Action::Edit, "Edit global file", "Open in editor", false));
        } else if !enabled && !present && !folder.documents.is_empty() {
            lines.push(Line::Said("Choose one file to share across harnesses.".into()));
        }
        if enabled {
            native::repairs(status, lines);
        } else {
            native::choices(status, lines);
        }
        lines.push(Line::Heading(format!("Skills · {}", folder.skills.len())));
        if folder.skills.is_empty() {
            lines.push(Line::Said("Add skills/<name>/SKILL.md and refresh.".into()));
        }
        for (i, name) in folder.skills.iter().enumerate() {
            let name = one_line(app, name);
            if remote.is_some() {
                let show = self.skill_path == Some(i);
                if show {
                    let path = format!("{}/skills/{}/SKILL.md", folder.path, folder.skills[i]);
                    lines.extend(wrapped(app, &one_line(app, &path), width).into_iter().map(Line::Said));
                }
                lines.push(choice(Action::Skill(i), &name, if show { "Hide path" } else { "Show path" }, false));
            } else {
                lines.push(choice(Action::Skill(i), &name, "Open in editor", false));
            }
        }
    }
}

fn choice(action: Action, name: &str, said: &str, chosen: bool) -> Line {
    Line::Choice { mark: Mark::Act(Act::Configure(action)), name: name.into(), said: said.into(), chosen }
}
