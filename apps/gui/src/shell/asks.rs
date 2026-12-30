//! What the shell does for each [`Ask`], and how what the page shows follows the library: a thread opened shows once
//! the library holds it, a side chat opened shows beside its thread, and a new thread started shows once made. These
//! are the plain forms of the terminal interface's own: the rules its screen adds are to move into the client library
//! and come here from there, as a project resuming its last thread has, in [`super::navigation`], and which thread a
//! side chat lives in has, in [`kept::side_chat_parent`].

use super::Shell;
use crate::daemons::Daemons;
use crate::feature::{Ask, Asked, Heard, Opening, Place, SaidIn, Word};
use crate::features::chooser_page;
use crate::keys::{Column, DialogKind, Owner};
use crate::look;
use crate::shown::{PaneOf, Showing};
use gpui::{App, Context, EntityId, Window};
use lithium_client::beside::UNREACHED;
use lithium_client::client::{Notice, Outcome, Ticket};
use lithium_client::daemons::{NotSent, Page};
use lithium_client::data::ItemId;
use lithium_client::launch::Request;
use lithium_client::link::DROPPED;
use lithium_client::listing::DraftId;
use lithium_client::machine::{Machine, ProjectAt, ThreadAt};
use lithium_client::new_thread::NewThread;
use lithium_client::panes::kept;
use lithium_client::response::Response;
use lithium_client::unsent::{DraftOf, EDIT_IN_BOX, EditTakenUp, Opens, has_draft};
use lithium_client::welcome::Next;

/// A thread the page is to show once the library holds it, as it opens it.
pub(super) struct Wanted {
    at: ThreadAt,
    ticket: Ticket,
    find: Option<(String, ItemId)>,
    /// What the app an update replaced left to say, which the page says once it shows the thread, or else on a new
    /// thread with why it did not open.
    said: Vec<String>,
}

impl Asked for Shell {
    fn asked(&mut self, by: EntityId, ask: Ask, window: &mut Window, cx: &mut Context<Self>) {
        match ask {
            Ask::Close => self.close(by, window, cx),
            Ask::LeaveSearch => {
                self.dismiss_dialogs(window, cx);
                self.give_keys(window, cx);
            }
            Ask::PutUp(opening) => self.put_up(opening, window, cx),
            Ask::Confirm(confirmation) => self.confirm(super::confirming::Asker::View(by), confirmation, window, cx),
            Ask::Run(command) => {
                if self.shows_dialog(by) {
                    self.put_away_dialog(window, cx);
                    self.give_keys(window, cx);
                }
                if self.works_asked(command, window, cx) {
                    self.run(command, window, cx);
                }
            }
            Ask::Open(at) => self.open(at, None, window, cx),
            Ask::Found { thread, find } => self.open(thread, find, window, cx),
            Ask::Leave { thread, to } if Showing::global(cx).page() == Page::Thread(thread) => match to {
                Some(to) => self.open(to, None, window, cx),
                None => self.new_here(window, cx),
            },
            Ask::Leave { .. } => {}
            Ask::NewHere => self.new_here(window, cx),
            Ask::New { machine, folder, text } => self.new_in(machine, folder, text, window, cx),
            Ask::OpenDraft(id) => self.open_draft(id, window, cx),
            Ask::ConfirmDiscardDraft => self.confirm_discard_draft(window, cx),
            Ask::DiscardDraft => self.discard_draft(window, cx),
            Ask::ShowNew { machine, said } => {
                self.turn_to(Page::New(machine), None, true, window, cx);
                self.showing(|showing| showing.note(said), window, cx);
            }
            Ask::Enter(project) => self.enter(project, window, cx),
            Ask::GroupProjects => {
                if self.shows_dialog(by) {
                    self.close(by, window, cx);
                    if self.column != Some(Column::Threads) {
                        self.show_threads(window, cx);
                    }
                }
            }
            Ask::FirstWorkspace(on, next) => self.first_workspace(on, next, window, cx),
            Ask::MoveNew { machine, folder } => self.move_new(machine, folder, window, cx),
            Ask::Start { alone, then_new, text } => self.start(alone, then_new, text, window, cx),
            Ask::Note(note) => self.showing(|showing| showing.note(note), window, cx),
            Ask::Remark(remark) => self.remark(remark, window, cx),
            Ask::ClearNotes(of) => self.showing(|showing| showing.clear_notes(of), window, cx),
            Ask::Tell(at, said) => self.showing(|showing| showing.tell(at, said), window, cx),
            Ask::OpenPane(pane) => {
                if Showing::global(cx).page().thread().is_some() {
                    self.open_pane(pane, window, cx);
                }
            }
            Ask::Say(Word::Say(SaidIn::Settings, said)) if self.dialog != Some(DialogKind::Settings) => {
                self.showing(|showing| showing.note(said), window, cx);
            }
            Ask::Say(word) => self.tell_all(Heard::Word(&word), window, cx),
            Ask::Reopen => self.reopen(window, cx),
        }
    }
}

