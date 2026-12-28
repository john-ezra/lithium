//! Skills & Instructions, the page every app draws alike: the library of skills and the global file on this machine or
//! a member chosen, created or chosen in place; personal skills compared and imported; each harness's native links
//! reviewed; the library shared with the group's machines; and a conflict between them compared and resolved. What is
//! asked of the daemons goes through [`Configures`], which each app implements over what it sends with, and comes back
//! to [`AgentSettings::heard`]. The app draws the rows, takes the keys, types the folder asked for, and asks the user
//! to confirm what [`AgentSettings::confirmation`] names.

mod conflict;
mod machines;
mod native;
mod peers;
mod preview;
mod status;

pub use conflict::Page as ConflictPage;
pub use machines::Edit as GroupEdit;
pub use native::Page as NativePage;
pub use peers::Edit as PeersEdit;
pub use preview::Page as PreviewPage;

use super::pages::{Fit, Host};
use super::{Line, Mark};
use crate::daemons::MachinesListed;
use crate::data::{Configuration, Configure};
use crate::machine::Machine;
use crate::response::Response;
use crate::response::machines::MachinesResponse;
use crate::revision::Revision;
use crate::skills::Destination;
use machines::Target;
use std::path::{Path, PathBuf};

/// What an app asks of the daemons for the page, and what it reads of them.
pub trait Configures {
    type Ticket: Copy + Eq;

    /// Asked of the machine named, or of this machine's daemon; heard as [`AgentSettings::heard`].
    fn configure_agents(&mut self, machine: Option<String>, action: Configure) -> Self::Ticket;
    fn personal_skills(&mut self, machine: Option<String>) -> Self::Ticket;
    fn machines_listed(&mut self) -> Option<MachinesListed>;
    fn has(&mut self, machine: Machine) -> bool;
    fn hosts_projects(&mut self, machine: Machine) -> bool;
    /// Whether the link to the machine's daemon is up.
    fn up(&mut self, machine: Machine) -> bool;
    fn skill_destinations(&mut self) -> Vec<Destination>;
    /// Of the group as this machine's daemon last told it, which moves every time it tells it.
    fn group_told(&mut self) -> Revision;
    /// Of the agents' configuration on the machines linked to, which moves as any of their daemons says it changed.
    fn configuration_revision(&mut self) -> Revision;
    /// Opens a file of this machine in the user's editor.
    fn edit(&mut self, file: PathBuf);
    /// The page goes, and a new thread's page opens in the folder on the machine with `text` in its box.
    fn draft(&mut self, machine: Machine, folder: String, text: String);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Open,
    OpenOn(Machine),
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

pub const STOP_SHARING: Action = Action::Group(machines::Edit::Stop);

impl Action {
    /// What the app asks the user before it runs the action, by the word of the button that goes on.
    pub fn confirmation(self) -> Option<&'static str> {
        match self {
            Action::Delete(_) => Some("Delete"),
            STOP_SHARING => Some("Stop sharing"),
            _ => None,
        }
    }

    /// Whether choosing it shows another page, which opens at its top.
    pub fn turns_page(self) -> bool {
        matches!(
            self,
            Action::Select(_)
                | Action::Group(
                    machines::Edit::Folders
                        | machines::Edit::Status(_)
                        | machines::Edit::Review(_)
                        | machines::Edit::Enabled
                )
                | Action::Peers(peers::Edit::Open | peers::Edit::Manage)
                | Action::Preview(
                    preview::Page::Open
                        | preview::Page::Locations
                        | preview::Page::Issues
                        | preview::Page::Skill(_)
                        | preview::Page::Compare
                        | preview::Page::Review
                        | preview::Page::Files
                )
                | Action::Native(native::Page::Open(_) | native::Page::Review)
                | Action::Conflict(conflict::Page::Open(_))
        )
    }

    /// Whether the row is one the page marks before any other, where nothing else is marked.
    pub fn marked_first(self) -> bool {
        matches!(self, Action::Group(_))
    }
}

/// A folder the user types: where to create a library, or the existing one to use.
pub struct FolderInput {
    pub path: String,
    creating: bool,
}

/// What a confirmation asks: the question, and what going on costs.
pub struct Question {
    pub question: String,
    pub says: String,
}

/// Where Escape goes on the page: back a step, with the row to mark there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Back {
    pub mark: Action,
    /// Back to the group's machines, which the app reads again by running [`Action::Open`].
    pub reopen: bool,
}

pub struct AgentSettings<T> {
    target: Target<T>,
    previous: Option<Box<machines::Group<T>>>,
    skill_path: Option<usize>,
    conflict_file: Option<usize>,
    managing_items: bool,
    peer_plan: Option<crate::data::PeerPlan>,
    draft: Option<native::Draft>,
    preview: Option<preview::Preview<T>>,
    pending: Option<T>,
    status: Option<Configuration>,
    /// Said under the rows, as why the last action did nothing.
    pub error: Option<String>,
    /// The folder being typed, while one is asked.
    pub input: Option<FolderInput>,
}

