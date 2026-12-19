//! A thread is followed while something on screen draws from it, and each new connection is asked again for every
//! thread followed. While the link to a machine is down nothing is sent to it or kept to send later: what is typed
//! stays in the box.

mod arrange;
mod confirming;
mod dialogs;
mod navigation;
mod palette;
mod reopen;
mod staging;
mod workspace;

use crate::agents::{self, Lineage};
use crate::asked::{Asked, Instance, PendingRequest};
use crate::attach::{self, PasteOutcome};
use crate::child::ChildPane;
use crate::click::{Click, Clicks, PointerAction, RowClick};
use crate::companions::Companions;
use crate::conversation::{self, Clipboard, Conversation, DelegatedRequest, Scrolled};
use crate::details::{self, Details};
use crate::dialog;
use crate::dialogs::{DialogKind, Dialogs};
use crate::feature::{self, Ask, Context, Feature, Lent, Listed, Model, Owner, SaidIn, Standing};
use crate::find;
use crate::fit::{cut_end, folder_as_shown, one_line, shown_reason};
use crate::focus::{Ahead, Cover, Layer, PageLayer, Reaches, Stack, ThreadPane, keeps_the_list, runs_over_the_list};
use crate::frame::{self, Area, Column, Columns, Room};
use crate::interface::{Interface, LastProject};
use crate::keys::{self, Command, CommandPlace, KeyResolution, Keys, Placed, Reach};
use crate::keys_line::KeysLine;
use crate::launcher::Aside;
use crate::links::{self, Target};
use crate::list::{DraftId, List, ListChoice, PageContext, Parked, SPIN_EVERY, Spot};
use crate::marks::{self, Marked, Marks};
use crate::message_box::{MessageBox, SendMode};
use crate::notify::{Notifications, WatchedThread};
use crate::opener;
use crate::page::{Around, Asking, Keyed, Note, Page, PageFacts, Part};
use crate::panes::{Companion, Pane, PaneDirection};
use crate::picture;
use crate::pull_request::{self, PullRequestId};
use crate::reopen::{Found, Left};
use crate::search;
use crate::shown::{EndedStart, LeavePermit, PageContents, Showing, UnstartedThread};
use crate::terminal::{TerminalFocused, TerminalInput, TerminalPage};
use crate::theme::{self, Look, Switched};
use crate::viewer::{self, FileId};
use crate::visibility;
use crate::waker::Wake;
use lithium_client::daemons::{
    self, DaemonOffer, Daemons, DroppedConnection, NotChanged, NotReopened, Notice, Shown, ThreadCopy, Ticket,
};
use lithium_client::data::{
    BranchList, GitStanding, ItemId, Selection, SendId, Thread, ThreadId, ThreadState, ThreadSummary, Upload,
};
use lithium_client::group::GroupKey;
use lithium_client::inbox::Inbox;
use lithium_client::link::{DROPPED, Disconnected, Opened, Outage, Transport};
use lithium_client::machine::{ChildLocator, Machine, Machines, ProjectAt, ThreadAt};
use lithium_client::new_thread::NewThread;
use lithium_client::response::Response;
use lithium_client::response::thread::ThreadResponse;
use lithium_client::revision::Revision;
use lithium_client::unsent::{DraftOf, EditTakenUp};
use opentui::input::{Event, KeyEvent, KeyEventKind, Modifiers, MouseButton, MouseEvent, MouseEventKind};
use opentui::native::WrapMode;
use opentui::prelude::*;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::mem;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Duration;

pub enum StartPage {
    Thread(Box<Opened>),
    New { agent: Option<String>, folder: String },
    Home { agent: Option<String> },
}

/// The screen says which pane has the keys, and so which box takes them, so the toolkit's own Tab, which moves the
/// keyboard to the next widget while the keys stay where they were, is never wanted: Tab is what has the keys takes it.
pub fn app_options() -> AppOptions {
    let mut options = AppOptions::default().with_title("Lithium");
    // Asked for before the interface starts, so that its first frame is drawn in them.
    options.palette_size = theme::COLORS;
    options.tab_focus = false;
    // Quit goes through the key table and the unsent work check, including after a shell exits.
    options.exit_on_ctrl_c = false;
    options
}

#[allow(clippy::too_many_arguments)]
pub fn build(
    app: &App,
    on: Machine,
    start: StartPage,
    home: Option<String>,
    machines: Machines,
    notifications: Notifications,
    visibility: visibility::StoredVisibility,
    mut look: Look,
    keys: Keys,
    interface: Interface,
    now: impl Fn() -> u64 + 'static,
    clipboard: impl Fn(&App, &str) -> bool + 'static,
    transport: Box<dyn Transport>,
    inbox: Inbox,
    left: Option<Left>,
) {
    look.colors(app).apply(app);
    look.follow(app);
    crate::highlight::register();
    let (width, height) = app.size();
    let (room, lane) = (Room::new(width, height), Room::new(width, height));
    let (threads, beside) = (Room::new(width, height), Room::new(0, height));
    let clicks = Clicks::default();
    let now: Rc<dyn Fn() -> u64> = Rc::new(now);
    let clipboard: Clipboard = Rc::new(clipboard);
    let answers = conversation::Answers::default();
    let keys = Rc::new(RefCell::new(keys));
    #[cfg(test)]
    let heard_in_tests = inbox.clone();
    let mut daemons = Daemons::new(transport, inbox, machines.clone());
    let mut list = List::new(app, &threads, home.clone(), &daemons, keys.clone(), &clicks, {
        let now = now.clone();
        move || now()
    });
    list.list_every_project(interface.lists_every_project());
    let named = || KeysLine::new(&keys, &clicks);
    let mut companions = Companions::new(app, height, &keys, &clicks, home.clone());
    let popup = dialog::Layer::new(app, &clicks, dialog::VIEW);
    let models = daemons.models().clone();
    let dialogs = Dialogs::new(app, &popup, named, &clicks, now.clone(), home.clone(), &daemons);
    let staging = staging::Staging::new(&start, on, &machines, &interface);
    let shown = match start {
        StartPage::Thread(opened) => {
            let copy = daemons.follow(ThreadAt::new(on, opened.thread.id), *opened);
            PageContents::Thread(Conversation::new(
                app,
                &lane,
                copy,
                true,
                ChildLocator::new(on, machines.clone(), models.clone()),
                on,
                answers.clone(),
                &clicks,
                now.clone(),
                clipboard.clone(),
                visibility.chosen(),
            ))
        }
        StartPage::New { agent, folder } => {
            daemons.open_new_thread(NewThread::named(agent, folder));
            PageContents::New(UnstartedThread::default())
        }
        StartPage::Home { agent } => {
            daemons.open_new_thread(NewThread::named(agent, String::new()));
            PageContents::New(UnstartedThread::default())
        }
    };
    let mut page = Page::new(app, shown, room, lane, &clicks, named);
    page.keep_readable(interface.keeps_readable());
    let details = Details::new(app, &beside, &clicks);
    let rules = Text::new(app, "").wrap(WrapMode::None).absolute().position(Edge::Left, 0).position(Edge::Top, 0);
    let main = View::new(app).row().grow(1.0).child(&rules).child(&page.view.absolute());
    companions.mount(&main);
    let panes = workspace::Layout::new(app, &main);
    app.root().add(&View::new(app).row().grow(1.0).child(&list.view).child(&main).child(&details.view));
    app.root().add(&popup.view);
    // Added last, over everything, as they ask only while it has the keyboard.
    app.root().add(&list.popup.view);
    app.root().add(&list.menu.view);
    let controls = arrange::Controls::new(app, &clicks);
    let confirming = confirming::Confirming::new(app, named(), &clicks);
    let message = page.message_box.message.clone();
    let touched = now();
    let screen = Rc::new_cyclic(|this: &Weak<RefCell<Screen>>| {
        let flushed = this.clone();
        let marks = Marks::new(move |app| {
            if let Some(screen) = flushed.upgrade() {
                screen.borrow_mut().flush(app);
            }
        });
        RefCell::new(Screen {
            this: this.clone(),
            marks,
            navigation: navigation::Navigation::default(),
            reopening: Default::default(),
            page,
            staging,
            cover: Cover::default(),
            searched: None,
            daemons,
            list,
            controls,
            confirming,
            panes,
            laid: frame::PaneLayout::default(),
            companions,
            rules,
            dialogs: Rc::new(RefCell::new(dialogs)),
            home,
            machines,
            on,
            look,
            details,
            detailed: Cell::new(false),
            previous_agents: None,
            now,
            answers,
            clipboard,
            main,
            popup,
            threads,
            beside,
            columns: Columns::default(),
            interface,
            visited: None,
            page_drawn: Revision::default(),
            drafts_shown: HashMap::new(),
            focused: true,
            touched,
            clicks: clicks.clone(),
            pressed: None,
            notifications,
            host_status: crate::program_status::Host::default(),
            visibility,
            keys,
            asked: Asked::default(),
            handoffs: HashMap::new(),
            turn: 0,
            cells: app.session().cell_aspect(),
        })
    });
    // So that the page the screen starts on is the first that back can go to.
    screen.borrow_mut().arrived(app);
    screen.borrow_mut().reveal(app);
    if let Some(left) = left {
        screen.borrow_mut().take_up(app, left);
    } else if screen.borrow().interface.checks_updates_on_startup() {
        let screen = Rc::downgrade(&screen);
        app.set_timeout(STARTUP_CHECK_AFTER, move |cx| {
            let Some(screen) = screen.upgrade() else { return };
            let mut screen = screen.borrow_mut();
            if screen.interface.refresh_startup_checks() {
                screen.lend(cx.app(), DialogKind::Settings, |dialogs, around| {
                    dialogs.settings.updates.check_on_startup(around);
                });
            }
        });
    }
    app.set_interval(AGES_EVERY, {
        let screen = Rc::downgrade(&screen);
        move |cx| {
            if let Some(screen) = screen.upgrade() {
                let mut screen = screen.borrow_mut();
                if screen.stack().dialog() == Some(DialogKind::Schedules) {
                    screen.marks.over(cx.app());
                } else {
                    screen.age(cx.app());
                }
            }
        }
    });

    app.set_interval(COUNTS_EVERY, {
        let screen = Rc::downgrade(&screen);
        move |cx| {
            if let Some(screen) = screen.upgrade() {
                let mut screen = screen.borrow_mut();
                if screen.stack().dialog() == Some(DialogKind::Machines) {
                    screen.marks.over(cx.app());
                }
                screen.count_running(cx.app());
            }
        }
    });

    app.set_interval(SPIN_EVERY, {
        let screen = Rc::downgrade(&screen);
        move |cx| {
            if let Some(screen) = screen.upgrade() {
                screen.borrow_mut().spin(cx.app());
            }
        }
    });

    app.set_interval(KEYS_EVERY, {
        let screen = Rc::downgrade(&screen);
        move |cx| {
            if let Some(screen) = screen.upgrade() {
                let mut screen = screen.borrow_mut();
                let changed = screen.keys.borrow_mut().read_again();
                if changed {
                    screen.redraw(cx.app());
                }
            }
        }
    });

    app.set_interval(HEADS_EVERY, {
        let screen = Rc::downgrade(&screen);
        move |_| {
            if let Some(screen) = screen.upgrade() {
                screen.borrow_mut().look_at_head();
            }
        }
    });

    app.on_message({
        let screen = screen.clone();
        move |cx, Wake: &Wake| screen.borrow_mut().hear(cx.app())
    });
    #[cfg(test)]
    crate::testing::heard_through(app, &heard_in_tests, {
        let screen = screen.clone();
        move |app: &App| screen.borrow_mut().hear(app)
    });
    app.set_interval(PULL_REQUESTS_EVERY, {
        let screen = Rc::downgrade(&screen);
        move |cx| {
            if let Some(screen) = screen.upgrade() {
                screen.borrow_mut().read_pull_requests_due(cx.app());
            }
        }
    });

    app.on_terminal_focus({
        let screen = screen.clone();
        move |cx, focused| {
            let mut screen = screen.borrow_mut();
            screen.focused = focused;
            if focused && !screen.away() {
                screen.returned(cx.app());
            }
            screen.visit();
        }
    });
    app.on_message({
        let screen = screen.clone();
        move |_, typed: &TerminalInput| {
            let screen = screen.borrow_mut();
            if screen.reachable()
                && (typed.reply || !screen.held())
                && screen.companions.terminals().get(&typed.number).is_some_and(|page| page.takes(typed))
            {
                let _ = typed.send(&screen.daemons, screen.on);
            }
        }
    });
    app.on_message({
        let screen = screen.clone();
        move |cx, TerminalFocused(number): &TerminalFocused| screen.borrow_mut().terminal_focused(cx.app(), *number)
    });
    app.on_message({
        let screen = screen.clone();
        move |cx, Scrolled: &Scrolled| {
            let mut screen = screen.borrow_mut();
            screen.marks.page(cx.app());
            screen.marks.panes(cx.app());
        }
    });
    app.on_message({
        let screen = screen.clone();
        move |cx, picture::Wanted: &picture::Wanted| screen.borrow_mut().marks.refresh(cx.app())
    });
    app.on_message({
        let screen = screen.clone();
        move |cx, attach::Clipped(of, outcome): &attach::Clipped| {
            let mut screen = screen.borrow_mut();
            // Focus can move while the clipboard answers. Only the box that asked may take its image.
            let shown = match *of {
                DraftOf::Thread(id) => screen.box_on_screen(id),
                DraftOf::New => screen.shown_id().is_none(),
            };
            if !shown {
                return;
            }
            let image = attach::clipboard_image(outcome.clone(), &screen.daemons.unsent().draft(*of).files);
            screen.attach(cx.app(), *of, image.map(|file| vec![file]));
        }
    });
    app.on_message({
        let screen = screen.clone();
        move |cx, colored: &viewer::FileHighlight| screen.borrow_mut().file_colored(cx.app(), colored)
    });
    app.on_message({
        let screen = screen.clone();
        move |cx, found: &Found| screen.borrow_mut().found(cx.app(), found)
    });
    app.on_message({
        let screen = screen.clone();
        move |cx, opener::EditorFailure(why): &opener::EditorFailure| {
            let mut screen = screen.borrow_mut();
            screen.note(why.clone());
            screen.marks.page(cx.app());
        }
    });
    app.on_message({
        let screen = screen.clone();
        move |cx, opener::EditorExited(path): &opener::EditorExited| screen.borrow_mut().file_edited(cx.app(), path)
    });
    app.on_resize({
        let screen = screen.clone();
        move |cx, _, _| screen.borrow_mut().redraw(cx.app())
    });
    app.on_color_scheme(|cx| cx.app().refresh_palette());
    app.on_palette({
        let screen = screen.clone();
        move |cx, _| screen.borrow_mut().retheme(cx.app())
    });
    app.on_message({
        let screen = screen.clone();
        move |cx, Switched: &Switched| screen.borrow_mut().retheme(cx.app())
    });
    // Runs after the widget with focus, if one has it; while the terminal is open none has, so its pastes arrive only
    // here.
    app.on_paste({
        let screen = screen.clone();
        move |cx, text| {
            let mut screen = screen.borrow_mut();
            if screen.held() {
                return;
            }
            match screen.stack().keys() {
                Layer::Pane(companion) => {
                    screen.with_panes(cx.app(), |companions, around| {
                        companions.lend(companion, around, |pane, around| pane.paste(cx.app(), text, around))
                    });
                }
                Layer::Dialog(kind) => {
                    screen.drive(cx.app(), kind, |dialogs, _| dialogs.get_mut(kind).paste(cx.app(), text));
                }
                _ => {}
            }
        }
    });
    app.on_key_capture({
        let screen = screen.clone();
        move |cx, key| {
            let mut screen = screen.borrow_mut();
            if screen.key(cx.app(), key) {
                cx.stop_propagation();
            }
        }
    });
    // Runs once the widgets under the pointer have had the event, unless one took it, as the terminal and a scrolling
    // conversation do.
    app.on_mouse({
        let screen = screen.clone();
        move |cx, event| {
            let pressed = screen.borrow_mut().mouse(cx.app(), event);
            // Deferred until the mouse event is done with, as a key from the terminal is.
            if let Some(key) = pressed {
                cx.app().defer(move |cx| cx.app().dispatch(Event::Key(key)));
            }
        }
    });
    screen.borrow().listen_for_paste(&message, None);
    message.on_change({
        let screen = screen.clone();
        move |cx, _| screen.borrow_mut().typed(cx.app())
    });
    message.on_cursor_change({
        let screen = screen.clone();
        move |cx, _, _| screen.borrow_mut().follow_box(cx.app(), false)
    });
    screen.borrow().page.choice.on_typed({
        let screen = screen.clone();
        move |_, branch| screen.borrow_mut().daemons.name_new_branch(branch.to_owned())
    });
    palette::listen(&screen);
    screen.borrow().page.find.on_typed(after_pause(
        &screen,
        find::PAUSE,
        |screen, _| screen.page.find.changed(),
        Screen::find_due,
    ));
    dialogs::listen(&screen);
    screen.borrow().list.on_typed({
        let screen = Rc::downgrade(&screen);
        move |cx| {
            if let Some(screen) = screen.upgrade()
                && let Ok(mut screen) = screen.try_borrow_mut()
            {
                screen.list_typed(cx.app());
            }
        }
    });
    message.on_submit(move |cx, _| {
        let app = cx.app();
        screen.borrow_mut().box_acts(app, |message_box, cx| message_box.send(SendMode::Steering, cx));
    });
    message.focus();
}