impl Shell {
    fn move_new(&mut self, machine: Machine, folder: String, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(Showing::global(cx).page(), Page::New(_)) {
            if let Some(client) = Daemons::global(cx).client() {
                client.move_new(machine, folder);
            }
            self.turn_to(Page::New(machine), None, false, window, cx);
        }
    }

    /// Start on the machine chosen in setup even if home would normally choose another one.
    fn first_workspace(&mut self, on: Machine, next: Next, window: &mut Window, cx: &mut Context<Self>) {
        if Showing::global(cx).page().thread().is_some() {
            return;
        }
        let snapshot = Daemons::global(cx).snapshot();
        let folder = match next {
            Next::Unavailable => return,
            Next::Projects(Some(at)) => project_folder(at, cx),
            _ => snapshot.offer(on).and_then(|offer| offer.scratch),
        };
        self.put_away_dialog(window, cx);
        self.move_new(on, folder.unwrap_or_default(), window, cx);
        let word = match next {
            Next::Agent => return self.put_up(Opening::Welcome { on, first: false }, window, cx),
            Next::Folder => {
                if let Some(client) = Daemons::global(cx).client() {
                    client.choose_new_mode(lithium_client::data::RuntimeMode::ApprovalRequired);
                }
                return self.put_up(Opening::ProjectFolder { on, first: true }, window, cx);
            }
            Next::Projects(project) => Word::SelectProject(project),
            Next::Unavailable => return,
        };
        if self.column != Some(Column::Threads) {
            self.show_threads(window, cx);
        }
        self.tell_all(Heard::Word(&word), window, cx);
    }

    /// Whether the view is the dialog shown.
    fn shows_dialog(&self, view: EntityId) -> bool {
        let shown = self.dialog.and_then(|kind| self.features.owning(Owner::Dialog(kind)));
        shown.is_some_and(|dialog| dialog.id == view)
    }

    fn close(&mut self, by: EntityId, window: &mut Window, cx: &mut Context<Self>) {
        let place = self.features.get(by).and_then(|feature| feature.place);
        if let Some(pane) = self.workspace.pane_of(by) {
            return self.close_pane(pane, window, cx);
        }
        if self.shows_dialog(by) {
            self.put_away_dialog(window, cx);
        } else if let Some(Place::Threads | Place::Details) = place {
            self.column = None;
        }
        self.give_keys(window, cx);
    }

    /// Changes what the window shows, and says so.
    pub(super) fn showing(&mut self, change: impl FnOnce(&mut Showing), window: &mut Window, cx: &mut Context<Self>) {
        change(cx.global_mut::<Showing>());
        self.shown_moved(window, cx);
    }

    /// The request view saves unfinished answers on `Shown`. Until then the library has no reason to keep
    /// following a subagent whose parent just left the page.
    pub(super) fn shown_moved(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.navigation.arrived(window, cx);
        self.tell_all(Heard::Shown, window, cx);
        self.follow(cx);
        cx.notify();
    }

    /// What the app was started to open, once the library has started: on the machine it started on, a new thread on
    /// the agent named, which home then places, or the thread asked for.
    pub(super) fn launched(&mut self, request: Request, window: &mut Window, cx: &mut Context<Self>) {
        let daemons = Daemons::global(cx);
        let machine = daemons.snapshot().new_thread().machine;
        match request {
            Request::Home { agent } => {
                if let (Some(agent), Some(client)) = (agent, daemons.client()) {
                    client.open_new_thread(NewThread::named(Some(agent), String::new()));
                }
                self.turn_to(Page::New(machine), None, false, window, cx);
            }
            Request::Open(thread) => self.open(ThreadAt::new(machine, thread), None, window, cx),
            Request::Resume(_) => self.resume(window, cx),
        }
    }

    /// The page shows the thread, or a new thread, `asked` for by the user, with the thread's panes as it last had them.
    pub(super) fn turn_to(
        &mut self,
        page: Page,
        find: Option<(String, ItemId)>,
        asked: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let turns = Showing::global(cx).page() != page;
        let panes = self.remembered(page, cx);
        cx.global_mut::<Showing>().turn_to(page, find, panes, asked);
        if turns {
            self.column = None;
            self.take_up_edit(page, cx);
        }
        self.arranged(window, cx);
        cx.global_mut::<Showing>().found();
        if let Some(chat) = self.side_chat_wanted.take()
            && side_chat_parent(chat, cx).map(Page::Thread) == Some(page)
        {
            self.open_pane(PaneOf::Child(chat), window, cx);
        }
    }