impl<T> Default for AgentSettings<T> {
    fn default() -> Self {
        Self {
            target: Target::default(),
            previous: None,
            skill_path: None,
            conflict_file: None,
            managing_items: false,
            peer_plan: None,
            draft: None,
            preview: None,
            pending: None,
            status: None,
            error: None,
            input: None,
        }
    }
}

/// A reason a daemon gave, where nothing of it shows, as words that say so.
fn shown_reason(fit: &dyn Fit, reason: &str) -> String {
    match fit.one_line(reason) {
        reason if reason.is_empty() => "the reason given shows as nothing".to_owned(),
        reason => reason,
    }
}

/// Whether the path names itself on this machine, with no link in its place, so that what opens is what the library
/// named.
fn unmoved(path: &Path) -> bool {
    path.canonicalize().is_ok_and(|resolved| resolved == path)
}

impl<T: Copy + Eq> AgentSettings<T> {
    pub fn run(&mut self, action: Action, cx: &mut dyn Configures<Ticket = T>) {
        match action {
            Action::Open => {
                *self = Self::default();
                self.target = if cx.machines_listed().is_some_and(|g| !g.can_create_group || !g.members.is_empty()) {
                    Target::Group(Box::new(machines::Group::open(cx)))
                } else {
                    Target::Unavailable("Form or join a group to share skills. Manage local skills under This machine.")
                };
                return;
            }
            Action::OpenOn(machine) => {
                *self = Self::default();
                self.target = match cx.skill_destinations().into_iter().find(|d| d.machine == Some(machine)) {
                    Some(d) if machine == Machine::HERE && d.id.is_none() => Target::Local,
                    Some(d) => Target::Selected(d),
                    None => Target::Unavailable("Machine unavailable. Go back and choose a machine."),
                };
            }
            Action::Group(edit) => return self.group_action(edit, cx),
            Action::Select(machine) if !self.enter(machine, cx) => return,
            _ => {}
        }
        if matches!(self.target, Target::Group(_) | Target::Unavailable(_)) || self.pending.is_some() {
            return;
        }
        self.error = None;
        if !cx.has(self.machine())
            || matches!(&self.target, Target::Selected(dest) if
            !cx.skill_destinations().iter().any(|now| now.machine == dest.machine && now.id == dest.id))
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
                let Some(request) = self.resolve(page, cx) else { return };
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
            Action::Open | Action::OpenOn(_) | Action::Select(_) | Action::Refresh => Configure::Status,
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
                    if unmoved(&file) && file.is_file() {
                        cx.edit(file);
                    } else {
                        self.error = Some("The file moved or changed. Refresh the library before editing.".into());
                    }
                }
                return;
            }
        };
        self.skill_path = None;
        let ticket = cx.configure_agents(self.target.remote().map(str::to_owned), request);
        self.pending = Some(ticket);
    }

    /// The answer to something the page asked, or `None` where the link dropped before it came. Says whether it was.
    pub fn heard(
        &mut self,
        fit: &dyn Fit,
        ticket: T,
        answer: Option<&Response>,
        cx: &mut dyn Configures<Ticket = T>,
    ) -> bool {
        if self.group_answer(fit, ticket, answer, cx) {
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
            Some(Response::Machines(MachinesResponse::Configuration(status))) => {
                if matches!(&self.target, Target::Selected(t) if !t.accepts(status)) {
                    self.error = Some("Machine changed. Go back and refresh.".into());
                    self.status = None;
                } else {
                    self.status = Some(status.as_ref().clone());
                }
            }
            Some(Response::Refused(why) | Response::Machines(MachinesResponse::Unanswered(why))) => {
                self.error = Some(shown_reason(fit, why))
            }
            _ => self.error = Some("Connection lost. Refresh to check.".into()),
        }
        true
    }

    /// Where Escape goes, where it goes somewhere within the page; `None` where it leaves the page.
    pub fn back(&mut self) -> Option<Back> {
        let step = self
            .preview_back()
            .or_else(|| self.native_back())
            .or_else(|| self.conflict_back())
            .or_else(|| self.peer_back())
            .or_else(|| self.group_back());
        match step {
            Some(mark) => Some(Back { mark, reopen: false }),
            None if self.previous.is_some() => Some(Back { mark: Action::Select(self.machine()), reopen: true }),
            None => None,
        }
    }

    /// Whether the page shows text to read, which the arrow keys scroll rather than move between rows.
    pub fn reading(&self) -> bool {
        self.reading_status() || self.reading_preview()
    }

    /// Whether the page shows only text to read, which takes no key but Escape.
    pub fn reading_only(&self) -> bool {
        self.reading_preview()
    }

    /// The user is to be asked to confirm the action, whose question [`AgentSettings::question`] says. Asking to stop
    /// sharing reviews the group's selection, so that a change of membership withdraws the question and a later edit
    /// cannot replace the selection under review.
    pub fn asking(&mut self, action: Action) {
        if action == STOP_SHARING {
            self.review_stop();
        }
    }

    /// The question of an action asked, as it stands: `None` once it cannot be asked any more, which withdraws it.
    pub fn question(&self, action: Action, fit: &dyn Fit) -> Option<Question> {
        match action {
            Action::Delete(item) => self.deletion_question(item, fit),
            STOP_SHARING => self.stop_question(fit),
            _ => None,
        }
    }

    pub fn lines<A: From<Action>>(&self, fit: &dyn Fit, hosts: &[Host]) -> Vec<Line<A>> {
        // Inspecting a library needs no work link. Open one only if the user asks an agent to merge.
        let can_run = hosts.iter().any(|host| {
            host.machine == self.machine() && !host.controller && (host.dormant || host.accounts.is_some())
        });
        let mut lines = Vec::new();
        self.write(fit, &mut lines, can_run);
        lines
    }

    fn write<A: From<Action>>(&self, fit: &dyn Fit, lines: &mut Vec<Line<A>>, can_run: bool) {
        let say = |lines: &mut Vec<Line<A>>, text: &str| lines.extend(fit.wrapped(text).into_iter().map(Line::Said));
        if let Target::Unavailable(reason) = self.target {
            return say(lines, reason);
        }
        let stop_sharing = |lines: &mut Vec<Line<A>>, detail: &str| {
            if self.previous.is_some() {
                lines.push(choice(STOP_SHARING, "Stop sharing", detail, false));
            } else {
                say(lines, "This machine shares its library. To stop sharing, open Group › Skills library.");
            }
        };
        if let Target::Group(group) = &self.target {
            return group.lines(fit, lines);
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
            say(lines, help);
            if enabled {
                say(lines, "Lithium will receive group updates in this folder. Your local edits stay here.");
            }
            let help = match remote {
                Some(name) => format!("Use an absolute path or ~/ on {}.", fit.one_line(name)),
                None => "Enter an absolute path or start with ~/".into(),
            };
            say(lines, &help);
            return;
        }
        if let Some(preview) = &self.preview {
            return preview.lines(fit, self.status.as_ref(), lines, &self.target);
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
            lines.push(Line::Said(shown_reason(fit, why)));
            return;
        }
        if let Some(draft) = &self.draft {
            return draft.lines(fit, status, lines, &self.target);
        }
        for notice in &status.notices {
            say(lines, &fit.one_line(notice));
        }
        let heading = if remote.is_some() { "Library" } else { "Library on this machine" };
        let Some(folder) = &status.source else {
            lines.push(Line::Heading(heading.into()));
            if library_machine {
                stop_sharing(lines, "Keep local files");
                return;
            }
            lines.push(choice(Action::Use, "Use an existing folder", "Keep files where they are", false));
            lines.push(choice(Action::Create, "Create a library", &fit.one_line(&status.default_folder), false));
            if !enabled {
                lines.push(preview::start());
            }
            return;
        };
        if let (Some(peers), Some(draft)) = (&status.peers, &self.peer_plan) {
            if let Some(review) = &status.conflict {
                return conflict::lines(fit, lines, review, self.conflict_file, can_run, &self.target);
            }
            if self.managing_items {
                return peers::present(fit, lines, peers);
            }
            return peers::lines(fit, lines, folder, peers, (!enabled).then_some(draft));
        }
        lines.push(Line::Heading(heading.into()));
        lines.push(Line::Status { name: "Folder".into(), said: fit.one_line(&folder.path) });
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
                say(lines, "Stop sharing to choose a different folder on this machine.");
                stop_sharing(lines, "Keep files and links");
            }
            return;
        }
        lines.push(choice(Action::Refresh, "Refresh", "Check files", false));
        if !enabled {
            lines.push(choice(Action::Use, "Change folder", "Use an existing folder", false));
        } else if library_machine {
            stop_sharing(lines, "Keep files or change folder");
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
            say(lines, "Changing the global file stops peer updates until you review sharing again.");
        }
        let present = folder.instructions.as_ref().is_some_and(|name| folder.documents.contains(name));
        if !enabled && !present && !status.notices.is_empty() {
            lines.push(choice(Action::Clear, "Clear selection", "Use skills alone", false));
        }
        if !enabled && folder.documents.is_empty() {
            lines.push(Line::Said("Add AGENTS.md to the library and refresh.".into()));
        }
        if enabled {
            lines.push(Line::Said(fit.one_line(folder.instructions.as_deref().unwrap_or("No global file"))));
        } else {
            for (i, name) in folder.documents.iter().enumerate() {
                let chosen = folder.instructions.as_ref() == Some(name);
                lines.push(choice(
                    Action::Instructions(i),
                    &fit.one_line(name),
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
            let name = fit.one_line(name);
            if remote.is_some() {
                let show = self.skill_path == Some(i);
                if show {
                    let path = format!("{}/skills/{}/SKILL.md", folder.path, folder.skills[i]);
                    say(lines, &fit.one_line(&path));
                }
                lines.push(choice(Action::Skill(i), &name, if show { "Hide path" } else { "Show path" }, false));
            } else {
                lines.push(choice(Action::Skill(i), &name, "Open in editor", false));
            }
        }
    }
}

fn choice<A: From<Action>>(action: Action, name: &str, said: &str, chosen: bool) -> Line<A> {
    Line::Choice { mark: Mark::Act(action.into()), name: name.into(), said: said.into(), chosen }
}
