//! The list's commands, what they ask of the daemons, and what the list says of each answer, in the terminal's words.
//! Each acts on a row: the row chosen while the list has the keys, and else the page's own, so that the leader reaches
//! it from the page as from the list. Which command works on which row is the client library's
//! ([`lithium_client::listing::offers`]); so is the order the cycling keys and the numbers go by.

use super::super::projects;
use super::prompts::Asking;
use super::{Threads, current_draft};
use crate::daemons::Daemons;
use crate::feature::{Ask, Confirmation, Opening, Question, Remark, SaidIn, Word};
use crate::keys::Command;
use crate::listing::Listed;
use crate::look::one_line;
use crate::shown::Showing;
use gpui::{App, Context, Window};
use lithium_client::client::{Outcome, Ticket};
use lithium_client::daemons::Page;
use lithium_client::data::{ArchiveWorktree, OrganizeAction, RemovableWorktree};
use lithium_client::group::GroupKey;
use lithium_client::link::{DROPPED, UNREACHED};
use lithium_client::listing::{self, Chosen, DraftId, Shelving, Spot};
use lithium_client::machine::{Machine, ProjectAt, ThreadAt};
use lithium_client::response::Response;
use lithium_client::response::project::ProjectResponse;
use lithium_client::response::thread::{RetitleOutcome, ThreadResponse};
use lithium_client::settings::{self, adding};

/// What the list asked of a daemon, kept by the ticket its answer comes back under.
pub(super) enum Awaiting {
    Organize {
        thread: ThreadAt,
        change: OrganizeAction,
        /// The page leaves a thread settled or archived while it shows: for a thread settled, for the first open thread
        /// of those listed after it as they stood when it was asked, since it then leaves its row, and for a thread
        /// archived, for none.
        leaving: Option<Vec<ThreadAt>>,
    },
    /// With the thread's title, which the project takes.
    TurnIntoProject(String),
    NoProject(Machine),
    Retitle,
    Unread,
    /// The worktree deleting the thread could remove, which the deletion's question offers.
    Worktree(DeleteTarget),
    /// With the thread's name, which the list tells of once it is gone, and whether its worktree goes too.
    Delete(DeleteTarget, String, bool),
    /// With the project's name, as the list tells of it once it is gone.
    Remove(String),
    RenameProject,
}

/// A deletion from Settings stays there, and must not follow a thread out of the archive.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct DeleteTarget {
    at: ThreadAt,
    archived: bool,
}

/// What the list asked to confirm, with its name as the list tells of it once it is gone.
pub(super) enum Removal {
    Checking(DeleteTarget),
    Thread(DeleteTarget, String),
    Project(ProjectAt, String),
    Draft(DraftId),
}

