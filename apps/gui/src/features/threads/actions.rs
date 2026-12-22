//! The list's commands, which act on the row chosen, what they ask of the daemons, and what the list says of each
//! answer, in the terminal's words. Which command works on which row is the client library's
//! ([`lithium_client::listing::offers`]); so is the order the cycling keys and the numbers go by.

use super::{Threads, current_draft};
use crate::daemons::Daemons;
use crate::feature::{Ask, Confirmation, Opening, Question};
use crate::keys::Command;
use crate::listing::Listed;
use crate::look::one_line;
use crate::shown::Showing;
use gpui::{App, Context, Window};
use lithium_client::client::{Outcome, Ticket};
use lithium_client::data::{OrganizeAction, RemovableWorktree};
use lithium_client::group::GroupKey;
use lithium_client::link::{DROPPED, UNREACHED};
use lithium_client::listing::{self, Chosen, DraftId, Shelving, Spot};
use lithium_client::machine::{Machine, ProjectAt, ThreadAt};
use lithium_client::response::Response;
use lithium_client::response::project::ProjectResponse;
use lithium_client::response::thread::{RetitleOutcome, ThreadResponse};

/// What the list asked of a daemon, kept by the ticket its answer comes back under.
pub(super) enum Awaiting {
    Organize {
        thread: ThreadAt,
        change: OrganizeAction,
        /// As T3 Code's does, the page leaves a thread settled or archived while it shows: for a thread settled, for
        /// the first open thread of those listed after it as they stood when it was asked, since it then leaves its
        /// row, and for a thread archived, for none.
        leaving: Option<Vec<ThreadAt>>,
    },
    /// With the thread's title, which the project takes.
    TurnIntoProject(String),
    NoProject(Machine),
    Retitle,
    Unread,
    /// The worktree deleting the thread could remove, which the deletion's question offers.
    Worktree(ThreadAt),
    /// With the thread's name, which the list tells of once it is gone, and whether its worktree goes too.
    Delete(ThreadAt, String, bool),
    /// With the project's name, as the list tells of it once it is gone.
    Remove(String),
    RenameProject,
    /// With the folder as typed, to ask for again if the daemon does not add it.
    AddProject(Machine, String, bool),
    /// The folders of the path typed, which the browser tells apart by their tickets.
    Browse(Machine),
}

/// What the list asked to confirm, with its name as the list tells of it once it is gone.
pub(super) enum Removal {
    /// With whether its question is asked: not while its machine is yet to say what deleting it would remove of its
    /// worktree.
    Thread {
        at: ThreadAt,
        named: String,
        asked: bool,
    },
    Project(ProjectAt, String),
    Draft(DraftId),
}