/// `due` acts on a change only if it is the last, once typing has paused for `pause`.
fn after_pause(
    screen: &Rc<RefCell<Screen>>,
    pause: Duration,
    typed: impl Fn(&mut Screen, &App) -> u64 + 'static,
    due: fn(&mut Screen, &App, u64),
) -> impl FnMut(&mut Cx<'_>) + 'static {
    let screen: Weak<RefCell<Screen>> = Rc::downgrade(screen);
    move |cx| {
        let Some(held) = screen.upgrade() else { return };
        let Ok(mut held) = held.try_borrow_mut() else { return };
        let change = typed(&mut held, cx.app());
        let screen = screen.clone();
        cx.app().set_timeout(pause, move |cx| {
            if let Some(screen) = screen.upgrade() {
                due(&mut screen.borrow_mut(), cx.app(), change);
            }
        });
    }
}

/// Which of a feature's kind answers: where the keys are, or what the page itself shows.
#[derive(Clone, Copy)]
enum Seat {
    Keys,
    Page,
}

/// Where the keys go from what has them.
enum Focus {
    List,
    Pane(Pane),
    /// To the panes, across their edge on that side.
    Panes(PaneDirection),
    Details,
}

#[cfg(test)]
use workspace::SIDE_CHAT_PLACEHOLDER;

const DELETED: &str = "this conversation was deleted";

const REWIND_DROPPED: &str = "The link to the daemon dropped before it said whether the thread was rewound, so your \
                              prompt is back in the box; look at the thread before sending it again.";

const GAVE_UP: &str = "The connection dropped before the send was confirmed. The daemon may or may not have it, so check the thread before trying again.";

struct Screen {
    searched: Option<palette::SearchTarget>,
    page: Page,
    staging: staging::Staging,
    cover: Cover,
    navigation: navigation::Navigation,
    daemons: Daemons,
    list: List,
    controls: arrange::Controls,
    confirming: confirming::Confirming,
    panes: workspace::Layout,
    laid: frame::PaneLayout,
    companions: Companions,
    rules: Text,
    /// Lent out, with the screen around them, while one of them acts.
    dialogs: Rc<RefCell<Dialogs>>,
    home: Option<String>,
    machines: Machines,
    on: Machine,
    look: Look,
    details: Details,
    /// The details then say all the session row would, so the row is not drawn.
    detailed: Cell<bool>,
    /// The thread whose ended agents list in the details, as T3 Code keeps them open for one thread at a time.
    previous_agents: Option<ThreadAt>,
    /// Seconds since the Unix epoch.
    now: Rc<dyn Fn() -> u64>,
    clipboard: Clipboard,
    answers: conversation::Answers,
    main: View,
    popup: dialog::Layer,
    threads: Room,
    beside: Room,
    columns: Columns,
    interface: Interface,
    /// The last turn of the thread shown to end while the user had it on screen.
    visited: Option<ItemId>,
    /// Of everything the library holds, as the page and the dialog last drew from it.
    page_drawn: Revision,
    /// What each box on screen last showed of its draft.
    drafts_shown: HashMap<DraftOf, String>,
    /// Taken as focused until the terminal says otherwise.
    focused: bool,
    /// When the user last pressed a key or clicked, in seconds since the Unix epoch.
    touched: u64,
    clicks: Clicks,
    pressed: Option<(MouseButton, Option<Click>, (u16, u16))>,
    notifications: Notifications,
    host_status: crate::program_status::Host,
    visibility: visibility::StoredVisibility,
    keys: Rc<RefCell<Keys>>,
    /// What was asked of a daemon and awaits its answer, by the ticket the answer comes back under.
    asked: Asked,
    handoffs: HashMap<ThreadAt, SendId>,
    /// The spinner's steps so far, which every turning mark is drawn at.
    turn: usize,
    /// How many times taller than wide the terminal's cells were when the views last caught up, each fitting its
    /// pictures by it.
    cells: f64,
    /// For what a widget made after the screen tells it, as a side chat's message box tells what is typed.
    this: Weak<RefCell<Screen>>,
    marks: Marks,
    reopening: reopen::Reopening,
}

fn column_said(column: Column, shows: bool) -> String {
    let name = match column {
        Column::Threads => "projects",
        Column::Details => "details",
    };
    match shows {
        true => format!("The {name} column is shown, where it has room."),
        false => format!("The {name} column is hidden."),
    }
}

/// As tmux's resize-pane keys with alt move an edge.
const RESIZE_STEP: u16 = 5;

const STARTUP_CHECK_AFTER: Duration = Duration::from_secs(15);
const AGES_EVERY: Duration = Duration::from_secs(30);

const COUNTS_EVERY: Duration = Duration::from_secs(1);

const KEYS_EVERY: Duration = Duration::from_secs(1);

const HEADS_EVERY: Duration = Duration::from_secs(2);

/// How often the panes of pull requests are asked whether they are due to be read again.
const PULL_REQUESTS_EVERY: Duration = Duration::from_secs(5);

impl Screen {
    /// Everything heard that waits, each as the library applied it.
    fn hear(&mut self, app: &App) {
        // Every view draws what the library holds before anything else is told, which may act on what one shows. What
        // the library follows waits for what is told, which may show another thread.
        while let Some(notice) = self.daemons.notice(&self.shown()) {
            match notice {
                Notice::Response { ticket, response } => {
                    self.views_catch_up(app);
                    self.respond(app, ticket, response);
                }
                Notice::Dropped { machine, disconnected, dropped } => {
                    self.views_catch_up(app);
                    self.disconnect(app, machine, &disconnected, dropped);
                }
                Notice::Reconnected(machine) => {
                    self.views_catch_up(app);
                    self.reconnect(app, machine);
                }
                told => self.told(app, told),
            }
        }
        self.marks.refresh(app);
    }

    /// To what asked under the ticket: the feature that hears it, or the screen, for its own opening of a thread,
    /// rewind, or deletion of a side chat. What the answer changed of the library's copy every view has drawn already.
    fn respond(&mut self, app: &App, ticket: Ticket, response: Response) {
        let machine = ticket.machine();
        let by = match self.asked.answered(ticket) {
            Some(PendingRequest::Heard { by, .. }) => by,
            Some(PendingRequest::Thread(id)) => {
                match response {
                    Response::Thread(ThreadResponse::Opened(_)) => self.opened(app, ThreadAt::new(machine, id)),
                    Response::Refused(reason) => self.refused(app, machine, PendingRequest::Thread(id), &reason),
                    _ => {}
                }
                return;
            }
            Some(PendingRequest::Rewind { thread, prompt }) => {
                let refused = match response {
                    Response::Thread(ThreadResponse::Rewound) => None,
                    Response::Thread(ThreadResponse::NotRewound(reason)) => Some(shown_reason(app, &reason)),
                    _ => return,
                };
                return self.rewound(app, ThreadAt::new(machine, thread), prompt, refused.as_deref());
            }
            Some(PendingRequest::Delete(id)) => {
                return self.side_chat_deleted(app, ThreadAt::new(machine, id), response);
            }
            None => return,
        };
        if !self.heard_by(app, &by, ticket, machine, feature::Answer::Response(response)) {
            self.stop_hearing(ticket);
        }
    }

    fn stop_hearing(&mut self, ticket: Ticket) {
        self.asked.cancel(ticket);
        self.daemons.stop_reading(ticket);
    }

    /// What happened that the library's copy cannot say, each told once: what the screen shows moves with it, and a
    /// refusal is said where it was asked.
    fn told(&mut self, app: &App, notice: Notice) {
        match notice {
            Notice::Reopened(at) => self.reopened(app, at),
            Notice::Started(at) => self.started(app, at),
            Notice::NotStarted => {
                let reason = shown_reason(app, self.daemons.start_refused().unwrap_or_default());
                self.start_refused(app, format!("Cannot start the thread: {reason}"));
            }
            Notice::NotReopened(at) => match self.daemons.not_reopened(at) {
                Some(NotReopened::Refused(reason)) => {
                    let why = shown_reason(app, reason);
                    self.let_go(app, at, why);
                    self.list_changed(app);
                }
                Some(NotReopened::Another(thread)) => {
                    let folder = thread.folder.clone();
                    self.another(app, at, &folder);
                }
                None => {}
            },
            Notice::NotStopped { at, task } => {
                let reason = self.daemons.not_stopped(at, task).unwrap_or_default().to_owned();
                self.not_stopped(app, at, task, &reason);
            }
            Notice::NotKept { at, send_id } => {
                let reason = self.daemons.not_kept(at, send_id).unwrap_or_default().to_owned();
                self.not_kept(app, at, &reason);
            }
            Notice::NotChanged { at, item } => {
                if let Some(not_changed) = self.daemons.not_changed(at, item).cloned() {
                    self.not_changed(app, at, not_changed);
                }
            }
            Notice::Gone(at) => self.gone(app, at),
            Notice::Went(machine) => self.went(app, machine),
            Notice::Response { .. } | Notice::Dropped { .. } | Notice::Reconnected(_) => {}
        }
    }

    /// Whether the thread is being opened, asked now or before.
    fn open_thread(&mut self, id: ThreadAt) -> bool {
        let Some(ticket) = self.daemons.open(id) else { return false };
        self.asked.expect(ticket, PendingRequest::Thread(id.id));
        true
    }

    /// Offered down the stack of what has the keys, top first, each layer hearing it once after the table's commands
    /// it lets through. Says whether it was taken, which the message box then does not see.
    fn key(&mut self, app: &App, key: &KeyEvent) -> bool {
        if key.kind == KeyEventKind::Release {
            return false;
        }
        // Review can return to a nonempty box before the terminal finishes repeating Enter.
        if key.kind == KeyEventKind::Repeat && key.matches("enter") && !self.stack().in_terminal() {
            return true;
        }
        self.touch(app);
        self.panes.clear_refusal();
        if self.confirming.asks() {
            self.confirming_key(app, key);
            return true;
        }
        if (self.controls.active() || self.controls.drag.is_some())
            && self.pressed(key, |command| (command == Command::Quit).then_some(true))
                == KeyResolution::Runs(Command::Quit)
        {
            if key.kind == KeyEventKind::Press {
                self.request_quit(app);
            }
            return true;
        }
        if self.controls.drag.is_some() {
            if key.matches("escape") {
                self.cancel_drag(app);
            }
            return true;
        }
        if self.controls.active() {
            self.control_key(app, key);
            return true;
        }
        for (layer, ahead) in self.stack().walk() {
            for ahead in ahead {
                match self.command_key(app, key, |command| ahead.holds(keys::entry_of(command))) {
                    KeyResolution::Runs(_) => return true,
                    KeyResolution::Idle if ahead.stops_idle() => return true,
                    _ => {}
                }
            }
            if let Some(taken) = self.offer(app, key, layer) {
                return taken;
            }
        }
        false
    }

    /// What the layer does with the key: whether it took it, or `None` where the key goes on to the layer beneath.
    fn offer(&mut self, app: &App, key: &KeyEvent, layer: Layer) -> Option<bool> {
        match layer {
            Layer::Dialog(kind) => Some(self.dialog_key(app, kind, key)),
            Layer::Column(Column::Threads) => Some(self.threads_key(app, key)),
            Layer::Column(Column::Details) => {
                if self.details_key(app, key) {
                    return Some(true);
                }
                self.reveal(app);
                None
            }
            Layer::Pane(companion) => Some(self.pane_key(app, companion, key)),
            Layer::Page(layer) => self.page_key(app, layer, key),
        }
    }

    fn threads_key(&mut self, app: &App, key: &KeyEvent) -> bool {
        // A question the list asks takes every key itself.
        let asks = self.list.asks_the_user();
        // A key bound to one of the list's own commands after these is the list's.
        let pressed =
            self.pressed(key, |command| Some(self.works(app, command) && !(asks && self.leaves_the_list(command))));
        // The list's own key that gives the page back is among its commands.
        if let KeyResolution::Runs(command) = pressed
            && (runs_over_the_list(keys::entry_of(command)) || self.leaves_the_list(command))
        {
            self.run(app, command);
            return true;
        }
        let took = self.list_key(app, key);
        if self.cover.acting() && self.stack().keys() == Layer::Column(Column::Threads) && !self.list.asks_the_user() {
            self.reveal(app);
        }
        took
    }

    fn page_key(&mut self, app: &App, layer: PageLayer, key: &KeyEvent) -> Option<bool> {
        let keyed = self.page_acts(app, |page, around| page.key(app, layer, key, around));
        if keyed.changed() {
            self.marks.page(app);
        }
        match keyed {
            feature::Keyed::Took => Some(true),
            _ => layer.holds_keys().then_some(false),
        }
    }

    /// Lends the page its surroundings, then carries out what each of its features asked as that feature's.
    fn page_acts<R>(&mut self, app: &App, act: impl FnOnce(&mut Page, &mut Around) -> R) -> R {
        let conversation =
            self.page_conversation().map(|conversation| Instance::Conversation(Rc::downgrade(&conversation)));
        let (page, lent) = self.page_and_context();
        let mut around = Around::new(lent);
        let acted = act(page, &mut around);
        for (part, asks) in around.done() {
            let by = match part {
                Part::Conversation => conversation.clone(),
                Part::MessageBox => Some(Instance::MessageBox),
            };
            if let Some(by) = by {
                self.carry_out(app, &by, asks);
            }
        }
        acted
    }

    /// The page apart from the rest of the screen, with a context to act through.
    fn page_and_context(&mut self) -> (&mut Page, Lent<'_>) {
        let (shown, standing, alone) = (self.shown_id(), self.standing(), self.alone());
        let has_keys = self.stack().pane() == Some(Pane::Thread);
        let lent = Lent::new(&mut self.daemons, self.on, shown, has_keys, alone, &*self.now).standing(standing);
        (&mut self.page, lent)
    }

    /// A click is the left button pressed and let go on the same thing with no text selected between, so that selecting
    /// text to copy it is not taken for a click. The right button, which selects nothing, clicks a thread's row, and
    /// text, which is the left button's to select. What it gives back is the key a click stands for.
    fn mouse(&mut self, app: &App, event: &MouseEvent) -> Option<KeyEvent> {
        self.touch(app);
        if self.confirming.asks() {
            return self.confirming_click(event);
        }
        if self.control_mouse(app, event) {
            return None;
        }
        if self.stack().keys() == Layer::Column(Column::Details) && matches!(event.kind, MouseEventKind::Down(_)) {
            self.reveal(app);
        }
        let right =
            matches!(event.kind, MouseEventKind::Down(MouseButton::Right) | MouseEventKind::Up(MouseButton::Right));
        let on = self.clicks.under(event).filter(|click| right || !matches!(click, Click::Text(_)));
        // A link in a row, such as a review thread's, is followed rather than the row marked; a key clicked still wins.
        let on = match on {
            Some(Click::Key(_) | Click::Command(_)) => on,
            on => self.link_under(app, event).or(on),
        };
        match event.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                self.panes.clear_refusal();
                self.pressed = Some((MouseButton::Left, on, (event.x, event.y)));
                if let Some(pane) = self.pane_at(event) {
                    self.keys_to(app, pane);
                }
                return None;
            }
            MouseEventKind::Down(MouseButton::Right) => {
                if let (Some(Click::Text(_)), Some(pane)) = (&on, self.pane_at(event)) {
                    self.keys_to(app, pane);
                }
                self.pressed = Some((MouseButton::Right, on, (event.x, event.y)));
                return None;
            }
            MouseEventKind::Up(MouseButton::Left | MouseButton::Right) => {}
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                if self.clicks.turned(event) {
                    self.marks.all_by_frame(app);
                }
                return None;
            }
            _ => return None,
        }
        let (button, pressed, at) = self.pressed.take()?;
        if event.kind != MouseEventKind::Up(button) || pressed != on {
            return None;
        }
        if button == MouseButton::Right && !matches!(on, Some(Click::Text(_))) {
            self.right_click(app, event, on);
            return None;
        }
        // A press where the last one was selects the word there without a drag; on something a click acts on, that is a
        // second click, so the selection is cleared.
        let again = on.is_some() && at == (event.x, event.y);
        if !(again || app.selected_text().is_none()) {
            return None;
        }
        if again {
            app.clear_selection();
        }
        let beside = self.columns.threads > 0 && self.pane_at(event).is_some();
        // The row of the threads clicked is the one drawn there, which the threads taking the keyboard may draw
        // elsewhere. A thread that is starting leaves by no key, and so by no click.
        let listed = match on {
            Some(Click::Row(row)) if !self.starting() => self.list.point(row),
            _ => None,
        };
        // A click on what the list asks, which shows over the page, answers there.
        let listing = self.stack().keys() == Layer::Column(Column::Threads);
        if beside && listing && !self.list.asks_the_user() && self.works(app, Command::Threads) {
            self.run(app, Command::Threads);
        } else if event.x < self.columns.threads && !self.stack().covered() && self.works(app, Command::Threads) {
            match listed {
                Some(_) => self.cover_column(app, Column::Threads),
                None => self.show_list(app),
            }
        }
        if let Some(pointed) = listed {
            if let PointerAction::Press(key) = pointed {
                self.list_key(app, &key);
            }
            return None;
        }
        // A row of the details does what its key does elsewhere, whatever has the keys.
        if let Some(Click::Row(row)) = on
            && let Some(press) = self.details.pointed(row)
        {
            self.press(app, press);
            self.marks.all(app);
            return None;
        }
        match on {
            Some(Click::Key(key)) => return Some(key),
            Some(Click::Command(command)) => {
                if keys::entry_of(command).place.holds(self.stack().place()) && self.works(app, command) {
                    self.run(app, command);
                }
            }
            Some(Click::Link(target, beside)) => self.follow(app, target, false, beside),
            Some(Click::Row(row) | Click::Text(row)) => match self.point(app, row)? {
                PointerAction::Press(key) => return Some(key),
                PointerAction::Marked => {}
            },
            // It may have given a text box the keyboard, which a view's keys line then says.
            None => {}
        }
        self.marks.all(app);
        None
    }

    /// The link a left click without a modifier lands on in a pane, which follows it as T3 Code's click does. A
    /// click with one is the terminal's, which opens the link itself, and a terminal's program has its own clicks. An
    /// address is read from the link the terminal has for the cell. A file is the reply's own to name, in the thread's
    /// pane and in that of a thread beside it, where the keys choose one too.
    fn link_under(&self, app: &App, event: &MouseEvent) -> Option<Click> {
        let left =
            matches!(event.kind, MouseEventKind::Down(MouseButton::Left) | MouseEventKind::Up(MouseButton::Left));
        if !left || event.modifiers != Modifiers::NONE {
            return None;
        }
        let pane = self.pane_at(event)?;
        let (Pane::Thread | Pane::Companion(Companion::Child(_) | Companion::PullRequest(_))) = pane else {
            return None;
        };
        let session = app.session();
        let address = || {
            let link = session.link_id(i32::from(event.x), i32::from(event.y)).ok()??;
            links::address(&session.context().link_url(link).ok()?)
        };
        let file = || match pane {
            Pane::Thread => self.page_conversation()?.borrow().file_at(event.x, event.y),
            Pane::Companion(Companion::Child(id)) => self.child(id)?.borrow().file_at(event.x, event.y),
            Pane::Companion(_) => None,
        };
        let beside = match pane {
            Pane::Thread => None,
            Pane::Companion(companion) => companion.beside(),
        };
        address().or_else(file).map(|target| Click::Link(target, beside))
    }

    fn press(&mut self, app: &App, press: details::DetailsAction) {
        match press {
            details::DetailsAction::Run(command) => {
                // The threads may have the keys, and a pane's command works only on the page.
                if self.stack().covered() {
                    self.reveal(app);
                }
                if self.works(app, command) {
                    self.run(app, command);
                }
            }
            details::DetailsAction::Skill(id) => self.open_file(app, id, None),
            details::DetailsAction::PullRequest(id) => self.open_pull_request(app, id),
            details::DetailsAction::Issue(target) => self.follow(app, (*target).clone(), true, None),
            details::DetailsAction::PreviousAgents => self.run(app, Command::PreviousAgents),
            details::DetailsAction::MoreAgents(group) => {
                self.cover(app, DialogKind::Agents);
                self.dialogs.borrow_mut().agents.show_whole(group);
                self.marks.over(app);
            }
            details::DetailsAction::Parent(thread) => self.open(app, thread),
            details::DetailsAction::Child(thread) => self.open_beside(app, thread),
        }
    }

    /// Says whether the key is the details' own.
    fn details_key(&mut self, app: &App, key: &KeyEvent) -> bool {
        let Some(marked) = self.details.marked() else { return false };
        // A modifier pressed alone, which some terminals tell of, comes before the key it is held for.
        if matches!(key.code, KeyCode::Other(_)) {
            return true;
        }
        let reaches = |command| keys::entry_of(command).reach.holds(Reach::DETAILS);
        if self.command_key(app, key, reaches) != KeyResolution::Unbound {
            return true;
        }
        match () {
            () if key.matches("up") => self.details.step(true),
            () if key.matches("down") => self.details.step(false),
            () if key.matches("escape") => self.reveal(app),
            () if key.matches("enter") => {
                // The keys follow what opens, and the previous agents open in the column.
                if marked != details::DetailsAction::PreviousAgents {
                    self.reveal(app);
                }
                self.press(app, marked);
            }
            () => return false,
        }
        self.say_details(app);
        true
    }

    /// Does what a left click on a thread's row does, but opens what can be done to the thread rather than the thread.
    fn right_click(&mut self, app: &App, event: &MouseEvent, on: Option<Click>) {
        if !self.stack().covered()
            && let Some(pane) = self.pane_at(event)
            && self.laid.area(pane).is_some_and(|area| area.y == event.y)
            && self.works(app, Command::PaneMenu)
        {
            self.keys_to(app, pane);
            return self.pane_menu(app);
        }
        let Some(Click::Row(row)) = on.filter(|_| !self.starting()) else { return };
        if !self.list.mark_thread(row) {
            return;
        }
        if event.x < self.columns.threads && !self.stack().covered() && self.works(app, Command::Threads) {
            self.cover_column(app, Column::Threads);
        }
        self.run(app, Command::ThreadActions);
    }

    /// Offered down the stack of what has the keys, top first, to the layer whose row it is. The threads and the
    /// details, whose rows a click reaches whatever has the keys, are [`Self::mouse`]'s.
    fn point(&mut self, app: &App, row: RowClick) -> Option<PointerAction> {
        self.stack().layers().find_map(|layer| self.point_at(app, layer, row)).flatten()
    }

    /// What the layer does with a click on a row, or `None` where the click goes on to the layer beneath. Only the
    /// thread's pane's layers let one go on: a dialog dims what is beneath it, the press gave the keys to the pane it
    /// landed on, and nothing beneath the threads answers while they ask something.
    fn point_at(&mut self, app: &App, layer: Layer, row: RowClick) -> Option<Option<PointerAction>> {
        match layer {
            Layer::Dialog(kind) => Some(self.dialogs.borrow_mut().get_mut(kind).point(app, row)),
            Layer::Column(_) => Some(None),
            Layer::Pane(companion) => Some(
                self.with_panes(app, |companions, around| {
                    companions.lend(companion, around, |pane, around| pane.point(app, row, around))
                })
                .flatten(),
            ),
            Layer::Page(layer) => self.page_acts(app, |page, around| page.point(app, layer, row, around)).map(Some),
        }
    }

    fn pressed(&self, key: &KeyEvent, works: impl Fn(Command) -> Option<bool>) -> KeyResolution {
        let context = self.context();
        self.keys.borrow().pressed(key, self.stack().place(), works, |name| context.holds(name))
    }

    /// Whether the key is bound to a move, wherever the move would go.
    fn moves(&self, key: &KeyEvent) -> bool {
        self.pressed(key, |command| (matches!(command, Command::Focus(_)) || command.cycles()).then_some(false))
            == KeyResolution::Idle
    }

    fn command_key(&mut self, app: &App, key: &KeyEvent, commands: impl Fn(Command) -> bool) -> KeyResolution {
        let pressed = self.pressed(key, |command| commands(command).then(|| self.works(app, command)));
        if let KeyResolution::Runs(command) = pressed
            && (!matches!(command, Command::Quit | Command::Review) || key.kind == KeyEventKind::Press)
        {
            self.run(app, command);
        }
        pressed
    }

    fn context(&self) -> keys::KeyContext {
        let thread = match &*self.page.shown {
            PageContents::Thread(conversation) => Some(conversation.borrow()),
            PageContents::New(_) => None,
        };
        let terminal_open = thread.as_ref().is_some_and(|conversation| !conversation.thread().terminals.is_empty());
        let turn = thread.as_ref().is_some_and(|conversation| conversation.thread().running_turn.is_some());
        let focused = match self.stack().pane() {
            Some(Pane::Thread) if self.page.message_box.is_focused() => Some(self.page.draft_of(self.on)),
            Some(Pane::Companion(Companion::Child(id))) => self
                .companions
                .children()
                .get(&id)
                .filter(|pane| pane.is_side_chat() && pane.writing.is_focused())
                .map(|_| DraftOf::Thread(id)),
            _ => None,
        };
        keys::KeyContext {
            terminal_focus: self.stack().in_terminal(),
            terminal_open,
            composer: focused.is_some(),
            turn,
            draft: matches!(*self.page.shown, PageContents::New(_)),
            empty: focused.is_some_and(|of| self.daemons.unsent().draft(of).is_empty()),
        }
    }

    fn works(&self, app: &App, command: Command) -> bool {
        let entry = keys::entry_of(command);
        if command == Command::Review && !self.stack().keys().can_review() {
            return false;
        }
        // The terminal's keys are its shell's, even those run before the pane with the keys hears them.
        if command == Command::Quit
            && let Some(Companion::Terminal(number)) = self.stack().companion()
        {
            return !self.companions.terminals().get(&number).is_some_and(TerminalPage::may_run);
        }
        if Ahead::Anywhere.holds(entry) && self.stack().in_terminal() && !entry.reach.holds(Reach::TERMINAL) {
            return false;
        }
        match entry.owner {
            Owner::Shell => self.shell_works(app, command),
            _ if self.shows_list_first(command) => {
                // As it will be once shown, with the keys and over the page.
                let listed = Some(Listed::Projects(self.list.chosen_project()));
                let standing = Standing { listed, ..self.standing() };
                let model = Model::new(&self.daemons, self.on, self.shown_id(), true, self.alone(), &*self.now)
                    .standing(standing);
                !self.starting() && self.list.available(app, command, &model)
            }
            owner => {
                let available = |feature: &dyn Feature, model: &Model| feature.available(app, command, model);
                self.reading(owner, command, Seat::Keys, available) == Some(true)
            }
        }
    }

    /// Whether a command of the page gives the page the keys back before it runs from the list.
    fn leaves_the_list(&self, command: Command) -> bool {
        let either = keys::entry_of(command).place == CommandPlace::PageOrList;
        self.stack().keys() == Layer::Column(Column::Threads) && either && !keeps_the_list(keys::entry_of(command))
    }

    /// The pane across that edge of the one that has the keys, and past the panes' own edge the column on that side:
    /// the projects list, which shows for it, and the details, which take the keys only where a row of theirs does
    /// something.
    fn focus_to(&self, toward: PaneDirection) -> Option<Focus> {
        if self.stack().covered() {
            return match (self.stack().keys(), toward) {
                (Layer::Column(Column::Threads), PaneDirection::Right) if !self.list.asks_the_user() => {
                    Some(Focus::Panes(PaneDirection::Left))
                }
                (Layer::Column(Column::Details), PaneDirection::Left) => Some(Focus::Panes(PaneDirection::Right)),
                _ => None,
            };
        }
        match (self.laid.beside(self.panes.keys(), toward), toward) {
            (Some(pane), _) => Some(Focus::Pane(pane)),
            (None, PaneDirection::Left) if !self.starting() => Some(Focus::List),
            (None, PaneDirection::Right) if self.columns.details > 0 && self.details.takes_keys() => {
                Some(Focus::Details)
            }
            _ => None,
        }
    }

    /// A thread without a project is one whose project is its daemon's scratch folder.
    fn alone(&self) -> bool {
        self.page.shown.alone(self.on, &self.daemons, &self.list)
    }

    fn run(&mut self, app: &App, command: Command) {
        let owner = keys::entry_of(command).owner;
        // Found before the list goes, where [`Screen::works`] found it available.
        let instance = self.instance(owner, command, Seat::Keys);
        let had_keys = self.stack().companion();
        if self.leaves_the_list(command) {
            self.reveal(app);
        }
        if self.shows_list_first(command) {
            self.show_list(app);
        }
        match (owner, instance) {
            (Owner::Shell, _) => self.shell_run(app, command, had_keys),
            (_, Some(instance)) => {
                self.act_in(app, &instance, |feature, cx| feature.run(app, command, cx));
            }
            (_, None) => {}
        }
    }

    /// The layout's, which is the shell's own.
    fn shell_works(&self, app: &App, command: Command) -> bool {
        match command {
            Command::Quit => !self.stack().in_terminal(),
            Command::Palette => self.stack().dialog() != Some(DialogKind::Search),
            Command::Keys => self.stack().dialog() != Some(DialogKind::Keys),
            Command::PreviousAgents => {
                let previous = || self.agents_of().is_some_and(|(_, agents)| !agents.previous.is_empty());
                self.columns.details > 0 && previous()
            }
            command if command.cycles() => {
                !self.starting() && self.stack().panes_have_the_screen() && self.destination(command).is_some()
            }
            Command::Back | Command::Forward => !self.starting() && self.destination(command).is_some(),
            Command::ThreadActionsCurrent => self.shown_id().is_some_and(|thread| self.list.has_row(thread)),
            Command::Threads => self.stack().place() == CommandPlace::List || !self.starting(),
            Command::ThreadsColumn | Command::DetailsColumn => true,
            Command::Jump(row) => !self.starting() && self.can_jump(row),
            Command::Focus(toward) => self.focus_to(toward).is_some(),
            _ => self.pane_works(app, command),
        }
    }

    /// `had_keys` is the pane that had the keys when it was run, before the list gave them back.
    fn shell_run(&mut self, app: &App, command: Command, had_keys: Option<Companion>) {
        match command {
            Command::Quit => self.request_quit(app),
            Command::Palette => self.show_search(app, DialogKind::Search),
            Command::Keys => self.show_search(app, DialogKind::Keys),
            Command::PreviousAgents => {
                self.previous_agents = if self.previous_open() { None } else { self.shown_id() };
                self.marks.all(app);
            }
            Command::Back | Command::Forward => self.step(app, command == Command::Back),
            command if command.cycles() => match self.destination(command) {
                Some(Spot::Project(project)) => self.resume_project(app, project),
                Some(Spot::Thread(thread)) => self.open(app, thread),
                _ => {}
            },
            Command::Threads if self.stack().place() == CommandPlace::List => self.reveal(app),
            Command::Threads => self.show_list(app),
            Command::ThreadsColumn => self.toggle_column(app, Column::Threads),
            Command::DetailsColumn => self.toggle_column(app, Column::Details),
            Command::Jump(_) => {
                let choice = self.destination(command).and_then(Spot::choice);
                self.list_chose(app, choice);
            }
            Command::ThreadActionsCurrent => {
                if let Some(thread) = self.shown_id() {
                    self.show_list(app);
                    // The list scrolls as it first draws with the keys, and the menu then opens beside the row there.
                    self.flush(app);
                    if self.list.mark(thread) {
                        self.run(app, Command::ThreadActions);
                        self.cover.set_acting(self.list.asks_the_user());
                    }
                }
            }
            Command::Focus(toward) => match self.focus_to(toward) {
                Some(Focus::List) => self.show_list(app),
                Some(Focus::Pane(pane)) => self.keys_to(app, pane),
                Some(Focus::Panes(edge)) => self.enter_panes(app, edge),
                Some(Focus::Details) => {
                    self.details.mark();
                    self.cover_column(app, Column::Details);
                }
                None => {}
            },
            _ => self.run_pane(app, command, had_keys),
        }
    }

    fn shell_title(&self, command: Command) -> &'static str {
        match command {
            Command::PreviousAgents if self.previous_open() => "Hide previous agents",
            Command::Threads if self.stack().place() == CommandPlace::List => "Hide projects",
            Command::ThreadsColumn if !self.interface.shows(Column::Threads) => "Show projects column",
            Command::DetailsColumn if !self.interface.shows(Column::Details) => "Show details column",
            command => keys::entry_of(command).title,
        }
    }

    /// Whether the command is the list's and offered over the page, where the list shows first and then runs it.
    fn shows_list_first(&self, command: Command) -> bool {
        let entry = keys::entry_of(command);
        entry.owner == Owner::List && entry.from_page && self.stack().place() == CommandPlace::Page
    }

    /// The word the page names the command's key by, as what the page shows of the command's owner says.
    fn names(&self, app: &App, command: Command) -> Option<&'static str> {
        let owner = keys::entry_of(command).owner;
        let hint = |feature: &dyn Feature, model: &Model| feature.hint(app, command, model);
        self.reading(owner, command, Seat::Page, hint).flatten()
    }

    fn model(&self) -> Model<'_> {
        Model::new(&self.daemons, self.on, self.shown_id(), true, self.alone(), &*self.now).standing(self.standing())
    }

    fn standing(&self) -> Standing {
        Standing { starting: self.starting(), listed: self.listed() }
    }

    fn listed(&self) -> Option<Listed> {
        let shows = |archive| if archive { Listed::Archive } else { Listed::Projects(self.list.chosen_project()) };
        (self.stack().place() == CommandPlace::List).then(|| shows(self.list.shows_archive()))
    }

    fn page_conversation(&self) -> Option<Rc<RefCell<Conversation>>> {
        match &*self.page.shown {
            PageContents::Thread(conversation) => Some(conversation.clone()),
            PageContents::New(_) => None,
        }
    }

    /// The feature that answers for `owner`'s `command`, as the keys or the page have them.
    fn instance(&self, owner: Owner, command: Command, seat: Seat) -> Option<Instance> {
        let page = || Some(Instance::Conversation(Rc::downgrade(&self.page_conversation()?)));
        // A pane answers only for the commands whose keys reach it, which the page otherwise answers for.
        let pane = || {
            let pane = self.stack().keyed_companion()?;
            let reaches = self.companions.get(pane).is_some_and(|shown| Reaches::of(shown).pane(command));
            reaches.then(|| self.companions.opened(pane).map(Instance::Pane)).flatten()
        };
        match (owner, seat) {
            (Owner::Shell, _) => None,
            // The page's conversation takes one that takes the keyboard only where the page will have the keys.
            (Owner::Conversation, Seat::Keys) => {
                let page_keyed = self.stack().keyed_companion().is_none() || !keys::entry_of(command).takes_keys;
                pane().or_else(|| page().filter(|_| page_keyed))
            }
            (Owner::Conversation, Seat::Page) => page(),
            (Owner::Pane, _) => pane(),
            (Owner::List, _) => Some(Instance::List),
            (Owner::MessageBox, Seat::Keys) if matches!(command, Command::Image | Command::OpenImage) => {
                pane().or(Some(Instance::MessageBox))
            }
            (Owner::MessageBox, _) => Some(Instance::MessageBox),
            (Owner::Dialog(kind), _) => Some(Instance::Dialog(kind)),
        }
    }

    /// The machine of the thread the feature acts on, and the pane it shows in. `None` once it is gone, as a
    /// conversation is once the page shows another.
    fn placing(&self, instance: &Instance) -> Option<(Machine, Option<Companion>)> {
        match instance {
            Instance::Conversation(conversation) => {
                let page = self.page_conversation()?;
                Rc::ptr_eq(&page, &conversation.upgrade()?).then_some((self.on, None))
            }
            Instance::Pane(opened) => {
                self.companions.there(*opened)?;
                let companion = opened.companion;
                let on = companion.beside().map_or(self.on, |thread| thread.machine);
                Some((on, self.panes.shows(companion).then_some(companion)))
            }
            Instance::List | Instance::MessageBox | Instance::Dialog(_) => Some((self.on, None)),
        }
    }

    /// Whether the feature `instance` names has the keys, with nothing covering it. None has while the screen asks a
    /// question of its own, so that none takes the keyboard back from it: a terminal tells its programs each time.
    fn has_keys(&self, instance: &Instance) -> bool {
        if self.confirming.asks() {
            return false;
        }
        let keys = self.stack().pane();
        match instance {
            Instance::Conversation(conversation) => {
                let keyed = match keys {
                    Some(Pane::Thread) => self.page_conversation(),
                    Some(Pane::Companion(Companion::Child(id))) => self.child(id).cloned(),
                    _ => None,
                };
                keyed.zip(conversation.upgrade()).is_some_and(|(keyed, asked)| Rc::ptr_eq(&keyed, &asked))
            }
            Instance::Pane(opened) => {
                keys == Some(Pane::Companion(opened.companion))
                    && self.companions.opened(opened.companion) == Some(*opened)
            }
            Instance::List => self.stack().place() == CommandPlace::List,
            Instance::MessageBox => keys == Some(Pane::Thread),
            Instance::Dialog(kind) => self.stack().keys() == Layer::Dialog(*kind),
        }
    }

    /// `None` where the owner is not there to answer: no conversation shown, or a pane without the keys.
    fn reading<R>(
        &self,
        owner: Owner,
        command: Command,
        seat: Seat,
        read: impl FnOnce(&dyn Feature, &Model) -> R,
    ) -> Option<R> {
        let instance = self.instance(owner, command, seat)?;
        let (on, _) = self.placing(&instance)?;
        let model = Model::new(&self.daemons, on, self.shown_id(), self.has_keys(&instance), self.alone(), &*self.now)
            .standing(self.standing());
        match &instance {
            Instance::Conversation(conversation) => Some(read(&*conversation.upgrade()?.borrow(), &model)),
            Instance::Pane(opened) => self.companions.there(*opened).map(|pane| read(pane, &model)),
            Instance::List => Some(read(&self.list, &model)),
            Instance::MessageBox => Some(read(&self.page.message_box, &model)),
            Instance::Dialog(kind) => Some(read(self.dialogs.borrow().get(*kind), &model)),
        }
    }

    /// Lends the feature a context, carries out what it asked of the screen, and marks what it shows to be drawn again.
    fn act_in(&mut self, app: &App, instance: &Instance, act: impl FnOnce(&mut dyn Feature, &mut dyn Context)) -> bool {
        self.lend_to(app, instance, |feature, cx| {
            act(feature, cx);
            true
        })
    }

    /// As [`Screen::act_in`], marking what the feature shows only where `act` says it changed.
    fn lend_to(
        &mut self,
        app: &App,
        instance: &Instance,
        act: impl FnOnce(&mut dyn Feature, &mut dyn Context) -> bool,
    ) -> bool {
        let Some((on, _)) = self.placing(instance) else { return false };
        let (shown, has_keys, standing, alone) =
            (self.shown_id(), self.has_keys(instance), self.standing(), self.alone());
        let mut cx = Lent::new(&mut self.daemons, on, shown, has_keys, alone, &*self.now).standing(standing);
        let drew = match instance {
            Instance::Conversation(conversation) => {
                conversation.upgrade().map(|conversation| act(&mut *conversation.borrow_mut(), &mut cx))
            }
            Instance::Pane(opened) => self.companions.there_mut(*opened).map(|pane| act(pane, &mut cx)),
            Instance::List => Some(act(&mut self.list, &mut cx)),
            Instance::MessageBox => Some(act(&mut self.page.message_box, &mut cx)),
            Instance::Dialog(kind) => Some(act(self.dialogs.borrow_mut().get_mut(*kind), &mut cx)),
        };
        let asks = cx.done();
        self.carry_out(app, instance, asks);
        let Some(drew) = drew else { return false };
        if !drew {
            return true;
        }
        match instance {
            Instance::List => self.list_changed(app),
            Instance::Dialog(kind) if self.stack().dialog() == Some(*kind) => self.marks.over(app),
            Instance::Dialog(_) => {}
            Instance::Pane(opened) => self.marks.pane(app, opened.companion),
            Instance::Conversation(_) | Instance::MessageBox => self.marks.page(app),
        }
        true
    }

    /// Lends the list a context and carries out what it asked of the screen.
    fn list_acts<R>(&mut self, app: &App, act: impl FnOnce(&mut List, &mut dyn Context) -> R) -> R {
        let (shown, has_keys, standing, alone) =
            (self.shown_id(), self.has_keys(&Instance::List), self.standing(), self.alone());
        let mut cx = Lent::new(&mut self.daemons, self.on, shown, has_keys, alone, &*self.now).standing(standing);
        let made = act(&mut self.list, &mut cx);
        let asks = cx.done();
        self.carry_out(app, &Instance::List, asks);
        made
    }

    /// Lends the message box a context as it takes what is typed in it or what it asked for, and marks the page.
    fn box_acts(&mut self, app: &App, act: impl FnOnce(&mut MessageBox, &mut dyn Context)) {
        let (shown, has_keys, standing, alone) =
            (self.shown_id(), self.has_keys(&Instance::MessageBox), self.standing(), self.alone());
        let mut cx = Lent::new(&mut self.daemons, self.on, shown, has_keys, alone, &*self.now).standing(standing);
        act(&mut self.page.message_box, &mut cx);
        let asks = cx.done();
        self.carry_out(app, &Instance::MessageBox, asks);
        self.marks.page(app);
    }

    /// `from` is the feature that asked.
    fn carry_out(&mut self, app: &App, from: &Instance, asks: Vec<Ask>) {
        for ask in asks {
            match ask {
                Ask::Close => match from {
                    Instance::Dialog(kind) if self.stack().dialog() == Some(*kind) => self.put_away(app),
                    Instance::Pane(opened) if self.companions.opened(opened.companion) == Some(*opened) => {
                        self.close_itself(app, opened.companion);
                    }
                    _ => {}
                },
                Ask::Providers(on) => self.providers(app, on, false),
                Ask::Cover(kind) => self.cover(app, kind),
                Ask::Open(id) => self.open(app, id),
                Ask::Show(id) => {
                    if let Some(thread) = self.daemons.copy(id) {
                        self.show_thread(app, id.machine, thread);
                    }
                }
                Ask::Follow { target, elsewhere } => self.follow(app, target, elsewhere, from.beside()),
                Ask::Find => self.open_find(app, None, None),
                Ask::Refer { thread, title } => {
                    self.daemons.refer_to_thread(self.page.draft_of(self.on), thread.id, title);
                    self.keys_to(app, Pane::Thread);
                }
                Ask::Note(note) => {
                    self.note(note);
                    self.marks.page(app);
                }
                Ask::Typed => {
                    self.mark_editing(app);
                    self.follow_box(app, false);
                    self.marks.panes(app);
                }
                Ask::Hear(ticket, machine) => {
                    self.asked.expect(ticket, PendingRequest::Heard { by: from.clone(), from: machine });
                }
                Ask::Run(command) if matches!(from, Instance::Dialog(DialogKind::Search)) => {
                    self.run_searched(app, command);
                }
                Ask::Run(command) => {
                    let anywhere = keys::entry_of(command).place == CommandPlace::Anywhere;
                    if !self.stack().panes_have_the_screen() && !anywhere {
                        self.reveal(app);
                    }
                    if self.works(app, command) {
                        self.run(app, command);
                    }
                }
                Ask::ResumeProject(project) => self.resume_project(app, project),
                Ask::Found { thread, find } => self.open_found(app, thread, find),
                Ask::New { machine, folder, text } => self.new_with(app, machine, folder, text),
                Ask::OpenDialog(open) => {
                    let kind = open.kind();
                    if self.stack().dialog() != Some(kind) {
                        self.cover(app, kind);
                    }
                    self.drive(app, kind, |dialogs, _| dialogs.open(open));
                }
                Ask::Leave { thread, to } => self.go_on(app, thread, to),
                Ask::Tell(thread, said) => {
                    self.tell(thread, &said);
                    self.marks.page(app);
                }
                Ask::Forget(started_by) => self.forget(started_by),
                Ask::Enter(project) => self.enter(app, project),
                Ask::ChooseDefaults(project) => self.show_defaults(app, project),
                Ask::Say(SaidIn::List, said) => {
                    self.list.tell(said);
                    self.list_changed(app);
                }
                Ask::Removed(named) => {
                    self.list.removed(&named);
                    self.marks.list(app);
                }
                Ask::Say(SaidIn::Settings, said) if self.stack().dialog() == Some(DialogKind::Settings) => {
                    self.dialogs.borrow_mut().settings.tell(&said);
                    self.marks.over(app);
                }
                Ask::Say(SaidIn::Settings, said) => {
                    self.note(said);
                    self.marks.page(app);
                }
                Ask::Directive { thread, command, text, from_box } => {
                    if thread != self.shown_id() {
                        self.note("The thread changed. Choose the action again.".to_owned());
                    } else if let Some(reason) = crate::slash::reason(command, &self.model()) {
                        self.note(reason.to_owned());
                    } else if let Some(id) = thread {
                        match self.daemons.send_command(id, text) {
                            Ok(sent) => {
                                if command == Command::Handoff {
                                    self.handoffs.insert(id, sent);
                                }
                                if from_box {
                                    self.clear_command(app);
                                }
                            }
                            Err(error) => self.note(format!("Cannot send the command: {error}")),
                        }
                    } else {
                        self.start_new(app, false, Some((text, from_box)));
                    }
                    self.marks.page(app);
                }
                Ask::Start { then_new } => self.start_new(app, then_new, None),
                Ask::UseProject => self.use_project(),
                Ask::ClearNotes => self.page.notes.clear(),
                Ask::Rename { thread, title } => self.list_acts(app, |list, cx| list.rename_thread(thread, title, cx)),
                Ask::NewHere => self.new_in_project(app),
                Ask::ConfirmDiscardDraft => self.confirm_discard_draft(app),
                Ask::Confirm(confirmation) => self.confirm_for(app, from, confirmation),
                Ask::DiscardDraft => self.discard_draft(app),
                Ask::Reopen => self.reopen(),
                Ask::ShowWorktree(on) => self.page.choice.show(on, &self.page.message_box.message),
                Ask::MoveNew { machine, folder } => self.move_new(app, machine, folder),
                Ask::OpenPane(companion) => self.open_pane(app, companion),
                Ask::StopHearing(ticket) => self.stop_hearing(ticket),
            }
        }
        if self.page.unmarked_changed(&self.model()) {
            self.marks.page(app);
        }
    }

    /// Every feature there is: the page's conversation, its message box, the list, each pane open, then each dialog. A
    /// side chat's or a child's conversation is reached through its pane.
    fn instances(&self) -> Vec<Instance> {
        let page = self.page_conversation().map(|conversation| Instance::Conversation(Rc::downgrade(&conversation)));
        let panes = self.companions.every().into_iter().filter_map(|companion| self.companions.opened(companion));
        page.into_iter()
            .chain([Instance::MessageBox, Instance::List])
            .chain(panes.map(Instance::Pane))
            .chain(DialogKind::every().map(Instance::Dialog))
            .collect()
    }

    /// Before anything is drawn: the library follows what the screen shows, and each view draws again what moved of
    /// what it draws from, as T3 Code's components render again when what they read of its store changes. Nothing
    /// here decides for a view whether it moved: a view's own comparison is the only one, as what moved may be the
    /// screen's own (the page, a pane, the dialog on top, what has the keys) with nothing moved in the library.
    fn refresh(&mut self, app: &App) {
        self.finish_handoffs(app);
        self.reopen_due(app);
        self.daemons.show(self.shown());
        self.views_catch_up(app);
        self.refresh_search(app);
    }

    /// Each view draws again what moved of what it draws from.
    fn views_catch_up(&mut self, app: &App) {
        self.apply_preferences(app);
        self.cells = app.session().cell_aspect();
        self.show_children(app);
        self.show_drafts(app);
        for instance in self.instances() {
            self.lend_to(app, &instance, |feature, cx| feature.refresh(app, cx));
        }
        self.refresh_destinations(app);
        self.page_moved(app);
        self.offer_checkout(app);
        // What the page and a dialog draw from is more than any one part with a revision of its own, so they draw again
        // whenever anything moved.
        let revision = self.daemons.revision();
        if mem::replace(&mut self.page_drawn, revision) != revision {
            self.marks.page(app);
            if self.stack().dialog().is_some() {
                self.marks.over(app);
            }
        }
    }

    /// A pending briefing still needs the source's events after the user leaves its page.
    fn shown(&self) -> Shown {
        let page = self.shown_id().map_or(daemons::Page::New(self.on), daemons::Page::Thread);
        Shown {
            page,
            answering: self.answers.owners(&self.daemons),
            panes: self.companions.children().keys().chain(self.handoffs.keys()).copied().collect(),
        }
    }

    /// What the page draws of the library beyond its views, each against what it last drew: notes that waited on the
    /// folder's Git standing go once it no longer says so, a new thread whose project went is put away, the shown
    /// thread's children ask on its page, and the shown thread is seen.
    fn page_moved(&mut self, app: &App) {
        self.mark_editing(app);
        self.refresh_new_thread(app);
        self.ask_delegated(app);
        self.visit();
    }

    /// The requests of the unended tasks under the thread shown, which it asks on its page.
    fn ask_delegated(&mut self, app: &App) {
        let PageContents::Thread(conversation) = &*self.page.shown else { return };
        let conversation = conversation.clone();
        let Some(shown) = self.shown_id() else { return };
        let mut delegated = Vec::new();
        let mut private = None;
        for id in self.daemons.delegated(shown) {
            let at = ThreadAt::new(shown.machine, id);
            if !self.daemons.follows(at) {
                continue;
            }
            let Some(child) = self.daemons.thread(at) else { continue };
            if let Some(item) = conversation::asking(&child) {
                let title = child.title().into_owned();
                delegated.push(DelegatedRequest { thread: id, title, item: item.clone(), turn: child.running_turn });
            } else if private.is_none()
                && let Some(request) = &child.private_request
            {
                let title = format!("{} · {}", child.title(), request.prompt.title);
                private = Some(conversation::DelegatedPrivate { thread: id, id: request.id, title });
            }
        }
        conversation.borrow_mut().set_delegated(app, delegated, private);
    }

    /// Each box on screen shows what the library holds of its draft where that moved since the screen last looked:
    /// what the library put back, or took once the thread took it. What the user types goes to the draft as it is
    /// typed, so that it never moves the draft from what the box shows.
    fn show_drafts(&mut self, app: &App) {
        let of = self.page.draft_of(self.on);
        let draft = self.daemons.unsent().draft(of).shown();
        // A box not yet looked at is set to what the library holds, which may have moved since the box was made.
        if self.drafts_shown.get(&of).is_none_or(|shown| *shown != draft) {
            self.show_draft(app, of);
        }
        let side_chats = self.companions.children().iter().filter(|(_, pane)| pane.is_side_chat());
        let mut shown: HashMap<DraftOf, String> = side_chats
            .map(|(id, _)| (DraftOf::Thread(*id), self.daemons.unsent().draft(DraftOf::Thread(*id)).shown()))
            .collect();
        for (of, draft) in &shown {
            if self.drafts_shown.get(of).is_none_or(|before| before != draft) {
                self.show_draft(app, *of);
            }
        }
        shown.insert(of, draft);
        self.drafts_shown = shown;
    }

    /// Gives what came back under `ticket` to the feature `by` that asked, wherever the keys are.
    fn heard_by(
        &mut self,
        app: &App,
        by: &Instance,
        ticket: Ticket,
        machine: Machine,
        answer: feature::Answer,
    ) -> bool {
        let hear = |feature: &mut dyn Feature, cx: &mut dyn Context| feature.heard(app, ticket, machine, answer, cx);
        self.act_in(app, by, hear)
    }

    /// Before the editor types a paste, either box can take it as an attachment.
    fn listen_for_paste(&self, message: &Textarea, side: Option<ThreadAt>) {
        let this = self.this.clone();
        message.on_paste(move |cx, text| {
            let Some(screen) = this.upgrade() else { return };
            let mut screen = screen.borrow_mut();
            let of = side.map_or_else(|| screen.page.draft_of(screen.on), DraftOf::Thread);
            if screen.held() || screen.paste(cx.app(), of, text) {
                cx.prevent_default();
                cx.stop_propagation();
            }
        });
    }

    fn paste(&mut self, app: &App, of: DraftOf, text: &str) -> bool {
        let draft = self.daemons.unsent().draft(of);
        if draft.edit.is_some() {
            return false;
        }
        // A terminal's paste carries only text, so with an image on the clipboard some send an empty paste.
        if text.is_empty() {
            attach::clip(app, of);
            return true;
        }
        let files = match attach::pasted(text, &draft.files, self.home.as_deref()) {
            PasteOutcome::Text => return false,
            PasteOutcome::Files(files) => Ok(files),
            PasteOutcome::Long(file) => Ok(vec![file]),
            PasteOutcome::Refused(why) => Err(why),
        };
        drop(draft);
        self.attach(app, of, files);
        true
    }

    fn attach(&mut self, app: &App, of: DraftOf, files: Result<Vec<Upload>, String>) {
        match files {
            Ok(files) => {
                self.daemons.attach_files(of, files);
                if let DraftOf::Thread(id) = of
                    && self.shown_id() != Some(id)
                {
                    return self.marks.pane(app, Companion::Child(id));
                }
            }
            Err(why) => self.note(why),
        }
        self.marks.page(app);
    }

    fn typed(&mut self, app: &App) {
        self.page_acts(app, |page, around| page.typed(true, around));
        self.marks.page(app);
    }

    fn follow_box(&mut self, app: &App, edited: bool) {
        self.follow_menu(app, edited);
        self.marks.page(app);
    }

    fn follow_menu(&mut self, app: &App, edited: bool) {
        self.page_acts(app, |page, around| page.follow_menu(edited, around));
    }

    fn draw_page(&mut self, app: &App) {
        let detailed = self.say_details(app);
        self.detailed.set(detailed);
        let facts = self.page_facts(app, detailed);
        let (shown, alone, standing) = (self.shown_id(), self.alone(), self.standing());
        let model = Model::new(&self.daemons, self.on, shown, true, alone, &*self.now).standing(standing);
        self.page.draw(app, &model, &facts);
        self.draw_terminals(app);
    }

    /// What the page draws from that only the screen knows.
    fn page_facts(&self, app: &App, detailed: bool) -> PageFacts {
        let works = |command| self.works(app, command);
        let bindings = self.keys.borrow();
        let on_button = keys::COMMANDS.iter().filter(|entry| entry.placed == Placed::Button);
        let halts = on_button.map(|entry| entry.command).find(|command| self.names(app, *command).is_some());
        let named = self.page.named_commands().chain(halts);
        let keys = named
            .filter_map(|command| Some((command, bindings.key_of(command, works)?)))
            .chain(self.action_key(app, Command::Review).map(|key| (Command::Review, key)))
            .collect();
        // Under a dialog, the key reaches no page.
        let reached = |command| bindings.key_of(command, works).filter(|_| self.stack().dialog().is_none());
        let shown = self.shown_id();
        // As T3 Code's thread says its side chat waits: one whose pane is not on screen asks nowhere to be seen.
        let listed = self.list.read();
        let family = self.list.family();
        let children = shown.map(|at| family.children_activity(&listed, at)).unwrap_or_default();
        let side_chats = shown.map(|shown| listed.side_chats(shown)).unwrap_or_default();
        let asking = |(id, summary): &(ThreadAt, &ThreadSummary)| {
            listed.activity_current(id.machine)
                && summary.state == ThreadState::Asking
                && self.laid.area(Pane::Companion(Companion::Child(*id))).is_none()
        };
        let (title, project) = match &*self.page.shown {
            PageContents::Thread(conversation) => {
                let conversation = conversation.borrow();
                let thread = conversation.thread();
                (self.list.titled(self.on, &thread), self.list.on(self.on).project_title(thread.project))
            }
            PageContents::New(_) => {
                let folder = self.daemons.unsent().new_thread().folder.clone();
                let project = listed.project_in(self.on, &folder).map(|project| project.id);
                (String::new(), project.and_then(|project| self.list.on(self.on).project_title(project)))
            }
        };
        let keyed = match self.stack().keys() {
            _ if self.stack().pane() == Some(Pane::Thread) => Keyed::Here,
            Layer::Column(Column::Details) => Keyed::Elsewhere(details::HINTS.to_vec()),
            _ => Keyed::Elsewhere(Vec::new()),
        };
        PageFacts {
            keys,
            halts,
            keyed,
            lit: self.panes.keys() == Pane::Thread,
            covered: self.thread_covered(),
            title,
            project,
            awaiting_projects: self.awaiting_projects(),
            asking: Asking {
                threads: self.list.asking_besides(shown, &family),
                side_chats: side_chats.iter().filter(|chat| asking(chat)).count(),
                threads_key: reached(Command::Threads),
                side_chats_key: reached(Command::Agents),
            },
            child: children.source.and_then(|(at, kind)| {
                let child = listed.threads.get(&at)?;
                let name = if child.title.is_empty() { &child.agent } else { &child.title };
                use lithium_client::family::ActivityKind;
                let reason = match kind {
                    ActivityKind::TerminalOpen => "terminal open",
                    ActivityKind::TerminalWorking | ActivityKind::TerminalBlocked => {
                        let terminal = crate::terminal::label(*child.activity.terminals.first()?);
                        return Some((at.machine, format!("{terminal} · {name}")));
                    }
                    ActivityKind::Asking => "asking",
                    ActivityKind::Unconfirmed => "status unknown",
                    ActivityKind::Waiting => child.activity.waiting_on.as_deref().unwrap_or("waiting"),
                    ActivityKind::Working => "working",
                    ActivityKind::Running => {
                        child.activity.commands.first().map_or("command running", |c| &c.description)
                    }
                };
                Some((at.machine, format!("{reason} · {name}")))
            }),
            down: self.daemons.down(self.on),
            not_listed: self.list.not_listed(app),
            updates: self.dialogs.borrow().settings.updates.unseen(),
            detailed,
        }
    }

    /// Says whether the details said all the session row would, so the row is drawn only where they did not and the
    /// limits stay in view.
    fn say_details(&self, app: &App) -> bool {
        if self.columns.details == 0 {
            return false;
        }
        let conversation = match &*self.page.shown {
            PageContents::Thread(conversation) => Some(conversation.borrow()),
            PageContents::New(_) => None,
        };
        let thread = conversation.as_ref().map(|conversation| conversation.thread());
        let offered = self.offered(self.on);
        let said = details::DetailsContent {
            thread: thread.as_deref(),
            current: self.model().reachable(),
            runs_on: self.page.runs_on(app, &self.model()).map(|runs_on| (runs_on.model_and_options(), runs_on.mode)),
            agents: self.agents_of().map(|(_, agents)| agents).unwrap_or_default(),
            accounts: self
                .shown_agent()
                .zip(offered.as_ref())
                .map(|(agent, offered)| offered.provider_accounts(&agent))
                .unwrap_or_default(),
            now: (self.now)(),
            turn: self.turn,
            previous_open: self.previous_open(),
            skills: conversation.as_ref().filter(|_| self.interface.shows_loaded_skills()).map(|c| c.skills()),
            panes: self.panes_said(),
        };
        self.details.draw(app, &said)
    }

    fn count_running(&mut self, app: &App) {
        for (_, conversation) in self.children_shown() {
            conversation.borrow().tick(app);
        }
        let PageContents::Thread(conversation) = &*self.page.shown else { return };
        let conversation = conversation.clone();
        let conversation = conversation.borrow();
        conversation.tick(app);
        if conversation.thread().tasks.iter().all(|task| task.ended.is_some() || task.started.is_none()) {
            return;
        }
        drop(conversation);
        if self.stack().dialog() == Some(DialogKind::Agents) {
            self.marks.over(app);
        } else if self.page_shows() && self.say_details(app) != self.detailed.get() {
            self.marks.page(app);
        }
    }

    /// Changes only the turning marks: those in the list without drawing its rows again, and the details' by drawing
    /// them again only while they show one.
    fn spin(&mut self, app: &App) {
        self.host_status.refresh(app, &self.daemons);
        self.turn = self.turn.wrapping_add(1);
        if let Some(conversation) = self.page_conversation() {
            conversation.borrow().spin(self.turn);
        }
        for (_, conversation) in self.children_shown() {
            conversation.borrow().spin(self.turn);
        }
        if self.threads_show() {
            self.list.spin(self.turn);
        }
        if self.details.spins() && self.page_shows() && self.say_details(app) != self.detailed.get() {
            self.marks.page(app);
        }
        // The terminal says how large its cells are a moment after the interface starts and after each resize, and
        // OpenTUI tells nobody that it has.
        if app.session().cell_aspect() != self.cells {
            self.marks.refresh(app);
        }
    }

    /// Leaves the rest of the page as it is, unless the session row appears or disappears, which changes how the page
    /// shares its rows.
    fn age(&mut self, app: &App) {
        // Its resets draw nearer and its age grows as the session row's do.
        if self.stack().dialog() == Some(DialogKind::Usage) {
            self.marks.over(app);
        }
        if !self.page_shows() {
            return;
        }
        if self.say_details(app) != self.detailed.get() || self.page.age(app, &self.model(), self.detailed.get()) {
            self.marks.page(app);
        }
    }

    fn reachable(&self) -> bool {
        self.daemons.up(self.on) && self.shown_id().is_none_or(|id| self.daemons.follows(id))
    }

    fn up(&self, machine: Machine) -> bool {
        self.daemons.up(machine)
    }

    fn shown_id(&self) -> Option<ThreadAt> {
        self.page.shown_id(self.on)
    }

    fn previous_open(&self) -> bool {
        self.previous_agents.is_some_and(|thread| Some(thread) == self.shown_id())
    }

    fn conversation_of(&self, id: ThreadAt) -> Option<Rc<RefCell<Conversation>>> {
        match &*self.page.shown {
            PageContents::Thread(conversation) if self.shown_id() == Some(id) => Some(conversation.clone()),
            _ => None,
        }
    }

    /// The conversation shown marks the waiting message its draft edits, if any.
    fn mark_editing(&mut self, app: &App) {
        let Some(id) = self.shown_id() else { return };
        let editing = self.daemons.unsent().draft(DraftOf::Thread(id)).edit.as_ref().map(|edit| edit.message);
        if let PageContents::Thread(conversation) = &*self.page.shown {
            conversation.borrow_mut().set_editing(app, editing);
        }
    }

    fn show_list(&mut self, app: &App) {
        let (folder, _, project) = self.here();
        self.list.choose(&self.list_here(&folder, project));
        self.cover_column(app, Column::Threads);
    }

    fn frame(&mut self, app: &App) {
        let (width, height) = app.size();
        let listing = self.stack().column() == Some(Column::Threads);
        self.columns = self.share(app, self.panes.zoomed());
        if self.stack().keys() == Layer::Column(Column::Details) && self.columns.details == 0 {
            return self.reveal(app);
        }
        self.laid = frame::lay_out(&self.panes, self.columns.middle, height);
        let beside = self.columns.threads > 0;
        let thread = self.laid.area(Pane::Thread).unwrap_or_default();
        // A companion that covers the thread's pane leaves it its bar and its session row.
        self.page.view.position(Edge::Left, thread.x).position(Edge::Top, thread.y);
        self.page.place(thread.width, if self.thread_covered() { height } else { thread.height }, thread.height);
        self.place_companions(height);
        self.beside.set(self.columns.details, height);
        let dialog = self.stack().dialog();
        let welcome = dialog == Some(DialogKind::Welcome) && self.dialogs.borrow().welcome.first_launch();
        self.details.view.width(self.columns.details).visible(self.columns.details > 0 && !welcome);
        self.threads.set(if beside { self.columns.threads } else { width }, height);
        self.list.set_column(beside);
        self.list.view.width(self.threads.width()).visible((beside || listing) && !welcome);
        self.main.visible((beside || !listing) && !welcome);
        let placement = match dialog {
            Some(DialogKind::Keys) => dialog::Placement::Center,
            Some(DialogKind::Large) => dialog::Placement::FullScreen,
            _ => dialog::Placement::Top,
        };
        self.popup.fit(app, width, height, placement);
        self.popup.show(dialog.is_some());
        self.list.popup.fit(app, width, height, dialog::Placement::Top);
        // Every change to the panes is laid out here, so each is kept as it is made.
        self.keep_panes();
    }

    fn share(&self, app: &App, zoomed: bool) -> frame::Columns {
        let (width, height) = app.size();
        let (columns, rows) = frame::least(self.panes.tree());
        let together = self.panes.has_companions() && !zoomed && rows <= height;
        let wants = frame::WantedColumns {
            threads: self.interface.shows(Column::Threads),
            details: self.interface.shows(Column::Details),
            listing: self.stack().column() == Some(Column::Threads),
            panes: together.then_some(columns),
        };
        frame::share(width, wants)
    }

    /// What a pane zoomed gives way to, as the panes change.
    fn panes_room(&self, app: &App) -> (u16, u16) {
        (self.share(app, false).middle, app.size().1)
    }

    fn toggle_column(&mut self, app: &App, column: Column) {
        let columns = |shared: Columns| match column {
            Column::Threads => shared.threads,
            Column::Details => shared.details,
        };
        let (were, shows) = (columns(self.columns), self.interface.toggle(column));
        self.frame(app);
        let said = (columns(self.columns) == were).then(|| column_said(column, shows));
        self.page.notes.retain(|note| note.said != column_said(column, !shows));
        match (self.stack().keys(), said) {
            (Layer::Column(Column::Threads), Some(said)) => self.list.say(said),
            (Layer::Column(Column::Threads), None) => self.list.unsay(),
            (_, Some(said)) => self.note(said),
            (_, None) => {}
        }
        self.marks.all(app);
    }

    fn page_shows(&self) -> bool {
        match self.stack().column() {
            None | Some(Column::Details) => true,
            Some(Column::Threads) => self.columns.threads > 0,
        }
    }

    fn threads_show(&self) -> bool {
        self.columns.threads > 0 || self.stack().column() == Some(Column::Threads)
    }

    fn draw_list(&mut self, app: &App) {
        let (folder, _, project) = self.here();
        let here = self.list_here(&folder, project);
        if !self.threads_show() {
            self.list.take_here(&here);
            return;
        }
        self.list.ready(app, &here);
        let named = if self.stack().place() == CommandPlace::List { self.list_names(app) } else { Vec::new() };
        let model = Model::new(
            &self.daemons,
            self.on,
            self.shown_id(),
            self.has_keys(&Instance::List),
            self.alone(),
            &*self.now,
        )
        .standing(self.standing());
        self.list.draw(app, &named, &model);
    }

    /// What the list's keys line names, as each command's owner names it while the list has the keys.
    fn list_names(&self, app: &App) -> Vec<(Command, &'static str)> {
        let in_list = keys::COMMANDS.iter().filter(|entry| entry.placed == Placed::List);
        let named = in_list.filter_map(|entry| {
            let hint = |feature: &dyn Feature, model: &Model| feature.hint(app, entry.command, model);
            let word = self.reading(entry.owner, entry.command, Seat::Keys, hint).flatten();
            word.map(|word| (entry.command, word))
        });
        named.collect()
    }

    /// Only the conversation whose pane has the keys shows, and none under a dialog, so that the answer keys act only on
    /// a request seen where they are pressed.
    fn tell_showing(&self, app: &App) {
        let keys = self.stack().pane();
        if let PageContents::Thread(conversation) = &*self.page.shown {
            conversation.borrow_mut().set_showing(app, keys == Some(Pane::Thread));
        }
        for (id, pane) in self.companions.children().iter().filter(|(_, pane)| pane.is_side_chat()) {
            if let Some(conversation) = pane.conversation() {
                conversation.borrow_mut().set_showing(app, keys == Some(Pane::Companion(Companion::Child(*id))));
            }
        }
    }

    /// The column has the keys, and whatever showed over the page goes.
    fn cover_column(&mut self, app: &App, column: Column) {
        let (dialog, replaced) = self.cover.cover_column(column);
        self.tell_showing(app);
        if let Some(dialog) = dialog {
            self.hide(app, dialog);
        }
        if let Some(replaced) = replaced {
            self.hide_column(replaced);
        }
        app.blur();
        if column == Column::Threads {
            let (folder, _, project) = self.here();
            let here = self.list_here(&folder, project);
            self.list.show(&here);
        }
        self.frame(app);
        self.marks.list(app);
        self.marks.page(app);
        self.marks.panes(app);
    }

    fn clear_command(&mut self, app: &App) {
        self.daemons.type_into(self.page.draft_of(self.on), String::new());
        self.page.message_box.message.set_text("");
        self.follow_menu(app, false);
    }

    fn finish_handoffs(&mut self, app: &App) {
        use crate::handoff::Briefing;
        for (id, request) in self.handoffs.clone() {
            let Some(thread) = self.daemons.thread(id) else {
                self.handoffs.remove(&id);
                continue;
            };
            if self.daemons.unsettled(id) || thread.waiting.iter().any(|item| item.send_id == Some(request)) {
                continue;
            }
            let result = crate::handoff::briefing(&thread, request);
            if matches!(result, Briefing::Waiting) {
                continue;
            }
            self.handoffs.remove(&id);
            let Briefing::Ready(text) = result else {
                self.tell(id, "No briefing was completed. No new thread was started.");
                continue;
            };
            let project = self
                .list
                .on(id.machine)
                .project(thread.project)
                .map_or_else(|| thread.folder.clone(), |project| project.folder.clone());
            let (new, input) = crate::handoff::draft(&thread, project, text);
            let draft = self.list.park(Parked { machine: id.machine, new: Arc::new(new), input: Arc::new(input) });
            if self.shown_id() == Some(id)
                && !self.stack().covered()
                && self.stack().pane() == Some(Pane::Thread)
                && !self.daemons.unsent().holds(id)
            {
                self.open_draft(app, draft);
                self.note("Review the briefing before sending it to the new thread.".to_owned());
            } else {
                self.tell(id, "The briefing is ready in a new draft in the thread list.");
                self.list_changed(app);
            }
        }
    }

    fn machine_named(&self, app: &App, machine: Machine) -> Option<String> {
        self.machines.several().then(|| one_line(app, &self.machines.name(machine)))
    }

    /// Of a machine the group no longer has, whose dropped link the screen was told of first.
    fn went(&mut self, app: &App, machine: Machine) {
        let why = self.daemons.down(machine).map(|down| one_line(app, &down.reason)).unwrap_or_default();
        let shown = self.shown_id().filter(|id| id.machine == machine);
        let others = self.daemons.held_on(machine).into_iter().map(|id| ThreadAt::new(machine, id));
        let mut held: Vec<ThreadAt> = others.filter(|id| Some(*id) != shown).collect();
        held.extend(shown);
        for id in held {
            self.let_go(app, id, why.clone());
        }
        self.list.forget(app, machine, self.shown_id());
        if self.on == machine {
            let (listing, machines) = (
                self.stack().keys() == Layer::Column(Column::Threads),
                self.stack().dialog() == Some(DialogKind::Machines),
            );
            if self.show_home(app, None) {
                self.find_home(app);
                if machines {
                    self.cover(app, DialogKind::Machines);
                } else if listing {
                    self.show_list(app);
                }
            }
        }
        self.daemons.forget(machine);
        self.navigation.prune(machine);
        self.page.message_box.forget_machine(machine);
    }

    fn shown_agent(&self) -> Option<String> {
        self.model().agent()
    }

    fn selection(&self) -> Option<Selection> {
        self.model().selection()
    }

    fn offered(&self, machine: Machine) -> Option<DaemonOffer> {
        self.daemons.offered(machine)
    }

    /// The prompt goes back to the box, unless the thread was not rewound, when the reason is told.
    fn rewound(&mut self, app: &App, id: ThreadAt, prompt: String, refused: Option<&str>) {
        match refused {
            Some(reason) => self.tell(id, &format!("Not rewound: {reason}")),
            None => {
                let of = DraftOf::Thread(id);
                let draft = self.daemons.unsent().draft(of);
                let held = draft.shown();
                let text = if held.is_empty() { prompt } else { format!("{held}\n\n{prompt}") };
                self.daemons.type_into(of, text);
                self.show_draft(app, of);
            }
        }
        self.marks.page(app);
    }

    fn agents_of(&self) -> Option<(String, Lineage)> {
        let thread = self.page_conversation()?.borrow().thread();
        let lineage = Lineage::for_thread(&thread, self.on, &self.list.read(), &self.children(), (self.now)());
        Some((thread.title().into_owned(), lineage))
    }

    fn children(&self) -> ChildLocator {
        self.children_on(self.on)
    }

    fn children_on(&self, machine: Machine) -> ChildLocator {
        ChildLocator::new(machine, self.machines.clone(), self.daemons.models().clone())
    }

    /// As T3 Code reads by itself only while its window shows and the user has not been away.
    fn read_pull_requests_due(&mut self, app: &App) {
        let now = (self.now)();
        if !self.focused || self.away() {
            return;
        }
        for id in self.companions.pull_requests_due(now) {
            self.with_panes(app, |companions, around| companions.read_pull_request(app, id, around));
        }
    }

    fn away(&self) -> bool {
        (self.now)().saturating_sub(self.touched) >= pull_request::IDLE_AFTER
    }

    /// As T3 Code, on the user's return what was read a while before is read again.
    fn returned(&mut self, app: &App) {
        let now = (self.now)();
        for id in self.companions.pull_requests_stale(now) {
            self.with_panes(app, |companions, around| companions.read_pull_request(app, id, around));
        }
    }

    fn touch(&mut self, app: &App) {
        let away = self.away();
        self.touched = (self.now)();
        if away {
            self.returned(app);
        }
    }

    /// A link chosen in the thread shown, or in `beside`, a thread beside it: a file to show beside the thread shown
    /// or to edit, a pull request to show beside it or to browse, or another address for the browser, which opens only
    /// as the user chooses it, as T3 Code opens one. T3 Code opens what a side chat or a subagent beside a thread names
    /// in that thread's panel too.
    fn follow(&mut self, app: &App, target: Target, elsewhere: bool, beside: Option<ThreadAt>) {
        if !matches!(*self.page.shown, PageContents::Thread(_)) {
            return;
        }
        match target {
            Target::PullRequest { at, .. } if !elsewhere => {
                self.open_pull_request(app, PullRequestId::named(&at.host, &at.repository(), at.number));
            }
            Target::Web(url) | Target::PullRequest { url, .. } => {
                if let Err(why) = opener::browse(&url) {
                    self.note(why);
                    self.marks.page(app);
                }
            }
            Target::File { path, line } => {
                // Its path is whole, so on the machine of the thread shown it is that thread's to read, whoever names
                // it, and only another machine's is known by the thread that does.
                let file = FileId::named_by(&path, beside.filter(|thread| thread.machine != self.on));
                match elsewhere {
                    true => self.edit(app, file, line.unwrap_or(1)),
                    false => self.open_file(app, file, line),
                }
            }
        }
    }

    /// Only for a file on this machine, which the editor here can reach. T3 Code reaches another machine's through an
    /// editor's own remote opening, which Lithium does not have.
    fn edit(&mut self, app: &App, file: FileId, line: u32) {
        if file.machine(self.on) != Machine::HERE {
            self.note("This file is on another machine, so it opens in an editor only there.".to_owned());
            self.marks.page(app);
            return;
        }
        opener::edit(app, links::local(&file.path()), line);
    }

    /// Each pane showing the file the editor had reads it again, as `r` does.
    fn file_edited(&mut self, app: &App, path: &std::path::Path) {
        for id in self.companions.files_showing(self.on, path) {
            self.with_panes(app, |companions, around| companions.read_file(app, id, around));
            self.marks.pane(app, Companion::File(id));
        }
    }

    fn file_colored(&mut self, app: &App, colored: &viewer::FileHighlight) {
        if let Some(companion) = self.companions.file_colored(colored) {
            self.marks.pane(app, companion);
        }
    }

    fn stack(&self) -> Stack {
        let (choosing, reviewing) = match &*self.page.shown {
            PageContents::Thread(conversation) => {
                let conversation = conversation.borrow();
                (conversation.ending(), conversation.holds_keys())
            }
            PageContents::New(_) => (None, false),
        };
        let menu = self.page.message_box.menu_shown().is_some();
        let thread = ThreadPane { finding: self.page.find.is_open(), menu, choosing, reviewing };
        self.cover.stack(self.panes.keys(), thread)
    }

    fn hide_column(&mut self, column: Column) {
        match column {
            Column::Threads => self.list.hide(),
            Column::Details => self.details.unmark(),
        }
    }

    fn reveal(&mut self, app: &App) {
        self.navigation.cancel_open();
        self.cover.set_acting(false);
        if let Some(dialog) = self.cover.take_dialog() {
            self.hide(app, dialog);
        }
        if let Some(column) = self.cover.take_column() {
            self.hide_column(column);
        }
        self.frame(app);
        self.marks.list(app);
        self.give_keys(app);
        self.visit();
        self.find_home(app);
    }

    /// The keyboard to what has the keys, as the panes and what is over them stand.
    fn give_keys(&mut self, app: &App) {
        let keys = self.stack().keys();
        self.tell_showing(app);
        match keys {
            Layer::Page(PageLayer::Find) => self.page.find.focus(),
            Layer::Pane(companion) => {
                // A pane with a box of its own gives it the keyboard. While it opens a terminal has no widget to take
                // the keyboard, so the screen keeps its keys.
                app.blur();
                if let Some(pane) = self.companions.get(companion) {
                    pane.focus(app);
                }
            }
            _ => self.page.message_box.focus(),
        }
        self.page.light_box(app, self.panes.keys() == Pane::Thread);
        self.marks.panes(app);
        self.marks.page(app);
    }

    /// Sent once per turn ended, so that a thread marked unread as it shows stays so until it is shown again or another
    /// turn ends.
    fn visit(&mut self) {
        let PageContents::Thread(conversation) = &*self.page.shown else { return };
        let covered = self.stack().column() == Some(Column::Threads) && self.columns.threads == 0;
        if !self.focused || covered || !self.reachable() {
            return;
        }
        let (id, start, ended, unseen) = {
            let conversation = conversation.borrow();
            let thread = conversation.thread();
            (thread.id, thread.started_by, thread.ended, thread.unseen())
        };
        if let Some(start) = start
            && self.interface.last_threads().last() != Some(&start)
            && let Some(starts) = self.list.project_starts(ThreadAt::new(self.on, id))
        {
            self.interface.remember(&starts, Some(start));
        }
        if self.visited == ended {
            return;
        }
        if let Some(turn) = ended.filter(|_| unseen)
            && self.daemons.mark_seen(ThreadAt::new(self.on, id), turn).is_err()
        {
            return;
        }
        self.visited = ended;
    }

    /// Whether the pane's controls or a question of the screen's own has the keys, so that nothing under them is typed
    /// or pasted into.
    fn held(&self) -> bool {
        self.controls.active() || self.confirming.asks()
    }

    fn answering(&self) -> bool {
        self.answers.pending()
            || self.page_conversation().is_some_and(|conversation| conversation.borrow().answering())
            || self.children_shown().any(|(_, conversation)| conversation.borrow().answering())
    }

    fn request_quit(&mut self, app: &App) {
        let editing = self
            .stack()
            .dialog()
            .into_iter()
            .chain(self.cover.under_search())
            .any(|kind| self.dialogs.borrow().get(kind).has_input());
        if self.daemons.has_input()
            || self.staging.explicit_draft
            || self.list.parked().next().is_some()
            || self.answering()
            || self.companions.has_input()
            || self.list.types()
            || editing
        {
            self.confirm_quit(app);
        } else {
            app.quit();
        }
    }

    fn list_here<'a>(&self, folder: &'a str, project: Option<ProjectAt>) -> PageContext<'a> {
        PageContext { machine: self.on, thread: self.shown_id(), folder, project, draft: self.has_draft() }
    }

    fn here(&self) -> (String, Option<String>, Option<ProjectAt>) {
        match &*self.page.shown {
            PageContents::Thread(conversation) => {
                let conversation = conversation.borrow();
                let thread = conversation.thread();
                (thread.folder.clone(), Some(thread.agent.clone()), Some(ProjectAt::new(self.on, thread.project)))
            }
            PageContents::New(_) => {
                let new = self.daemons.unsent().new_thread();
                (new.folder.clone(), new.named.clone().or_else(|| Some(new.carried.as_ref()?.agent.clone())), None)
            }
        }
    }

    fn list_key(&mut self, app: &App, key: &KeyEvent) -> bool {
        if self.list.passes(key) {
            return false;
        }
        let theirs = |command| {
            let owner = keys::entry_of(command).owner;
            (owner != Owner::List).then(|| self.works(app, command))
        };
        let elsewhere = match self.pressed(key, theirs) {
            KeyResolution::Runs(command) => Some(command),
            KeyResolution::Idle | KeyResolution::Unbound => None,
        };
        let chosen = self.list_acts(app, |list, cx| list.key(app, key, elsewhere, cx));
        self.list_chose(app, chosen);
        true
    }

    fn list_chose(&mut self, app: &App, chosen: Option<ListChoice>) {
        match chosen {
            Some(ListChoice::Resume(project)) => self.resume_project(app, project),
            Some(ListChoice::Open(id)) => self.open(app, id),
            Some(ListChoice::Draft(id)) => self.open_draft(app, id),
            Some(ListChoice::LeftArchive) => return self.back_to_settings(app),
            Some(ListChoice::Run(command)) => return self.run(app, command),
            None => {}
        }
        self.list_changed(app);
    }

    /// What the daemon opened again under the number of a thread followed is another conversation, which is not
    /// followed: opened from the list, it shows as any thread does.
    fn another(&mut self, app: &App, id: ThreadAt, folder: &str) {
        let folder = one_line(app, &folder_as_shown(folder, self.home.as_deref()));
        self.let_go(app, id, format!("what it holds as thread {} is another conversation, in {folder}", id.id.0));
        self.marks.page(app);
    }

    /// A thread followed before the link dropped that the daemon will not open again is one it no longer has.
    fn refused(&mut self, app: &App, machine: Machine, asked: PendingRequest, reason: &str) {
        match asked {
            PendingRequest::Thread(id) => {
                let id = ThreadAt::new(machine, id);
                self.open_refused(app, id, reason);
            }
            PendingRequest::Delete(id) => self.list.not_deleted(app, ThreadAt::new(machine, id), reason),
            PendingRequest::Heard { .. } | PendingRequest::Rewind { .. } => {}
        }
        self.list_changed(app);
    }

    fn send_notice(&self, of: DraftOf, why: &str) -> String {
        match crate::thread_edit::refused_goal(self.daemons.refused_action(of)) {
            Some(_) => format!("{why} Reopen Goal to recover the objective."),
            None => why.to_owned(),
        }
    }

    /// The library restores messages sent from the box, leaving independent actions out of the draft.
    fn not_kept(&mut self, app: &App, id: ThreadAt, reason: &str) {
        self.show_draft(app, DraftOf::Thread(id));
        let why = format!("The daemon could not keep the send: {}", shown_reason(app, reason));
        self.tell(id, &self.send_notice(DraftOf::Thread(id), &why));
        self.marks.page(app);
    }

    /// The library put an edit not made back in the thread's box.
    fn not_changed(&mut self, app: &App, id: ThreadAt, not_changed: NotChanged) {
        match not_changed {
            NotChanged::Edit(reason) => {
                self.show_draft(app, DraftOf::Thread(id));
                self.tell(id, &format!("Not edited: {}. The edit is in the box.", shown_reason(app, &reason)));
            }
            NotChanged::Removal(reason) => self.tell(id, &format!("Not removed: {}.", shown_reason(app, &reason))),
        }
        self.marks.page(app);
    }

    fn gone(&mut self, app: &App, id: ThreadAt) {
        if let Some(started_by) = self.daemons.thread(id).and_then(|thread| thread.started_by) {
            self.forget(started_by);
        }
        self.let_go(app, id, DELETED.to_owned());
        self.list_changed(app);
    }

    /// What the daemon had yet to show it took, which the library put back in the thread's box as the link dropped for
    /// good.
    fn given_back(&mut self, app: &App, id: ThreadAt) {
        self.show_draft(app, DraftOf::Thread(id));
        self.tell(id, &self.send_notice(DraftOf::Thread(id), GAVE_UP));
        self.marks.page(app);
    }

    fn empty_box(&mut self, app: &App) {
        self.daemons.clear_draft(self.page.draft_of(self.on));
        self.page.message_box.message.set_text("");
        self.follow_menu(app, false);
    }

    /// Said on the page wherever the thread's box is on screen, as a side chat's pane has no line of its own for it.
    fn tell(&mut self, id: ThreadAt, note: &str) {
        match self.box_on_screen(id) {
            true => self.note(note.to_owned()),
            false => self.page.message_box.park_note(id, note),
        }
    }

    /// Whether the thread's box is on screen: the page's, as it shows the thread, or its side chat's pane's.
    fn box_on_screen(&self, id: ThreadAt) -> bool {
        self.shown_id() == Some(id) || self.companions.children().get(&id).is_some_and(|pane| pane.is_side_chat())
    }

    /// The box on screen that holds what is typed for `of` shows what the library holds of it.
    fn show_draft(&mut self, app: &App, of: DraftOf) {
        let text = self.daemons.unsent().draft(of).shown();
        if of == self.page.draft_of(self.on) {
            if self.page.message_box.text() != text {
                self.page.message_box.message.set_text(text);
                self.follow_menu(app, false);
            }
            return;
        }
        let DraftOf::Thread(id) = of else { return };
        if let Some(pane) = self.companions.children().get(&id).filter(|pane| pane.is_side_chat()) {
            if pane.writing.text() != text {
                pane.writing.set_text(text);
            }
            self.marks.pane(app, Companion::Child(id));
        }
    }

    fn show_page_draft(&mut self, app: &App) {
        self.show_draft(app, self.page.draft_of(self.on));
    }

    fn note(&mut self, note: impl Into<Note>) {
        let note = note.into();
        if !self.page.notes.contains(&note) {
            self.page.notes.push(note);
        }
    }

    /// The connection that ended answers nothing it was asked: an open waiting on it is refused, and what the daemon
    /// had yet to show it took is sent again on the next connection or, if none is to come, given back.
    fn disconnect(
        &mut self,
        app: &App,
        machine: Machine,
        disconnected: &Disconnected,
        DroppedConnection { unanswered, given_back, start_given_back }: DroppedConnection,
    ) {
        self.list.unlist(machine);
        for thread in given_back {
            self.given_back(app, ThreadAt::new(machine, thread));
        }
        if start_given_back {
            self.start_refused(app, GAVE_UP.to_owned());
        }
        for (ticket, by) in self.asked.disconnected(machine) {
            self.heard_by(app, &by, ticket, machine, feature::Answer::Dropped);
        }
        for asked in self.asked.unanswered(unanswered) {
            match asked {
                PendingRequest::Thread(_) => self.refused(app, machine, asked, DROPPED),
                // Whether or not it was done, the words are not lost.
                PendingRequest::Rewind { thread, prompt } => {
                    self.rewound(app, ThreadAt::new(machine, thread), prompt, None);
                    self.tell(ThreadAt::new(machine, thread), REWIND_DROPPED);
                }
                PendingRequest::Heard { .. } | PendingRequest::Delete(_) => {}
            }
        }
        if self.on == machine
            && let PageContents::Thread(conversation) = &*self.page.shown
        {
            conversation.borrow_mut().set_reachable(app, false);
        }
        for (_, conversation) in self.children_shown().filter(|(id, _)| id.machine == machine) {
            conversation.borrow_mut().set_reachable(app, false);
        }
        if machine == Machine::HERE {
            self.dialogs.borrow_mut().machines.daemon_lost();
            if disconnected.outage == Outage::Newer {
                self.reopen();
            }
        }
        // A machine that is down no longer holds up `find_home`, which waits for every machine to list.
        self.find_home(app);
        self.redraw(app);
    }

    /// The terminal shown is followed again once its thread is opened again, not here.
    fn reconnect(&mut self, app: &App, machine: Machine) {
        if self.on == machine {
            self.page.message_box.menu.unasked();
        }
        self.reconnect_panes(app, machine);
        self.redraw(app);
    }

    fn open_find(&mut self, app: &App, query: Option<&str>, from: Option<ItemId>) {
        let PageContents::Thread(conversation) = &*self.page.shown else { return };
        self.page.find.open(query);
        conversation.borrow_mut().find(app, &self.page.find.query(), from);
        self.page.find.ran();
        self.marks.page(app);
    }

    fn find_due(&mut self, app: &App, typed: u64) {
        if self.page.find_due(app, typed) {
            self.marks.page(app);
        }
    }

    fn list_changed(&mut self, app: &App) {
        self.find_home(app);
        self.browse(app);
        let listed = self.list.read();
        let rows = self.list.row_threads(&listed).map(|(id, thread, activity)| {
            (
                id,
                thread.title.as_str(),
                WatchedThread {
                    state: listed.activity_current(id.machine).then_some(thread.state),
                    activity: activity.kind(),
                    unseen: thread.unseen,
                },
            )
        });
        self.notifications.watch(app, self.focused, rows);
        let working = listed.threads.iter().any(|(id, thread)| {
            listed.activity_current(id.machine) && matches!(thread.state, ThreadState::Working | ThreadState::Waiting)
        });
        if theme::steady_cursor(working) {
            self.marks.all(app);
            return;
        }
        self.marks.list(app);
        if self.stack().dialog() == Some(DialogKind::Search) {
            self.marks.over(app);
        }
        self.marks.page(app);
    }

    fn browse(&mut self, app: &App) {
        self.list_acts(app, |list, cx| list.browse(cx));
    }

    fn list_typed(&mut self, app: &App) {
        self.list.typed_anew();
        self.list_changed(app);
    }

    /// Each view takes the new theme as it next shows.
    fn retheme(&mut self, app: &App) {
        let colors = self.look.colors(app);
        if colors.in_force(app) {
            return;
        }
        colors.apply(app);
        if let PageContents::Thread(conversation) = &*self.page.shown {
            conversation.borrow_mut().retheme(app);
        }
        for (_, conversation) in self.children_shown() {
            conversation.borrow_mut().retheme(app);
        }
        self.companions.retheme(app);
        self.redraw(app);
    }

    fn redraw(&mut self, app: &App) {
        if self.controls.drag.is_some() {
            self.reset_arrangement();
        }
        self.frame(app);
        if self.controls.active() {
            self.draw_controls(app);
        }
        self.confirming.draw(app);
        self.marks.all(app);
    }

    /// The one place the screen draws: each part marked since the last flush, once.
    fn flush(&mut self, app: &App) {
        self.refresh(app);
        let Marked { list, panes, over, page } = self.marks.take();
        if list || (page && self.new_shown().is_some()) || over && self.stack().column() == Some(Column::Threads) {
            self.draw_list(app);
        }
        match panes {
            marks::Panes::None => {}
            marks::Panes::Some(marked) => {
                for companion in marked {
                    self.draw_companion(app, companion);
                }
            }
            marks::Panes::All => self.draw_companions(app),
        }
        if over {
            self.draw_dialog(app);
        }
        if page {
            self.draw_page(app);
        }
        if self.confirming.asks() {
            app.blur();
        }
    }
}

#[cfg(test)]
mod tests;
