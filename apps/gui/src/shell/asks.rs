//! What the shell does for each [`Ask`], and how what the page shows follows the library: a thread opened shows once
//! the library holds it, and a new thread started shows once made. These are the plain forms of the terminal
//! interface's own: the rules its screen adds, such as a side chat opening beside its parent, are to move into the
//! client library and come here from there, as a project resuming its last thread has, in [`super::navigation`].

use super::Shell;
use crate::daemons::Daemons;
use crate::feature::{Ask, Asked, Heard, Place};
use crate::keys::Owner;
use crate::shown::Showing;
use gpui::{App, Context, EntityId, Window};
use lithium_client::client::{Notice, Ticket};
use lithium_client::daemons::Page;
use lithium_client::data::ItemId;
use lithium_client::launch::Request;
use lithium_client::machine::{Machine, ProjectAt, ThreadAt};
use lithium_client::new_thread::NewThread;
use lithium_client::unsent::DraftOf;

/// A thread the page is to show once the library holds it, as it opens it.
pub(super) struct Wanted {
    at: ThreadAt,
    ticket: Ticket,
    find: Option<(String, ItemId)>,
}

impl Asked for Shell {
    fn asked(&mut self, by: EntityId, ask: Ask, window: &mut Window, cx: &mut Context<Self>) {
        match ask {
            Ask::Close => self.close(by, window, cx),
            Ask::PutUp(opening) => self.put_up(opening, window, cx),
            Ask::Confirm(confirmation) => {
                self.confirming = Some(super::Confirming::new(super::confirming::Asker::View(by), confirmation));
                cx.notify();
            }
            Ask::Run(command) => {
                if self.shows_dialog(by) {
                    self.dialog = None;
                    self.give_keys(window, cx);
                }
                if self.works(command, window, cx) {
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
            Ask::Enter(project) => self.enter(project, window, cx),
            Ask::MoveNew { machine, folder } => {
                if matches!(Showing::global(cx).page(), Page::New(_)) {
                    self.new_in(machine, folder, None, window, cx);
                }
            }
            Ask::Start { alone, then_new } => self.start(alone, then_new, window, cx),
            Ask::Note(note) => self.showing(|showing| showing.note(note), window, cx),
            Ask::ClearNotes => self.showing(|showing| showing.clear_notes(), window, cx),
            Ask::Tell(at, said) => self.showing(|showing| showing.tell(at, said), window, cx),
            Ask::OpenPane(pane) => {
                if Showing::global(cx).page().thread().is_some() {
                    self.open_pane(pane, window, cx);
                }
            }
            Ask::Say(word) => self.tell_all(Heard::Word(&word), window, cx),
        }
    }
}

impl Shell {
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
            self.dialog = None;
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

    /// The library follows what the window shows, and every view hears that it moved.
    pub(super) fn shown_moved(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.follow(cx);
        self.navigation.arrived(window, cx);
        self.tell_all(Heard::Shown, window, cx);
        cx.notify();
    }

    /// What the app was started to open, once the library has started: on the machine it started on, a new thread on
    /// the agent named, which home then places, or the thread asked for.
    pub(super) fn launched(&mut self, request: Request, window: &mut Window, cx: &mut Context<Self>) {
        let daemons = Daemons::global(cx);
        let machine = daemons.snapshot().new_thread().machine;
        match request {
            Request::Home { agent } => {
                if let (Some(agent), Some(client)) = (&agent, daemons.client()) {
                    client.open_new_thread(NewThread::named(Some(agent.clone()), String::new()));
                }
                self.launch_agent = agent;
                self.turn_to(Page::New(machine), None, window, cx);
            }
            Request::Open(thread) => self.open(ThreadAt::new(machine, thread), None, window, cx),
            Request::Resume(_) => {}
        }
    }

    /// Home places the new thread after the app starts, and a move leaves out an agent its daemon does not list, as
    /// the built-in test agent: so the agent the app was started with is named again once the new thread has a folder.
    pub(super) fn keep_launch_agent(&mut self, cx: &App) {
        let daemons = Daemons::global(cx);
        let new = daemons.snapshot().new_thread().choices;
        if new.folder.is_empty() {
            return;
        }
        if let (Some(agent), Some(client)) = (self.launch_agent.take(), daemons.client())
            && new.named.as_ref() != Some(&agent)
        {
            client.open_new_thread(NewThread::named(Some(agent), new.folder));
        }
    }

    /// The page shows the thread, or a new thread, with the thread's panes as it last had them.
    fn turn_to(&mut self, page: Page, find: Option<(String, ItemId)>, window: &mut Window, cx: &mut Context<Self>) {
        let turns = Showing::global(cx).page() != page;
        let panes = self.remembered(page, cx);
        cx.global_mut::<Showing>().turn_to(page, find, panes);
        if turns {
            self.column = None;
        }
        self.arranged(window, cx);
        cx.global_mut::<Showing>().found();
    }

    /// The page shows the thread at once where the library holds it, and else once it does.
    pub(super) fn open(
        &mut self,
        at: ThreadAt,
        find: Option<(String, ItemId)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let daemons = Daemons::global(cx);
        if daemons.snapshot().thread(at).is_some() {
            self.let_wanted_go(cx);
            return self.turn_to(Page::Thread(at), find, window, cx);
        }
        let Some(client) = daemons.client() else {
            return self.showing(|showing| showing.note("The daemon is not linked yet".to_owned()), window, cx);
        };
        // Released before the open, which holds the thread anew: the thread wanted before may be this one.
        if let Some(wanted) = self.wanted.take() {
            client.release(wanted.at);
        }
        self.wanted = Some(Wanted { at, ticket: client.open(at), find });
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
            None => self.turn_to(Page::New(at.machine), None, window, cx),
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
            client.move_new(machine, folder);
            if let Some(text) = text {
                client.type_into(DraftOf::New, text);
            }
        }
        self.turn_to(Page::New(machine), None, window, cx);
    }

    fn start(&mut self, alone: bool, then_new: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Page::New(machine) = Showing::global(cx).page() else { return };
        match Daemons::global(cx).client() {
            Some(client) => {
                client.start_new(machine, alone);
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
                let Wanted { at, find, .. } = self.wanted.take().expect("wanted, as read above");
                self.turn_to(Page::Thread(at), find, window, cx);
            } else if let Notice::Answered { ticket, last: true, .. } = notice
                && *ticket == wanted.ticket
            {
                self.let_wanted_go(cx);
                self.showing(|showing| showing.note("The thread could not be opened".to_owned()), window, cx);
            }
        }
        match notice {
            Notice::Started(at) => {
                if self.then_new.take() == Some(false) {
                    self.turn_to(Page::Thread(*at), None, window, cx);
                }
            }
            Notice::NotStarted { reason } => {
                self.then_new = None;
                let reason = reason.clone();
                self.showing(|showing| showing.note(reason), window, cx);
            }
            _ => {}
        }
    }
}

fn project_folder(project: ProjectAt, cx: &App) -> Option<String> {
    Daemons::global(cx).snapshot().list().projects.get(&project).map(|project| project.folder.clone())
}