impl Threads {
    /// The row chosen, as the commands act on it.
    fn chosen<'a>(&self, read: &'a Listed) -> Chosen<'a> {
        let thread = match self.cursor {
            Some(Spot::Thread(at)) => read.list().threads.get(&at).map(|thread| (at, thread)),
            _ => None,
        };
        let alone = thread.is_some_and(|(at, thread)| {
            let project = ProjectAt::new(at.machine, thread.project);
            read.snapshot().group_of(project) == Some(GroupKey::NoProject)
        });
        let page_folder = !read.snapshot().new_thread().choices.folder.is_empty();
        Chosen {
            spot: self.cursor,
            thread: thread.map(|(_, thread)| thread),
            alone,
            archive: self.archive,
            page_folder,
            shelf: false,
        }
    }

    /// Of the list's commands, and of the shell's that step among its rows, whether one runs now. The list's own act on
    /// the row chosen, so only while it has the keys, but for starting a thread without a project and adding one.
    pub(super) fn works(&self, command: Command, cx: &App) -> bool {
        let read = Listed::of(cx);
        match command {
            Command::NewWithoutProject => self.starts_alone(&read).is_some(),
            // Offered from the page too, as the first launch's "Open a project" is: it acts on no row. The shell then
            // shows the list, with the keys, first.
            Command::AddProject => listing::offers(command, &self.chosen(&read)),
            Command::Jump(row) => Spot::jump(&self.jump_rows(&read, cx), row).is_some(),
            command if command.cycles() => self.destination(&read, command, cx).is_some(),
            Command::ThreadActionsCurrent => self.row_of_shown(&read, cx).is_some(),
            Command::ArchiveSettled => {
                let rows = self.ordered(&read, listing::Listing::Projects { here: None, open: true }, cx);
                let chosen = Chosen { shelf: !listing::on_shelf(&rows).is_empty(), ..self.chosen(&read) };
                self.keyed && listing::offers(command, &chosen)
            }
            command => self.keyed && listing::offers(command, &self.chosen(&read)),
        }
    }

    pub(super) fn titled(&self, command: Command, cx: &App) -> &'static str {
        listing::title(command, &self.chosen(&Listed::of(cx)))
    }

    /// The word the keys line names a command of the list's by.
    pub(super) fn word(&self, command: Command, cx: &App) -> Option<&'static str> {
        let read = Listed::of(cx);
        let projects = !read.list().projects.is_empty();
        listing::hint(command, &self.chosen(&read), projects, self.works(command, cx))
    }

    /// The machine a thread without a project starts on: the page's, unless the page's new thread is starting.
    fn starts_alone(&self, read: &Listed) -> Option<Machine> {
        let new = read.snapshot().new_thread();
        (!new.starting).then_some(new.starts_alone).flatten()
    }

    /// The page's thread, where it has a row of its own in the projects list and the list asks nothing.
    fn row_of_shown(&self, read: &Listed, cx: &App) -> Option<ThreadAt> {
        let shown = Showing::global(cx).page().thread()?;
        let has = !self.archive && self.asking.is_none() && self.order(read, cx).contains(&Spot::Thread(shown));
        has.then_some(shown)
    }

    /// Where a cycling key goes from the page's thread: a thread's row, or a project's.
    fn destination(&self, read: &Listed, command: Command, cx: &App) -> Option<Spot> {
        let shown = Showing::global(cx).page().thread();
        let previous = matches!(command, Command::PreviousThread | Command::PreviousProject);
        match command {
            Command::NextThread | Command::PreviousThread => {
                let open = listing::row_shown(read.list(), read.family(), shown)
                    .map_or(Spot::Draft(current_draft(read)), Spot::Thread);
                listing::adjacent_thread(&self.jump_rows(read, cx), open, previous).map(Spot::Thread)
            }
            Command::NextProject | Command::PreviousProject => {
                let machine = Showing::global(cx).machine();
                let avoided = read.snapshot().avoided();
                let current = self.current_group(read, cx);
                let rows = self.ordered(read, self.jumps(read, cx), cx);
                let projects: Vec<GroupKey> = rows
                    .into_iter()
                    .filter_map(|row| {
                        let listing::Row::Project(group) = row else { return None };
                        // A project with only workers can still have an existing thread to resume.
                        let goes = Some(group.key) == current
                            || group.starts_on(machine, &avoided).is_some()
                            || !listing::project_threads(read.list(), read.family(), &group).is_empty();
                        goes.then_some(group.key)
                    })
                    .collect();
                let at = projects.iter().position(|key| Some(*key) == current);
                listing::cycle(projects.len(), at, previous).map(|at| Spot::Project(projects[at]))
            }
            _ => None,
        }
    }

    /// The group of the project of the page: its thread's, or its new thread's.
    fn current_group(&self, read: &Listed, cx: &App) -> Option<GroupKey> {
        let project = match Showing::global(cx).page() {
            lithium_client::daemons::Page::Thread(at) => {
                let thread = read.list().threads.get(&at)?;
                ProjectAt::new(at.machine, thread.project)
            }
            lithium_client::daemons::Page::New(machine) => {
                let folder = read.snapshot().new_thread().choices.folder;
                ProjectAt::new(machine, read.list().project_in(machine, &folder)?.id)
            }
        };
        read.snapshot().group_of(project)
    }

    pub(super) fn act(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        let read = Listed::of(cx);
        let Some(client) = Daemons::global(cx).client() else { return };
        match command {
            Command::NewWithoutProject => {
                if let Some(machine) = self.starts_alone(&read) {
                    self.awaiting.insert(client.open_scratch_project(machine), Awaiting::NoProject(machine));
                }
            }
            Command::Jump(row) => match Spot::jump(&self.jump_rows(&read, cx), row) {
                Some(Spot::Thread(at)) => cx.emit(Ask::Open(at)),
                Some(Spot::Draft(id)) => self.open_draft(id, cx),
                _ => {}
            },
            command if command.cycles() => match self.destination(&read, command, cx) {
                Some(Spot::Thread(at)) => cx.emit(Ask::Open(at)),
                Some(Spot::Project(key)) => {
                    if let Some(group) = read.group(key) {
                        cx.emit(Ask::Enter(group.acts_on(Showing::global(cx).machine()).0));
                    }
                }
                _ => {}
            },
            _ if !self.works(command, cx) => {}
            Command::NewThread => self.new_thread(&read, cx),
            Command::ArchiveSettled => self.archive_settled(&read, cx),
            Command::Delete => self.ask_delete(&read, cx),
            Command::Rename => self.ask_rename(&read, window, cx),
            // Settings' to choose, as from the project's row there, which it shows under the chooser.
            Command::Defaults => {
                let Some(Spot::Project(key)) = self.cursor else { return };
                let Some(group) = read.group(key) else { return };
                let (at, _) = group.acts_on(Showing::global(cx).machine());
                cx.emit(Ask::PutUp(Opening::ProjectDefaults(at)));
            }
            Command::AddProject => self.ask_to_add(&read, window, cx),
            Command::ThreadActions => self.open_menu(window, cx),
            // The shell gives the list the keys for it, which it hears of as it next draws.
            Command::ThreadActionsCurrent => {
                let Some(at) = self.row_of_shown(&read, cx) else { return };
                self.keyed = true;
                self.cursor = Some(Spot::Thread(at));
                self.remember(&read, self.order(&read, cx));
                self.follow_cursor();
                self.open_menu(window, cx);
                self.acting = self.asking.is_some();
            }
            command => {
                let Some(Spot::Thread(at)) = self.cursor else { return };
                let Some(thread) = read.list().threads.get(&at) else { return };
                if let Some(change) = listing::organizing(command, &thread.place) {
                    return self.organize_one(at, change, cx);
                }
                let (ticket, awaiting) = match command {
                    Command::Retitle => (client.regenerate_title(at), Awaiting::Retitle),
                    Command::Unread => (client.mark_unread(at), Awaiting::Unread),
                    Command::TurnIntoProject => {
                        (client.make_project_from(at), Awaiting::TurnIntoProject(thread.title.clone()))
                    }
                    _ => return,
                };
                self.awaiting.insert(ticket, awaiting);
            }
        }
    }

    /// A new thread in the project of the row chosen, or the page's folder with none chosen.
    fn new_thread(&mut self, read: &Listed, cx: &mut Context<Self>) {
        let (machine, folder) = match self.cursor {
            Some(Spot::Thread(at)) => {
                let Some(thread) = read.list().threads.get(&at) else { return };
                let project = read.list().projects.get(&ProjectAt::new(at.machine, thread.project));
                (at.machine, project.map_or(&thread.folder, |project| &project.folder).clone())
            }
            Some(Spot::Project(key)) => {
                let Some(group) = read.group(key) else { return };
                let on = Showing::global(cx).machine();
                match group.starts_on(on, &read.snapshot().avoided()) {
                    Some((at, project)) => (at.machine, project.folder.clone()),
                    None => return self.say(listing::NO_START_ON_MACHINE.to_owned(), true),
                }
            }
            Some(Spot::Settled) => return,
            Some(Spot::Draft(id)) if id != current_draft(read) => {
                let Some(parked) = read.snapshot().new_thread().aside.get(id).cloned() else { return };
                (parked.machine, parked.new.folder.clone())
            }
            Some(Spot::Draft(_)) | None => {
                let new = read.snapshot().new_thread();
                (Showing::global(cx).machine(), new.choices.folder)
            }
        };
        cx.emit(Ask::New { machine, folder, text: None });
        cx.emit(Ask::Close);
    }

    /// Of a row, or of a thread that has none, as a side chat settled from its pane has not, for the page or a pane to
    /// hear of the answer as the list's own do.
    pub(super) fn organize_one(&mut self, thread: ThreadAt, change: OrganizeAction, cx: &mut Context<Self>) {
        let Some(client) = Daemons::global(cx).client() else {
            let (_, done) = listing::organized_words(&change);
            return self.say(format!("Not {done}, as the daemon could not be reached."), true);
        };
        let read = Listed::of(cx);
        let leaving = match change {
            _ if Showing::global(cx).page().thread() != Some(thread) => None,
            OrganizeAction::Settle => {
                let row = listing::row_shown(read.list(), read.family(), Some(thread));
                Some(listing::after(&self.jump_rows(&read, cx), row))
            }
            OrganizeAction::Archive => Some(Vec::new()),
            _ => None,
        };
        let ticket = client.organize_thread(thread, change.clone());
        self.awaiting.insert(ticket, Awaiting::Organize { thread, change, leaving });
    }

    fn archive_settled(&mut self, read: &Listed, cx: &mut Context<Self>) {
        if self.shelving.is_some() {
            return self.say("They are being archived already: a daemon has yet to answer.".to_owned(), true);
        }
        let rows = self.ordered(read, listing::Listing::Projects { here: None, open: true }, cx);
        let threads = listing::on_shelf(&rows);
        let named = threads.iter().filter_map(|at| Some((*at, one_line(&read.list().threads.get(at)?.title))));
        self.shelving = Some(Shelving::of(named.collect()));
        let Some(client) = Daemons::global(cx).client() else { return };
        for thread in threads {
            let ticket = client.organize_thread(thread, OrganizeAction::Archive);
            let change = OrganizeAction::Archive;
            self.awaiting.insert(ticket, Awaiting::Organize { thread, change, leaving: None });
        }
    }

    /// Deleting a thread or removing a project asks first, in the terminal's words.
    fn ask_delete(&mut self, read: &Listed, cx: &mut Context<Self>) {
        let at = match self.cursor {
            Some(Spot::Thread(at)) => at,
            Some(Spot::Project(key)) => return self.ask_removal(read, key, cx),
            Some(Spot::Draft(id)) => return self.ask_discard(read, id, cx),
            _ => return,
        };
        let Some(thread) = read.list().threads.get(&at) else { return };
        if self.deleting.contains(&at) {
            return self.say("It is being deleted already: the daemon has yet to answer.".to_owned(), true);
        }
        if matches!(self.confirming, Some(Removal::Thread { at: asking, asked: false, .. }) if asking == at) {
            return;
        }
        if !thread.worktree {
            return self.ask_deletion(read, at, None, cx);
        }
        // As the terminal's list does, the question waits for the thread's machine to say what deleting it would
        // remove of its worktree, since the list can be behind it.
        let Some(client) = Daemons::global(cx).client() else {
            return self.say("Not deleted, as the daemon could not be reached.".to_owned(), true);
        };
        let named = listing::named(&one_line(&thread.title));
        self.confirming = Some(Removal::Thread { at, named, asked: false });
        self.awaiting.insert(client.find_removable_worktree(at), Awaiting::Worktree(at));
    }

    /// The deletion's question, with the worktree its machine said it could remove, if any.
    fn ask_deletion(
        &mut self,
        read: &Listed,
        at: ThreadAt,
        removable: Option<&RemovableWorktree>,
        cx: &mut Context<Self>,
    ) {
        let Some(thread) = read.list().threads.get(&at) else {
            self.confirming = None;
            return self.say("That thread has been deleted.".to_owned(), true);
        };
        let title = one_line(&thread.title);
        let question = match title.as_str() {
            "" => "Delete this new thread?".to_owned(),
            title => format!("Delete “{title}”?"),
        };
        let mut says = listing::deletion_says(read.list(), read.family(), at);
        let (offer, losing) = removable.map(listing::worktree_offer).unzip();
        says.extend(offer);
        let choices = listing::deletion_choices(removable.is_some()).iter().copied();
        let asked = Confirmation::new(question, says.join("\n\n"), choices).warning(losing.flatten());
        self.confirm(Removal::Thread { at, named: listing::named(&title), asked: true }, asked, cx);
    }

    /// Of the project the page's machine acts on in the group chosen.
    fn ask_removal(&mut self, read: &Listed, key: GroupKey, cx: &mut Context<Self>) {
        let Some(group) = read.group(key) else { return };
        let (at, _) = group.acts_on(Showing::global(cx).machine());
        if read.snapshot().removing(at) {
            return self.say("It is being removed already: the daemon has yet to answer.".to_owned(), true);
        }
        let Some(removal) = read.removal(at) else { return };
        let asked = Confirmation::new(removal.question, removal.says, ["Keep", "Remove"]);
        self.confirm(Removal::Project(at, removal.named), asked, cx);
    }

    /// By the words typed in it where it is put aside, as the terminal's list asks: the page's own it asks of by none.
    fn ask_discard(&mut self, read: &Listed, id: DraftId, cx: &mut Context<Self>) {
        let asked = listing::DRAFT_DELETION;
        let parked = read.snapshot().new_thread().aside.get(id).map(|parked| one_line(&parked.input.text));
        let question = match parked.filter(|words| !words.is_empty()) {
            Some(words) => Question::naming(asked.before, words, asked.after),
            None => asked.unnamed.into(),
        };
        self.confirm(Removal::Draft(id), Confirmation::new(question, asked.says, asked.choices), cx);
    }

    /// As escape on the new thread's page asks, on the page's own draft's row, giving the page the keys back once it
    /// is answered, as the terminal's list marks that row and asks.
    pub(super) fn ask_discard_current(&mut self, cx: &mut Context<Self>) {
        let read = Listed::of(cx);
        let current = current_draft(&read);
        self.asking = None;
        self.cursor = Some(Spot::Draft(current));
        self.remember(&read, self.order(&read, cx));
        self.follow_cursor();
        self.acting = true;
        self.ask_discard(&read, current, cx);
    }

    /// The shell asks it over everything, with the keys, and gives them back once it is answered, when the list keeps
    /// the row it asked of, as the terminal's list keeps its row through its own question.
    fn confirm(&mut self, removal: Removal, asked: Confirmation, cx: &mut Context<Self>) {
        self.confirming = Some(removal);
        self.questioned = true;
        cx.emit(Ask::Confirm(asked));
    }

    /// The user went on with the deletion or removal asked, by its choice at `choice`: of a thread's, the third
    /// removes its worktree too.
    pub(super) fn confirmed(&mut self, choice: usize, cx: &mut Context<Self>) {
        let Some(removal) = self.confirming.take() else { return };
        let Some(client) = Daemons::global(cx).client() else {
            let not = if matches!(removal, Removal::Project(..)) { "Not removed" } else { "Not deleted" };
            return self.say(format!("{not}, as the daemon could not be reached."), true);
        };
        match removal {
            Removal::Thread { asked: false, .. } => {}
            Removal::Thread { at, named, asked: true } => {
                let remove_worktree = choice == 2;
                self.deleting.insert(at);
                let ticket = client.delete_thread(at, remove_worktree);
                self.awaiting.insert(ticket, Awaiting::Delete(at, named, remove_worktree));
            }
            Removal::Project(at, named) => {
                self.awaiting.insert(client.remove_project(at), Awaiting::Remove(named));
            }
            // As the terminal's: where escape asked it, the page goes back to where it was before the new thread.
            Removal::Draft(id) if id == current_draft(&Listed::of(cx)) => {
                cx.emit(Ask::DiscardDraft);
                if std::mem::take(&mut self.acting) {
                    self.questioned = false;
                    cx.emit(Ask::Run(Command::Back));
                    cx.emit(Ask::Close);
                }
            }
            Removal::Draft(id) => client.discard_parked(id),
        }
    }

    /// What came of something the list asked. Says whether it had asked it.
    pub(super) fn answered(
        &mut self,
        ticket: Ticket,
        outcome: &Outcome,
        last: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.awaiting.contains_key(&ticket) {
            return false;
        }
        if matches!(outcome, Outcome::Taken | Outcome::Sent(_)) && !last {
            return false;
        }
        let Some(awaited) = self.awaiting.remove(&ticket) else { return false };
        let refused = |outcome: &Outcome| match outcome {
            Outcome::Response(Response::Refused(reason)) => Some(reason.clone()),
            Outcome::Dropped => Some(DROPPED.to_owned()),
            Outcome::NotSent(_) => Some(UNREACHED.to_owned()),
            _ => None,
        };
        match (awaited, outcome) {
            (Awaiting::Browse(machine), Outcome::Response(Response::Project(ProjectResponse::Browsed(listed)))) => {
                self.browsed(machine, ticket, listed.clone());
            }
            (Awaiting::Browse(_), _) => {}
            (
                Awaiting::Organize { thread, change, leaving },
                Outcome::Response(Response::Thread(ThreadResponse::Organized)),
            ) => {
                self.organized(thread, &change, None, cx);
                if let Some(then) = leaving {
                    let to = listing::first_open(Listed::of(cx).list(), &then);
                    cx.emit(Ask::Leave { thread, to });
                }
            }
            (Awaiting::Organize { thread, change, .. }, outcome) => {
                if let Some(reason) = refused(outcome) {
                    self.organized(thread, &change, Some(&reason), cx);
                }
            }
            (Awaiting::TurnIntoProject(title), Outcome::Response(Response::Project(ProjectResponse::Changed))) => {
                self.say(format!("Project created: {}", one_line(&title)), false);
            }
            (Awaiting::TurnIntoProject(_), outcome) => {
                if let Some(reason) = refused(outcome) {
                    self.say(format!("Could not turn thread into a project: {reason}"), true);
                }
            }
            (Awaiting::NoProject(machine), Outcome::Response(Response::Project(ProjectResponse::Made(project)))) => {
                let at = ProjectAt::new(machine, *project);
                let read = Listed::of(cx);
                let Some(folder) = read.list().projects.get(&at).map(|project| project.folder.clone()) else {
                    return true;
                };
                if !read.snapshot().new_thread().starting {
                    self.cursor = read.snapshot().group_of(at).map(Spot::Project);
                }
                cx.emit(Ask::New { machine, folder, text: None });
            }
            (Awaiting::NoProject(_), outcome) => {
                if let Some(reason) = refused(outcome) {
                    self.say(format!("Could not start without a project: {reason}"), true);
                }
            }
            (Awaiting::Retitle, Outcome::Response(Response::Thread(ThreadResponse::Retitled(retitled)))) => {
                match retitled {
                    RetitleOutcome::Renamed => {}
                    RetitleOutcome::Kept => {
                        self.say("Title kept: the current title already fits this thread.".to_owned(), false);
                    }
                    RetitleOutcome::Failed { reason } => {
                        self.say(format!("Failed to regenerate the thread's title: {reason}"), true);
                    }
                }
            }
            (Awaiting::Retitle, outcome) => {
                if refused(outcome).is_some() {
                    self.say("Not regenerated, as the daemon could not be reached.".to_owned(), true);
                }
            }
            (Awaiting::Unread, outcome) => {
                if refused(outcome).is_some() {
                    self.say("Not marked unread, as the daemon could not be reached.".to_owned(), true);
                }
            }
            (Awaiting::Remove(named), Outcome::Response(Response::Project(ProjectResponse::Removed))) => {
                self.say(format!("Removed {named}."), false);
            }
            (Awaiting::Remove(_), Outcome::Dropped) => self.say(listing::REMOVE_DROPPED.to_owned(), true),
            (Awaiting::Remove(_), outcome) => {
                if let Some(reason) = refused(outcome) {
                    self.say(format!("Cannot remove it: {reason}"), true);
                }
            }
            (Awaiting::RenameProject, outcome) => {
                if let Some(reason) = refused(outcome) {
                    self.say(format!("Cannot rename it: {reason}"), true);
                }
            }
            (
                Awaiting::AddProject(machine, _, first),
                Outcome::Response(Response::Project(ProjectResponse::Made(id))),
            ) => {
                let project = ProjectAt::new(machine, *id);
                let read = Listed::of(cx);
                let roster = read.snapshot().roster();
                if !roster.hosts_projects(machine) {
                    self.cursor = read.snapshot().group_of(project).map(Spot::Project);
                    self.say(
                        format!("Added a checkout on {} for delegated work.", one_line(&roster.name(machine))),
                        false,
                    );
                } else if self.keyed {
                    if first && let Some(added) = read.list().projects.get(&project) {
                        cx.emit(Ask::MoveNew { machine, folder: added.folder.clone() });
                        cx.emit(Ask::Close);
                        cx.emit(Ask::Run(Command::Mode));
                    } else {
                        cx.emit(Ask::Enter(project));
                    }
                }
            }
            (Awaiting::AddProject(machine, folder, first), outcome) => {
                if let Some(reason) = refused(outcome) {
                    self.not_added(machine, &folder, first, &reason, window, cx);
                }
            }
            (Awaiting::Worktree(at), outcome) => {
                if !matches!(self.confirming, Some(Removal::Thread { at: asking, asked: false, .. }) if asking == at) {
                    return true;
                }
                match outcome {
                    Outcome::Response(Response::Thread(ThreadResponse::Worktree(removable))) => {
                        self.ask_deletion(&Listed::of(cx), at, removable.as_ref(), cx);
                    }
                    outcome => {
                        self.confirming = None;
                        if let Some(reason) = refused(outcome) {
                            self.say(format!("Cannot delete it: {}", one_line(&reason)), true);
                        }
                    }
                }
            }
            (Awaiting::Delete(at, named, remove_worktree), outcome) => {
                self.deleting.remove(&at);
                match (outcome, refused(outcome)) {
                    (Outcome::Response(Response::Thread(ThreadResponse::Deleted(not_removed))), _) => {
                        let not_removed = not_removed.as_deref().map(one_line);
                        let said = listing::deleted_said(&named, remove_worktree, not_removed.as_deref());
                        self.say(said, not_removed.is_some());
                    }
                    (_, Some(reason)) => self.say(format!("Cannot delete it: {reason}"), true),
                    _ => {}
                }
            }
        }
        true
    }

    /// Says what came of a change asked of a thread: of one archived with the shelf, with the rest of the shelf.
    fn organized(&mut self, thread: ThreadAt, change: &OrganizeAction, refused: Option<&str>, cx: &mut Context<Self>) {
        let read = Listed::of(cx);
        if *change == OrganizeAction::Archive
            && let Some(shelving) = self.shelving.as_mut()
            && shelving.answered(thread, refused)
        {
            if let Some((said, refusing)) = shelving.said() {
                self.shelving = None;
                self.say(said, refusing);
            }
            return;
        }
        let (verb, _) = listing::organized_words(change);
        match refused {
            Some(reason) => self.say(format!("Cannot {verb} it: {reason}"), true),
            None => {
                let title = read.list().threads.get(&thread).map(|thread| one_line(&thread.title)).unwrap_or_default();
                if let Some(said) = listing::organized_said(change, &title) {
                    self.say(said, false);
                }
            }
        }
    }
}