impl Threads {
    /// The row, as the commands act on it.
    fn chosen<'a>(&self, spot: Option<Spot>, read: &'a Listed) -> Chosen<'a> {
        let thread = match spot {
            Some(Spot::Thread(at)) => read.list().threads.get(&at).map(|thread| (at, &**thread)),
            _ => None,
        };
        let alone = thread.is_some_and(|(at, thread)| {
            let project = ProjectAt::new(at.machine, thread.project);
            read.snapshot().group_of(project) == Some(GroupKey::NoProject)
        });
        let page_folder = !read.snapshot().new_thread().choices.folder.is_empty();
        let missing = match spot {
            Some(Spot::Project(key)) => read.group(key).is_some_and(|group| group.missing()),
            _ => false,
        };
        Chosen { spot, thread: thread.map(|(_, thread)| thread), alone, missing, page_folder, shelf: false }
    }

    /// The row the command acts on: the row chosen while the list has the keys, and else the page's own. A project's
    /// commands act on the project a thread's row is under, and renaming or deleting a thread leaves a project's row
    /// to them, as the terminal's list has it.
    fn acted_on(&self, command: Command, read: &Listed, cx: &App) -> Option<Spot> {
        let of_project = matches!(
            command,
            Command::RenameProject
                | Command::RemoveProject
                | Command::LocateProject
                | Command::ProjectSettings
                | Command::AddToMachine
        );
        match self.keyed {
            true if of_project => self.project_row(self.cursor?, read).map(Spot::Project),
            true if matches!(command, Command::Rename | Command::Delete) => {
                self.cursor.filter(|spot| !matches!(spot, Spot::Project(_)))
            }
            true => self.cursor,
            false if of_project => read.current_group(cx).filter(|key| *key != GroupKey::NoProject).map(Spot::Project),
            false => self.page_row(command, read, cx),
        }
    }

    /// The project's row that the row is, or is under: none for a thread without a project, a new thread or the
    /// shelf.
    fn project_row(&self, spot: Spot, read: &Listed) -> Option<GroupKey> {
        match spot {
            Spot::Project(key) => Some(key),
            Spot::Thread(at) => {
                let thread = read.list().threads.get(&at)?;
                Some(read.group_of(ProjectAt::new(at.machine, thread.project)))
                    .filter(|key| *key != GroupKey::NoProject)
            }
            Spot::Draft(_) | Spot::Settled => None,
        }
    }

    /// The page's own row: its thread's, where the list gives it one, and of a new thread's page, to delete what was
    /// begun there, that new thread's.
    fn page_row(&self, command: Command, read: &Listed, cx: &App) -> Option<Spot> {
        match Showing::global(cx).page() {
            Page::Thread(at) => {
                let thread = read.list().threads.get(&at)?;
                let listed = read.list().projects.contains_key(&ProjectAt::new(at.machine, thread.project))
                    && read.family().lists(at, thread);
                listed.then_some(Spot::Thread(at))
            }
            Page::New(_) => (command == Command::Delete && self.drafted(read, cx).is_some())
                .then(|| Spot::Draft(current_draft(read))),
        }
    }

    /// The project the command acts on, on the page's machine where it has a checkout there.
    fn project_acted_on(&self, command: Command, read: &Listed, cx: &App) -> Option<ProjectAt> {
        let Spot::Project(key) = self.acted_on(command, read, cx)? else { return None };
        Some(read.group(key)?.acts_on(Showing::global(cx).machine()).0)
    }

    /// The project acted on, where another machine could be given it.
    fn addable(&self, read: &Listed, cx: &App) -> Option<ProjectAt> {
        let at = self.project_acted_on(Command::AddToMachine, read, cx)?;
        let group = read.group(read.group_of(at))?;
        let snapshot = read.snapshot();
        adding::targets(&group, &snapshot.roster(), &|machine| snapshot.up(machine)).map(|_| at)
    }

    /// What the row the command acts on is called, which the leader's list names over its actions.
    pub(super) fn named(&self, command: Command, cx: &App) -> Option<String> {
        let read = Listed::of(cx);
        Some(match self.acted_on(command, &read, cx)? {
            Spot::Project(key) => read.group(key)?.title().to_owned(),
            Spot::Thread(at) => read.list().threads.get(&at)?.title.clone(),
            Spot::Draft(_) => "New thread".to_owned(),
            Spot::Settled => "Settled".to_owned(),
        })
    }

    /// Of the list's commands, and of the shell's that step among its rows, whether one runs now. From the page none
    /// of its own runs while the page's new thread starts, as none does in the terminal.
    pub(super) fn works(&self, command: Command, cx: &App) -> bool {
        let read = Listed::of(cx);
        let held = !self.keyed && read.snapshot().new_thread().starting;
        match command {
            Command::NewWithoutProject => self.starts_alone(&read).is_some(),
            Command::Jump(row) => Spot::jump(&self.jump_rows(&read, cx), row).is_some(),
            command if command.cycles() => self.destination(&read, command, cx).is_some(),
            _ if held => false,
            Command::AddToMachine => self.addable(&read, cx).is_some(),
            Command::ArchiveSettled => {
                let rows = self.every_row(&read, cx);
                let chosen = Chosen { shelf: !listing::on_shelf(&rows).is_empty(), ..self.chosen(None, &read) };
                listing::offers(command, &chosen)
            }
            command => listing::offers(command, &self.chosen(self.acted_on(command, &read, cx), &read)),
        }
    }

    /// Why the command does not act on the row, where the row's thread is what stands in its way.
    pub(super) fn refuses(&self, command: Command, cx: &App) -> Option<&'static str> {
        let read = Listed::of(cx);
        listing::why_not(command, &self.chosen(self.acted_on(command, &read, cx), &read))
    }

    pub(super) fn titled(&self, command: Command, cx: &App) -> &'static str {
        let read = Listed::of(cx);
        listing::title(command, &self.chosen(self.acted_on(command, &read, cx), &read))
    }

    /// The machine a thread without a project starts on: the page's, unless the page's new thread is starting.
    fn starts_alone(&self, read: &Listed) -> Option<Machine> {
        let new = read.snapshot().new_thread();
        (!new.starting).then_some(new.starts_alone).flatten()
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
                let current = read.current_group(cx);
                // The projects that have a row where the list is by project, in its order, whatever it shows.
                let projects: Vec<GroupKey> = self
                    .every_row(read, cx)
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
            command => self.act_on(command, self.acted_on(command, &read, cx), &read, window, cx),
        }
    }

    /// One of the list's own, on the row it acts on. One that asks for a name in place does so with the keys, which
    /// the shell gives the list first, and gives them back to the page it was run from once that is answered.
    fn act_on(
        &mut self,
        command: Command,
        row: Option<Spot>,
        read: &Listed,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(client) = Daemons::global(cx).client() else { return };
        let on = Showing::global(cx).machine();
        let from_page = !self.keyed;
        match (command, row) {
            (Command::NewThread, row) => self.new_thread(row, read, cx),
            (Command::ArchiveSettled, _) => self.archive_settled(read, cx),
            (Command::AddProject, _) => cx.emit(projects::add_project(read.snapshot())),
            (Command::Delete, Some(Spot::Thread(at))) => self.ask_delete(read, at, cx),
            (Command::Delete, Some(Spot::Draft(id))) => self.ask_discard(read, id, cx),
            (Command::RemoveProject, Some(Spot::Project(key))) => self.ask_removal(read, key, cx),
            (Command::LocateProject, Some(Spot::Project(key))) => {
                let Some((project, _)) = read.group(key).and_then(|group| group.lost(on)) else { return };
                cx.emit(Ask::PutUp(Opening::LocateFolder(project)));
            }
            (Command::Rename, Some(Spot::Thread(at))) => {
                let Some(thread) = read.list().threads.get(&at) else { return };
                self.ask(Asking::Thread(at), &thread.title.clone(), window, cx);
            }
            (Command::RenameProject, Some(Spot::Project(key))) => {
                let Some(group) = read.group(key) else { return };
                let (at, project) = group.acts_on(on);
                // The keys go to the project's own row where the list has one, which by status it does not.
                if self.order(read, cx).contains(&Spot::Project(key)) {
                    self.cursor = row;
                }
                self.ask(Asking::Project(at), &project.title.clone(), window, cx);
                self.acting = from_page;
            }
            (Command::ProjectSettings, Some(Spot::Project(key))) => {
                let Some(group) = read.group(key) else { return };
                cx.emit(Ask::PutUp(Opening::Project(group.acts_on(on).0)));
            }
            (Command::AddToMachine, _) => {
                if let Some(project) = self.addable(read, cx) {
                    cx.emit(Ask::PutUp(Opening::AddProject(project)));
                }
            }
            (command, Some(Spot::Thread(at))) => {
                let Some(thread) = read.list().threads.get(&at) else { return };
                if let Some(change) = listing::organizing(command, &thread.place) {
                    return self.organize_one(at, change, cx);
                }
                let (ticket, awaiting) = match command {
                    Command::Retitle => (client.regenerate_title(at), Awaiting::Retitle),
                    Command::ToggleRead => (client.mark_unread(at), Awaiting::Unread),
                    Command::TurnIntoProject => {
                        (client.make_project_from(at), Awaiting::TurnIntoProject(thread.title.clone()))
                    }
                    _ => return,
                };
                self.awaiting.insert(ticket, awaiting);
            }
            _ => {}
        }
    }

    pub(super) fn archived(&mut self, at: ThreadAt, command: Command, cx: &mut Context<Self>) {
        let read = Listed::of(cx);
        if !settings::archive_allows(read.list(), at, command) {
            return;
        }
        match command {
            Command::Archive => self.organize_one(at, OrganizeAction::Unarchive, cx),
            Command::Delete => self.ask_delete(&read, at, cx),
            _ => {}
        }
    }

    /// A successful action removes its row from Settings. Only errors need a message there.
    fn report(&mut self, archived: bool, said: String, refusing: bool, cx: &mut Context<Self>) {
        if !archived {
            self.say(said, refusing);
        } else if refusing {
            cx.emit(Ask::Say(Word::Say(SaidIn::Settings, said)));
        }
    }

    /// A new thread in the project of the row, or the page's folder with none.
    fn new_thread(&mut self, row: Option<Spot>, read: &Listed, cx: &mut Context<Self>) {
        let (machine, folder) = match row {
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
            let said = format!("Not {done}, as the daemon could not be reached.");
            return self.report(change == OrganizeAction::Unarchive, said, true, cx);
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
        let threads = listing::on_shelf(&self.every_row(read, cx));
        let named = threads.iter().filter_map(|at| Some((*at, one_line(&read.list().threads.get(at)?.title))));
        self.shelving = Some(Shelving::of(named.collect()));
        let Some(client) = Daemons::global(cx).client() else { return };
        for thread in threads {
            let ticket = client.organize_thread(thread, OrganizeAction::Archive);
            let change = OrganizeAction::Archive;
            self.awaiting.insert(ticket, Awaiting::Organize { thread, change, leaving: None });
        }
    }

    /// Deleting a thread asks first, in the terminal's words.
    fn ask_delete(&mut self, read: &Listed, at: ThreadAt, cx: &mut Context<Self>) {
        let Some(thread) = read.list().threads.get(&at) else { return };
        let target = DeleteTarget { at, archived: thread.place.archived.is_some() };
        if self.deleting.contains(&at) {
            let said = "It is being deleted already: the daemon has yet to answer.".to_owned();
            return self.report(target.archived, said, true, cx);
        }
        if matches!(self.confirming, Some(Removal::Checking(asking)) if asking == target) {
            return;
        }
        if !thread.worktree {
            return self.ask_deletion(read, target, None, cx);
        }
        // As the terminal's list does, the question waits for the thread's machine to say what deleting it would
        // remove of its worktree, since the list can be behind it.
        let Some(client) = Daemons::global(cx).client() else {
            return self.report(
                target.archived,
                "Not deleted, as the daemon could not be reached.".to_owned(),
                true,
                cx,
            );
        };
        self.confirming = Some(Removal::Checking(target));
        self.awaiting.insert(client.find_removable_worktree(at), Awaiting::Worktree(target));
    }

    /// The deletion's question, with the worktree its machine said it could remove, if any.
    fn ask_deletion(
        &mut self,
        read: &Listed,
        target: DeleteTarget,
        removable: Option<&RemovableWorktree>,
        cx: &mut Context<Self>,
    ) {
        let at = target.at;
        let Some(thread) = read.list().threads.get(&at) else {
            self.confirming = None;
            return self.report(target.archived, "That thread has been deleted.".to_owned(), true, cx);
        };
        if target.archived && thread.place.archived.is_none() {
            self.confirming = None;
            return;
        }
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
        self.confirm(Removal::Thread(target, listing::named(&title)), asked, cx);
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
        // Asked from the page, the keys never were the list's to take back.
        self.questioned = self.keyed || self.acting;
        cx.emit(Ask::Confirm(asked));
    }

    /// The user went on with the deletion or removal asked, by its choice at `choice`: of a thread's, the third
    /// removes its worktree too.
    pub(super) fn confirmed(&mut self, choice: usize, cx: &mut Context<Self>) {
        let Some(removal) = self.confirming.take() else { return };
        let Some(client) = Daemons::global(cx).client() else {
            let not = if matches!(removal, Removal::Project(..)) { "Not removed" } else { "Not deleted" };
            let archived = matches!(removal, Removal::Thread(target, _) if target.archived);
            return self.report(archived, format!("{not}, as the daemon could not be reached."), true, cx);
        };
        match removal {
            Removal::Checking(_) => {}
            Removal::Thread(target, named) => {
                if target.archived && !settings::archive_allows(Listed::of(cx).list(), target.at, Command::Delete) {
                    return self.report(true, "That thread is no longer archived.".to_owned(), true, cx);
                }
                let remove_worktree = choice == 2;
                self.deleting.insert(target.at);
                let ticket = client.delete_thread(target.at, remove_worktree);
                self.awaiting.insert(ticket, Awaiting::Delete(target, named, remove_worktree));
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
    pub(super) fn answered(&mut self, ticket: Ticket, outcome: &Outcome, last: bool, cx: &mut Context<Self>) -> bool {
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
            (
                Awaiting::Organize { thread, change, leaving },
                Outcome::Response(Response::Thread(ThreadResponse::Organized(worktree))),
            ) => {
                if let Some(then) = leaving {
                    let to = listing::first_open(Listed::of(cx).list(), &then);
                    cx.emit(Ask::Leave { thread, to });
                }
                self.organized(thread, &change, Ok(*worktree), cx);
            }
            (Awaiting::Organize { thread, change, .. }, outcome) => {
                if let Some(reason) = refused(outcome) {
                    self.organized(thread, &change, Err(&reason), cx);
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
            (Awaiting::Worktree(target), outcome) => {
                if !matches!(self.confirming, Some(Removal::Checking(asking)) if asking == target) {
                    return true;
                }
                match outcome {
                    Outcome::Response(Response::Thread(ThreadResponse::Worktree(removable))) => {
                        self.ask_deletion(&Listed::of(cx), target, removable.as_ref(), cx);
                    }
                    outcome => {
                        self.confirming = None;
                        if let Some(reason) = refused(outcome) {
                            self.report(target.archived, format!("Cannot delete it: {}", one_line(&reason)), true, cx);
                        }
                    }
                }
            }
            (Awaiting::Delete(target, named, remove_worktree), outcome) => {
                self.deleting.remove(&target.at);
                match (outcome, refused(outcome)) {
                    (Outcome::Response(Response::Thread(ThreadResponse::Deleted(not_removed))), _) => {
                        let not_removed = not_removed.as_deref().map(one_line);
                        let said = listing::deleted_said(&named, remove_worktree, not_removed.as_deref());
                        self.report(target.archived, said, not_removed.is_some(), cx);
                    }
                    (_, Some(reason)) => self.report(target.archived, format!("Cannot delete it: {reason}"), true, cx),
                    _ => {}
                }
            }
        }
        true
    }

    /// Says what came of a change asked of a thread: of one archived with the shelf, with the rest of the shelf.
    fn organized(
        &mut self,
        thread: ThreadAt,
        change: &OrganizeAction,
        result: Result<Option<ArchiveWorktree>, &str>,
        cx: &mut Context<Self>,
    ) {
        let read = Listed::of(cx);
        if *change == OrganizeAction::Archive
            && let Some(shelving) = self.shelving.as_mut()
            && shelving.answered(thread, result)
        {
            if let Some((said, refusing)) = shelving.said() {
                self.shelving = None;
                cx.emit(Ask::Remark(if refusing { said.into() } else { Remark::done(said) }));
            }
            return;
        }
        let (verb, _) = listing::organized_words(change);
        let archived = *change == OrganizeAction::Unarchive;
        match result {
            Err(reason) => self.report(archived, format!("Cannot {verb} it: {reason}"), true, cx),
            Ok(worktree) => {
                let title = read.list().threads.get(&thread).map(|thread| one_line(&thread.title)).unwrap_or_default();
                if !archived && let Some(said) = listing::organized_said(change, &title, worktree) {
                    cx.emit(Ask::Remark(Remark::done(said)));
                }
            }
        }
    }
}