    /// The page shows the thread at once where the library holds it, and else once it does. A side chat lives inside
    /// its thread: its thread shows, with it beside.
    pub(super) fn open(
        &mut self,
        at: ThreadAt,
        find: Option<(String, ItemId)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_finding(at, find, Vec::new(), window, cx);
    }

    /// As [`Shell::open`], the page then saying `said`: what the app an update replaced left to say.
    pub(super) fn open_saying(&mut self, at: ThreadAt, said: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.open_finding(at, None, said, window, cx);
    }

    fn open_finding(
        &mut self,
        at: ThreadAt,
        find: Option<(String, ItemId)>,
        said: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(parent) = side_chat_parent(at, cx) {
            if Showing::global(cx).page() == Page::Thread(parent) {
                self.open_pane(PaneOf::Child(at), window, cx);
                return self.showing(|showing| said.into_iter().for_each(|said| showing.note(said)), window, cx);
            }
            self.side_chat_wanted = Some(at);
            return self.open_finding(parent, None, said, window, cx);
        }
        let daemons = Daemons::global(cx);
        if daemons.snapshot().thread(at).is_some() {
            self.let_wanted_go(cx);
            leave_new(cx);
            self.turn_to(Page::Thread(at), find, false, window, cx);
            return self.showing(|showing| said.into_iter().for_each(|said| showing.note(said)), window, cx);
        }
        let Some(client) = daemons.client() else {
            return self.showing(|showing| showing.note("The daemon is not linked yet".to_owned()), window, cx);
        };
        // Released before the open, which holds the thread anew: the thread wanted before may be this one.
        if let Some(wanted) = self.wanted.take() {
            client.release(wanted.at);
        }
        self.wanted = Some(Wanted { at, ticket: client.open(at), find, said });
    }

    /// As the page turns to a thread whose box held an edit of a waiting message: where the message no longer waits,
    /// the edit ends with its words in the box, which the page says, as the terminal interface's does.
    fn take_up_edit(&mut self, page: Page, cx: &mut Context<Self>) {
        let (Page::Thread(at), Some(client)) = (page, Daemons::global(cx).client()) else { return };
        if client.take_up_edit(at) == Some(EditTakenUp::InBox) {
            cx.global_mut::<Showing>().note(EDIT_IN_BOX.to_owned());
        }
    }

    /// A thread wanted before is no longer, so the library holds it no longer for the page.
    fn let_wanted_go(&mut self, cx: &App) {
        if let Some(wanted) = self.wanted.take()
            && let Some(client) = Daemons::global(cx).client()
        {
            client.release(wanted.at);
        }
    }

    /// A new thread's page in the project of the thread the page shows.
    fn new_here(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Page::Thread(at) = Showing::global(cx).page() else { return };
        let snapshot = Daemons::global(cx).snapshot();
        let thread = snapshot.thread(at).map(|of| of.thread());
        let project = thread.as_ref().and_then(|thread| project_folder(ProjectAt::new(at.machine, thread.project), cx));
        match project.or_else(|| thread.map(|thread| thread.folder.clone())) {
            Some(folder) => self.new_in(at.machine, folder, None, window, cx),
            None => self.turn_to(Page::New(at.machine), None, false, window, cx),
        }
    }

    pub(super) fn new_in(
        &mut self,
        machine: Machine,
        folder: String,
        text: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(client) = Daemons::global(cx).client() {
            let snapshot = Daemons::global(cx).snapshot();
            let (page, new, input) = (Showing::global(cx).page(), snapshot.new_thread(), snapshot.draft(DraftOf::New));
            let shown = matches!(page, Page::New(_)).then(|| (new.machine, &new.choices, &input));
            match new.aside.opens(shown, machine, &folder) {
                Opens::Shown => {}
                Opens::Parked(id) => {
                    leave_new(cx);
                    client.take_up_parked(id);
                }
                Opens::Fresh => {
                    let agent = match page {
                        Page::Thread(at) => snapshot.thread(at).and_then(|of| of.agent()),
                        Page::New(_) => new.choices.asked_agent(),
                    };
                    let listed = snapshot.list().listed.contains(&machine);
                    let fresh = NewThread::from_page(&chooser_page(None, cx), agent, machine, folder, listed);
                    leave_new(cx);
                    client.open_new_thread(fresh);
                }
            }
            if let Some(text) = text {
                client.type_into(DraftOf::New, text);
            }
        }
        self.turn_to(Page::New(machine), None, true, window, cx);
    }

    /// As the terminal's screen asks it: where the page's new thread is a draft, the projects list asks of it with
    /// the keys, showing its column where it is hidden.
    fn confirm_discard_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let showing = Showing::global(cx);
        let drafted = has_draft(showing.asked(), &Daemons::global(cx).snapshot().draft(DraftOf::New));
        if !matches!(showing.page(), Page::New(_)) || !drafted {
            return;
        }
        if self.column != Some(Column::Threads) {
            self.show_threads(window, cx);
        }
        self.tell_all(Heard::Word(&Word::DiscardDraft), window, cx);
    }

    /// What the page's new thread holds goes, and so does its row, as it is no longer one the user asked for; a
    /// handoff's becomes a plain new thread in its project, as the terminal discards one.
    fn discard_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(Showing::global(cx).page(), Page::New(_)) {
            return;
        }
        if let Some(client) = Daemons::global(cx).client() {
            client.clear_draft(DraftOf::New);
            let new = Daemons::global(cx).snapshot().new_thread().choices;
            if new.handoff.is_some() {
                client.open_new_thread(NewThread::named(None, new.folder));
            }
        }
        self.showing(
            |showing| {
                showing.unask();
                showing.clear_notes(showing.page());
            },
            window,
            cx,
        );
    }

    /// The page shows the new thread put aside, once it has put aside its own.
    fn open_draft(&mut self, id: DraftId, window: &mut Window, cx: &mut Context<Self>) {
        let daemons = Daemons::global(cx);
        let (Some(client), Some(parked)) = (daemons.client(), daemons.snapshot().new_thread().aside.get(id).cloned())
        else {
            return;
        };
        leave_new(cx);
        client.take_up_parked(id);
        self.turn_to(Page::New(parked.machine), None, true, window, cx);
    }

    fn start(
        &mut self,
        alone: bool,
        then_new: bool,
        text: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Page::New(machine) = Showing::global(cx).page() else { return };
        match Daemons::global(cx).client() {
            Some(client) => {
                match text {
                    Some(text) => client.start_command(machine, alone, text),
                    None => client.start_new(machine, alone),
                };
                crate::preferences::use_page_project(cx);
                self.then_new = Some(then_new);
            }
            None => self.showing(|showing| showing.note("The daemon is not linked yet".to_owned()), window, cx),
        }
    }

    /// What the page shows follows what the library says of what it opened and started.
    pub(super) fn page_hears(&mut self, notice: &Notice, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(wanted) = &self.wanted {
            if Daemons::global(cx).snapshot().thread(wanted.at).is_some() {
                let Wanted { at, find, said, .. } = self.wanted.take().expect("wanted, as read above");
                leave_new(cx);
                self.turn_to(Page::Thread(at), find, false, window, cx);
                self.showing(|showing| said.into_iter().for_each(|said| showing.note(said)), window, cx);
            } else if let Notice::Answered { ticket, outcome, last: true } = notice
                && *ticket == wanted.ticket
            {
                let (at, said) = (wanted.at, std::mem::take(&mut self.wanted.as_mut().expect("read above").said));
                self.let_wanted_go(cx);
                if said.is_empty() {
                    self.showing(|showing| showing.note("The thread could not be opened".to_owned()), window, cx);
                } else {
                    let why = not_opened_because(at, outcome, cx);
                    self.not_resumed(said, &why, window, cx);
                }
            }
        }
        match notice {
            Notice::Started(at) => {
                if self.then_new.take() == Some(false) {
                    self.turn_to(Page::Thread(*at), None, false, window, cx);
                }
            }
            Notice::NotStarted { .. } => self.then_new = None,
            _ => {}
        }
        self.not_taken(notice, window, cx);
    }
}

/// The thread `at` is a side chat beside, as its summary or its copy says.
fn side_chat_parent(at: ThreadAt, cx: &App) -> Option<ThreadAt> {
    let snapshot = Daemons::global(cx).snapshot();
    let held = snapshot.thread(at).map(|of| of.thread());
    kept::side_chat_parent(at, &snapshot.list(), held.as_deref())
}

/// The page's new thread, as the page leaves it, is put aside under its place where the library keeps it.
fn leave_new(cx: &App) {
    let showing = Showing::global(cx);
    if let (Page::New(machine), Some(client)) = (showing.page(), Daemons::global(cx).client()) {
        client.leave_new(machine, showing.asked());
    }
}

pub(super) fn project_folder(project: ProjectAt, cx: &App) -> Option<String> {
    Daemons::global(cx).snapshot().list().projects.get(&project).map(|project| project.folder.clone())
}

/// Why the daemon did not open the thread `at`: what it answered, or why its machine's link is down, which says more
/// than that the link took the answer with it.
fn not_opened_because(at: ThreadAt, outcome: &Outcome, cx: &App) -> String {
    match outcome {
        Outcome::Response(Response::Refused(reason)) => look::one_line(reason),
        Outcome::Dropped | Outcome::NotSent(NotSent::Down) => {
            Daemons::global(cx).down(at.machine).map_or(DROPPED.to_owned(), |down| down.reason)
        }
        Outcome::NotSent(not_sent) => not_sent.to_string(),
        _ => UNREACHED.to_owned(),
    }
}
