//! A thread is followed while something on screen draws from it, and each new connection is asked again for every
//! thread followed. While the link to a machine is down nothing is sent to it or kept to send later: what is typed
//! stays in the box.

mod arrange;
mod palette;
mod reopen;

use crate::agents::{self, Agent, Lineage};
use crate::asked::{Instance, PendingRequest};
use crate::attach::{self, PasteOutcome};
use crate::child::ChildPane;
use crate::chooser::ChooserSubject;
use crate::click::{Click, Clicks, PointerAction, RowClick};
use crate::companions::{self, Companions, PaneDrawFacts};
use crate::conversation::{self, Clipboard, Conversation, DelegatedRequest, Scrolled};
use crate::details::{self, Details};
use crate::dialog;
use crate::dialogs::{DialogKind, DialogOutcome, DialogSurroundings, Dialogs};
use crate::feature::{self, Ask, Context, Feature, Lent, Listed, Model, Owner, SaidIn, Standing};
use crate::find;
use crate::fit::{cut_end, folder_as_shown, one_line, shown_reason};
use crate::focus::{
    Ahead, Cover, Layer, PageLayer, Reaches, Stack, ThreadPane, keeps_the_list, runs_over_the_list, takes_keys_in_panes,
};
use crate::frame::{self, Area, Column, Columns, Room};
use crate::interface::{Interface, LastProject};
use crate::keys::{self, Command, CommandPlace, Hint, KeyResolution, Keys, Placed, Reach};
use crate::keys_line::KeysLine;
use crate::launcher::{Aside, Offer};
use crate::links::{self, Target};
use crate::list::{DraftId, List, ListChoice, PageContext, Parked, SPIN_EVERY, Spot};
use crate::marks::{self, Marked, Marks};
use crate::message_box::{MessageBox, SendMode};
use crate::notify::{Notifications, WatchedThread};
use crate::opener;
use crate::page::{Around, Asking, Keyed, Note, Page, PageFacts, Part};
use crate::panes::{Axis, Companion, Pane, PaneDirection, Panes, StoredChild};
use crate::picture;
use crate::pull_request::{self, PullRequestId};
use crate::reopen::{Found, Left};
use crate::search::{self, KeysOrigin};
use crate::settings::{self, Act, SeparatePage};
use crate::shown::{EndedStart, LeavePermit, PageContents, Showing, UnstartedThread};
use crate::terminal::{TerminalFocused, TerminalInput, TerminalPage};
use crate::theme::{self, Look, Switched};
use crate::viewer::{self, FileId};
use crate::visibility;
use crate::waker::Wake;
use lithium_client::daemons::{
    self, DaemonOffer, Daemons, DroppedConnection, NotChanged, NotReopened, Notice, Shown, ThreadCopy, Ticket,
    WriterOffer,
};
use lithium_client::data::{
    BranchList, GitStanding, ItemId, Selection, SendId, Task, TerminalNumber, Thread, ThreadId, ThreadState,
    ThreadSummary, Upload,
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
use std::cell::{Cell, Ref, RefCell};
use std::collections::BTreeSet;
use std::collections::HashMap;
use std::mem;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Duration;

/// What a pane reaches of the screen: the screen's parts but the panes, so that the panes can be lent out beside it.
macro_rules! around {
    ($screen:ident) => {{
        let keys_in = $screen.stack().companion();
        let (on, now) = ($screen.on, &*$screen.now);
        companions::PaneSurroundings::new(on, &$screen.page.shown, &mut $screen.daemons, &$screen.list, keys_in, now)
    }};
}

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
    let homing = matches!(start, StartPage::Home { .. });
    let welcome = on == Machine::HERE
        && matches!(start, StartPage::Home { agent: None })
        && !machines.several()
        && interface.initialize().unwrap_or_else(|error| {
            eprintln!("Cannot initialize interface preferences: {error}");
            false
        });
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
    let refused_text = Text::new(app, "").wrap(WrapMode::None);
    let refused = View::new(app).absolute().height(1).z_index(1).child(&refused_text).visible(false);
    let main = View::new(app).row().grow(1.0).child(&rules).child(&page.view.absolute());
    companions.mount(&main);
    main.add(&refused);
    app.root().add(&View::new(app).row().grow(1.0).child(&list.view).child(&main).child(&details.view));
    app.root().add(&popup.view);
    // Added last, over everything, as they ask only while it has the keyboard.
    app.root().add(&list.popup.view);
    app.root().add(&list.menu.view);
    let controls = arrange::Controls::new(app, &clicks);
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
            side_chat_wanted: None,
            reopening: Default::default(),
            page,
            homing,
            offered_checkout: None,
            welcome,
            cover: Cover::default(),
            searched: None,
            wanted: None,
            onward: None,
            daemons,
            list,
            new_in: None,
            explicit_draft: false,
            controls,
            panes: Panes::default(),
            laid: frame::PaneLayout::default(),
            companions,
            rules,
            refused,
            refused_text,
            dialogs: Rc::new(RefCell::new(dialogs)),
            find_after: None,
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
            relisted: (Machine::HERE, Revision::default()),
            avoided: None,
            drafts_shown: HashMap::new(),
            reading: HashMap::new(),
            history: Vec::new(),
            history_at: 0,
            stepping: None,
            focused: true,
            touched,
            clicks: clicks.clone(),
            pressed: None,
            notifications,
            host_status: crate::program_status::Host::default(),
            visibility,
            keys,
            asked: HashMap::new(),
            handoffs: HashMap::new(),
            queued: Vec::new(),
            removal_asked: false,
            turn: 0,
            cells: app.session().cell_aspect(),
        })
    });
    // So that the page the screen starts on is the first that back can go to.
    screen.borrow_mut().moved_to_page();
    screen.borrow_mut().restore_panes(app);
    screen.borrow_mut().reveal(app);
    if let Some(left) = left {
        screen.borrow_mut().take_up(app, left);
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
                && (typed.reply || !screen.controls.active())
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
            if screen.controls.active() {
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
    // A change the screen makes itself, as it opens either, finds the screen borrowed and is skipped, waiting for
    // nothing.
    screen.borrow().dialogs.borrow().search.on_typed(after_pause(
        &screen,
        search::PAUSE,
        Screen::search_typed,
        Screen::search_due,
    ));
    screen.borrow().page.find.on_typed(after_pause(
        &screen,
        find::PAUSE,
        |screen, _| screen.page.find.changed(),
        Screen::find_due,
    ));
    let dialogs = screen.borrow().dialogs.clone();
    dialogs.borrow().branches.on_typed(redrawn(&screen, |dialogs| dialogs.branches.typed()));
    dialogs.borrow().projects.on_typed(redrawn(&screen, |dialogs| dialogs.projects.typed()));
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

/// What is typed in a dialog's filter is taken, and what shows drawn again.
fn redrawn(screen: &Rc<RefCell<Screen>>, typed: impl Fn(&mut Dialogs) + 'static) -> impl FnMut(&mut Cx<'_>) + 'static {
    let screen = Rc::downgrade(screen);
    move |cx| {
        if let Some(screen) = screen.upgrade()
            && let Ok(mut screen) = screen.try_borrow_mut()
        {
            typed(&mut screen.dialogs.borrow_mut());
            screen.marks.over(cx.app());
        }
    }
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

/// Of a response that reached no feature, which a feature that waits on a command's answers hears and one that no
/// longer does stops hearing.
fn unheard(ticket: Ticket) {
    if cfg!(debug_assertions) {
        panic!("nothing hears the answer under {ticket:?}");
    }
}

/// The page going on, behind the list, to this thread or, for `None`, a new thread. The list keeps the keys.
#[derive(PartialEq, Eq)]
struct Onward(Option<ThreadAt>);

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

/// T3 Code's placeholder for a side chat's composer, whose own words ask anything.
const SIDE_CHAT_PLACEHOLDER: &str = "Ask a side question";

const DELETED: &str = "this conversation was deleted";

const REWIND_DROPPED: &str = "The link to the daemon dropped before it said whether the thread was rewound, so your \
                              prompt is back in the box; look at the thread before sending it again.";

const GAVE_UP: &str = "The connection dropped before the send was confirmed. The daemon may or may not have it, so check the thread before trying again.";

struct Screen {
    searched: Option<palette::SearchTarget>,
    page: Page,
    homing: bool,
    /// Avoid reopening a dismissed chooser on each failed reconnect.
    offered_checkout: Option<ProjectAt>,
    welcome: bool,
    cover: Cover,
    wanted: Option<ThreadAt>,
    onward: Option<Onward>,
    daemons: Daemons,
    list: List,
    /// The project the new thread shown is in, which tells whether a project gone took it.
    new_in: Option<ProjectAt>,
    /// A user-created thread appears even when empty. The initial blank page does not.
    explicit_draft: bool,
    controls: arrange::Controls,
    panes: Panes,
    laid: frame::PaneLayout,
    companions: Companions,
    rules: Text,
    /// Why the pane that has the keys was not split, until the next key or click.
    refused: View,
    refused_text: Text,
    /// Lent out, with the screen around them, while one of them acts.
    dialogs: Rc<RefCell<Dialogs>>,
    find_after: Option<(ThreadAt, String, ItemId)>,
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
    /// Of the page's machine, as the page last saw its daemon list anew.
    relisted: (Machine, Revision),
    /// The machine no new thread starts on unasked, as a new thread's place last went by it: `None` while this
    /// machine's daemon has not said its kind.
    avoided: Option<Vec<Machine>>,
    /// What each box on screen last showed of its draft.
    drafts_shown: HashMap<DraftOf, String>,
    reading: HashMap<SendId, f64>,
    /// `history_at` is where the page is among them; `stepping` is where back or forward goes, until that thread shows.
    history: Vec<ThreadAt>,
    history_at: usize,
    stepping: Option<usize>,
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
    asked: HashMap<Ticket, PendingRequest>,
    handoffs: HashMap<ThreadAt, SendId>,
    /// What the dialog lent out asked of the screen, carried out once it is given back.
    queued: Vec<Ask>,
    /// Whether the dialog lent out asked for a project's removal, which the projects list shows once it is given back.
    removal_asked: bool,
    /// The spinner's steps so far, which every turning mark is drawn at.
    turn: usize,
    /// How many times taller than wide the terminal's cells were when the views last caught up, each fitting its
    /// pictures by it.
    cells: f64,
    /// For what a widget made after the screen tells it, as a side chat's message box tells what is typed.
    this: Weak<RefCell<Screen>>,
    marks: Marks,
    /// A side chat asked for while its thread was not shown, which opens beside that thread once it shows.
    side_chat_wanted: Option<ThreadAt>,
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

const BRANCHES_LOADING: &str = "The branches are still loading; send once the new worktree's base branch shows.";

fn still_switching(branch: &str) -> String {
    format!("The folder is still switching to {branch}; send once it has.")
}

/// As tmux's resize-pane keys with alt move an edge.
const RESIZE_STEP: u16 = 5;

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
        let by = match self.asked.remove(&ticket) {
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
            None => return unheard(ticket),
        };
        if !self.heard_by(app, &by, ticket, machine, feature::Answer::Response(response)) {
            self.daemons.stop_reading(ticket);
        }
    }

    fn side_chat_deleted(&mut self, app: &App, id: ThreadAt, response: Response) {
        match response {
            Response::Thread(ThreadResponse::Deleted(not_removed)) => {
                if let Some(started_by) = self.list.deleted(app, id, not_removed.as_deref()) {
                    self.forget(started_by);
                }
                self.list_changed(app);
            }
            Response::Refused(reason) => self.refused(app, id.machine, PendingRequest::Delete(id.id), &reason),
            _ => {}
        }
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
        self.asked.insert(ticket, PendingRequest::Thread(id.id));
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
        self.refused.visible(false);
        if self.controls.confirming() {
            self.control_key(app, key);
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

    fn dialog_key(&mut self, app: &App, kind: DialogKind, key: &KeyEvent) -> bool {
        // The key that showed the dialog puts it away, as the dialog does that.
        let shown_by = self.dialogs.borrow().get(kind).opened_by();
        let back = shown_by.is_some_and(|shown_by| {
            self.pressed(key, |command| (command == shown_by).then_some(true)) == KeyResolution::Runs(shown_by)
        });
        self.drive(app, kind, |dialogs, around| dialogs.get_mut(kind).key(app, key, back, around))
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
                self.refused.visible(false);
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
            Some(Click::Link(target)) => self.follow(app, target, false),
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

    /// The address a left click without a modifier lands on in a pane, which follows it as T3 Code's click does. A
    /// click with one is the terminal's, which opens the link itself, and a terminal's program has its own clicks.
    fn link_under(&self, app: &App, event: &MouseEvent) -> Option<Click> {
        let left =
            matches!(event.kind, MouseEventKind::Down(MouseButton::Left) | MouseEventKind::Up(MouseButton::Left));
        if !left || event.modifiers != Modifiers::NONE {
            return None;
        }
        let (Pane::Thread | Pane::Companion(Companion::Child(_) | Companion::PullRequest(_))) = self.pane_at(event)?
        else {
            return None;
        };
        let session = app.session();
        let link = session.link_id(i32::from(event.x), i32::from(event.y)).ok()??;
        links::address(&session.context().link_url(link).ok()?).map(Click::Link)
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

    /// The pane is drawn again only where the key changed it, since a running terminal leaves its keys to its emulator.
    fn pane_key(&mut self, app: &App, companion: Companion, key: &KeyEvent) -> bool {
        let (answered, _) = self.lend_panes(app, |companions, around| {
            companions.lend(companion, around, |pane, around| pane.answer(app, key, around))
        });
        match answered {
            None => return false,
            Some(true) => {
                self.marks.pane(app, companion);
                return true;
            }
            Some(false) => {}
        }
        let Some(pane) = self.companions.get(companion) else { return false };
        let reaches = Reaches::of(pane);
        let pressed = self.pressed(key, |command| reaches.pane(command).then(|| self.works(app, command)));
        match pressed {
            KeyResolution::Runs(command) => {
                if command != Command::Review || key.kind == KeyEventKind::Press {
                    self.run(app, command);
                }
                return true;
            }
            // A move with nowhere to go is not the pane's key either, which in the terminal would be its shell's.
            KeyResolution::Idle if self.moves(key) => return true,
            _ => {}
        }
        let (keyed, _) = self.lend_panes(app, |companions, around| {
            companions.lend(companion, around, |pane, around| pane.key(app, key, around))
        });
        let Some(keyed) = keyed else { return false };
        if keyed.changed() {
            self.marks.pane(app, companion);
        }
        keyed.took()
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

    /// Whether the thread shown has views to show beside it, whatever has the keys.
    fn has_views(&self) -> bool {
        self.reachable() && matches!(*self.page.shown, PageContents::Thread(_))
    }

    fn has_changes(&self) -> bool {
        self.has_views() && !self.alone()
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
        let in_terminal = self.stack().in_terminal();
        match command {
            Command::Quit => !in_terminal,
            Command::Palette => self.stack().dialog() != Some(DialogKind::Search),
            Command::Keys => self.stack().dialog() != Some(DialogKind::Keys),
            Command::NextPane | Command::PreviousPane | Command::ZoomPane => {
                self.stack().panes_have_the_screen() && !self.panes.companions().is_empty()
            }
            Command::PreviousAgents => {
                let previous = || self.agents_of().is_some_and(|(_, agents)| !agents.previous.is_empty());
                self.columns.details > 0 && previous()
            }
            command if command.cycles() => {
                !self.starting() && self.stack().panes_have_the_screen() && self.destination(command).is_some()
            }
            Command::Back => !self.starting() && self.step_to(true).is_some(),
            Command::Forward => !self.starting() && self.step_to(false).is_some(),
            Command::ThreadActionsCurrent => self.shown_id().is_some_and(|thread| self.list.has_row(thread)),
            Command::Threads => self.stack().place() == CommandPlace::List || !self.starting(),
            Command::ThreadsColumn | Command::DetailsColumn => true,
            Command::Jump(row) => !self.starting() && self.list.has_nth_thread(row, self.jumps_from()),
            Command::ChoosePane => self.has_views() && matches!(self.stack().companion(), Some(Companion::Launcher(_))),
            Command::PaneMenu => {
                self.stack().panes_have_the_screen() && (self.has_views() || !self.panes.companions().is_empty())
            }
            Command::SplitLeft | Command::SplitUp | Command::SplitRight | Command::SplitDown => {
                self.stack().panes_have_the_screen() && self.has_views()
            }
            // In the terminal its key closes the shell, and the thread's pane is never closed.
            Command::ClosePane => {
                self.stack().companion().is_some_and(|companion| !matches!(companion, Companion::Terminal(_)))
            }
            // Only where the panes show side by side, zoomed or not.
            Command::ResizePane(_) => {
                let (middle, height) = self.panes_room(app);
                let fits = frame::fits(self.panes.tree(), middle, height);
                self.stack().panes_have_the_screen() && !self.panes.companions().is_empty() && fits
            }
            Command::Focus(toward) => self.focus_to(toward).is_some(),
            // A pane's own key closes it whether the daemon can be reached or not.
            Command::Changes => self.stack().companion() == Some(Companion::Changes) || self.has_changes(),
            Command::PullRequest => {
                let in_one = matches!(self.stack().companion(), Some(Companion::PullRequest(_)));
                in_one || (self.has_views() && self.current_pull_request().is_some())
            }
            Command::Terminal => in_terminal || self.has_views(),
            Command::TerminalNew => in_terminal && self.reachable(),
            _ => false,
        }
    }

    /// `had_keys` is the pane that had the keys when it was run, before the list gave them back.
    fn shell_run(&mut self, app: &App, command: Command, had_keys: Option<Companion>) {
        match command {
            Command::Quit => self.request_quit(app),
            Command::Palette => self.show_search(app, DialogKind::Search),
            Command::Keys => self.show_search(app, DialogKind::Keys),
            Command::NextPane | Command::PreviousPane => {
                if self.panes.step(command == Command::PreviousPane) {
                    self.reveal(app);
                }
            }
            Command::ZoomPane => {
                self.panes.zoom();
                self.reveal(app);
            }
            Command::PreviousAgents => {
                self.previous_agents = if self.previous_open() { None } else { self.shown_id() };
                self.marks.all(app);
            }
            command if command.cycles() => match self.destination(command) {
                Some(Spot::Project(project)) => self.resume_project(app, project),
                Some(Spot::Thread(thread)) => self.open(app, thread),
                _ => {}
            },
            Command::Back | Command::Forward => {
                if let Some(to) = self.step_to(command == Command::Back) {
                    self.stepping = Some(to);
                    self.open(app, self.history[to]);
                }
            }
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
            Command::ChoosePane => self.choose_contents(app),
            Command::PaneMenu => self.pane_menu(app),
            Command::SplitLeft => self.split(app, PaneDirection::Left),
            Command::SplitUp => self.split(app, PaneDirection::Up),
            Command::SplitRight => self.split(app, PaneDirection::Right),
            Command::SplitDown => self.split(app, PaneDirection::Down),
            Command::ClosePane => {
                if let Some(companion) = self.stack().companion() {
                    self.close_companion(app, companion);
                }
            }
            Command::ResizePane(toward) => {
                let (middle, height) = self.panes_room(app);
                let before = self.panes.clone();
                if self.panes.resize(toward, RESIZE_STEP, middle, height) {
                    self.controls.undo = Some(before);
                    self.reveal(app);
                }
            }
            Command::Focus(toward) => match self.focus_to(toward) {
                Some(Focus::List) => self.show_list(app),
                Some(Focus::Pane(pane)) => self.keys_to(app, pane),
                Some(Focus::Panes(edge)) => {
                    self.panes.give(self.laid.entered(edge, self.panes.keys()));
                    self.reveal(app);
                }
                Some(Focus::Details) => {
                    self.details.mark();
                    self.cover_column(app, Column::Details);
                }
                None => {}
            },
            Command::Changes if self.panes.shows(Companion::Changes) => self.close_companion(app, Companion::Changes),
            Command::Changes => self.open_pane(app, Companion::Changes),
            Command::PullRequest => match had_keys {
                // The one that had the keys, which may not be the thread's latest.
                Some(pane @ Companion::PullRequest(_)) => self.close_companion(app, pane),
                _ => {
                    if let Some(id) = self.current_pull_request() {
                        match self.panes.shows(Companion::PullRequest(id)) {
                            true => self.close_companion(app, Companion::PullRequest(id)),
                            false => self.open_pull_request(app, id),
                        }
                    }
                }
            },
            Command::Terminal if !self.companions.terminals().is_empty() => self.hide_terminals(app),
            Command::Terminal => self.show_terminals(app),
            Command::TerminalNew => self.open_terminal(app, self.next_terminal()),
            _ => {}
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

    fn destination(&self, command: Command) -> Option<Spot> {
        match command {
            Command::NextProject | Command::PreviousProject => {
                self.list.adjacent_project(self.current_group(), command == Command::PreviousProject).map(Spot::Project)
            }
            Command::NextThread | Command::PreviousThread => {
                let threads = self.list.project_threads(self.current_group()?);
                let index = threads.iter().position(|(id, _)| Some(*id) == self.shown_id());
                let next = crate::list::cycle(threads.len(), index, command == Command::PreviousThread)?;
                Some(Spot::Thread(threads[next].0))
            }
            Command::Back | Command::Forward => {
                Some(Spot::Thread(self.history[self.step_to(command == Command::Back)?]))
            }
            Command::Jump(row) => Spot::jump(&self.jump_rows(), row),
            _ => None,
        }
    }

    fn jump_rows(&self) -> Vec<Spot> {
        self.list.jump_rows(self.jumps_from())
    }

    /// The row a thread is jumped to by counts from: the list's, where it has the keys, and else the page's.
    fn jumps_from(&self) -> Option<ThreadAt> {
        if self.stack().place() == CommandPlace::List { self.list.here() } else { self.shown_id() }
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
                let on = if let Companion::Child(id) = companion { id.machine } else { self.on };
                Some((on, self.panes.shows(companion).then_some(companion)))
            }
            Instance::List | Instance::MessageBox | Instance::Dialog(_) => Some((self.on, None)),
        }
    }

    /// Whether the feature `instance` names has the keys, with nothing covering it.
    fn has_keys(&self, instance: &Instance) -> bool {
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
                Ask::Follow { target, elsewhere } => self.follow(app, target, elsewhere),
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
                    self.asked.insert(ticket, PendingRequest::Heard { by: from.clone(), from: machine });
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
                Ask::Found { thread, find } => {
                    self.find_after = find.map(|(query, item)| (thread, query, item));
                    self.open(app, thread);
                    self.find_waiting(app);
                }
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
                Ask::ConfirmDiscardDraft => {
                    if self.has_draft() {
                        self.cover_column(app, Column::Threads);
                        self.list_acts(app, |list, cx| list.ask_delete_current_draft(app, cx));
                        self.cover.set_acting(self.list.asks_the_user());
                    }
                }
                Ask::DiscardDraft => {
                    if let Some(new) = self.new_shown() {
                        self.empty_box(app);
                        if new.handoff.is_some() {
                            self.daemons.open_new_thread(NewThread::named(None, new.folder.clone()));
                            if let Some((machine, folder)) = self.list.preferred(self.on, &new.folder) {
                                self.move_new(app, machine, folder);
                            }
                            self.ask_head();
                        }
                        self.explicit_draft = false;
                        self.page.notes.clear();
                        self.marks.page(app);
                        if self.cover.acting() && self.works(app, Command::Back) {
                            self.run(app, Command::Back);
                        }
                    }
                }
                Ask::Reopen => self.reopen(),
                Ask::ShowWorktree(on) => self.page.choice.show(on, &self.page.message_box.message),
                Ask::MoveNew { machine, folder } => self.move_new(app, machine, folder),
                Ask::OpenPane(companion) => self.open_pane(app, companion),
                Ask::StopHearing(ticket) => {
                    self.asked.remove(&ticket);
                    self.daemons.stop_reading(ticket);
                }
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
        if self.stack().dialog() == Some(DialogKind::Search) {
            let reason = crate::slash::reason(Command::Compact, &self.model());
            if self.dialogs.borrow_mut().search.compact_availability(reason) {
                self.marks.over(app);
            }
        }
    }

    fn apply_preferences(&mut self, app: &App) {
        let Some(profile) = self.daemons.machines_listed().and_then(|group| group.preferences.as_deref()) else {
            return;
        };
        let values = profile.effective();
        if let Some(calls) = values.tool_calls.filter(|calls| self.visibility.chosen() != *calls) {
            self.settings_act(app, Act::Visibility(calls));
        }
        if let Some(show) = values.loaded_skills.filter(|show| self.interface.shows_loaded_skills() != *show) {
            self.settings_act(app, Act::LoadedSkills(show));
        }
        if let Some(lane) = values.readable_line_length.filter(|lane| self.interface.keeps_readable() != *lane) {
            self.settings_act(app, Act::Readable(lane));
        }
        if let Some(all) = values.every_project.filter(|all| self.interface.lists_every_project() != *all) {
            self.settings_act(app, Act::EveryProject(all));
        }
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
        // A connection that came back lists anew, and the folder's Git standing is asked again.
        let relisted = (self.on, self.daemons.thread_list().relisted(self.on));
        let before = mem::replace(&mut self.relisted, relisted);
        if before.0 == relisted.0 && before != relisted {
            self.ask_head();
        }
        if self.welcome && self.daemons.thread_list().read().listed.contains(&Machine::HERE) {
            self.welcome = false;
            let list = self.daemons.thread_list().read();
            if !self.stack().covered()
                && !self.daemons.any_project()
                && list.threads.is_empty()
                && !self.machines.is_controller(Machine::HERE)
                && self
                    .daemons
                    .offered(Machine::HERE)
                    .is_some_and(|offer| !offer.accounts.is_empty() && !offer.accounts.iter().any(|a| a.enabled))
            {
                self.providers(app, Machine::HERE, self.machines.hosts_projects(Machine::HERE));
            }
        }
        self.follow_avoided(app);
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
        if let Some(folder) = self.shown_folder() {
            let switching = self.daemons.switching(self.on, &folder);
            let ended = self.page.switching_drawn().filter(|drawn| switching.as_deref() != Some(*drawn));
            if let Some(note) = ended.map(still_switching) {
                self.page.notes.retain(|shown| shown.said != note);
            }
            self.ask_branches_unknown();
        }
        if self.start_waits(app).as_deref() != Some(BRANCHES_LOADING) {
            self.page.notes.retain(|note| note.said != BRANCHES_LOADING);
        }
        if let Some(id) = self.new_in.filter(|id| !self.list.read().projects.contains_key(id)) {
            self.project_gone(app, id);
        }
        self.see_new();
        self.ask_delegated(app);
        self.visit();
    }

    /// The requests of the unended tasks under the thread shown, which it asks on its page.
    fn ask_delegated(&mut self, app: &App) {
        let PageContents::Thread(conversation) = &*self.page.shown else { return };
        let conversation = conversation.clone();
        let Some(shown) = self.shown_id() else { return };
        let mut delegated = Vec::new();
        for id in self.daemons.delegated(shown) {
            let at = ThreadAt::new(shown.machine, id);
            if !self.daemons.follows(at) {
                continue;
            }
            let Some(child) = self.daemons.thread(at) else { continue };
            if let Some(item) = conversation::asking(&child) {
                let title = child.title().into_owned();
                delegated.push(DelegatedRequest { thread: id, title, item: item.clone(), turn: child.running_turn });
            }
        }
        conversation.borrow_mut().set_delegated(app, delegated);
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

    /// A new thread's page is not in the history; back from it goes to the thread it came from.
    fn step_to(&self, back: bool) -> Option<usize> {
        let at = self.history_at;
        let on = self.shown_id().is_some_and(|shown| self.history.get(at) == Some(&shown));
        match (back, on) {
            (true, true) => at.checked_sub(1),
            (true, false) => (at < self.history.len()).then_some(at),
            (false, true) => (at + 1 < self.history.len()).then_some(at + 1),
            (false, false) => None,
        }
    }

    fn moved_to_page(&mut self) {
        let Some(shown) = self.shown_id() else {
            self.history.truncate(self.history_at + 1);
            return;
        };
        if let Some(to) = self.stepping.take()
            && self.history.get(to) == Some(&shown)
        {
            self.history_at = to;
            return;
        }
        if self.history.get(self.history_at) == Some(&shown) {
            return;
        }
        self.history.truncate(self.history_at + 1);
        self.history.push(shown);
        self.history_at = self.history.len() - 1;
    }

    /// Before the editor types a paste, either box can take it as an attachment.
    fn listen_for_paste(&self, message: &Textarea, side: Option<ThreadAt>) {
        let this = self.this.clone();
        message.on_paste(move |cx, text| {
            let Some(screen) = this.upgrade() else { return };
            let mut screen = screen.borrow_mut();
            let of = side.map_or_else(|| screen.page.draft_of(screen.on), DraftOf::Thread);
            if screen.controls.active()
                || side.and_then(|id| screen.companions.children().get(&id)).is_some_and(ChildPane::confirming)
                || screen.paste(cx.app(), of, text)
            {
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
        if !self.companions.terminals().is_empty() {
            let drawing = self.drawing(app);
            self.lend_panes(app, |companions, around| companions.draw_terminals(app, around, &drawing));
        }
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
            awaiting_projects: self.homing && self.unlisted(),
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

    /// Whatever has the keys, so that the rows stay as they are under a view that takes them.
    fn panes_said(&self) -> Vec<details::PaneEntry> {
        let hidden = match &*self.page.shown {
            PageContents::Thread(conversation) => conversation
                .borrow()
                .thread()
                .terminals
                .iter()
                .filter(|n| !self.panes.shows(Companion::Terminal(**n)))
                .count(),
            _ => 0,
        };
        let views = self.has_views();
        let rows = [
            (Command::PaneMenu, "Pane menu", false, views),
            (Command::SplitRight, "New pane", self.panes.vacant().is_some(), views),
            (Command::Changes, "Changes", self.panes.shows(Companion::Changes), self.has_changes()),
            (Command::Terminal, "Terminal", !self.companions.terminals().is_empty(), views),
        ];
        let bindings = self.keys.borrow();
        let said = rows.into_iter().filter(|row| row.3).map(|(command, name, open, _)| details::PaneEntry {
            name: if command == Command::Terminal && hidden > 0 {
                format!("Terminal · {hidden} hidden")
            } else {
                name.to_owned()
            },
            command,
            key: bindings.key_of(command, |other| other == command),
            open,
        });
        said.collect()
    }

    fn shown_folder(&self) -> Option<String> {
        let new = self.new_shown()?;
        (!new.folder.is_empty()).then(|| new.working_folder().to_owned())
    }

    fn ask_branches(&mut self) {
        let Some(folder) = self.shown_folder().filter(|_| !self.alone()) else { return };
        self.daemons.ask_branches(self.on, folder);
    }

    /// Of the folder the page shows, once Git has said it is in a repository.
    fn ask_branches_unknown(&mut self) {
        let Some(folder) = self.shown_folder() else { return };
        let in_repository = matches!(self.daemons.head(self.on, &folder), Some(GitStanding::At(_)));
        if in_repository && self.daemons.branches(self.on, &folder).is_none() {
            self.ask_branches();
        }
    }

    /// A thread waits while its folder moves to another branch, which would change under it, and in a new worktree
    /// until its base branch is known, without which it would start from the folder's commit. A folder outside any
    /// repository is the daemon's to refuse.
    fn start_waits(&self, app: &App) -> Option<String> {
        let new = self.new_shown()?;
        if self.avoids(self.on) {
            return Some(crate::list::NO_START_ON_MACHINE.to_owned());
        }
        if !self.up(self.on) && self.model().can_change_host() {
            return Some("This machine is unavailable. Choose another checkout in Run context.".into());
        }
        // A catalogue has no providers or machine permissions. Keep the draft editable until the
        // destination tells us what would run, even if the user sends as soon as it is selected.
        if self.on != Machine::HERE && self.up(self.on) && !self.list.has_listed(self.on) {
            return Some("Waiting for this machine’s providers and settings.".to_owned());
        }
        if let Some(branch) = self.daemons.switching(self.on, new.working_folder()) {
            return Some(still_switching(&branch));
        }
        let unknown = matches!(self.daemons.head(self.on, &new.folder), None | Some(GitStanding::At(_)));
        if !new.worktree || !unknown || self.daemons.new_base(self.on).is_some() {
            return None;
        }
        Some(match self.daemons.branches(self.on, &new.folder) {
            None => BRANCHES_LOADING.to_owned(),
            Some(BranchList::Listed { .. }) => "Select a base branch before sending in New worktree mode.".to_owned(),
            Some(BranchList::Unsaid { reason }) => {
                let keys = self.keys.borrow();
                let works = |command| self.works(app, command);
                let again = keys.key_of(Command::Branch, works).map(|key| format!(" {key} lists them again."));
                let here = keys.key_of(Command::Worktree, works).map(|key| format!(" {key} starts in the checkout."));
                let ways = again.into_iter().chain(here).collect::<String>();
                format!("No base branch for the new worktree: {}.{ways}", shown_reason(app, &reason))
            }
        })
    }

    fn ask_head(&mut self) {
        let Some(new) = self.new_shown() else { return };
        if new.folder.is_empty() || self.alone() {
            return;
        }
        self.daemons.ask_head(self.on, new.working_folder().to_owned());
        // Asked again only while unknown, as where the link dropped before the branches came.
        self.ask_branches_unknown();
    }

    fn look_at_head(&mut self) {
        if self.daemons.head_unasked() && self.page_shows() {
            self.ask_head();
        }
    }

    /// The project the new thread shown is in, which is none while it has no folder.
    fn new_project(&self) -> Option<ProjectAt> {
        let new = self.new_shown()?;
        self.list.read().project_in(self.on, &new.folder).map(|project| ProjectAt::new(self.on, project.id))
    }

    /// What was typed stays in the box, as T3 Code moves a draft.
    fn move_new(&mut self, app: &App, machine: Machine, folder: String) {
        let Some(new) = self.new_shown() else { return };
        if (machine, &folder) == (self.on, &new.folder) || self.starting() {
            return;
        }
        self.daemons.move_new(machine, folder);
        // A place chosen by hand no longer follows the default one.
        self.homing = false;
        self.on = machine;
        self.offered_checkout = None;
        self.see_new();
        self.ask_head();
        self.redraw(app);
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

    /// `None` until its pane has the copy of its thread.
    fn child(&self, id: ThreadAt) -> Option<&Rc<RefCell<Conversation>>> {
        self.companions.children().get(&id).and_then(ChildPane::conversation)
    }

    /// Those of the children's panes that have their thread.
    fn children_shown(&self) -> impl Iterator<Item = (ThreadAt, &Rc<RefCell<Conversation>>)> {
        self.companions.conversations()
    }

    fn conversation_of(&self, id: ThreadAt) -> Option<Rc<RefCell<Conversation>>> {
        match &*self.page.shown {
            PageContents::Thread(conversation) if self.shown_id() == Some(id) => Some(conversation.clone()),
            _ => None,
        }
    }

    /// The library's choices for the new thread, where the page shows one.
    fn new_shown(&self) -> Option<Arc<NewThread>> {
        self.page.new_shown(self.daemons.unsent())
    }

    fn starting(&self) -> bool {
        self.page.shown.starting()
    }

    /// Held, where the page cannot be left.
    fn show_thread(&mut self, app: &App, machine: Machine, thread: ThreadCopy) {
        let id = ThreadAt::new(machine, thread.read().id);
        let Some(leave) = self.page.shown.leave() else {
            return self.show_child(app, id);
        };
        let reachable = self.daemons.follows(id);
        let children = self.children_on(machine);
        // A conversation of its own, so that a request of the thread before cannot pass for one of this thread's, nor
        // its answer keys act here early.
        let conversation = Conversation::new(
            app,
            &self.page.lane,
            thread,
            reachable,
            children,
            machine,
            self.answers.clone(),
            &self.clicks,
            self.now.clone(),
            self.clipboard.clone(),
            self.visibility.chosen(),
        );
        self.leave_for(app, leave, machine, Showing::Thread(conversation));
    }

    /// Whether the page was left for `shown`, which it is not while a new thread on it is starting.
    #[must_use = "what follows showing a page must not run where the page was not left"]
    fn show_page(&mut self, app: &App, machine: Machine, shown: Showing) -> bool {
        let Some(leave) = self.page.shown.leave() else { return false };
        self.leave_for(app, leave, machine, shown);
        true
    }

    fn leave_for(&mut self, app: &App, leave: LeavePermit, machine: Machine, shown: Showing) {
        self.homing = false;
        let listed = self.stack().keys() == Layer::Column(Column::Threads);
        let left = self.shown_id();
        let showing = match &shown {
            Showing::Thread(conversation) => Some(ThreadAt::new(machine, conversation.borrow().thread().id)),
            Showing::New(_) => None,
        };
        let notes = std::mem::take(&mut self.page.notes);
        if let Some(left) = left {
            self.page.message_box.park_notes(left, notes);
        }
        if let Some(new) = self.new_shown() {
            let input = self.daemons.replace_new_draft(Arc::default());
            if !new.folder.is_empty() && (!input.is_empty() || (self.explicit_draft && new.handoff.is_none())) {
                self.list.park(Parked { machine: self.on, new, input });
            }
        }
        self.replace_shown(app, leave, machine, shown);
        let text = match showing {
            Some(id) => {
                self.page.notes = self.page.message_box.take_notes(id);
                self.take_up_edit(app, id);
                self.daemons.unsent().draft(DraftOf::Thread(id)).shown()
            }
            None => self.daemons.unsent().draft(DraftOf::New).text.clone(),
        };
        self.page.message_box.message.set_text(text);
        self.follow_menu(app, false);
        self.ask_head();
        self.reveal(app);
        if let Some(chat) = self.side_chat_wanted.take()
            && self.side_chat_parent(chat) == self.shown_id()
        {
            self.open_beside(app, chat);
        }
        self.find_waiting(app);
        let went_on = self.onward.take();
        if listed && went_on == Some(Onward(self.shown_id())) {
            self.cover_column(app, Column::Threads);
        }
    }

    /// The edit of a waiting message the thread's box held as it left the page goes on, or ends, as the page shows
    /// the thread again.
    fn take_up_edit(&mut self, app: &App, id: ThreadAt) {
        match self.daemons.take_up_edit(id) {
            Some(EditTakenUp::Editing(message)) => {
                if let PageContents::Thread(conversation) = &*self.page.shown {
                    conversation.borrow_mut().set_editing(app, Some(message));
                }
            }
            Some(EditTakenUp::InBox) => {
                self.note("The message being edited no longer waits. The edit is in the box.".to_owned());
            }
            Some(EditTakenUp::Ended) | None => {}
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
        for companion in self.companions.every() {
            let (view, room) = self.companion_view(companion);
            match self.laid.area(Pane::Companion(companion)) {
                Some(Area { x, y, width, height }) => {
                    room.set(width, height);
                    view.position(Edge::Left, x).position(Edge::Top, y).size(width, height).visible(true);
                }
                None => {
                    room.set(0, room.height());
                    view.visible(false);
                }
            }
        }
        let rules = frame::rules(&self.laid.panes, self.columns.middle, height);
        self.rules.size(self.columns.middle, height).visible(!self.laid.alone).set_text(rules);
        self.refused.visible(false);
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
        let together = !self.panes.companions().is_empty() && !zoomed && rows <= height;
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

    fn companion_view(&self, companion: Companion) -> (&View, &Room) {
        let pane = self.companions.get(companion).expect("a pane is kept while it is open");
        (pane.view(), pane.room())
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

    fn providers(&mut self, app: &App, on: Machine, first: bool) {
        self.dialogs.borrow_mut().welcome.open(on, first);
        self.cover(app, DialogKind::Welcome);
    }

    /// The dialog shows over what showed, the column with the keys staying beneath it.
    fn cover(&mut self, app: &App, kind: DialogKind) {
        match self.stack().keys() {
            Layer::Dialog(shown) => {
                self.cover.take_dialog();
                self.hide(app, shown);
            }
            Layer::Column(Column::Threads) => self.list.hide(),
            _ => {}
        }
        self.put_up(app, kind);
    }

    fn put_up(&mut self, app: &App, kind: DialogKind) {
        self.cover.put_up(kind);
        self.tell_showing(app);
        app.blur();
        self.frame(app);
        self.marks.list(app);
        self.marks.page(app);
        self.marks.panes(app);
        // Shown, and given the keyboard, once it covers the page.
        self.lend(app, kind, |dialogs, around| dialogs.get_mut(kind).shown(app, around));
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

    /// Lends the dialogs, with the screen around them, to `lent`, which must not reach the dialogs through the screen.
    /// The dialogs are given back before what the dialog of `kind` asked is carried out, as that may reach them.
    fn lend<R>(
        &mut self,
        app: &App,
        kind: DialogKind,
        lent: impl FnOnce(&mut Dialogs, &mut dyn DialogSurroundings) -> R,
    ) -> R {
        let dialogs = Rc::clone(&self.dialogs);
        let made = lent(&mut dialogs.borrow_mut(), self);
        let asks = std::mem::take(&mut self.queued);
        self.carry_out(app, &Instance::Dialog(kind), asks);
        if std::mem::take(&mut self.removal_asked) {
            self.marks.list(app);
        }
        made
    }

    /// Does what the dialog of `kind` makes of a key or an answer, and says whether the dialog took it.
    fn drive(
        &mut self,
        app: &App,
        kind: DialogKind,
        made: impl FnOnce(&mut Dialogs, &mut dyn DialogSurroundings) -> DialogOutcome,
    ) -> bool {
        let done = self.lend(app, kind, made);
        let took = !matches!(done, DialogOutcome::Passed);
        if took && self.stack().dialog() == Some(kind) {
            self.marks.over(app);
        }
        self.done(app, kind, done);
        took
    }

    fn done(&mut self, app: &App, kind: DialogKind, done: DialogOutcome) {
        match done {
            DialogOutcome::Passed | DialogOutcome::Took => {}
            DialogOutcome::Close => self.put_away(app),
            DialogOutcome::Settings(said) => {
                self.back_to_settings(app);
                if let Some(said) = said {
                    self.dialogs.borrow_mut().settings.tell(said);
                }
            }
            DialogOutcome::List => self.show_list(app),
            DialogOutcome::New { machine, folder, text } => self.new_with(app, machine, folder, text),
            DialogOutcome::Run(command) => {
                self.put_away(app);
                self.carry_out(app, &Instance::Dialog(kind), vec![Ask::Run(command)]);
            }
            DialogOutcome::Act(act) => self.settings_act(app, act),
            DialogOutcome::Apart(apart) => self.show_apart(app, apart),
        }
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

    fn open_draft(&mut self, app: &App, id: DraftId) {
        let Some(leave) = self.page.shown.leave() else { return };
        let Some(Parked { machine, new, input }) = self.list.take_draft(id) else {
            return self.reveal(app);
        };
        self.leave_for(app, leave, machine, Showing::New(Box::new(Arc::unwrap_or_clone(new))));
        self.daemons.replace_new_draft(input);
        self.explicit_draft = true;
        self.show_page_draft(app);
        self.marks.page(app);
    }

    fn new_with(&mut self, app: &App, machine: Machine, folder: String, text: Option<String>) {
        if self.starting() {
            return;
        }
        let (machine, folder) = match text {
            None => self.list.preferred(machine, &folder).unwrap_or((machine, folder)),
            Some(_) => (machine, folder),
        };
        self.offered_checkout = None;
        if self.on == machine
            && self.new_shown().is_some_and(|new| new.handoff.is_none() && new.folder == folder)
            && self.daemons.unsent().draft(DraftOf::New).is_empty()
        {
            self.explicit_draft = true;
            self.reveal(app);
        } else if let Some(id) = self.list.empty_in(machine, &folder) {
            self.open_draft(app, id);
        } else {
            let (_, agent, _) = self.here();
            let new = self.new_from_here(machine, agent, folder);
            if !self.show_page(app, machine, Showing::New(Box::new(new))) {
                return;
            }
            self.explicit_draft = true;
        }
        if let Some(text) = text {
            self.daemons.type_into(DraftOf::New, text);
            self.show_page_draft(app);
            self.marks.page(app);
        }
    }

    fn back_to_settings(&mut self, app: &App) {
        if self.stack().keys() == Layer::Column(Column::Threads) && !self.dialogs.borrow().settings.opened_from_list() {
            self.reveal(app);
        }
        self.cover(app, DialogKind::Settings);
    }

    fn show_apart(&mut self, app: &App, apart: SeparatePage) {
        match apart {
            SeparatePage::Keys => self.show_search(app, DialogKind::Keys),
            SeparatePage::Schedules => self.cover(app, DialogKind::Schedules),
            SeparatePage::Linear => {
                self.dialogs.borrow_mut().issues.show_key(self.on);
                self.cover(app, DialogKind::Issues);
            }
            SeparatePage::Machines => {
                let from_setup = self.stack().dialog() == Some(DialogKind::Welcome);
                let asked = self.dialogs.borrow_mut().machines.open(from_setup);
                self.cover(app, DialogKind::Machines);
                self.drive(app, DialogKind::Machines, |dialogs, around| dialogs.machines.chose(asked, around));
            }
            SeparatePage::Archived => {
                self.show_list(app);
                self.list.show_archived();
                self.list_changed(app);
            }
        }
    }

    fn say_unless(&self, told: bool) {
        if !told {
            self.dialogs.borrow_mut().settings.tell("Not changed, as the daemon could not be reached.");
        }
    }

    fn settings_act(&mut self, app: &App, act: Act) {
        match act {
            Act::Notify(mode) => {
                if let Some(refused) = self.notifications.choose(app, mode) {
                    self.dialogs.borrow_mut().settings.tell(refused);
                }
            }
            Act::Mode(mode) => {
                let told = self.daemons.set_default_mode(self.on, mode);
                self.say_unless(told);
            }
            Act::AgentsStartFast(allowed) => {
                let told = self.daemons.let_agents_start_fast(self.on, allowed);
                self.say_unless(told);
            }
            Act::Theme(choice) => {
                self.look.choose(app, choice);
                self.retheme(app);
            }
            Act::Visibility(visibility) => {
                self.visibility.choose(visibility);
                let children = self.children_shown().map(|(_, conversation)| conversation);
                let shown = match &*self.page.shown {
                    PageContents::Thread(conversation) => Some(conversation),
                    PageContents::New(_) => None,
                };
                for conversation in shown.into_iter().chain(children) {
                    conversation.borrow_mut().set_visibility(app, visibility);
                }
            }
            Act::Configure(action) => {
                self.drive(app, DialogKind::Settings, |dialogs, around| {
                    dialogs.settings.configuration.run(app, action, around);
                    DialogOutcome::Took
                });
            }
            Act::Manage(action) => {
                self.drive(app, DialogKind::Settings, |dialogs, around| {
                    dialogs.settings.updates.run(action, around);
                    DialogOutcome::Took
                });
            }
            Act::LoadedSkills(show) => {
                self.interface.show_loaded_skills(show);
                self.marks.page(app);
            }
            Act::Readable(readable) => {
                self.interface.keep_readable(readable);
                self.page.keep_readable(readable);
                self.marks.page(app);
            }
            Act::EveryProject(every) => {
                self.interface.list_every_project(every);
                self.list.list_every_project(every);
                self.list_changed(app);
            }
            Act::Connect(machine) => self.daemons.connect(machine),
            Act::Accounts => self.cover(app, DialogKind::Accounts),
            Act::Writer => self.cover(app, DialogKind::Writer),
            Act::Project(project) => self.show_defaults(app, project),
            Act::Setup(project) => self.show_setup(app, project),
            // Asked of the daemon by Settings itself.
            Act::EditGroup(_)
            | Act::FollowPreset(_)
            | Act::ResetPreference(_)
            | Act::Provider(..)
            | Act::RefreshProviders(_)
            | Act::Remove(_)
            | Act::Home(_)
            | Act::MakeHome { .. } => {}
        }
        self.marks.over(app);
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
        self.wanted.take_if(|id| id.machine == machine);
        self.page.message_box.forget_machine(machine);
        self.find_after.take_if(|(id, ..)| id.machine == machine);
        let kept_through = self.history.iter().take(self.history_at + 1).filter(|id| id.machine != machine).count();
        self.history.retain(|id| id.machine != machine);
        (self.history_at, self.stepping) = (kept_through.saturating_sub(1), None);
    }

    fn show_setup(&mut self, app: &App, id: ProjectAt) {
        let Some(project) = self.list.on(id.machine).project(id.id).cloned() else {
            self.dialogs.borrow_mut().settings.tell("Not opened, as the daemon could not be reached.");
            return;
        };
        let name = self.list.project_named(app, id).map(|(title, on)| format!("{title}{on}")).unwrap_or_default();
        self.cover(app, DialogKind::Setup);
        self.dialogs.borrow_mut().setup.show(app, id, &project, &name);
    }

    fn show_defaults(&mut self, app: &App, id: ProjectAt) {
        let available = self.list.available_for_settings(id, &|machine| self.up(machine));
        let machine = available.machine;
        if machine != Machine::HERE && self.machines.has(machine) && self.up(machine) && !self.list.has_listed(machine)
        {
            self.daemons.connect(machine);
            self.dialogs.borrow_mut().settings.wait_for_defaults(id, machine);
            return;
        }
        let id = available;
        let on = self.list.on(id.machine);
        let Some(project) = on.project(id.id) else { return };
        let defaults = project.defaults.clone();
        let title = self.list.project_named(app, id).map(|(title, on)| format!("{title}{on}")).unwrap_or_default();
        let own = defaults.model.as_ref().map(|model| model.agent.as_str());
        let (agents, mode) = match self.offered(id.machine) {
            Some(offered) => (offered.offered_to_choose(own), offered.default_mode),
            None => Default::default(),
        };
        self.cover_with_chooser(app, Some(id), ChooserSubject::Defaults { title, agents, defaults, mode });
    }

    /// `defaults` is the project whose defaults it chooses.
    fn cover_with_chooser(&mut self, app: &App, defaults: Option<ProjectAt>, choosing: ChooserSubject) {
        let on = defaults.map_or(self.on, |project| project.machine);
        self.cover(app, DialogKind::Chooser);
        let offered = self.offered(on);
        let offered = offered.as_ref();
        let remembered = offered.map(|offered| offered.remembered.clone()).unwrap_or_default();
        let names = offered.map(DaemonOffer::names).unwrap_or_default();
        let agents = {
            let mut dialogs = self.dialogs.borrow_mut();
            dialogs.chooser.show(app, on, defaults, choosing, remembered, names);
            dialogs.chooser.agents().to_vec()
        };
        for agent in agents {
            let _ = self.daemons.refresh_models(on, agent);
        }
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

    /// The thread `id` is a side chat beside, as its summary or its copy here says.
    fn side_chat_parent(&self, id: ThreadAt) -> Option<ThreadAt> {
        let list = self.list.read();
        let listed = list.threads.get(&id).filter(|summary| summary.side_chat).and_then(|summary| summary.parent);
        let held = || self.daemons.thread(id).and_then(|thread| thread.side_chat_of());
        listed.or_else(held).map(|parent| ThreadAt::new(id.machine, parent))
    }

    /// Yes while neither the list nor a copy of the thread has come, as they have not as the interface starts, so that
    /// a pane remembered then is not lost before it can be told.
    fn may_be_side_chat_of(&self, id: ThreadAt, parent: ThreadAt) -> bool {
        let known = self.list.read().threads.contains_key(&id) || self.daemons.thread(id).is_some();
        !known || self.side_chat_parent(id) == Some(parent)
    }

    fn is_side_chat_pane(&self, id: ThreadAt) -> bool {
        self.companions.children().get(&id).is_some_and(ChildPane::is_side_chat)
    }

    /// Of a side chat, whose deletion the list neither asked for nor tells of.
    fn ask_to_delete(&mut self, id: ThreadAt) -> bool {
        let asked = self.up(id.machine).then(|| self.daemons.delete_thread(id, false).ok()).flatten();
        let Some(ticket) = asked else { return false };
        self.asked.insert(ticket, PendingRequest::Delete(id.id));
        true
    }

    fn not_stopped(&mut self, app: &App, id: ThreadAt, task: u32, reason: &str) {
        if self.stack().dialog() == Some(DialogKind::Agents) && self.shown_id() == Some(id) {
            self.dialogs.borrow_mut().agents.not_stopped(task, reason);
            self.marks.over(app);
        } else {
            self.tell(id, &agents::not_stopped(reason));
        }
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

    fn new_from_here(&self, machine: Machine, agent: Option<String>, folder: String) -> NewThread {
        let offered = |agent: &String| self.offered(machine).is_some_and(|offered| offered.agent_names.contains(agent));
        let agent = agent.filter(|agent| machine == self.on || !self.list.has_listed(machine) || offered(agent));
        let carried = self.selection().filter(|_| agent.is_some() && agent == self.shown_agent());
        NewThread::carried(agent, carried, folder)
    }

    fn agents_of(&self) -> Option<(String, Lineage)> {
        let PageContents::Thread(conversation) = &*self.page.shown else { return None };
        let conversation = conversation.borrow();
        let thread = conversation.thread();
        let listed = self.list.read();
        let related = |id: ThreadId, state: &'static str| {
            let summary = listed.threads.get(&ThreadAt::new(self.on, id))?;
            let (title, runs_on) = (summary.title.clone(), crate::accounts::provider_name(&summary.agent).to_owned());
            let (thread, task, ran, stops, subagent) = (Some(ThreadAt::new(self.on, id)), None, None, false, false);
            Some(Agent { thread, task, state, stops, subagent, title, runs_on, ran })
        };
        let parent = thread.delegated_from.as_ref().and_then(|from| related(from.thread, "parent"));
        let source = thread
            .forked_from
            .as_ref()
            .and_then(|from| related(from.thread, if from.is_handoff() { "handoff ←" } else { "forked from" }));
        let handoffs = listed
            .threads
            .iter()
            .filter_map(|(at, summary)| {
                (at.machine == self.on && summary.handed_off_from == Some(thread.id)).then_some(at.id)
            })
            .filter_map(|id| related(id, "handoff →"));
        // As T3 Code lists a thread's side chats among its relationships, where each opens beside it.
        let side_chats = listed.side_chats(ThreadAt::new(self.on, thread.id));
        let side_chats = side_chats.into_iter().filter_map(|(at, summary)| {
            let state = if listed.activity_current(at.machine) && summary.state == ThreadState::Asking {
                "side chat, asking"
            } else {
                "side chat"
            };
            related(at.id, state)
        });
        let mut children: Vec<&Task> = Vec::new();
        for task in &thread.tasks {
            match children.iter_mut().find(|child| {
                child.child == task.child
                    && child.member == task.member
                    && (task.member.is_some() || child.machine == task.machine)
            }) {
                Some(child) => *child = task,
                None => children.push(task),
            }
        }
        let now = (self.now)().saturating_mul(1000);
        let reached = self.children();
        let children = children.into_iter().rev().map(|task| {
            let at = reached.of(task);
            let child = at.and_then(|at| listed.threads.get(&at));
            let current = at.is_some_and(|at| listed.activity_current(at.machine));
            let terminal = child.and_then(|c| c.activity.terminals.first()).copied();
            let active = child.is_some_and(|c| crate::list::runs(c.state) || c.commands_running > 0)
                || terminal.is_some_and(|t| t.working() || t.blocked());
            let runs = task.ended.is_none();
            let state = match child {
                _ if !current && (runs || active) => "unknown",
                Some(c) if c.state == ThreadState::Asking => "asking",
                _ if terminal.is_some_and(|t| t.blocked()) => "terminal blocked",
                Some(c) if c.state == ThreadState::Waiting => "waiting",
                Some(c) if c.state == ThreadState::Working => "running",
                Some(c) if c.commands_running > 0 => "background",
                _ if terminal.is_some_and(|t| t.working()) => "terminal running",
                _ => task.ended.as_ref().map_or(if child.is_some() { "running" } else { "starting" }, |end| {
                    conversation::outcome(end.status)
                }),
            };
            let model = reached.model(task);
            let mut runs_on =
                format!("{} · {}", crate::accounts::provider_name(&task.agent), model.as_deref().unwrap_or("default"));
            if let Some(machine) = reached.remote_name(task) {
                runs_on = format!("{runs_on} · on {machine}");
            }
            let (stops, subagent, title) = (runs, task.is_native(), task.title.clone());
            Agent { thread: at, task: Some(task.id), state, stops, subagent, title, runs_on, ran: task.ran_for(now) }
        });
        Some((
            thread.title().into_owned(),
            Lineage::new(
                parent.into_iter().chain(source).chain(handoffs).chain(side_chats).collect(),
                children.collect(),
            ),
        ))
    }

    fn children(&self) -> ChildLocator {
        self.children_on(self.on)
    }

    fn children_on(&self, machine: Machine) -> ChildLocator {
        ChildLocator::new(machine, self.machines.clone(), self.daemons.models().clone())
    }

    /// As T3 Code's drawer shows every terminal the thread has, or else starts its first.
    fn show_terminals(&mut self, app: &App) {
        let PageContents::Thread(conversation) = &*self.page.shown else { return };
        let running = conversation.borrow().thread().terminals.clone();
        if !self.reachable() {
            return;
        }
        let numbers = if running.is_empty() { vec![TerminalNumber(1)] } else { running };
        let shown: Vec<Companion> = numbers.into_iter().map(Companion::Terminal).collect();
        for &companion in &shown {
            self.engage(app, companion);
        }
        self.open_companions(app, shown);
    }

    /// They run on, as they do behind T3 Code's drawer hidden.
    fn hide_terminals(&mut self, app: &App) {
        let terminals = self.companions.terminals().keys();
        let shown: Vec<Companion> = terminals.map(|number| Companion::Terminal(*number)).collect();
        self.close_companions(app, shown);
    }

    /// Opening a number that does not run starts a terminal of that number.
    fn open_terminal(&mut self, app: &App, number: TerminalNumber) {
        let companion = Companion::Terminal(number);
        if self.panes.shows(companion) {
            return self.keys_to(app, Pane::Companion(companion));
        }
        if self.shown_id().is_some() && self.reachable() {
            self.engage(app, companion);
            self.open_companion(app, companion);
        }
    }

    /// As T3 Code numbers a new one: the least that neither runs nor shows.
    fn next_terminal(&self) -> TerminalNumber {
        let running = match &*self.page.shown {
            PageContents::Thread(conversation) => conversation.borrow().thread().terminals.clone(),
            PageContents::New(_) => Vec::new(),
        };
        let open = self.companions.terminals().keys().copied();
        let taken: BTreeSet<TerminalNumber> = running.into_iter().chain(open).collect();
        taken
            .into_iter()
            .fold(TerminalNumber(1), |next, number| if number == next { TerminalNumber(next.0 + 1) } else { next })
    }

    /// A pane closing itself gives the keys as T3 Code does: a terminal to the terminal after it among those open, or
    /// else to the one before, and any other to the pane beside it.
    fn close_itself(&mut self, app: &App, companion: Companion) {
        let Companion::Terminal(number) = companion else { return self.close_companion(app, companion) };
        let terminal = |companion| match companion {
            Companion::Terminal(number) => Some(number),
            _ => None,
        };
        let open: Vec<TerminalNumber> = self.panes.companions().into_iter().filter_map(terminal).collect();
        let at = open.iter().position(|open| *open == number);
        let next = at.and_then(|at| open.get(at + 1).or_else(|| open.get(at.checked_sub(1)?)).copied());
        self.close_companion(app, Companion::Terminal(number));
        if let Some(next) = next {
            self.keys_to(app, Pane::Companion(Companion::Terminal(next)));
        }
    }

    fn open_pane(&mut self, app: &App, companion: Companion) {
        match companion {
            Companion::Changes => {
                if self.shown_id().is_some() && self.reachable() {
                    self.engage(app, Companion::Changes);
                    self.open_companion(app, Companion::Changes);
                }
            }
            Companion::Terminal(number) => self.open_terminal(app, number),
            Companion::Child(id) => self.open_beside(app, id),
            Companion::PullRequest(id) => self.open_pull_request(app, id),
            Companion::File(id) => self.open_file(app, id, None),
            // Opened by splitting a pane, which it then fills.
            Companion::Launcher(_) => {}
        }
    }

    /// As T3 Code opens a subagent in its panel unless asked for its main view.
    fn open_beside(&mut self, app: &App, id: ThreadAt) {
        let companion = Companion::Child(id);
        if self.panes.shows(companion) {
            self.panes.give(Pane::Companion(companion));
            return self.reveal(app);
        }
        // Before its pane is laid out, which places only the children's panes there are.
        self.engage(app, companion);
        self.open_companion(app, companion);
    }

    /// What a companion needs, once among the panes, to show what it shows; [`Screen::release_companion`] undoes it.
    /// A terminal opens as it is drawn with room.
    fn engage(&mut self, app: &App, companion: Companion) {
        if self.shown_id().is_none() {
            return;
        }
        self.with_panes(app, |companions, around| companions.engage(app, companion, around));
        if let Companion::Child(id) = companion {
            self.listen_to_side_chat(id);
            self.open_child(app, id);
        }
    }

    fn listen_to_side_chat(&self, id: ThreadAt) {
        let Some(pane) = self.companions.children().get(&id) else { return };
        let this = self.this.clone();
        self.listen_for_paste(&pane.writing, Some(id));
        pane.writing.on_change(move |cx, _| {
            if let Some(screen) = this.upgrade()
                && let Ok(mut screen) = screen.try_borrow_mut()
            {
                let Some(typed) = screen.companions.children().get(&id).map(|pane| pane.writing.text()) else { return };
                screen.daemons.type_into(DraftOf::Thread(id), typed);
                screen.marks.pane(cx.app(), Companion::Child(id));
            }
        });
    }

    /// As T3 Code opens the one its panel is asked for: beside the thread, or given the keys where it shows.
    fn open_pull_request(&mut self, app: &App, id: PullRequestId) {
        let companion = Companion::PullRequest(id);
        if self.panes.shows(companion) {
            return self.keys_to(app, Pane::Companion(companion));
        }
        self.engage(app, companion);
        if self.companions.get(companion).is_some() {
            self.open_companion(app, companion);
        }
    }

    fn current_pull_request(&self) -> Option<PullRequestId> {
        let PageContents::Thread(conversation) = &*self.page.shown else { return None };
        conversation.borrow().thread().current_pull_request().map(PullRequestId::of)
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

    /// A link chosen in the thread shown: a file to show beside it or to edit, a pull request to show beside it or to
    /// browse, or another address for the browser, which opens only as the user chooses it, as T3 Code opens one.
    fn follow(&mut self, app: &App, target: Target, elsewhere: bool) {
        let PageContents::Thread(conversation) = &*self.page.shown else { return };
        let folder = conversation.borrow().thread().folder.clone();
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
            Target::File { path, line } if elsewhere => {
                self.edit(app, links::local(&folder, &path), line.unwrap_or(1));
            }
            Target::File { path, line } => self.open_file(app, FileId::of(&links::named(&folder, &path)), line),
        }
    }

    /// Only for a thread on this machine, whose files the editor here can reach. T3 Code reaches another machine's
    /// through an editor's own remote opening, which Lithium does not have.
    fn edit(&mut self, app: &App, path: std::path::PathBuf, line: u32) {
        if self.on != Machine::HERE {
            self.note("This thread's files are on another machine, so they open in an editor only there.".to_owned());
            self.marks.page(app);
            return;
        }
        opener::edit(app, path, line);
    }

    /// As T3 Code opens a file its panel is asked for: in a pane of its own beside the thread, or given the keys where
    /// it shows, at the line asked for.
    fn open_file(&mut self, app: &App, id: FileId, line: Option<u32>) {
        let companion = Companion::File(id);
        let shows = self.panes.shows(companion);
        if !shows {
            self.engage(app, companion);
        }
        if let (Some(pane), Some(line)) = (self.companions.file_mut(id), line) {
            pane.show_line(line);
        }
        if shows {
            self.keys_to(app, Pane::Companion(companion));
            self.marks.pane(app, companion);
        } else {
            self.open_companion(app, companion);
        }
    }

    /// Each pane showing the file the editor had reads it again, as `r` does.
    fn file_edited(&mut self, app: &App, path: &std::path::Path) {
        let PageContents::Thread(conversation) = &*self.page.shown else { return };
        let folder = conversation.borrow().thread().folder.clone();
        for id in self.companions.files_showing(&folder, path) {
            self.with_panes(app, |companions, around| companions.read_file(app, id, around));
            self.marks.pane(app, Companion::File(id));
        }
    }

    fn file_colored(&mut self, app: &App, colored: &viewer::FileHighlight) {
        if let Some(companion) = self.companions.file_colored(colored) {
            self.marks.pane(app, companion);
        }
    }

    fn open_child(&mut self, app: &App, id: ThreadAt) {
        if self.daemons.thread(id).is_some() {
            self.show_child(app, id);
        } else if !self.open_thread(id) {
            self.unopened(app, id, "the daemon cannot be reached");
        }
    }

    /// The panes the thread shown had when it last showed, but for what is known to be gone: a child its task no longer
    /// names or the list no longer has, and a terminal whose daemon says its shell has ended, which only the user starts
    /// again.
    fn remembered_panes(&self) -> Panes {
        let PageContents::Thread(conversation) = &*self.page.shown else { return Panes::default() };
        let conversation = conversation.borrow();
        let thread = conversation.thread();
        let Some(kept) = thread.started_by.and_then(|started_by| self.interface.panes(started_by)) else {
            return Panes::default();
        };
        let (children, reachable) = (self.children(), self.reachable());
        let here = ThreadAt::new(self.on, thread.id);
        kept.map(|companion| match companion {
            Companion::Terminal(number) if reachable && !thread.terminals.contains(&number) => None,
            companion => companion.map_child(|beside| {
                let id = match beside {
                    StoredChild::Task(task) => children.of(thread.tasks.iter().find(|named| named.id == task)?)?,
                    StoredChild::SideChat { side_chat } => ThreadAt::new(here.machine, ThreadId(side_chat)),
                };
                let list = self.list.read();
                let listed = !list.listed.contains(&id.machine) || list.threads.contains_key(&id);
                let beside = matches!(beside, StoredChild::Task(_)) || self.may_be_side_chat_of(id, here);
                (listed && beside).then_some(id)
            }),
        })
    }

    fn restore_panes(&mut self, app: &App) {
        if let PageContents::Thread(conversation) = &*self.page.shown {
            let conversation = conversation.borrow();
            if let Some(top) = conversation.thread().started_by.and_then(|id| self.reading.get(&id)) {
                conversation.resume_reading(*top);
            }
        }
        self.panes = self.remembered_panes();
        // So that each companion engaged has its room.
        self.frame(app);
        for companion in self.panes.companions() {
            self.engage(app, companion);
        }
    }

    fn keep_panes(&mut self) {
        let PageContents::Thread(conversation) = &*self.page.shown else { return };
        let conversation = conversation.borrow();
        let thread = conversation.thread();
        let Some(started_by) = thread.started_by else { return };
        let (children, here) = (self.children(), ThreadAt::new(self.on, thread.id));
        let kept = self.panes.map(|companion| {
            companion.map_child(|id| match thread.tasks.iter().find(|task| children.of(task) == Some(id)) {
                Some(task) => Some(StoredChild::Task(task.id)),
                None => self.may_be_side_chat_of(id, here).then_some(StoredChild::SideChat { side_chat: id.id.0 }),
            })
        });
        let kept = (!kept.companions().is_empty()).then_some(kept);
        drop(thread);
        drop(conversation);
        if self.controls.drag.is_none() {
            self.interface.keep_panes(started_by, kept.as_ref());
        }
    }

    /// A child's pane opened before the copy of its thread was held shows it once it is, and only then: its
    /// conversation then draws what moves of the copy itself.
    fn show_children(&mut self, app: &App) {
        let children = self.companions.children().keys();
        let held: Vec<ThreadAt> =
            children.filter(|id| self.child(**id).is_none() && self.daemons.copy(**id).is_some()).copied().collect();
        for id in held {
            self.show_child(app, id);
        }
    }

    fn show_child(&mut self, app: &App, id: ThreadAt) {
        let reachable = self.up(id.machine) && self.daemons.follows(id);
        let has_keys = self.stack().companion() == Some(Companion::Child(id));
        let Some(thread) = self.daemons.copy(id) else { return };
        let side_chat = thread.read().side_chat_of().is_some();
        let takes = side_chat && self.companions.children().get(&id).is_some_and(|pane| !pane.is_side_chat());
        // As the page's box takes the draft of the thread it shows.
        let draft = takes.then(|| {
            (self.daemons.unsent().draft(DraftOf::Thread(id)).text.clone(), self.page.message_box.take_notes(id))
        });
        let Some(pane) = self.companions.child_mut(id) else { return };
        if let Some((text, notes)) = draft {
            pane.take_messages(SIDE_CHAT_PLACEHOLDER);
            pane.writing.set_text(text);
            if has_keys {
                app.blur();
                pane.writing.focus();
            }
            for note in notes {
                if !self.page.notes.contains(&note) {
                    self.page.notes.push(note);
                }
            }
        }
        match pane.conversation() {
            Some(conversation) => {
                let mut conversation = conversation.borrow_mut();
                conversation.show(app, thread.clone());
                conversation.set_reachable(app, reachable);
            }
            None => {
                let children = ChildLocator::new(id.machine, self.machines.clone(), self.daemons.models().clone());
                let (now, clipboard) = (self.now.clone(), self.clipboard.clone());
                let shown = Conversation::new(
                    app,
                    pane.room(),
                    thread.clone(),
                    reachable,
                    children,
                    id.machine,
                    self.answers.clone(),
                    &self.clicks,
                    now,
                    clipboard,
                    self.visibility.chosen(),
                );
                pane.show(shown);
            }
        }
        self.tell_showing(app);
        self.find_waiting(app);
        self.marks.page(app);
        self.marks.pane(app, Companion::Child(id));
    }

    fn unopened(&mut self, app: &App, id: ThreadAt, reason: &str) {
        if let Some(pane) = self.companions.child_mut(id) {
            pane.unopened(format!("Cannot open it: {}", shown_reason(app, reason)));
            self.marks.pane(app, Companion::Child(id));
        }
    }

    fn open_companion(&mut self, app: &App, companion: Companion) {
        self.open_companions(app, [companion]);
    }

    /// Laid out and drawn once all are placed, so that none is sized or opened for a layout between two of them.
    fn open_companions(&mut self, app: &App, companions: impl IntoIterator<Item = Companion>) {
        let (middle, height) = self.panes_room(app);
        self.controls.reset();
        for companion in companions {
            if let Some(replaced) = self.panes.open(companion, middle, height) {
                self.release_companion(app, replaced);
            }
        }
        self.reveal(app);
    }

    fn close_companion(&mut self, app: &App, companion: Companion) {
        self.close_companions(app, [companion]);
    }

    /// As [`Screen::open_companions`], laid out and drawn once all are gone, with the user back on the page.
    fn close_companions(&mut self, app: &App, companions: impl IntoIterator<Item = Companion>) {
        for companion in companions {
            self.take_away(app, companion);
        }
        self.reveal(app);
    }

    /// Gone as closing it takes it, the keys it had going to the pane beside it, and nothing over the page touched.
    fn take_away(&mut self, app: &App, companion: Companion) {
        let (middle, height) = self.panes_room(app);
        if !self.panes.close(companion, middle, height) {
            return;
        }
        self.controls.reset();
        self.release_replaced(app, companion);
    }

    fn release_replaced(&mut self, app: &App, companion: Companion) {
        let unused = matches!(companion, Companion::Child(id) if self.unused_side_chat(id));
        self.release_companion(app, companion);
        if let Companion::Child(id) = companion
            && unused
        {
            self.ask_to_delete(id);
        }
    }

    fn unused_side_chat(&self, id: ThreadAt) -> bool {
        self.companions.children().get(&id).is_some_and(|pane| pane.unused(&self.model()))
    }

    fn release_companion(&mut self, app: &App, companion: Companion) {
        self.with_panes(app, |companions, around| companions.release(companion, around));
    }

    fn split(&mut self, app: &App, toward: PaneDirection) {
        let (middle, height) = self.panes_room(app);
        let before = self.panes.clone();
        let spare = self.share(app, false).details;
        let split = self.panes.split(toward, middle, height).or_else(|axis| {
            if spare > 0 && axis == Axis::Across { self.panes.split(toward, middle + spare, height) } else { Err(axis) }
        });
        let refused = match split {
            Ok(empty) => {
                self.controls.undo = Some(before);
                self.engage(app, empty);
                return self.reveal(app);
            }
            Err(Axis::Across) => format!("Split needs {} columns.", 2 * frame::COMPANION_LEAST + frame::RULE),
            Err(Axis::Down) => format!("Split needs {} rows.", 2 * frame::COMPANION_ROWS + frame::RULE),
        };
        self.refuse_layout(app, &refused);
    }

    fn refuse_layout(&mut self, app: &App, refused: &str) {
        let Some(Area { x, y, width, .. }) = self.laid.area(self.panes.keys()) else { return };
        let theme = app.theme();
        let said = cut_end(app, &format!(" {refused}"), usize::from(width));
        self.refused_text.fg(theme.error).set_text(said);
        self.refused.position(Edge::Left, x).position(Edge::Top, y).width(width).bg(theme.surface).visible(true);
    }

    fn offer_files(&self, app: &App, offers: &mut Vec<Offer>) {
        let PageContents::Thread(conversation) = &*self.page.shown else { return };
        let conversation = conversation.borrow();
        let thread = conversation.thread();
        let mut seen = std::collections::HashSet::new();
        for link in conversation.reply_links().into_iter().rev() {
            let Target::File { path, .. } = link.target else { continue };
            let id = FileId::of(&links::named(&thread.folder, &path));
            let companion = Companion::File(id);
            if seen.insert(id) && !self.panes.shows(companion) {
                offers.push(Offer { companion, name: one_line(app, &path), aside: Aside::Kind("file") });
            }
        }
    }

    /// After the views, the terminals that run hidden, the thread's pull requests in the order linked, then its children
    /// newest first, as the agents dialog lists them. The pull request T3 Code's panel would open takes its letter.
    fn offers(&self, app: &App) -> Vec<Offer> {
        let views = [
            (Companion::Changes, Command::Changes, "Changes", "c"),
            (Companion::Terminal(self.next_terminal()), Command::Terminal, "New terminal", "t"),
        ];
        let views = views.into_iter().filter(|(_, command, ..)| self.works(app, *command));
        let views = views.map(|(companion, _, name, letter)| Offer {
            companion,
            name: name.to_owned(),
            aside: Aside::Letter(letter),
        });
        let mut others: Vec<Offer> = Vec::new();
        if let PageContents::Thread(conversation) = &*self.page.shown {
            let conversation = conversation.borrow();
            let thread = conversation.thread();
            if self.works(app, Command::Terminal) {
                for &number in &thread.terminals {
                    let companion = Companion::Terminal(number);
                    let name = format!(
                        "Terminal {} · {} · {}",
                        number.0,
                        one_line(app, &self.machines.name(self.on)),
                        one_line(app, &thread.folder)
                    );
                    others.push(Offer { companion, name, aside: Aside::Kind("running") });
                }
            }
            let current = thread.current_pull_request().map(PullRequestId::of);
            for link in thread.shown_pull_requests() {
                let title = link.snapshot.as_ref().map(|snapshot| one_line(app, &snapshot.title)).unwrap_or_default();
                let name = if title.is_empty() {
                    format!("Pull request #{}", link.number)
                } else {
                    format!("#{} {title}", link.number)
                };
                let id = PullRequestId::of(link);
                let aside = if current == Some(id) { Aside::Letter("p") } else { Aside::Kind("pull request") };
                others.push(Offer { companion: Companion::PullRequest(id), name, aside });
            }
            let reached = self.children();
            for task in thread.tasks.iter().rev() {
                let Some(id) = reached.of(task) else { continue };
                if !others.iter().any(|child| child.companion == Companion::Child(id)) {
                    let (companion, name) = (Companion::Child(id), task.title.clone());
                    others.push(Offer { companion, name, aside: Aside::Kind("agent") });
                }
            }
            for (id, summary) in self.list.read().side_chats(ThreadAt::new(self.on, thread.id)) {
                let (companion, name) = (Companion::Child(id), one_line(app, &summary.title));
                others.push(Offer { companion, name, aside: Aside::Kind("side chat") });
            }
        }
        views.chain(others).filter(|offer| !self.panes.shows(offer.companion)).collect()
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

    fn keys_to(&mut self, app: &App, pane: Pane) {
        if self.panes.give(pane) && !self.stack().covered() {
            self.reveal(app);
        }
    }

    fn pane_at(&self, event: &MouseEvent) -> Option<Pane> {
        let listed_over = self.stack().column() == Some(Column::Threads) && self.columns.threads == 0;
        if self.stack().dialog().is_some() || listed_over {
            return None;
        }
        let (x, y) = (f64::from(event.x), f64::from(event.y));
        self.laid.panes.iter().map(|(pane, _)| *pane).find(|pane| match pane {
            Pane::Thread => self.page.view.rect().contains(x, y),
            Pane::Companion(companion) => self.companion_view(*companion).0.rect().contains(x, y),
        })
    }

    fn thread_covered(&self) -> bool {
        self.laid.alone && matches!(self.panes.keys(), Pane::Companion(_))
    }

    fn terminal_focused(&mut self, app: &App, number: TerminalNumber) {
        if self.companions.terminals().get(&number).is_some_and(TerminalPage::has_focus) {
            self.keys_to(app, Pane::Companion(Companion::Terminal(number)));
        }
    }

    fn replace_shown(&mut self, app: &App, leave: LeavePermit, machine: Machine, shown: Showing) {
        // Hidden first, so that what it tells the daemon as it goes reaches the daemon of its own thread.
        let dialog = self.stack().dialog();
        let about = match self.stack().keys() {
            Layer::Dialog(kind) => self.dialogs.borrow().get(kind).about_the_thread(),
            over => over == Layer::Column(Column::Details),
        };
        if about && let Some(kind) = self.cover.take_dialog() {
            self.hide(app, kind);
        }
        self.controls.reset();
        let companions = self.panes.close_all();
        for companion in &companions {
            self.release_companion(app, *companion);
        }
        // The details are the thread's, and the list goes with the dialog it showed under.
        let goes =
            |beneath: &Column| *beneath == Column::Details || (dialog.is_some() && self.stack().dialog().is_none());
        if let Some(beneath) = self.stack().column().filter(goes) {
            self.cover.take_column();
            self.hide_column(beneath);
        }
        let shown = match shown {
            Showing::Thread(conversation) => PageContents::Thread(conversation),
            Showing::New(new) => {
                self.daemons.open_new_thread(*new);
                PageContents::New(UnstartedThread::default())
            }
        };
        self.explicit_draft = false;
        if let PageContents::Thread(conversation) = &*self.page.shown {
            let conversation = conversation.borrow();
            if let Some(id) = conversation.thread().started_by {
                if let Some(top) = conversation.reading_position() {
                    self.reading.insert(id, top);
                } else {
                    self.reading.remove(&id);
                }
            }
        }
        self.page.show(leave, shown);
        self.page.fit_lane();
        self.on = machine;
        self.see_new();
        self.page.find.close();
        self.visited = None;
        self.moved_to_page();
        self.restore_panes(app);
        let changed = !companions.is_empty() || !self.panes.companions().is_empty();
        if about || (changed && !self.stack().covered()) {
            self.reveal(app);
        } else {
            if changed {
                self.frame(app);
                self.marks.panes(app);
            }
            self.marks.list(app);
        }
    }

    /// The palette and the keys view hide what they went over as they go.
    fn hide(&mut self, app: &App, kind: DialogKind) {
        self.lend(app, kind, |dialogs, around| {
            let dialog = dialogs.get_mut(kind);
            dialog.hide();
            dialog.hidden(app, around);
        });
        if matches!(kind, DialogKind::Search | DialogKind::Keys)
            && let Some((Some(from), _)) = self.cover.take_searched_from()
        {
            self.hide(app, from);
        }
    }

    fn hide_column(&mut self, column: Column) {
        match column {
            Column::Threads => self.list.hide(),
            Column::Details => self.details.unmark(),
        }
    }

    fn draw_dialog(&mut self, app: &App) {
        if let Some(kind) = self.stack().dialog() {
            self.lend(app, kind, |dialogs, around| dialogs.get_mut(kind).draw(app, around));
        }
    }

    fn draw_companions(&mut self, app: &App) {
        let shown = self.panes.companions();
        if shown.is_empty() {
            return;
        }
        let drawing = self.drawing(app);
        self.lend_panes(app, |companions, around| {
            for companion in shown {
                companions.lend(companion, around, |pane, around| {
                    pane.placed(around);
                    pane.draw(app, &around.model(), &drawing);
                });
            }
        });
    }

    fn draw_companion(&mut self, app: &App, companion: Companion) {
        let drawing = self.drawing(app);
        self.lend_panes(app, |companions, around| {
            companions.lend(companion, around, |pane, around| pane.draw(app, &around.model(), &drawing));
        });
    }

    /// Lends the panes, with what each reaches of the screen around them, carries out what each asked, and marks each
    /// pane lent to be drawn again.
    fn with_panes<R>(
        &mut self,
        app: &App,
        lent: impl FnOnce(&mut Companions, &mut companions::PaneSurroundings) -> R,
    ) -> R {
        let (made, lent) = self.lend_panes(app, lent);
        for by in lent {
            self.marks.pane(app, by.companion);
        }
        made
    }

    /// As [`Screen::with_panes`], to draw them, and so with nothing marked: what the panes were lent, then each pane lent.
    fn lend_panes<R>(
        &mut self,
        app: &App,
        lent: impl FnOnce(&mut Companions, &mut companions::PaneSurroundings) -> R,
    ) -> (R, Vec<companions::Opened>) {
        let mut around = around!(self);
        let made = lent(&mut self.companions, &mut around);
        let lent = around.done();
        let panes = lent.iter().map(|(by, _)| *by).collect();
        for (by, asks) in lent {
            self.carry_out(app, &Instance::Pane(by), asks);
        }
        (made, panes)
    }

    /// Which commands work, for the keys the panes' bars name, what the launcher offers where it shows, and how the
    /// list names each child's pane.
    fn drawing(&self, app: &App) -> PaneDrawFacts {
        // A pane names only keys that reach it, and only a command that can take a key in a pane can take one of those.
        let takes = keys::COMMANDS.iter().filter(|entry| takes_keys_in_panes(entry));
        let works = takes.map(|entry| entry.command).filter(|command| self.works(app, *command));
        PaneDrawFacts {
            review: self.action_key(app, Command::Review).map(|key| Hint {
                key: key.into(),
                command: Some(Command::Review),
                ..Hint::own("", "review")
            }),
            keys: self.keys.clone(),
            works: works.collect(),
            offers: if self.panes.vacant().is_some() { self.offers(app) } else { Vec::new() },
            terminals: self.companions.terminals().len(),
            named: self.companions.children().iter().map(|(id, pane)| (*id, pane.named(&self.list, self.on))).collect(),
        }
    }

    fn reveal(&mut self, app: &App) {
        self.wanted = None;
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
            || self.explicit_draft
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

    fn has_draft(&self) -> bool {
        self.explicit_draft || !self.daemons.unsent().draft(DraftOf::New).is_empty()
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

    /// The folder is the project's, where a thread's own may be a worktree of it.
    fn project_here(&self) -> (String, Option<String>) {
        let (folder, agent, project) = self.here();
        let on = project.map(|project| (self.list.on(project.machine), project.id));
        let project = on.as_ref().and_then(|(on, id)| on.project(*id));
        (project.map_or(folder, |project| project.folder.clone()), agent)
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

    fn current_group(&self) -> Option<GroupKey> {
        self.list.key_of(self.here().2.or_else(|| self.new_project())?)
    }

    fn resume_project(&mut self, app: &App, project: GroupKey) {
        let threads = self.list.project_threads(project);
        // Two machines may have listed their threads before the repository identity grouped them.
        let remembered = self.interface.last_threads();
        let last = remembered.iter().rev().find_map(|id| threads.iter().find(|(_, start)| *start == Some(*id)));
        if let Some((id, _)) = last.or_else(|| threads.first()) {
            self.open(app, *id);
        } else {
            match self.list.start_in_group(project, self.on, &self.daemons.avoided()) {
                Ok((machine, folder)) => self.new_with(app, machine, folder, None),
                Err(reason) => self.refuse_open(app, reason),
            }
        }
    }

    /// A thread the connection does not follow yet is not asked to look, as the daemon may no longer have it; opening
    /// it looks for itself.
    fn open(&mut self, app: &App, id: ThreadAt) {
        // A side chat lives inside its thread, as T3 Code opens one: its thread shows, with it beside.
        if let Some(parent) = self.side_chat_parent(id) {
            if self.shown_id() == Some(parent) {
                return self.open_beside(app, id);
            }
            self.side_chat_wanted = Some(id);
            return self.open(app, parent);
        }
        let on = id.machine;
        if self.daemons.thread(id).is_some() {
            if self.up(on) && self.daemons.follows(id) {
                _ = self.daemons.look_at_thread(id);
            }
            return match self.daemons.copy(id).filter(|_| self.shown_id() != Some(id)) {
                Some(thread) => self.show_thread(app, on, thread),
                None => self.reveal(app),
            };
        }
        match self.open_thread(id) {
            true => self.wanted = Some(id),
            false => self.refuse_open(app, "the daemon cannot be reached"),
        }
    }

    /// The copy of the thread opened is held by now.
    fn opened(&mut self, app: &App, id: ThreadAt) {
        let Some(thread) = self.daemons.copy(id) else { return };
        match self.wanted == Some(id) {
            true => self.show_thread(app, id.machine, thread),
            false => self.show_child(app, id),
        }
    }

    /// The new thread the page was starting is made, and its first message is sent.
    fn started(&mut self, app: &App, id: ThreadAt) {
        let machine = id.machine;
        let Some(thread) = self.daemons.copy(id) else { return };
        let agent = thread.read().agent.clone();
        let Some(EndedStart { then_new, leave }) = self.page.shown.end_start() else { return self.show_child(app, id) };
        let folder = self.daemons.unsent().new_thread().folder.clone();
        let children = self.children_on(machine);
        let conversation = Conversation::new(
            app,
            &self.page.lane,
            thread,
            true,
            children,
            machine,
            self.answers.clone(),
            &self.clicks,
            self.now.clone(),
            self.clipboard.clone(),
            self.visibility.chosen(),
        );
        self.replace_shown(app, leave, machine, Showing::Thread(conversation));
        self.reveal(app);
        if then_new {
            let new = self.new_from_here(machine, Some(agent), folder);
            if self.show_page(app, machine, Showing::New(Box::new(new))) {
                self.explicit_draft = true;
                self.note("Started in background.".to_owned());
            }
            self.marks.page(app);
        }
    }

    /// What the daemon opened again under the number of a thread followed is another conversation, which is not
    /// followed: opened from the list, it shows as any thread does.
    fn another(&mut self, app: &App, id: ThreadAt, folder: &str) {
        let folder = one_line(app, &folder_as_shown(folder, self.home.as_deref()));
        self.let_go(app, id, format!("what it holds as thread {} is another conversation, in {folder}", id.id.0));
        self.marks.page(app);
    }

    /// A thread followed when the link dropped, followed again on the new connection.
    fn reopened(&mut self, app: &App, id: ThreadAt) {
        let Some(running) = self.daemons.thread(id).map(|thread| thread.terminals.clone()) else { return };
        if self.conversation_of(id).is_none() {
            self.show_child(app, id);
        }
        if let Some(conversation) = self.conversation_of(id) {
            conversation.borrow_mut().set_reachable(app, true);
            self.with_panes(app, |companions, around| companions.follow_again(id, around));
        }
        // A terminal pane kept while the link was down that never opened is gone with its shell, as one
        // restored then would have been.
        if self.shown_id() == Some(id) {
            let pages = self.companions.terminals().iter();
            let unopened = pages.filter(|(_, page)| page.thread() != Some(id.id)).map(|(number, _)| *number);
            let gone: Vec<TerminalNumber> = unopened.filter(|number| !running.contains(number)).collect();
            let (middle, height) = self.panes_room(app);
            for number in gone {
                if self.panes.close(Companion::Terminal(number), middle, height) {
                    self.controls.reset();
                    self.release_companion(app, Companion::Terminal(number));
                }
            }
        }
        self.redraw(app);
    }

    /// As T3 Code moves a draft with something in it to the project added, rather than leave it behind.
    fn enter(&mut self, app: &App, id: ProjectAt) {
        let Some(folder) = self.list.on(id.machine).project(id.id).map(|project| project.folder.clone()) else {
            return;
        };
        let (_, agent, _) = self.here();
        let drafted = matches!(&*self.page.shown, PageContents::New(new) if !new.starting())
            && self.page.typed_any(self.daemons.unsent(), self.on);
        if drafted {
            self.reveal(app);
            self.move_new(app, id.machine, folder);
            self.list.choose_project(id);
            return;
        }
        match self.list.newest_in(id) {
            Some(thread) => self.open(app, thread),
            None => {
                let new = Showing::New(Box::new(NewThread::carried(agent, None, folder)));
                if self.show_page(app, id.machine, new) {
                    self.list.choose_project(id);
                }
            }
        }
    }

    /// Saved while it can still be told, as a project gone from the list no longer says which folder was its.
    fn see_new(&mut self) {
        self.new_in = self.new_project();
    }

    fn project_gone(&mut self, app: &App, id: ProjectAt) {
        let listed = self.stack().keys() == Layer::Column(Column::Threads);
        if self.show_home(app, Some(id)) && listed {
            self.show_list(app);
        }
    }

    #[must_use = "what follows showing a page must not run where the page was not left"]
    fn show_home(&mut self, app: &App, besides: Option<ProjectAt>) -> bool {
        if self.starting() {
            return false;
        }
        let home = self.home(besides);
        let homing = home.is_none();
        let (machine, folder) = home.unwrap_or((Machine::HERE, String::new()));
        // The old destination is gone. Keep a first message returned after a failed start in the visible box.
        if self.new_shown().is_some() {
            self.move_new(app, machine, folder);
        } else if !self.show_page(app, machine, Showing::New(Box::new(NewThread::named(None, folder)))) {
            return false;
        }
        self.homing = homing;
        true
    }

    /// An unwritten new thread waiting on the machine that has just come to be the one no thread starts on unasked was
    /// put there by the default and not picked, so it follows the default again. What this machine avoids is not known
    /// until its daemon has said its kind, and the first word of it moves nothing: where the interface opened was either
    /// asked for or settled knowing it.
    fn follow_avoided(&mut self, app: &App) {
        let avoided = self.daemons.reachability().map(|_| self.daemons.avoided());
        if self.avoided == avoided {
            return;
        }
        let before = mem::replace(&mut self.avoided, avoided);
        let came = before.is_some_and(|before| !before.contains(&self.on)) && self.avoids(self.on);
        if came && self.new_shown().is_some() && self.page.box_empty(self.daemons.unsent(), self.on) {
            self.homing = true;
        }
        self.find_home(app);
    }

    fn offer_checkout(&mut self, app: &App) {
        if self.up(self.on) || self.shown_id().is_some() {
            self.offered_checkout = None;
            return;
        }
        let Some(project) = self.new_project() else { return };
        if self.offered_checkout != Some(project) && !self.stack().covered() && self.works(app, Command::Host) {
            self.offered_checkout = Some(project);
            self.run(app, Command::Host);
        }
    }

    fn find_home(&mut self, app: &App) {
        let Some(new) = self.new_shown() else { return };
        let NewThread { named, carried, folder, .. } = &*new;
        if !self.homing || self.stack().covered() || !self.page.box_empty(self.daemons.unsent(), self.on) {
            return;
        }
        // Whether this machine is one a new thread goes to is not known until its daemon has said its kind.
        if self.daemons.reachability().is_none() {
            return;
        }
        let alone = || {
            let machine = self.model().starts_alone()?;
            Some((machine, self.offered(machine)?.scratch.clone()?))
        };
        // A page in a folder leaves it for no thread without a project, unless no thread starts on its machine unasked.
        let placed = !folder.is_empty() && !self.avoids(self.on);
        // Wait only for live workspaces already requested. The catalogue supplies the other projects.
        let home = match self.unlisted() {
            true => self.last_used(None),
            false => self.home(None).or_else(|| alone().filter(|_| !placed)),
        };
        let Some((machine, folder)) = home.filter(|(machine, home)| (*machine, home) != (self.on, folder)) else {
            return;
        };
        let alone = self.offered(machine).is_some_and(|offered| offered.scratch.as_ref() == Some(&folder));
        let new = NewThread::with(named.clone(), carried.clone(), folder);
        if self.show_page(app, machine, Showing::New(Box::new(new))) {
            self.homing = alone;
        }
    }

    /// The project the user last sent a message in, or else the one most recently at work, of those on a machine a
    /// new thread goes to unasked.
    fn home(&self, besides: Option<ProjectAt>) -> Option<(Machine, String)> {
        let recent = || self.list.home(besides, &self.daemons.avoided());
        self.last_used(besides).or_else(recent)
    }

    fn last_used(&self, besides: Option<ProjectAt>) -> Option<(Machine, String)> {
        let last = self.interface.last_project()?;
        let machine = match &last.machine {
            Some(name) => self.machines.named(name)?,
            None => Machine::HERE,
        };
        let (machine, folder) = self.list.preferred(machine, &last.folder)?;
        let project = self.list.read().project_in(machine, &folder)?.id;
        let taken = Some(ProjectAt::new(machine, project)) != besides && !self.avoids(machine);
        taken.then_some((machine, folder))
    }

    fn avoids(&self, machine: Machine) -> bool {
        self.daemons.avoided().contains(&machine)
    }

    fn unlisted(&self) -> bool {
        self.machines
            .all()
            .into_iter()
            .any(|machine| self.up(machine) && !self.daemons.dormant(machine) && !self.list.has_listed(machine))
    }

    /// A thread followed before the link dropped that the daemon will not open again is one it no longer has.
    fn refused(&mut self, app: &App, machine: Machine, asked: PendingRequest, reason: &str) {
        match asked {
            PendingRequest::Thread(id) => {
                let id = ThreadAt::new(machine, id);
                self.unopened(app, id, reason);
                if self.wanted == Some(id) {
                    self.wanted = None;
                    self.refuse_open(app, reason);
                }
            }
            PendingRequest::Delete(id) => {
                self.list.not_deleted(ThreadAt::new(machine, id));
                self.list.tell(format!("Cannot delete it: {}", shown_reason(app, reason)));
            }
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

    /// Of a thread deleted.
    fn forget(&mut self, started_by: SendId) {
        self.interface.keep_panes(started_by, None);
        self.interface.remember(&[started_by], None);
        self.reading.remove(&started_by);
    }

    /// The library put the new thread's first message back in its box.
    fn start_refused(&mut self, app: &App, note: String) {
        if self.page.shown.end_start().is_none() {
            return;
        }
        self.show_page_draft(app);
        self.note(self.send_notice(DraftOf::New, &note));
        self.marks.page(app);
    }

    /// What the daemon had yet to show it took, which the library put back in the thread's box as the link dropped for
    /// good.
    fn given_back(&mut self, app: &App, id: ThreadAt) {
        self.show_draft(app, DraftOf::Thread(id));
        self.tell(id, &self.send_notice(DraftOf::Thread(id), GAVE_UP));
        self.marks.page(app);
    }

    /// The project of the page shown is the one a new thread starts in where nothing else says. A thread without a
    /// project is in none to come back to.
    fn use_project(&mut self) {
        if !self.alone() {
            let used = LastProject { machine: self.machines.paired_name(self.on), folder: self.project_here().0 };
            self.interface.use_project(used);
        }
    }

    /// The new thread the page shows starts, with what its box holds as its first message.
    fn start_new(&mut self, app: &App, then_new: bool, directive: Option<(String, bool)>) {
        if self.model().needs_provider() {
            return self.providers(app, self.on, false);
        }
        if let Some(why) = self.start_waits(app) {
            self.note(why);
            return self.marks.page(app);
        }
        let alone = self.alone();
        let Some(new) = self.page.shown.new_mut() else { return };
        // The library asks again of the next connection where this one ends first.
        let (started, clear) = match directive {
            Some((text, from_box)) => (self.daemons.start_command(self.on, alone, text), Some(from_box)),
            None => (self.daemons.start(self.on, alone), None),
        };
        match started.map(|()| new.start(then_new)) {
            Ok(()) => {
                self.use_project();
                match clear {
                    None => self.empty_box(app),
                    Some(true) => self.clear_command(app),
                    Some(false) => {}
                }
                self.page.notes.clear();
                self.marks.panes(app);
            }
            Err(error) => self.note(format!("Not sent, as the system gave nothing to name it by: {error}.")),
        }
        self.marks.page(app);
    }

    /// As T3 Code's does, for a thread settled or archived while it shows.
    fn go_on(&mut self, app: &App, left: ThreadAt, next: Option<ThreadAt>) {
        if self.shown_id() != Some(left) {
            return;
        }
        if self.stack().keys() == Layer::Column(Column::Threads) {
            self.onward = Some(Onward(next));
        }
        match next {
            Some(next) => self.open(app, next),
            None => self.new_in_project(app),
        }
    }

    fn new_in_project(&mut self, app: &App) {
        let (folder, _) = self.project_here();
        self.new_with(app, self.on, folder, None);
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

    fn let_go(&mut self, app: &App, id: ThreadAt, why: String) {
        self.daemons.let_go(id);
        match self.conversation_of(id).zip(self.page.shown.leave()) {
            Some((conversation, leave)) => {
                let thread = conversation.borrow().thread();
                // Not the thread's own folder, which may be a worktree deleted with it, or one made for it alone where
                // it had no project.
                let on = self.list.on(id.machine);
                let folder =
                    on.project(thread.project).map_or_else(|| thread.folder.clone(), |project| project.folder.clone());
                let new = Showing::New(Box::new(NewThread::named(Some(thread.agent.clone()), folder)));
                self.replace_shown(app, leave, id.machine, new);
                self.empty_box(app);
                self.page.notes = vec![
                    format!("The daemon no longer has this thread: {why}. Enter starts a new thread here.").into(),
                ];
            }
            // As the page stops being the thread, its pane closes, so that nothing keyed on the number can reach what
            // the daemon may hold under it now. The daemon closes it, not the user, so what is over the page, and an
            // open on its way, stay.
            None => {
                self.page.message_box.take_notes(id);
                self.find_after.take_if(|(waits, ..)| *waits == id);
                if let Some(pane) = self.companions.children().get(&id) {
                    let (title, _) = pane.named(&self.list, self.on);
                    let named = match title.is_empty() {
                        true => "the thread of a pane".to_owned(),
                        false => format!("the thread “{title}”"),
                    };
                    self.take_away(app, Companion::Child(id));
                    self.frame(app);
                    match self.stack().covered() {
                        true => self.marks.panes(app),
                        false => self.give_keys(app),
                    }
                    self.note(format!("The daemon no longer has {named}: {why}. Its pane is closed."));
                }
            }
        }
        self.marks.page(app);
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
        // A request's answers end with the link, as an asking's does, so each feature that asked either hears so.
        let mut lost: Vec<(Ticket, Instance)> = (self.asked.iter())
            .filter_map(|(ticket, asked)| match asked {
                PendingRequest::Heard { by, from } if *from == Some(machine) => Some((*ticket, by.clone())),
                _ => None,
            })
            .collect();
        lost.sort_by_key(|(ticket, _)| *ticket);
        for (ticket, by) in lost {
            self.asked.remove(&ticket);
            self.heard_by(app, &by, ticket, machine, feature::Answer::Dropped);
        }
        let unanswered: Vec<PendingRequest> =
            unanswered.into_iter().filter_map(|ticket| self.asked.remove(&ticket)).collect();
        for asked in unanswered {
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
        let children = self.companions.children().keys();
        let unopened = children.filter(|id| id.machine == machine && self.child(**id).is_none());
        for id in unopened.copied().collect::<Vec<_>>() {
            self.open_child(app, id);
        }
        if self.on == machine {
            self.with_panes(app, |companions, around| companions.reconnected(app, around));
        }
        self.redraw(app);
    }

    /// The other of the palette and the keys view goes first, so that this one shows over what that one covered.
    fn show_search(&mut self, app: &App, which: DialogKind) {
        if matches!(self.stack().dialog(), Some(DialogKind::Search | DialogKind::Keys)) {
            self.put_away(app);
        }
        // The keys view lists the keys of what it goes over as they are drawn.
        self.flush(app);
        // Asked before the view covers it, since what works depends on what has the keyboard.
        let (offered, from) = match which {
            DialogKind::Keys => (Vec::new(), Some(self.keys_here(app))),
            _ => {
                let mut target = self.search_target(app);
                let commands = self.palette_commands(app, &mut target);
                self.searched = Some(target);
                (commands, None)
            }
        };
        let settings = self.works(app, Command::Settings);
        let focused = app.focused();
        if self.stack().covered() {
            match self.stack().keys() {
                Layer::Dialog(dialog) => {
                    self.dialogs.borrow().get(dialog).view().visible(false);
                }
                Layer::Column(Column::Threads) => self.list.covered(),
                _ => {}
            }
            let dialog = self.cover.take_dialog();
            self.cover.remember_search(dialog, focused);
        }
        self.put_up(app, which);
        {
            let search = &mut self.dialogs.borrow_mut().search;
            match from {
                Some(from) => search.show_keys(from, &self.keys.borrow()),
                None => search.show(self.shown_id().map(|shown| shown.id), offered, settings),
            }
        }
        self.marks.over(app);
    }

    fn keys_here(&self, app: &App) -> KeysOrigin {
        let (heading, hints) = match self.stack().keys() {
            Layer::Dialog(kind) => self.dialogs.borrow().get(kind).keys(),
            Layer::Column(Column::Threads) => ("Here, in the projects list", self.list.named.all()),
            Layer::Column(Column::Details) => ("Here, in the details", details::HINTS.to_vec()),
            Layer::Pane(Companion::Child(id))
                if let Some(child) = self.child(id)
                    && child.borrow().holds_keys() =>
            {
                ("Here, in review", child.borrow().answer_hints(app))
            }
            Layer::Pane(companion) if let Some(pane) = self.companions.get(companion) => pane.keys(),
            Layer::Page(PageLayer::Review) if let Some(page) = self.page_conversation() => {
                ("Here, in review", page.borrow().answer_hints(app))
            }
            _ => ("Here, on the page", self.page.named.all()),
        };
        KeysOrigin { heading, own: hints.into_iter().filter(|hint| hint.command.is_none()).collect() }
    }

    /// The palette or the keys view goes, and what it went over shows again as it was.
    fn put_away(&mut self, app: &App) {
        let Some((dialog, focused)) = self.cover.take_searched_from() else { return self.reveal(app) };
        self.hide(app, DialogKind::Search);
        self.cover.restore_dialog(dialog);
        if let Some(dialog) = dialog {
            self.dialogs.borrow().get(dialog).view().visible(true);
        }
        self.frame(app);
        match self.stack().keys() {
            Layer::Dialog(dialog) => self.dialogs.borrow_mut().get_mut(dialog).shown_again(app),
            Layer::Column(Column::Threads) => self.list.shown_again(),
            _ => {}
        }
        if let Some(focused) = focused {
            app.focus(&focused);
        }
        self.marks.over(app);
        // The page beside the threads gets back its room beside the details.
        if self.page_shows() {
            self.marks.page(app);
        }
    }

    fn search_typed(&mut self, app: &App) -> u64 {
        let mut typed = 0;
        self.lend(app, DialogKind::Search, |dialogs, around| typed = dialogs.search.typed(around));
        if matches!(self.stack().dialog(), Some(DialogKind::Search | DialogKind::Keys)) {
            self.marks.over(app);
        }
        typed
    }

    fn search_due(&mut self, app: &App, typed: u64) {
        self.lend(app, DialogKind::Search, |dialogs, around| dialogs.search.due(typed, around));
        if matches!(self.stack().dialog(), Some(DialogKind::Search | DialogKind::Keys)) {
            self.marks.over(app);
        }
    }

    fn refuse_open(&mut self, app: &App, reason: &str) {
        self.find_after = None;
        if self.stack().dialog() == Some(DialogKind::Search) {
            self.dialogs.borrow_mut().search.tell(format!("Cannot open it: {}", shown_reason(app, reason)));
            self.marks.over(app);
        } else {
            self.list.refuse(app, reason);
        }
    }

    fn open_find(&mut self, app: &App, query: Option<&str>, from: Option<ItemId>) {
        let PageContents::Thread(conversation) = &*self.page.shown else { return };
        self.page.find.open(query);
        conversation.borrow_mut().find(app, &self.page.find.query(), from);
        self.page.find.ran();
        self.marks.page(app);
    }

    /// A side chat's hit is lit in its pane, as the thread shown's is on the page.
    fn find_waiting(&mut self, app: &App) {
        let Some((thread, query, item)) = self.find_after.take() else { return };
        let beside = self.child(thread).filter(|_| self.is_side_chat_pane(thread)).cloned();
        match beside {
            _ if self.stack().covered() => {}
            _ if self.shown_id() == Some(thread) => return self.open_find(app, Some(&query), Some(item)),
            Some(conversation) => {
                conversation.borrow_mut().find(app, &query, Some(item));
                return self.marks.pane(app, Companion::Child(thread));
            }
            None => {}
        }
        let opening = self.side_chat_wanted == Some(thread) || self.companions.children().contains_key(&thread);
        if self.wanted == Some(thread) || opening {
            self.find_after = Some((thread, query, item));
        }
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
            self.controls.reset();
        }
        self.frame(app);
        if self.controls.active() {
            self.draw_controls(app);
        }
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
        if self.controls.confirming() {
            app.blur();
        }
    }
}

/// The context of the dialog lent out, whose asks wait in `queued` until the dialogs are given back.
impl Context for Screen {
    fn model(&self) -> Model<'_> {
        Screen::model(self)
    }

    fn daemons(&mut self) -> &mut Daemons {
        &mut self.daemons
    }

    fn queue(&mut self, ask: Ask) {
        self.queued.push(ask);
    }

    fn remove_project(&mut self, project: ProjectAt) -> Option<Ticket> {
        let ticket = self.daemons.remove_project(project)?;
        self.queue(Ask::Hear(ticket, Some(project.machine)));
        self.removal_asked = true;
        Some(ticket)
    }
}

impl DialogSurroundings for Screen {
    fn start_waits(&self, app: &App) -> Option<String> {
        self.start_waits(app)
    }
    fn on(&self) -> Machine {
        self.on
    }

    fn reachable(&self) -> bool {
        Screen::reachable(self)
    }

    fn up(&self, machine: Machine) -> bool {
        Screen::up(self, machine)
    }

    fn down(&self) -> Option<&'static str> {
        feature::down_word(&self.daemons, self.on).map(|(word, _)| word)
    }

    fn now(&self) -> u64 {
        (self.now)()
    }

    fn starting(&self) -> bool {
        Screen::starting(self)
    }

    fn machine_named(&self, app: &App, machine: Machine) -> Option<String> {
        Screen::machine_named(self, app, machine)
    }

    fn list(&self) -> &List {
        &self.list
    }

    fn thread(&self) -> Option<Arc<Thread>> {
        self.daemons.thread(self.shown_id()?)
    }

    fn here(&self) -> (String, Option<String>, Option<ProjectAt>) {
        Screen::here(self)
    }

    fn new_project(&self) -> Option<ProjectAt> {
        Screen::new_project(self)
    }

    fn home(&self) -> Option<&str> {
        self.home.as_deref()
    }

    fn agents(&self) -> Option<(String, Lineage)> {
        self.agents_of()
    }

    fn writer(&self, machine: Machine) -> Option<WriterOffer> {
        self.offered(machine).and_then(|offered| offered.writer)
    }

    fn held(&self, app: &App) -> settings::SettingsValues {
        let offered = self.offered(self.on);
        let mut machines = self.machines.all();
        machines.sort_by_key(|machine| *machine != self.on);
        let providers = machines
            .into_iter()
            .map(|machine| settings::ProviderHost {
                machine,
                name: if machine == Machine::HERE {
                    "This machine".to_owned()
                } else {
                    one_line(app, &self.machines.name(machine))
                },
                controller: self.machines.is_controller(machine),
                dormant: self.daemons.dormant(machine),
                up: self.up(machine),
                accounts: self
                    .offered(machine)
                    .filter(|_| self.up(machine) && (machine == Machine::HERE || self.list.has_listed(machine)))
                    .map(|offer| offer.accounts),
            })
            .collect();
        let group = self.daemons.machines_listed();
        settings::SettingsValues {
            on: self.on,
            models: self.daemons.models().clone(),
            machine: Screen::machine_named(self, app, self.on),
            theme: self.look.choice(),
            themes: self.look.offered(),
            notify: self.notifications.mode(),
            visibility: self.visibility.chosen(),
            preferences: group.and_then(|group| group.preferences.clone()),
            presets: group.map(|group| group.presets.clone()).unwrap_or_default(),
            loaded_skills: self.interface.shows_loaded_skills(),
            readable: self.interface.keeps_readable(),
            every_project: self.interface.lists_every_project(),
            mode: offered.as_ref().map(|offered| offered.default_mode).unwrap_or_default(),
            agents_start_fast: offered.as_ref().is_some_and(|offered| offered.agents_start_fast),
            writer: offered.as_ref().and_then(|offered| offered.writer.clone()).map(|offer| offer.writer),
            providers,
            projects: self.list.in_settings(app, &|machine| self.up(machine)),
        }
    }

    fn bindings(&self) -> Ref<'_, Keys> {
        self.keys.borrow()
    }

    fn disconnected(&self, name: &str) -> Option<Disconnected> {
        self.machines.named(name).and_then(|machine| self.daemons.down(machine))
    }

    fn rewind(&mut self, id: ThreadAt, message: ItemId, files: bool, prompt: String) {
        if !Screen::reachable(self) {
            return;
        }
        if let Some(ticket) = self.daemons.rewind(id, message, files) {
            self.asked.insert(ticket, PendingRequest::Rewind { thread: id.id, prompt });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::WholeList;
    use crate::testing::*;
    use lithium_client::machine::Linked;
    use lithium_protocol::Bytes;
    use lithium_protocol::machines::{MachineKind, Member};
    use lithium_protocol::request;
    use lithium_protocol::{
        AcceptedAnswers, Answer, ClientMessage, Deleted, Failure, FileEntry, FileMatches, ForkedFrom, Found,
        GroupUpdate, Head, ItemId, ItemKind, Limit, LimitReading, Limits, ModelList, Models, NewWorktree, Project,
        ProjectRepository, Question, RemoteChild, Reply, RequestId, RuntimeMode, Setting, Settings, ThreadEvent,
        ThreadPlace, ThreadState, ThreadSummary, Upload, UsedPercent, Window, WorkspaceUpdate,
    };
    use opentui::testing::TestApp;
    use std::num::NonZeroU32;

    #[test]
    fn a_title_on_another_machine_opens_there_even_when_its_thread_number_matches_the_one_shown() {
        let (app, machines, sent) = among(100, 24, thread_page(earlier()), &["mini"], |_| Machine::HERE);
        let mini = machines.named("mini").unwrap();
        let threads = vec![summary(1, "/Users/someone/app", "Port the app", ThreadState::Idle)];
        let projects = projects_of(&threads);
        let list = WholeList { projects, threads, ..Default::default() };
        app.proxy().send(FromMachine { machine: mini, said: list }).unwrap();
        settled(&app);
        app.press("alt+k");
        app.type_text("Port the app");
        app.advance(search::PAUSE);
        let frame = settled(&app);
        app.press("enter");
        assert_eq!(
            sent.borrow().last(),
            Some(&(mini, ClientMessage::Open(request::Open { thread: THREAD }))),
            "{frame}"
        );
    }

    #[test]
    fn a_typed_message_goes_to_the_daemon_whole_and_the_box_empties() {
        let (app, sent) = screen();

        app.type_text("What is two plus two?");
        app.press("enter");

        assert_eq!(unnamed(&sent.borrow()), [message(THREAD, "What is two plus two?")]);
        assert!(!app.render().text().contains("What is two plus two?"));
    }

    #[test]
    fn a_pasted_path_and_a_long_paste_are_attached_to_the_message_sent() {
        let (app, sent) = screen();
        let directory = TestDirectory::new("attaching");
        let shot = directory.0.join("a shot.png");
        std::fs::write(&shot, b"\x89PNG pixels").unwrap();
        let long = "x".repeat(32 * 1024);

        app.paste(&shot.display().to_string().replace(' ', "\\ "));
        app.paste(&long);
        app.type_text("Look");
        app.press("enter");

        let image = Upload {
            name: "a shot.png".to_owned(),
            media_type: "image/png".to_owned(),
            bytes: Bytes(b"\x89PNG pixels".to_vec()),
            pasted: false,
        };
        let text = Upload {
            name: "pasted-text.txt".to_owned(),
            media_type: "text/plain".to_owned(),
            bytes: Bytes(long.into_bytes()),
            pasted: true,
        };
        let ClientMessage::Send(request::Send { text: typed, attachments, .. }) = &unnamed(&sent.borrow())[0] else {
            panic!()
        };
        assert_eq!((typed.as_str(), &attachments[..]), ("Look", &[image, text][..]));
    }

    #[test]
    fn up_recalls_the_prompts_sent_newest_first_and_never_replaces_what_is_typed() {
        let mut thread = earlier();
        thread.apply(&ThreadEvent::MessageWaiting {
            agent: None,
            item: ItemId(2),
            text: "Second".to_owned(),
            send_id: None,
            selection: None,
            attachments: Vec::new(),
            held: false,
            unattended: false,
        });
        thread.apply(&ThreadEvent::TurnStarted { message: ItemId(2), at: None });
        let (app, sent) = showing(80, 20, thread);

        for key in ["up", "up", "down", "enter"] {
            app.press(key);
        }
        app.type_text("A draft");
        for key in ["up", "enter", "up", "down"] {
            app.press(key);
        }
        app.type_text("Fresh");
        app.press("enter");

        let texts = ["Second", "A draft", "Fresh"];
        // The turn the second message opened still runs, so each goes into it.
        assert_eq!(unnamed(&sent.borrow()), texts.map(|text| message_into(THREAD, text, ItemId(2))));
    }

    #[test]
    fn enter_in_an_open_menu_mentions_the_file_and_sends_nothing() {
        let (app, sent) = screen();
        app.type_text("Read @mai");
        let request = request_of(
            |sent| matches!(sent, ClientMessage::Files(request::Files { folder, query }) if folder == "/home/someone/project" && query == "mai"),
        );
        let entries = vec![FileEntry { path: "src/main.rs".to_owned(), folder: false }];
        app.proxy().send(lithium_testing::reply(request, Ok(FileMatches { entries, truncated: false }))).unwrap();
        settled(&app);

        app.press("enter");
        let sends = |sent: &[ClientMessage]| {
            unnamed(sent)
                .into_iter()
                .filter(|sent| matches!(sent, ClientMessage::Send(request::Send { .. })))
                .collect::<Vec<_>>()
        };
        assert_eq!(sends(&sent.borrow()), []);
        app.type_text("please");
        app.press("enter");

        assert_eq!(sends(&sent.borrow()), [message(THREAD, "Read [main.rs](src/main.rs) please")]);
    }

    #[test]
    fn the_bar_names_the_project_and_follows_the_branch_git_says_the_folder_is_on() {
        let list = || {
            let (agents, choosing, remembered) = (vec!["test".to_owned()], Vec::new(), Default::default());
            let projects = vec![Project { title: "Lithium".to_owned(), ..project(PROJECT) }];
            WholeList { agents, choosing, accounts: Vec::new(), remembered, projects, threads: threads() }
        };
        let (app, _) = screen();
        let unlisted = settled(&app);
        app.proxy().send(list()).unwrap();
        let unknown = settled(&app);
        let mut heads = Vec::new();
        for head in [Some(Head::Branch("main".to_owned())), Some(Head::Detached("1a2b3c4".to_owned())), None] {
            app.proxy().send(event(ThreadEvent::HeadChanged { head })).unwrap();
            heads.push(rows(&settled(&app))[0].clone());
        }
        let made = Thread {
            head: Some(Head::Branch("lithium-1".to_owned())),
            worktree: true,
            project: project_of(PROJECT),
            ..Thread::new(THREAD, "test", "/home/someone/.lithium/worktrees/project/lithium-1")
        };
        let (app, _) = showing(110, 10, made.clone());
        app.proxy().send(list()).unwrap();
        let in_worktree = rows(&settled(&app))[0].clone();
        let (app, _) = showing(110, 10, Thread { head: None, ..made });
        app.proxy().send(list()).unwrap();
        let worktree_gone = rows(&settled(&app))[0].clone();

        assert!(!rows(&unlisted)[0].contains("Lithium"), "{unlisted}");
        assert!(rows(&unknown)[0].contains("Lithium"), "{unknown}");
        assert!(heads[0].contains("main"), "{heads:?}");
        assert!(heads[1].contains("1a2b3c4") && !heads[1].contains("main"), "{heads:?}");
        assert!(!heads[2].contains("1a2b3c4") && !heads[2].contains("main"), "{heads:?}");
        assert!(in_worktree.contains("Lithium") && in_worktree.contains("lithium-1"), "{in_worktree}");
        assert!(worktree_gone.contains("worktree") && !worktree_gone.contains("lithium-1"), "{worktree_gone}");
    }

    #[test]
    fn while_the_link_is_down_the_page_says_why_and_that_it_reconnects_and_a_message_stays_in_the_box() {
        let (app, sent) = waiting_approval(Some(ItemId(3)));
        app.proxy().send(dropped()).unwrap();

        app.type_text("Are you there?");
        for key in ["enter", "escape", "ctrl+y", "ctrl+n"] {
            app.press(key);
        }
        let frame = settled(&app);
        app.press("alt+l");
        let list = settled(&app);

        assert!(sent.borrow().is_empty(), "sent {:?} while the link was down", sent.borrow());
        assert!(frame.contains("reconnecting") && frame.contains("the daemon closed the connection"), "{frame}");
        assert!(boxed(&frame).contains("Are you there?"), "the message left the box:\n{frame}");
        assert!(list.contains("reconnecting"), "{list}");
    }

    #[test]
    fn the_keys_view_names_a_rebound_command_by_the_key_bound_and_not_the_default() {
        rebind(r#"[{ "key": "alt+d", "command": "diff.toggle" }]"#);
        let (app, _) = screen();
        app.press("alt+/");
        app.type_text("diff");
        app.advance(search::PAUSE);
        let keys = settled(&app);

        assert!(keys.contains("alt+d"), "the key bound is not named:\n{keys}");
        assert!(!keys.contains("alt+c"), "the default key is still named:\n{keys}");
    }

    fn palette_open(app: &TestApp, title: &str, thread: u64) {
        use lithium_protocol::FoundThread;
        app.press("alt+k");
        app.type_text(title);
        app.advance(search::PAUSE);
        let request = searched().pop().expect("nothing was searched for");
        let threads = vec![FoundThread { thread: ThreadId(thread), hint: None }];
        app.proxy().send(lithium_testing::reply(request, Ok(Found { threads, messages: Vec::new() }))).unwrap();
        settled(app);
        app.press("enter");
    }

    /// The id each search sent carries, in the order sent.
    fn searched() -> Vec<RequestId> {
        let searches =
            requests().into_iter().filter(|(_, sent)| matches!(sent, ClientMessage::Search(request::Search { .. })));
        searches.map(|(request, _)| request).collect()
    }

    fn changed(mut thread: Thread, events: &[ThreadEvent]) -> Thread {
        for event in events {
            thread.apply(event);
        }
        thread
    }

    fn earlier_and_meanwhile() -> Thread {
        changed(
            earlier(),
            &[
                ThreadEvent::MessageWaiting {
                    agent: None,
                    item: ItemId(2),
                    text: "Asked meanwhile".to_owned(),
                    send_id: None,
                    selection: None,
                    attachments: Vec::new(),
                    held: false,
                    unattended: false,
                },
                ThreadEvent::TurnStarted { message: ItemId(2), at: None },
                ThreadEvent::ItemStarted {
                    item: ItemId(3),
                    kind: ItemKind::AssistantText,
                    text: "Answered meanwhile".to_owned(),
                    at: None,
                },
                ThreadEvent::ItemCompleted { item: ItemId(3), at: None },
                ThreadEvent::TurnCompleted { at: None },
            ],
        )
    }

    #[test]
    fn the_threads_beside_the_page_mark_the_thread_it_shows_and_follow_one_opened_from_them() {
        let (app, _) = listing(120, 24, threads());
        let first = settled(&app);
        app.press("alt+l");
        app.press("enter");
        app.proxy().send(thread_given(notes(4))).unwrap();
        let opened = settled(&app);

        let column = |row: &str| row.chars().take(usize::from(frame::THREADS)).collect::<String>();
        let marked = |frame: &str| {
            rows(&frame.lines().filter(|row| row.starts_with('▎')).map(column).collect::<Vec<_>>().join("\n"))
        };
        let shown = |frame: &str| frame.lines().next().unwrap_or_default().trim().to_owned();
        assert!(shown(&first).starts_with("Earlier question"), "{first}");
        assert!(matches!(&marked(&first)[..], [row] if row.ends_with("Earlier question")), "{first}");
        assert!(shown(&opened).starts_with("Write the notes"), "{opened}");
        assert!(matches!(&marked(&opened)[..], [row] if row.ends_with("Write the notes")), "{opened}");
    }

    fn thread_requests(sent: &[ClientMessage]) -> Vec<ClientMessage> {
        sent.iter()
            .filter(|message| {
                !matches!(
                    message,
                    ClientMessage::Workspace(_)
                        | ClientMessage::Group(_)
                        | ClientMessage::Seen(_)
                        | ClientMessage::LeaveStream(_)
                )
            })
            .cloned()
            .collect()
    }

    #[test]
    fn once_the_link_is_back_each_thread_followed_is_opened_again_and_shows_what_happened_meanwhile_once() {
        let (app, sent) = listing(80, 30, threads());
        app.press("alt+l");
        app.press("enter");
        app.proxy().send(thread_given(notes(4))).unwrap();
        settled(&app);
        // What is typed for it keeps it followed once it no longer shows.
        app.type_text("Typed for the notes");
        app.press("alt+l");
        for key in ["down", "down", "enter"] {
            app.press(key);
        }
        app.proxy().send(thread_given(earlier())).unwrap();
        app.proxy().send(dropped()).unwrap();
        settled(&app);
        let sent_down = besides_leaving(&sent.borrow());
        let before = sent.borrow().len();
        app.proxy().send(Reconnected).unwrap();
        settled(&app);
        let sent_back = thread_requests(&sent.borrow()[before..]);
        let reopened = sent.borrow().len();
        let answered = [
            ThreadEvent::Answered { item: ItemId(2), answer: Answer::Allow, at: None },
            ThreadEvent::TurnCompleted { at: None },
        ];
        let list = WholeList {
            projects: projects_of(&threads()),
            remembered: Default::default(),
            agents: vec!["test".to_owned()],
            threads: threads(),
            choosing: Vec::new(),
            accounts: Vec::new(),
        };
        app.proxy().send(list).unwrap();
        for thread in [earlier_and_meanwhile(), changed(notes(4), &answered)] {
            app.proxy().send(thread_given(thread)).unwrap();
        }
        let shown = settled(&app);
        app.press("alt+l");
        app.press("enter");
        let other = settled(&app);

        let open = |id| ClientMessage::Open(request::Open { thread: ThreadId(id) });
        assert_eq!(sent_down, [open(4), open(1)]);
        assert_eq!(sent_back.len(), 2, "{sent_back:?}");
        assert!(sent_back.contains(&open(1)) && sent_back.contains(&open(4)), "{sent_back:?}");
        assert!(
            !sent.borrow()[reopened..].iter().any(|request| matches!(request, ClientMessage::Open(_))),
            "going back to the other asked for it again"
        );
        assert!(in_order(&shown, &["Earlier answer", "Asked meanwhile", "Answered meanwhile"]), "{shown}");
        assert_eq!(shown.matches("Earlier answer").count(), 1, "{shown}");
        assert_eq!(shown.matches("Asked meanwhile").count(), 1, "{shown}");
        assert!(!shown.contains("No link"), "{shown}");
        assert_eq!(rows(&other)[0], "Write the notes · test idle", "{other}");
        assert!(!other.contains("ctrl+y"), "the request that ended meanwhile still asks:\n{other}");
    }

    fn questioning(questions: Vec<Question>, replies: &[Reply]) -> Thread {
        let mut events = vec![
            ThreadEvent::MessageWaiting {
                agent: None,
                item: ItemId(2),
                text: "Pick a date library".to_owned(),
                send_id: None,
                selection: None,
                attachments: Vec::new(),
                held: false,
                unattended: false,
            },
            ThreadEvent::TurnStarted { message: ItemId(2), at: None },
            ThreadEvent::Questioned { item: ItemId(3), questions, at: None },
        ];
        events.extend(replies.iter().map(|reply| ThreadEvent::Replied {
            item: ItemId(3),
            reply: reply.clone(),
            at: None,
        }));
        changed(earlier(), &events)
    }

    #[test]
    fn a_reply_lost_as_the_link_drops_leaves_the_question_asking_and_the_words_written() {
        let (app, sent) = questioned(80, 30, vec![library()]);
        app.press("3");
        app.type_text("Neither");
        app.press("enter");
        let reply = sent.borrow().last().cloned().unwrap();
        app.proxy().send(dropped()).unwrap();
        // The drop shows before the link is back, as reaching the daemon again takes a while.
        settled(&app);
        app.proxy().send(Reconnected).unwrap();
        app.proxy().send(thread_given(questioning(vec![library()], &[]))).unwrap();
        let caught_up = settled(&app);
        app.press("enter");
        let sent_at_once = thread_requests(&sent.borrow());
        app.press("tab");
        let reviewed = settled(&app);
        for key in ["3", "enter", "enter"] {
            app.press(key);
        }

        assert!(caught_up.contains("? Which library? · asking"), "{caught_up}");
        assert!(reviewed.contains("3. Neither"), "the words written are gone:\n{reviewed}");
        let open = ClientMessage::Open(request::Open { thread: THREAD });
        assert_eq!(sent_at_once, [reply.clone(), open.clone()]);
        assert_eq!(thread_requests(&sent.borrow()), [reply.clone(), open, reply]);
    }

    #[test]
    fn questions_replied_to_while_the_link_was_down_show_the_next_once_caught_up_with_a_fresh_mark() {
        let (app, sent) = questioned(80, 30, vec![features(), library()]);
        for key in ["down", "enter"] {
            app.press(key);
        }
        app.proxy().send(dropped()).unwrap();
        app.proxy().send(Reconnected).unwrap();
        let meanwhile = questioning(vec![features(), library()], &[Reply::Chose(vec![0])]);
        app.proxy().send(thread_given(meanwhile)).unwrap();
        let caught_up = settled(&app);
        app.press("enter");
        let sent_at_once = thread_requests(&sent.borrow());
        app.press("tab");
        settled(&app);
        app.press("enter");
        assert_eq!(sent_at_once, thread_requests(&sent.borrow()));
        app.press("down");
        app.press("enter");

        assert!(!caught_up.contains("no longer has"), "the copy held was let go:\n{caught_up}");
        assert_eq!(
            sent_at_once,
            [ClientMessage::Open(request::Open { thread: THREAD })],
            "a key acted the moment the thread was caught up"
        );
        let reply = ClientMessage::Reply(request::Reply {
            thread: THREAD,
            item: ItemId(3),
            first: 1,
            replies: vec![Reply::Chose(vec![0])],
        });
        assert_eq!(sent.borrow().last(), Some(&reply));
    }

    #[test]
    fn reconnecting_requires_review_again_before_answering() {
        let (app, sent) = asked();
        let mut thread = earlier();
        let asking = [
            waiting(2, "Take notes"),
            event(ThreadEvent::TurnStarted { message: ItemId(2), at: None }),
            started(3, ItemKind::ToolCall, WRITE),
            asks(4, WRITE, Some(ItemId(3))),
            attached(4, inline(INPUT)),
        ];
        for message in asking {
            if let ThreadSaid::Event { event, .. } = message {
                thread.apply(&event);
            }
        }
        app.proxy().send(dropped()).unwrap();
        app.proxy().send(Reconnected).unwrap();
        settled(&app);
        app.type_text("Too soon");
        for key in ["enter", "escape", "ctrl+y"] {
            app.press(key);
        }
        let catching_up = settled(&app);
        let sent_catching_up = thread_requests(&sent.borrow());
        app.proxy().send(thread_given(thread)).unwrap();
        settled(&app);
        app.press("ctrl+y");
        let sent_at_once = thread_requests(&sent.borrow());
        app.press("tab");
        app.press("ctrl+y");
        app.press("enter");

        let open = ClientMessage::Open(request::Open { thread: THREAD });
        assert_eq!(sent_catching_up, std::slice::from_ref(&open));
        assert!(boxed(&catching_up).contains("Too soon"), "{catching_up}");
        assert_eq!(sent_at_once, sent_catching_up, "an answer key acted the moment the thread was caught up");
        let allow = ClientMessage::Answer(request::Answer { thread: THREAD, item: ItemId(4), answer: Answer::Allow });
        let send = message_into(THREAD, "Too soon", ItemId(2));
        assert_eq!(unnamed(&thread_requests(&sent.borrow())), [open, allow, send]);
    }

    fn asked_in(id: u64, folder: &str, text: &str) -> Thread {
        let thread = Thread::new(ThreadId(id), "test", folder);
        changed(
            thread,
            &[
                ThreadEvent::MessageWaiting {
                    agent: None,
                    item: ItemId(0),
                    text: text.to_owned(),
                    send_id: None,
                    selection: None,
                    attachments: Vec::new(),
                    held: false,
                    unattended: false,
                },
                ThreadEvent::TurnStarted { message: ItemId(0), at: None },
                ThreadEvent::ItemStarted {
                    item: ItemId(1),
                    kind: ItemKind::AssistantText,
                    text: "Its answer".into(),
                    at: None,
                },
                ThreadEvent::ItemCompleted { item: ItemId(1), at: None },
                ThreadEvent::TurnCompleted { at: None },
            ],
        )
    }

    /// Rows are joined as [`wrapped`] broke them: between words, or after a slash.
    fn under_bar(frame: &str) -> String {
        // Skips the session row, which for these threads says only that the limits are not yet known.
        let session = |row: &&str| row.trim().starts_with("limits:");
        let rows: Vec<&str> =
            frame.lines().skip(1).skip_while(session).take_while(|row| !row.trim().is_empty()).collect();
        let rows: Vec<String> =
            rows.iter().take_while(|row| !row.contains('┃')).map(|row| row.trim().to_owned()).collect();
        rows.join(" ").replace("/ ", "/")
    }

    /// The project of [`PROJECT`] stays listed once its threads are gone.
    fn back(app: &TestApp, threads: Vec<lithium_protocol::ThreadSummary>) {
        app.proxy().send(dropped()).unwrap();
        app.proxy().send(Reconnected).unwrap();
        let mut projects = projects_of(&threads);
        if !projects.iter().any(|project| project.folder == PROJECT) {
            projects.push(project(PROJECT));
        }
        let (agents, remembered) = (vec!["test".to_owned()], Default::default());
        app.proxy()
            .send(WholeList { agents, remembered, projects, threads, choosing: Vec::new(), accounts: Vec::new() })
            .unwrap();
    }

    #[test]
    fn a_thread_the_daemon_opens_again_of_another_start_than_the_one_shown_is_another_and_takes_nothing() {
        let started_by = Some(SendId::new().unwrap());
        let elsewhere = || Thread { started_by, ..asked_in(1, "/srv/other", "Another store's question") };
        let listed = || vec![summary(1, "/srv/other", "Another store's question", ThreadState::Idle)];
        let (app, sent) = screen();
        app.type_text("Typed for the earlier thread");
        back(&app, listed());
        app.proxy().send(thread_given(elsewhere())).unwrap();
        let let_go = settled(&app);
        app.type_text("A new question");
        app.press("enter");
        let sent_then = unnamed(&thread_requests(&sent.borrow()));

        assert_eq!(rows(&let_go)[0], "new thread · project · test idle", "{let_go}");
        assert!(!boxed(&let_go).contains("Typed for the earlier thread"), "{let_go}");
        assert!(!let_go.contains("Earlier answer") && !let_go.contains("Another store's"), "{let_go}");
        let open = ClientMessage::Open(request::Open { thread: THREAD });
        assert_eq!(sent_then, [open, start(Some("test"), PROJECT)]);

        let (app, sent) = screen();
        app.type_text("Typed for the earlier thread");
        back(&app, listed());
        app.proxy().send(thread_given(elsewhere())).unwrap();
        settled(&app);
        app.press("alt+l");
        app.press("enter");
        app.proxy().send(thread_given(elsewhere())).unwrap();
        let other = settled(&app);
        app.press("enter");

        assert_eq!(rows(&other)[0], "Another store's question · test idle", "{other}");
        assert!(other.contains("Its answer") && !other.contains("Earlier answer"), "{other}");
        assert!(!boxed(&other).contains("Typed for"), "what was typed for the thread let go went to another:\n{other}");
        let open = ClientMessage::Open(request::Open { thread: THREAD });
        assert_eq!(thread_requests(&sent.borrow()), [open.clone(), open], "choosing the other only opens it");
    }

    #[test]
    fn a_thread_the_daemon_does_not_have_is_forgotten_and_its_number_is_free_for_a_thread_of_the_daemons() {
        let (app, sent) = screen();
        app.type_text("Typed for the earlier thread");
        back(&app, Vec::new());
        app.proxy().send(refusing("this daemon has no thread 1")).unwrap();
        let forgotten = settled(&app);
        app.proxy().send(listed(summary(1, PROJECT, "Made anew", ThreadState::Idle))).unwrap();
        settled(&app);
        app.press("alt+l");
        app.press("enter");
        let chosen = settled(&app);
        app.proxy().send(thread_given(asked_in(1, PROJECT, "Made anew"))).unwrap();
        let opened = settled(&app);
        let before = sent.borrow().len();
        back(&app, Vec::new());
        settled(&app);

        assert!(forgotten.contains("this daemon has no thread 1"), "{forgotten}");
        assert!(!forgotten.contains("Typed for the earlier thread"));
        assert!(!forgotten.contains("Earlier answer"), "{forgotten}");
        assert!(!chosen.contains("Earlier answer"), "the thread forgotten showed for the daemon's:\n{chosen}");
        assert_eq!(rows(&opened)[0], "Made anew · test idle", "{opened}");
        let open = ClientMessage::Open(request::Open { thread: THREAD });
        assert_eq!(thread_requests(&sent.borrow()[..before]), [open.clone(), open.clone()]);
        assert_eq!(thread_requests(&sent.borrow()[before..]), [open]);
    }

    #[test]
    fn a_thread_started_with_the_number_of_one_forgotten_is_asked_for_once_on_the_next_connection() {
        let (app, sent) = screen();
        app.type_text("Typed for the earlier thread");
        back(&app, Vec::new());
        app.proxy().send(refusing("this daemon has no thread 1")).unwrap();
        settled(&app);
        let starting = sent.borrow().len();
        app.type_text("A new question");
        app.press("enter");
        app.proxy().send(thread_given(Thread::new(THREAD, "test", PROJECT))).unwrap();
        settled(&app);
        let before = sent.borrow().len();
        back(&app, Vec::new());
        settled(&app);

        let first = message(THREAD, "A new question");
        assert_eq!(unnamed(&thread_requests(&sent.borrow()[starting..before])), [start(Some("test"), PROJECT), first]);
        assert_eq!(thread_requests(&sent.borrow()[before..]), [ClientMessage::Open(request::Open { thread: THREAD })]);
    }

    #[test]
    fn a_message_the_link_did_not_send_is_sent_again_by_its_name_once_the_link_is_back() {
        let (app, sent) = screen();
        link_takes(false);
        app.type_text("Not taken");
        app.press("enter");
        link_takes(true);
        app.type_text("Typed after");
        app.proxy().send(dropped()).unwrap();
        let down = settled(&app);
        app.proxy().send(Reconnected).unwrap();
        app.proxy().send(thread_given(earlier())).unwrap();
        let caught_up = settled(&app);

        assert!(!down.contains("Not taken") && boxed(&down).contains("Typed after"), "{down}");
        assert_eq!(
            unnamed(&thread_requests(&sent.borrow())),
            [ClientMessage::Open(request::Open { thread: THREAD }), message(THREAD, "Not taken")]
        );
        assert!(!boxed(&caught_up).contains("Not taken"), "{caught_up}");
    }

    #[test]
    fn a_message_the_daemon_had_not_shown_it_took_as_the_link_dropped_is_sent_again_unless_the_thread_holds_its_name() {
        let asked = |held: &dyn Fn(SendId) -> Option<SendId>| {
            let (app, sent) = screen();
            app.type_text("Asked as it dropped");
            app.press("enter");
            let ClientMessage::Send(request::Send { send_id, .. }) = sent.borrow()[0] else {
                panic!("{:?}", sent.borrow())
            };
            let before = sent.borrow().len();
            app.proxy().send(dropped()).unwrap();
            app.proxy().send(Reconnected).unwrap();
            let waiting = ThreadEvent::MessageWaiting {
                agent: None,
                item: ItemId(2),
                text: "Asked as it dropped".to_owned(),
                send_id: held(send_id),
                selection: None,
                attachments: Vec::new(),
                held: false,
                unattended: false,
            };
            app.proxy().send(thread_given(changed(earlier(), &[waiting]))).unwrap();
            let frame = settled(&app);
            let again: Vec<_> = sent.borrow()[before..]
                .iter()
                .filter(|message| matches!(message, ClientMessage::Send(_)))
                .cloned()
                .collect();
            (frame, send_id, again)
        };
        let (taken, _, sent_again) = asked(&Some);
        let (anothers, send_id, sent_after_anothers) = asked(&|_| Some(SendId::new().unwrap()));
        let (unnamed_one, unnamed_id, sent_after_unnamed) = asked(&|_| None);

        assert_eq!(sent_again, [], "a message the thread holds was sent again");
        assert_eq!(taken.matches("Asked as it dropped").count(), 1, "{taken}");
        let again = |send_id| {
            ClientMessage::Send(request::Send {
                agent: None,
                steer: None,
                thread: THREAD,
                text: "Asked as it dropped".to_owned(),
                send_id,
                selection: None,
                attachments: Vec::new(),
            })
        };
        assert_eq!(sent_after_anothers, [again(send_id)], "another's message of the same text passed for it");
        assert_eq!(sent_after_unnamed, [again(unnamed_id)], "an unnamed message of the same text passed for it");
        for frame in [&taken, &anothers, &unnamed_one] {
            assert!(!boxed(frame).contains("Asked as it dropped"), "the message is back in the box:\n{frame}");
        }
    }

    #[test]
    fn a_message_the_daemon_could_not_keep_is_back_in_the_box_saying_so_and_is_not_sent_again() {
        let (app, sent) = screen();
        app.type_text("Not kept");
        app.press("enter");
        let ClientMessage::Send(request::Send { send_id, .. }) = sent.borrow()[0] else {
            panic!("{:?}", sent.borrow())
        };
        let reason = "File too large (os error 27)".to_owned();
        let request = request_of(|asked| matches!(asked, ClientMessage::Send(sent) if sent.send_id == send_id));
        app.proxy().send(lithium_testing::reply::<()>(request, Err(Failure::refused(reason.clone())))).unwrap();
        let told = settled(&app);
        app.proxy().send(dropped()).unwrap();
        app.proxy().send(Reconnected).unwrap();
        app.proxy().send(thread_given(earlier())).unwrap();
        let caught_up = settled(&app);
        app.proxy().send(Disconnected { outage: Outage::Refused, ..dropped() }).unwrap();
        let ended = settled(&app);

        assert!(boxed(&told).contains("Not kept"), "{told}");
        assert!(told.contains(&reason), "{told}");
        assert_eq!(thread_requests(&sent.borrow()[1..]), [ClientMessage::Open(request::Open { thread: THREAD })]);
        for frame in [&caught_up, &ended] {
            assert_eq!(frame.matches("Not kept").count(), 1, "{frame}");
            assert!(!frame.contains("may have arrived") && !frame.contains("It may"), "{frame}");
        }
    }

    #[test]
    fn a_new_threads_first_message_cut_off_by_a_drop_is_sent_again_once_the_thread_shows_it_never_came() {
        let (app, sent) = new_thread(Some("test"), PROJECT);
        app.type_text("Hello");
        app.press("enter");
        let ClientMessage::Start(request::Start { send_id, .. }) = sent.borrow()[0] else {
            panic!("{:?}", sent.borrow())
        };
        let started = || Thread { started_by: Some(send_id), ..Thread::new(ThreadId(7), "test", PROJECT) };
        app.proxy().send(thread_given(started())).unwrap();
        settled(&app);
        app.proxy().send(dropped()).unwrap();
        app.proxy().send(Reconnected).unwrap();
        app.proxy().send(thread_given(started())).unwrap();
        let frame = settled(&app);

        let requests = thread_requests(&sent.borrow());
        let [
            ClientMessage::Start(_),
            ClientMessage::Send(first),
            ClientMessage::Open(open),
            ClientMessage::Send(again),
        ] = &requests[..]
        else {
            panic!("{requests:?}");
        };
        assert_eq!((first.thread, first.text.as_str()), (ThreadId(7), "Hello"));
        assert_eq!(open.thread, first.thread);
        assert_eq!(again, first);
        assert!(!boxed(&frame).contains("Hello"), "the first message is back in the box:\n{frame}");
    }

    #[test]
    fn a_snapshot_settles_what_was_handed_to_the_daemon_as_a_catch_up_does() {
        let (app, sent) = screen();
        app.type_text("Asked before falling behind");
        app.press("enter");
        let ClientMessage::Send(request::Send { send_id, .. }) = sent.borrow()[0] else {
            panic!("{:?}", sent.borrow())
        };
        let answered = changed(
            earlier(),
            &[
                ThreadEvent::MessageWaiting {
                    agent: None,
                    item: ItemId(2),
                    text: "Asked before falling behind".to_owned(),
                    send_id: Some(send_id),
                    selection: None,
                    attachments: Vec::new(),
                    held: false,
                    unattended: false,
                },
                ThreadEvent::TurnStarted { message: ItemId(2), at: None },
                ThreadEvent::ItemStarted {
                    item: ItemId(3),
                    kind: ItemKind::AssistantText,
                    text: "Its answer".into(),
                    at: None,
                },
                ThreadEvent::ItemCompleted { item: ItemId(3), at: None },
                ThreadEvent::TurnCompleted { at: None },
            ],
        );
        app.proxy().send(ThreadSaid::Snapshot(Box::new(answered))).unwrap();
        let caught_up = settled(&app);
        app.proxy().send(Disconnected { outage: Outage::Refused, ..dropped() }).unwrap();
        let ended = settled(&app);

        assert_eq!(caught_up.matches("Asked before falling behind").count(), 1, "{caught_up}");
        assert!(caught_up.contains("Its answer"), "{caught_up}");
        assert!(!boxed(&ended).contains("Asked before"), "a message the snapshot settled was given back:\n{ended}");
    }

    #[test]
    fn a_link_refused_for_good_gives_back_what_the_daemon_had_not_shown_it_took() {
        let (app, _) = screen();
        app.type_text("Asked as it dropped");
        app.press("enter");
        app.proxy().send(dropped()).unwrap();
        let reason = "the daemon speaks protocol 99, and this lithium speaks 7".to_owned();
        app.proxy().send(Disconnected { reason, outage: Outage::Refused }).unwrap();
        let frame = settled(&app);

        assert!(boxed(&frame).contains("Asked as it dropped"), "{frame}");
        assert!(rows(&frame).join(" ").contains("may or may not have it"), "{frame}");
    }

    #[test]
    fn returning_to_a_draft_after_visiting_another_machine_keeps_its_input_and_destination() {
        let (app, machines, sent) = among(100, 24, thread_page(earlier()), &["mini"], |_| Machine::HERE);
        let mini = machines.named("mini").unwrap();
        for (machine, title) in [(Machine::HERE, "Local notes"), (mini, "Remote notes")] {
            let threads = vec![summary(1, PROJECT, title, ThreadState::Idle)];
            let said = WholeList {
                agents: vec!["test".to_owned()],
                choosing: Vec::new(),
                accounts: Vec::new(),
                remembered: Default::default(),
                projects: projects_of(&threads),
                threads,
            };
            app.proxy().send(FromMachine { machine, said }).unwrap();
        }
        settled(&app);
        app.press("alt+l");
        choose(&app, "Remote notes");
        app.press("n");
        app.type_text("An idea for later");
        app.press("alt+l");
        choose(&app, "Local notes");
        app.press("enter");
        app.proxy().send(FromMachine { machine: Machine::HERE, said: thread_given(earlier()) }).unwrap();
        let left = settled(&app);
        assert!(!boxed(&left).contains("An idea for later"), "{left}");
        app.press("alt+l");
        choose(&app, "An idea for later");
        app.press("enter");
        let back = settled(&app);
        assert!(boxed(&back).contains("An idea for later"), "{back}");
        app.press("enter");
        let starts = sent
            .borrow()
            .iter()
            .filter_map(|(on, message)| match message {
                ClientMessage::Start(_) => Some(*on),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(starts, [mini]);
    }

    #[test]
    fn a_reason_from_outside_shows_cleaned_and_never_cuts_off_what_is_said_around_it() {
        let reason = "cut\roff\tby \x1b]0;payload\x07this";
        let (app, _) = screen();
        app.proxy().send(Disconnected { reason: reason.to_owned(), ..dropped() }).unwrap();
        let down = settled(&app);
        let (app, _) = listing(80, 24, threads());
        app.press("alt+l");
        app.press("down");
        app.press("enter");
        app.proxy().send(refusing(reason)).unwrap();
        let list = settled(&app);

        for frame in [down, list] {
            assert!(frame.contains("off by this") && !frame.contains("payload"), "{frame}");
        }
    }

    /// Matches the thread 4 of [`threads`].
    fn notes(id: u64) -> Thread {
        let mut thread = Thread::new(ThreadId(id), "test", PROJECT);
        for event in [
            ThreadEvent::MessageWaiting {
                agent: None,
                item: ItemId(0),
                text: "Write the notes".to_owned(),
                send_id: None,
                selection: None,
                attachments: Vec::new(),
                held: false,
                unattended: false,
            },
            ThreadEvent::TurnStarted { message: ItemId(0), at: None },
            ThreadEvent::ItemStarted {
                item: ItemId(1),
                kind: ItemKind::ToolCall,
                text: "Write notes.txt".to_owned(),
                at: None,
            },
            ThreadEvent::Asked {
                item: ItemId(2),
                text: "Write notes.txt".to_owned(),
                call: Some(ItemId(1)),
                input: None,
                takes: AcceptedAnswers::default(),
                at: None,
            },
        ] {
            thread.apply(&event);
        }
        thread
    }

    fn above_box(frame: &str) -> &str {
        let rows: Vec<&str> = frame.lines().collect();
        rows[box_top(frame).unwrap() - 1].trim()
    }

    #[test]
    fn ctrl_t_chooses_the_thread_that_asks_and_enter_opens_it_once_the_daemon_has() {
        let (app, sent) = showing(80, 24, notes(4));
        let mut threads = threads();
        threads.push(summary(5, PROJECT, "Write the notes", ThreadState::Asking));
        app.proxy()
            .send(WholeList {
                projects: projects_of(&threads),
                remembered: Default::default(),
                agents: vec!["test".to_owned()],
                threads,
                choosing: Vec::new(),
                accounts: Vec::new(),
            })
            .unwrap();
        app.press("tab");
        settled(&app);
        app.press("alt+l");
        app.press("enter");
        let asked = settled(&app);
        let sent_asking = unnamed(&sent.borrow());
        app.proxy().send(thread_given(notes(5))).unwrap();
        let opened = settled(&app);
        app.press("ctrl+y");
        let sent_at_once = besides_leaving(&sent.borrow()).len();
        app.press("tab");
        app.press("ctrl+y");

        assert_eq!(sent_asking, [ClientMessage::Open(request::Open { thread: ThreadId(5) })]);
        assert!(lists(&asked), "the list went before the thread was opened:\n{asked}");
        assert_eq!(rows(&opened)[0], "Write the notes · test asking", "{opened}");
        assert!(opened.contains("? Write notes.txt · asking"), "{opened}");
        assert_eq!(sent_at_once, 1, "an answer key acted the moment the thread showed");
        let allow =
            ClientMessage::Answer(request::Answer { thread: ThreadId(5), item: ItemId(2), answer: Answer::Allow });
        assert_eq!(besides_leaving(&sent.borrow())[1..], [allow]);
    }

    #[test]
    fn a_request_that_arrives_behind_the_list_requires_review_after_it_closes() {
        let (app, sent) = screen_of_height(30);
        for message in [waiting(2, "Take notes"), event(ThreadEvent::TurnStarted { message: ItemId(2), at: None })] {
            app.proxy().send(message).unwrap();
        }
        settled(&app);
        app.press("alt+l");
        for message in [started(3, ItemKind::ToolCall, WRITE), asks(4, WRITE, Some(ItemId(3)))] {
            app.proxy().send(message).unwrap();
        }
        settled(&app);
        app.press("tab");
        app.proxy().send(attached(4, inline(INPUT))).unwrap();
        app.press("tab");
        app.press("escape");
        settled(&app);
        app.press("ctrl+y");
        let sent_early = unnamed(&sent.borrow());
        app.press("tab");
        app.press("ctrl+y");

        assert_eq!(sent_early, [], "a request never seen was answered");
        let allow = ClientMessage::Answer(request::Answer { thread: THREAD, item: ItemId(4), answer: Answer::Allow });
        assert_eq!(unnamed(&sent.borrow())[..], [allow]);
    }

    #[test]
    fn leaving_for_the_list_ends_review_whichever_way_the_user_returns() {
        for back in ["escape", "alt+l", "enter"] {
            let (app, sent) = asked();
            app.proxy().send(WorkspaceUpdate::ProjectListed { project: project(PROJECT) }).unwrap();
            app.proxy().send(listed(summary(1, PROJECT, "Earlier question", ThreadState::Asking))).unwrap();
            settled(&app);
            // Choosing the thread asks the daemon to look where it stands, which is not an answer.
            let answers = || -> Vec<ClientMessage> {
                sent.borrow()
                    .iter()
                    .filter(|sent| matches!(sent, ClientMessage::Answer(request::Answer { .. })))
                    .cloned()
                    .collect()
            };
            app.press("alt+l");
            app.press(back);
            app.press("ctrl+y");
            let sent_early = answers();
            app.press("tab");
            app.press("ctrl+y");

            assert_eq!(sent_early, [], "{back} back from the list left the keys acting");
            let allow =
                ClientMessage::Answer(request::Answer { thread: THREAD, item: ItemId(4), answer: Answer::Allow });
            assert_eq!(answers(), [allow], "{back}");
        }
    }

    #[test]
    fn going_back_to_a_thread_shows_at_once_what_happened_while_away_and_what_was_typed_for_it() {
        let (app, sent) = listing(80, 24, threads());
        app.type_text("Half a thought");
        app.press("alt+l");
        app.press("enter");
        app.proxy().send(thread_given(notes(4))).unwrap();
        let opened = settled(&app);
        app.type_text("For the notes");
        for message in [
            waiting(2, "While away"),
            event(ThreadEvent::TurnStarted { message: ItemId(2), at: None }),
            started(3, ItemKind::AssistantText, "Answered while away"),
        ] {
            app.proxy().send(message).unwrap();
        }
        let away = settled(&app);
        app.press("alt+l");
        for key in ["down", "down", "enter"] {
            app.press(key);
        }
        let back = settled(&app);
        app.press("alt+l");
        app.press("enter");
        let again = settled(&app);

        let look = |id| ClientMessage::Look(request::Look { thread: ThreadId(id) });
        assert_eq!(
            unnamed(&sent.borrow()),
            [ClientMessage::Open(request::Open { thread: ThreadId(4) }), look(1), look(4)]
        );
        assert!(!opened.contains("Half a thought"), "what was typed for one thread shows in another:\n{opened}");
        assert!(!away.contains("Answered while away"), "{away}");
        assert_eq!(rows(&back)[0], "Earlier question · project · test working", "{back}");
        assert!(in_order(&back, &["Earlier answer", "While away", "Answered while away"]), "{back}");
        assert!(boxed(&back).contains("Half a thought") && !back.contains("For the notes"), "{back}");
        assert_eq!(rows(&again)[0], "Write the notes · test asking", "{again}");
        assert!(boxed(&again).contains("For the notes") && !again.contains("Half a thought"), "{again}");
    }

    #[test]
    fn quit_protects_a_draft_outside_the_current_thread_and_cannot_repeat_through() {
        let (app, _) = listing(100, 28, threads());
        app.type_text("Keep this thought");
        app.press("alt+pagedown");
        app.proxy().send(thread_given(notes(4))).unwrap();
        settled(&app);
        for key in ["ctrl+c", "ctrl+c", "enter"] {
            app.press(key);
        }
        assert!(!app.is_quitting());
        app.press("alt+-");
        assert!(boxed(&settled(&app)).contains("Keep this thought"));
        app.press("alt+k");
        app.type_text(">quit");
        app.press("enter");
        assert!(!app.is_quitting());
        app.press("down");
        app.press("enter");
        assert!(app.is_quitting());
    }

    #[test]
    fn a_threads_draft_outlasts_switching_to_it_from_a_thread_with_a_pane_open() {
        let (app, _) = listing(200, 30, threads());
        app.type_text("Half a thought");
        app.press("alt+l");
        app.press("enter");
        app.proxy().send(thread_given(notes(4))).unwrap();
        settled(&app);
        app.type_text("For the notes");
        app.press("alt+c");
        app.press("alt+-");
        let back = settled(&app);
        app.press("alt+=");
        let forward = settled(&app);

        assert!(boxed(&back).contains("Half a thought") && !back.contains("For the notes"), "{back}");
        assert!(boxed(&forward).contains("For the notes") && !forward.contains("Half a thought"), "{forward}");
    }

    #[test]
    fn while_another_thread_asks_the_thread_shown_says_so_above_its_message_box() {
        let alone = vec![summary(1, PROJECT, "Earlier question", ThreadState::Asking)];
        let (app, _) = listing(80, 24, alone);
        let own = settled(&app);
        app.proxy().send(listed(summary(2, PROJECT, "Fix the flaky test", ThreadState::Asking))).unwrap();
        let one = settled(&app);
        app.proxy().send(listed(summary(3, "/srv/site", "Deploy the site", ThreadState::Asking))).unwrap();
        let two = settled(&app);
        app.resize(30, 24);
        let narrow = settled(&app);
        app.resize(80, 24);
        for id in [2, 3] {
            app.proxy().send(listed(summary(id, PROJECT, "Answered", ThreadState::Working))).unwrap();
        }
        let none = settled(&app);

        assert_eq!(above_box(&own), "", "{own}");
        assert_eq!(above_box(&one), "another thread is asking · alt+l", "{one}");
        assert_eq!(above_box(&two), "2 other threads are asking · alt+l", "{two}");
        assert_eq!(above_box(&narrow), "2 others are asking", "{narrow}");
        assert_eq!(above_box(&none), "", "{none}");
    }

    /// Once the page has asked where the folder stands, as it does every so often.
    fn head_read(app: &TestApp, standing: GitStanding) {
        app.advance(HEADS_EVERY);
        app.proxy().send(replying(|asked| matches!(asked, ClientMessage::Head(_)), Ok(standing))).unwrap();
        settled(app);
    }

    fn in_repository(app: &TestApp) {
        head_read(app, GitStanding::At(Head::Branch("main".to_owned())));
        let main = lithium_protocol::Branch { name: "main".to_owned(), remote: None, current: true, default: true };
        let listed = BranchList::Listed { branches: vec![main] };
        app.proxy().send(replying(|asked| matches!(asked, ClientMessage::Branches(_)), Ok(listed))).unwrap();
        settled(app);
    }

    fn new_thread(agent: Option<&str>, folder: &str) -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
        starting(80, 24, StartPage::New { agent: agent.map(str::to_owned), folder: folder.to_owned() })
    }

    fn start(agent: Option<&str>, folder: &str) -> ClientMessage {
        ClientMessage::Start(request::Start {
            agent: agent.map(str::to_owned),
            folder: folder.to_owned(),
            worktree: None,
            first: None,
            send_id: unnamed_id(),
        })
    }

    fn start_in_worktree(branch: Option<&str>, base: Option<&str>) -> ClientMessage {
        let worktree = Some(NewWorktree { branch: branch.map(str::to_owned), base: base.map(str::to_owned) });
        ClientMessage::Start(request::Start {
            agent: Some("test".to_owned()),
            folder: PROJECT.to_owned(),
            worktree,
            first: None,
            send_id: unnamed_id(),
        })
    }

    fn choice(frame: &str) -> String {
        let top = box_top(frame).unwrap_or_else(|| panic!("no box:\n{frame}"));
        frame.lines().nth(top - 1).unwrap().split_whitespace().collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn a_new_thread_starts_with_its_first_message_which_the_daemon_is_sent_once_the_thread_has_started() {
        let (app, sent) = new_thread(Some("test"), PROJECT);
        let new = settled(&app);
        app.type_text("Hello");
        app.press("enter");
        let started_asked = settled(&app);
        app.type_text("And then");
        app.press("enter");
        app.press("alt+l");
        let held = settled(&app);
        let sent_starting = unnamed(&sent.borrow());
        app.proxy().send(thread_given(Thread::new(ThreadId(7), "test", PROJECT))).unwrap();
        let hello = ThreadEvent::MessageWaiting {
            agent: None,
            item: ItemId(0),
            text: "Hello".to_owned(),
            send_id: None,
            selection: None,
            attachments: Vec::new(),
            held: false,
            unattended: false,
        };
        app.proxy().send(event_of(ThreadId(7), hello)).unwrap();
        let started_thread = settled(&app);
        app.press("enter");

        assert_eq!(rows(&new)[0], "new thread · test idle", "{new}");
        assert_eq!(sent_starting, [start(Some("test"), PROJECT)]);
        assert_eq!(rows(&started_asked)[0], "new thread · test starting", "{started_asked}");
        assert!(!boxed(&started_asked).contains("Hello"), "the first message stayed in the box:\n{started_asked}");
        assert_eq!(rows(&held)[0], "new thread · test starting", "the page was left as it started:\n{held}");
        assert_eq!(rows(&started_thread)[0], "Hello · test working", "{started_thread}");
        let send = |text: &str| message(ThreadId(7), text);
        assert_eq!(unnamed(&sent.borrow())[1..], [send("Hello"), send("And then")]);
    }

    #[test]
    fn what_is_typed_and_attached_while_a_new_thread_starts_is_that_threads_and_no_later_new_threads() {
        let (app, sent) = new_thread(Some("test"), PROJECT);
        let directory = TestDirectory::new("starting");
        let shot = directory.0.join("shot.png");
        std::fs::write(&shot, b"\x89PNG pixels").unwrap();
        app.type_text("Hello");
        app.press("enter");
        app.type_text("And then");
        app.paste(&shot.display().to_string());
        app.proxy().send(thread_given(Thread::new(ThreadId(7), "test", PROJECT))).unwrap();
        settled(&app);
        app.press("enter");
        let sent_then = unnamed(&sent.borrow()).last().cloned();
        app.press("alt+l");
        app.press("n");
        let new = settled(&app);

        let Some(ClientMessage::Send(request::Send { thread, text, attachments, .. })) = sent_then else {
            panic!("{sent_then:?}")
        };
        let names: Vec<_> = attachments.iter().map(|file| file.name.as_str()).collect();
        assert_eq!((thread, text.as_str(), &names[..]), (ThreadId(7), "And then", &["shot.png"][..]));
        assert!(!new.contains("And then") && !new.contains("shot.png"), "{new}");
    }

    #[test]
    fn a_new_thread_started_while_a_fork_is_answered_is_sent_its_first_message() {
        let (app, sent) = screen();
        app.press("ctrl+alt+e");
        app.press("enter");
        app.press("alt+n");
        app.type_text("Hello");
        app.press("enter");
        app.proxy().send(thread_given(Thread::new(ThreadId(8), "test", PROJECT))).unwrap();
        settled(&app);
        app.proxy().send(thread_given(Thread::new(ThreadId(7), "test", PROJECT))).unwrap();
        settled(&app);

        let sent = unnamed(&sent.borrow());
        let messages: Vec<&ClientMessage> =
            sent.iter().filter(|sent| matches!(sent, ClientMessage::Send(request::Send { .. }))).collect();
        assert_eq!(messages, [&message(ThreadId(7), "Hello")]);
    }

    #[test]
    fn a_new_thread_that_names_no_agent_shows_the_daemons_first_once_the_daemon_has_named_it() {
        let (app, sent) = new_thread(None, PROJECT);
        let no_agent = settled(&app);
        let agents = vec!["claude".to_owned(), "test".to_owned()];
        app.proxy()
            .send(WholeList {
                projects: projects_of(&threads()),
                remembered: Default::default(),
                agents,
                threads: threads(),
                choosing: Vec::new(),
                accounts: Vec::new(),
            })
            .unwrap();
        let named = settled(&app);
        app.type_text("Hello");
        app.press("enter");

        assert_eq!(rows(&no_agent)[0], "new thread idle", "{no_agent}");
        assert_eq!(rows(&named)[0], "new thread · project · claude idle", "{named}");
        assert_eq!(unnamed(&sent.borrow())[..], [start(Some("claude"), PROJECT)]);
    }

    #[test]
    fn a_new_thread_the_daemon_will_not_start_says_why_and_keeps_its_first_message() {
        let (app, sent) = new_thread(Some("nope"), PROJECT);
        app.type_text("Hello");
        app.press("enter");
        app.type_text("And then");
        app.proxy().send(refusing("this daemon has no agent nope")).unwrap();
        let refused = settled(&app);
        app.press("enter");

        assert!(refused.contains("Cannot start the thread: this daemon has no agent nope"), "{refused}");
        assert!(in_order(&boxed(&refused), &["Hello", "And then"]), "the first message is lost:\n{refused}");
        assert_eq!(rows(&refused)[0], "new thread · nope idle", "{refused}");
        assert_eq!(unnamed(&sent.borrow()), [start(Some("nope"), PROJECT), start(Some("nope"), PROJECT)]);

        let (app, _) = new_thread(Some("test"), PROJECT);
        app.type_text("Hello");
        app.press("enter");
        app.proxy().send(Disconnected { outage: Outage::Refused, ..dropped() }).unwrap();
        settled(&app);
        app.press("alt+l");
        let gone = settled(&app);
        app.press("escape");
        let back = settled(&app);
        let gone_shows = gone.contains("No projects yet");
        assert!(gone_shows, "the list does not show once the start cannot be answered:\n{gone}");
        assert!(rows(&back).join(" ").contains("may or may not have it"), "{back}");
        assert!(boxed(&back).contains("Hello"), "the first message is lost:\n{back}");
    }

    #[test]
    fn alt_w_starts_the_new_thread_in_a_new_worktree_on_the_branch_typed() {
        let (app, sent) = new_thread(Some("test"), PROJECT);
        in_repository(&app);
        let folder_itself = settled(&app);
        app.press("alt+w");
        let chosen = settled(&app);
        app.type_text("feat/login");
        let named = settled(&app);
        app.press("enter");
        app.type_text("Hello");
        let typing = settled(&app);
        app.press("enter");
        let starting = settled(&app);

        assert_eq!(rows(&starting)[0], "new thread · test starting", "{starting}");
        assert_eq!(choice(&starting), "in a new worktree on branch feat/login", "{starting}");
        assert!(!folder_itself.contains("worktree on"), "{folder_itself}");
        assert_eq!(choice(&chosen), "in a new worktree on branch named by the daemon", "{chosen}");
        assert_eq!(choice(&named), "in a new worktree on branch feat/login", "{named}");
        assert!(boxed(&typing).contains("Hello"), "the message was not typed in its box:\n{typing}");
        assert_eq!(unnamed(&sent.borrow()), [start_in_worktree(Some("feat/login"), Some("main"))]);
    }

    #[test]
    fn a_worktree_branch_left_empty_is_the_daemons_to_name_and_alt_w_again_takes_the_worktree_away() {
        let (app, sent) = new_thread(Some("test"), PROJECT);
        in_repository(&app);
        app.press("alt+w");
        app.type_text("  ");
        app.press("tab");
        app.type_text("Hello");
        app.press("enter");
        let (folder_itself, sent_without) = new_thread(Some("test"), PROJECT);
        folder_itself.press("alt+w");
        folder_itself.type_text("feat/login");
        folder_itself.press("alt+w");
        folder_itself.type_text("Hello");
        let typing = settled(&folder_itself);
        folder_itself.press("enter");

        assert_eq!(unnamed(&sent.borrow()), [start_in_worktree(None, Some("main"))]);
        assert!(!typing.contains("worktree on"), "{typing}");
        assert!(boxed(&typing).contains("Hello"), "{typing}");
        assert_eq!(unnamed(&sent_without.borrow()), [start(Some("test"), PROJECT)]);
    }

    /// Started in the folder itself, the thread's work would land in the user's own checkout unasked.
    #[test]
    fn a_new_worktree_chosen_before_git_answers_goes_with_the_first_message_whatever_git_says() {
        for standing in [GitStanding::Unsaid, GitStanding::Outside] {
            let (app, sent) = new_thread(Some("test"), PROJECT);
            app.press("alt+w");
            app.press("tab");
            app.type_text("Hello");
            head_read(&app, standing.clone());
            settled(&app);
            app.press("enter");

            assert_eq!(unnamed(&sent.borrow()), [start_in_worktree(None, None)], "{standing:?}");
        }
    }

    #[test]
    fn a_start_in_a_worktree_the_daemon_refuses_keeps_its_choice_and_a_new_thread_starts_without_one() {
        let (app, sent) = new_thread(Some("test"), PROJECT);
        in_repository(&app);
        app.press("alt+w");
        app.type_text("main");
        app.press("tab");
        app.type_text("Hello");
        app.press("enter");
        let reason = "the repository has a branch named main already".to_owned();
        app.proxy().send(refusing(reason)).unwrap();
        let refused = settled(&app);
        app.press("alt+l");
        app.press("n");
        let new = settled(&app);

        assert_eq!(choice(&refused), "in a new worktree on branch main", "{refused}");
        assert!(
            refused.contains("Cannot start the thread: the repository has a branch named main already"),
            "{refused}"
        );
        assert!(boxed(&refused).contains("Hello"), "{refused}");
        assert!(!new.contains("worktree on"), "{new}");
        assert_eq!(unnamed(&sent.borrow()), [start_in_worktree(Some("main"), Some("main"))]);
    }

    #[test]
    fn a_thread_chosen_in_the_search_while_a_new_thread_starts_leaves_its_first_message_to_reach_it() {
        let (app, sent) = listing(100, 24, vec![summary(1, PROJECT, "Earlier question", ThreadState::Idle)]);
        app.press("alt+l");
        app.press("n");
        in_repository(&app);
        app.press("alt+w");
        app.type_text("feat/login");
        app.press("tab");
        let pasted = "x".repeat(32 * 1024);
        app.paste(&pasted);
        app.type_text("Hello");
        app.press("enter");
        palette_open(&app, "Earlier question", 1);
        app.proxy().send(thread_given(Thread::new(ThreadId(9), "test", PROJECT))).unwrap();
        settled(&app);

        let Some(ClientMessage::Send(request::Send { thread, text, attachments, .. })) = unnamed(&sent.borrow()).pop()
        else {
            panic!("the first message was not sent")
        };
        assert_eq!((thread, text.as_str(), attachments.len()), (ThreadId(9), "Hello", 1));
        assert_eq!(attachments[0].bytes, Bytes(pasted.into_bytes()));
    }

    /// A thread made on a branch other than the one the box shows looks right until the user finds their work there.
    #[test]
    fn a_new_worktree_starts_on_the_branch_its_box_shows_after_its_page_comes_back_from_a_thread_let_go() {
        let (app, sent) = listing(100, 24, vec![summary(1, PROJECT, "Earlier question", ThreadState::Idle)]);
        app.press("alt+l");
        app.press("n");
        in_repository(&app);
        app.press("alt+w");
        app.type_text("feat/login");
        palette_open(&app, "Earlier question", 1);
        app.proxy().send(thread_given(Thread::new(ThreadId(1), "test", PROJECT))).unwrap();
        settled(&app);
        app.proxy().send(ThreadSaid::Gone(ThreadId(1))).unwrap();
        settled(&app);
        app.press("alt+w");
        let shown = choice(&settled(&app));
        app.press("tab");
        app.type_text("Hello");
        app.press("enter");

        let sent = unnamed(&sent.borrow()).pop();
        let branch = shown.strip_prefix("in a new worktree on branch ").unwrap_or_else(|| panic!("{shown}"));
        let named = (branch != "named by the daemon").then_some(branch);
        assert_eq!(sent, Some(start_in_worktree(named, Some("main"))), "the box showed {shown:?}");
    }

    #[test]
    fn a_thread_started_in_a_worktree_and_let_go_becomes_a_new_thread_without_the_worktree_choice() {
        let (app, sent) = new_thread(Some("test"), PROJECT);
        in_repository(&app);
        app.press("alt+w");
        app.type_text("feat/login");
        app.press("tab");
        app.type_text("Hello");
        app.press("enter");
        app.proxy().send(thread_given(Thread::new(THREAD, "test", PROJECT))).unwrap();
        settled(&app);
        back(&app, Vec::new());
        app.proxy().send(refusing("this daemon has no thread 1")).unwrap();
        let let_go = settled(&app);
        app.type_text("Again");
        app.press("enter");

        assert!(!let_go.contains("worktree on"), "{let_go}");
        assert_eq!(unnamed(&sent.borrow()).last(), Some(&start(Some("test"), PROJECT)));
    }

    #[test]
    fn an_edit_of_a_waiting_message_outlasts_opening_another_thread_and_is_kept_once_the_message_has_gone() {
        let others = vec![
            summary(1, PROJECT, "Earlier question", ThreadState::Idle),
            summary(2, PROJECT, "Fix the flaky test", ThreadState::Idle),
        ];
        let (app, sent) = listing(100, 24, others);
        for message in
            [waiting(2, "Ping"), event(ThreadEvent::TurnStarted { message: ItemId(2), at: None }), waiting(3, "Queued")]
        {
            app.proxy().send(message).unwrap();
        }
        settled(&app);
        let away_and_back = |app: &TestApp, meanwhile: Option<ThreadEvent>| {
            palette_open(app, "Fix the flaky test", 2);
            app.proxy().send(thread_given(Thread::new(ThreadId(2), "test", PROJECT))).unwrap();
            if let Some(meanwhile) = meanwhile {
                app.proxy().send(event(meanwhile)).unwrap();
            }
            settled(app);
            palette_open(app, "Earlier question", 1);
            settled(app)
        };
        app.type_text("draft");
        app.press("alt+q");
        app.type_text(", changed");
        let back = away_and_back(&app, None);
        app.press("enter");
        let saved = settled(&app);
        app.press("alt+q");
        app.type_text(" again");
        let gone = away_and_back(&app, Some(ThreadEvent::Steered { message: ItemId(3), at: None }));

        assert!(in_order(&back, &["Queued", "editing"]) && boxed(&back).contains("Queued, changed"), "{back}");
        assert!(boxed(&saved).contains("draft") && !saved.contains("editing"), "{saved}");
        let edited = ClientMessage::EditWaiting(request::EditWaiting {
            thread: THREAD,
            item: ItemId(3),
            text: "Queued, changed".to_owned(),
        });
        assert!(sent.borrow().contains(&edited), "the edit was not saved");
        assert!(gone.contains("no longer waits") && in_order(&boxed(&gone), &["Queued again", "draft"]), "{gone}");
        assert!(!gone.contains("editing"), "the edit outlived its message:\n{gone}");
    }

    #[test]
    fn a_thread_opened_shows_only_if_it_is_still_the_one_the_user_waits_for() {
        let (app, sent) = listing(80, 24, threads());
        app.press("alt+l");
        app.press("enter");
        for key in ["down", "enter"] {
            app.press(key);
        }
        app.proxy().send(thread_given(notes(4))).unwrap();
        let first = settled(&app);
        let mut fixing = Thread::new(ThreadId(2), "test", PROJECT);
        fixing.apply(&ThreadEvent::MessageWaiting {
            agent: None,
            item: ItemId(0),
            text: "Fix the flaky test".to_owned(),
            send_id: None,
            selection: None,
            attachments: Vec::new(),
            held: false,
            unattended: false,
        });
        app.proxy().send(thread_given(fixing)).unwrap();
        let second = settled(&app);
        app.press("alt+l");
        // Past the project of the site, above its thread.
        for key in ["down", "down", "down", "down", "enter"] {
            app.press(key);
        }
        app.press("escape");
        app.press("alt+l");
        let mut deploying = Thread::new(ThreadId(3), "test", "/srv/site");
        deploying.apply(&ThreadEvent::MessageWaiting {
            agent: None,
            item: ItemId(0),
            text: "Deploy the site".to_owned(),
            send_id: None,
            selection: None,
            attachments: Vec::new(),
            held: false,
            unattended: false,
        });
        app.proxy().send(thread_given(deploying)).unwrap();
        let after_going_back = settled(&app);

        let open = |id| ClientMessage::Open(request::Open { thread: ThreadId(id) });
        assert_eq!(besides_leaving(&sent.borrow()), [open(4), open(2), open(3)]);
        assert!(lists(&first), "the thread chosen first showed:\n{first}");
        assert_eq!(rows(&second)[0], "Fix the flaky test · test working", "{second}");
        assert!(lists(&after_going_back), "{after_going_back}");
    }

    #[test]
    fn n_in_the_list_shows_a_new_thread_where_the_thread_chosen_works_and_escape_goes_back() {
        let mut threads = threads();
        threads[2].agent = "claude".to_owned();
        let (app, sent) = listing(80, 24, threads);
        app.press("alt+l");
        app.type_text("x");
        app.press("escape");
        let back = settled(&app);
        app.press("alt+l");
        // Past the project of the site, above its thread.
        for key in ["down", "down", "down", "down", "n"] {
            app.press(key);
        }
        let new = settled(&app);
        app.type_text("Deploy it");
        app.press("enter");
        app.press("alt+l");
        app.press("ctrl+c");

        assert_eq!(rows(&back)[0], "Earlier question · project · test idle", "{back}");
        assert!(!boxed(&back).contains("x"), "a key typed in the list reached the message box:\n{back}");
        assert_eq!(rows(&new)[0], "new thread · site · test idle", "{new}");
        assert!(
            boxed(&new).contains("Message the agent"),
            "the key that chose the new thread typed in its box:\n{new}"
        );
        assert_eq!(besides_leaving(&sent.borrow()), [start(Some("test"), "/srv/site")]);
        assert!(!app.is_quitting(), "quit lost the first message before the start was acknowledged");
    }

    #[test]
    fn a_thread_that_cannot_be_opened_says_why_in_the_list_and_one_opened_before_still_shows() {
        let (app, sent) = listing(80, 24, threads());
        app.press("alt+l");
        app.press("enter");
        app.proxy().send(refusing("this daemon has no thread 4")).unwrap();
        let refused = settled(&app);
        app.press("down");
        let moved = settled(&app);
        app.proxy().send(dropped()).unwrap();
        settled(&app);
        app.press("enter");
        let gone = settled(&app);
        app.press("down");
        app.press("enter");
        let shown = settled(&app);

        assert!(rows(&refused).contains(&"Cannot open it: this daemon has no thread 4".to_owned()), "{refused}");
        assert!(!moved.contains("Cannot open it"), "{moved}");
        assert_eq!(rows(&gone)[0], "Projects reconnecting", "{gone}");
        assert!(rows(&gone).contains(&"Cannot open it: the daemon cannot be reached".to_owned()), "{gone}");
        assert_eq!(unnamed(&sent.borrow()), [ClientMessage::Open(request::Open { thread: ThreadId(4) })]);
        assert!(rows(&shown)[0].starts_with("Earlier question · project · test reconnecting"), "{shown}");
    }

    const LONG: &str = "Run cargo test --workspace --all-targets in /home/someone/project and write down the results";

    fn asked_long(height: u16, notice: bool) -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
        let (app, sent) = showing(30, height, earlier());
        for message in [
            waiting(2, "Run the tests"),
            event(ThreadEvent::TurnStarted { message: ItemId(2), at: None }),
            started(3, ItemKind::ToolCall, "Bash cargo test"),
            asks(4, LONG, Some(ItemId(3))),
        ] {
            app.proxy().send(message).unwrap();
        }
        if notice {
            app.proxy().send(listed(summary(5, PROJECT, "Write the notes", ThreadState::Asking))).unwrap();
        }
        settled(&app);
        app.press("tab");
        settled(&app);
        (app, sent)
    }

    #[test]
    fn on_a_terminal_too_short_for_the_keys_they_do_nothing_and_nothing_names_them() {
        let (app, sent) = asked_long(7, false);
        settled(&app);
        app.press("ctrl+n");
        app.press("ctrl+y");
        let sent_short = unnamed(&sent.borrow());
        app.resize(30, 24);
        settled(&app);
        app.press("ctrl+n");
        let sent_at_once = unnamed(&sent.borrow());
        app.press("tab");
        settled(&app);
        app.press("ctrl+n");
        assert!(unnamed(&sent.borrow()).is_empty());
        app.press("d");
        app.press("enter");

        assert_eq!(sent_short, [], "a key acted that the screen had no room for");
        assert_eq!(sent_at_once, [], "a key acted the moment it came on screen");
        let deny = ClientMessage::Answer(request::Answer { thread: THREAD, item: ItemId(4), answer: Answer::Deny });
        assert_eq!(unnamed(&sent.borrow())[..], [deny]);
    }

    fn in_session(settings: Settings, limits: Limits) -> Thread {
        let mut thread = Thread::new(THREAD, "claude", "/home/someone/Projects/Apps/Lithium");
        let text = "Fix the flaky test in the socket module".to_owned();
        thread.apply(&ThreadEvent::MessageWaiting {
            agent: None,
            item: ItemId(0),
            text,
            send_id: None,
            selection: None,
            attachments: Vec::new(),
            held: false,
            unattended: false,
        });
        Thread { head: Some(Head::Branch("feat/session-information".to_owned())), settings, limits, ..thread }
    }

    fn claude_settings() -> Settings {
        Settings {
            model: Setting::new("claude-fable-5-2"),
            mode: Setting::new("accept edits"),
            runtime_mode: None,
            plan: false,
        }
    }

    /// `resets` is seconds after [`EPOCH`].
    fn heard_of(minutes: u32, models: Option<Models>, used: Option<u8>, resets: Option<u64>) -> LimitReading {
        let window = Window { minutes: NonZeroU32::new(minutes).unwrap(), models };
        let used = used.map(|used| UsedPercent::try_from(used).unwrap());
        LimitReading {
            limit: Limit::new(window, used, resets.map(|resets| EPOCH + resets)).unwrap(),
            heard: EPOCH - 60,
        }
    }

    fn heard(minutes: u32, used: u8, resets: u64) -> LimitReading {
        heard_of(minutes, None, Some(used), Some(resets))
    }

    #[test]
    fn the_row_says_the_mode_the_session_moved_itself_into_until_a_message_waits_in_another() {
        let said = |words: &str, mode: RuntimeMode| Settings {
            model: Setting::new("claude-fable-5-2"),
            mode: Setting::new(words),
            runtime_mode: Some(mode),
            plan: false,
        };
        let supervised = Selection { mode: RuntimeMode::ApprovalRequired, ..Selection::default() };
        let thread = in_session(said("default", RuntimeMode::ApprovalRequired), Limits::NotYetKnown);
        let (app, _) = showing(100, 20, Thread { selection: Some(supervised), ..thread });
        let footer = |app: &TestApp| boxed(&settled(app)).lines().last().unwrap_or_default().to_owned();
        let before = footer(&app);

        let moved = said("accept edits", RuntimeMode::AutoAcceptEdits);
        app.proxy().send(event(ThreadEvent::SettingsChanged { settings: moved })).unwrap();
        let moved = footer(&app);
        let full_access = Selection { mode: RuntimeMode::FullAccess, ..Selection::default() };
        let waiting = ThreadEvent::MessageWaiting {
            agent: None,
            item: ItemId(1),
            text: "Then run the tests".to_owned(),
            send_id: None,
            selection: Some(full_access),
            attachments: Vec::new(),
            held: false,
            unattended: false,
        };
        app.proxy().send(event(waiting)).unwrap();
        let chosen = footer(&app);

        assert!(before.contains("Supervised"), "{before}");
        assert!(moved.contains("Auto-accept edits") && !moved.contains("Supervised"), "{moved}");
        assert!(chosen.contains("Full access"), "{chosen}");
    }

    #[test]
    fn a_short_limits_line_keeps_the_highest_usage_that_has_not_reset() {
        let windows = vec![
            heard(300, 74, 1800),
            heard_of(7 * 24 * 60, None, Some(75), None),
            heard_of(90, Some(Models::Opus), Some(100), Some(0)),
        ];
        let (app, _) = showing(16, 12, in_session(claude_settings(), Limits::Heard { windows }));

        let frame = settled(&app);

        assert!(frame.contains("7d 75%") && !frame.contains("100%"), "{frame}");
    }

    #[test]
    fn a_limit_says_how_old_it_is_once_that_matters_and_its_reset_draws_nearer_as_time_passes() {
        let limits = Limits::Heard { windows: vec![heard(300, 12, 2 * 3600 + 900)] };
        let (app, _) = showing(100, 10, in_session(claude_settings(), limits));
        let mut shown = Vec::new();
        for later in [0, 20 * 60, 2 * 3600 + 900] {
            set_now(EPOCH + later);
            app.advance(AGES_EVERY);
            shown.push(settled(&app));
        }
        set_now(EPOCH);

        assert!(shown[0].contains("12%") && shown[0].contains("2h"), "{}", shown[0]);
        assert!(shown[1].contains("12%") && shown[1].contains("115m") && shown[1].contains("21m"), "{}", shown[1]);
        assert!(!shown[2].contains("12%") && shown[2].contains("reset"), "{}", shown[2]);
    }

    #[test]
    fn deleting_a_thread_discards_its_input_and_unconfirmed_sends() {
        let (app, sent) = listing(80, 24, threads());
        app.type_text("Sent and not shown");
        app.press("enter");
        app.type_text("Typed for it");
        app.proxy().send(ThreadSaid::Gone(THREAD)).unwrap();
        app.proxy().send(WorkspaceUpdate::Unlisted { thread: THREAD }).unwrap();
        let gone = settled(&app);
        app.press("enter");
        assert!(!gone.contains("Earlier answer"), "{gone}");
        assert!(!boxed(&gone).contains("Typed for it") && !boxed(&gone).contains("Sent and not shown"), "{gone}");
        assert_eq!(unnamed(&sent.borrow()), [message(THREAD, "Sent and not shown")]);
    }

    #[test]
    fn a_deleted_thread_is_opened_afresh_even_if_its_number_is_reused() {
        let (app, sent) = listing(80, 24, threads());
        app.type_text("Draft for the earlier thread");
        app.press("alt+l");
        app.press("enter");
        app.proxy().send(thread_given(notes(4))).unwrap();
        settled(&app);
        app.proxy().send(ThreadSaid::Gone(THREAD)).unwrap();
        let gone = settled(&app);
        app.press("alt+l");
        for _ in 0..2 {
            app.press("down");
        }
        app.press("enter");

        assert!(gone.contains("Write the notes"), "the thread shown changed:\n{gone}");
        let open = |id| ClientMessage::Open(request::Open { thread: ThreadId(id) });
        assert_eq!(unnamed(&sent.borrow()), [open(4), open(1)]);
    }

    #[test]
    fn a_deletion_confirmed_is_sent_and_answered_in_the_order_asked() {
        let (app, sent) = listing(80, 24, threads());
        app.press("alt+l");
        app.press("d");
        app.press("right");
        app.press("enter");
        app.press("down");
        app.press("enter");
        app.proxy().send(WorkspaceUpdate::Unlisted { thread: ThreadId(4) }).unwrap();
        app.proxy().send(replying(|asked| matches!(asked, ClientMessage::Delete(_)), Ok(Deleted::default()))).unwrap();
        app.proxy().send(refusing("this daemon has no thread 2")).unwrap();
        let refused = settled(&app);

        let (delete, open) = (
            ClientMessage::Delete(request::Delete { thread: ThreadId(4), remove_worktree: false }),
            ClientMessage::Open(request::Open { thread: ThreadId(2) }),
        );
        assert_eq!(unnamed(&sent.borrow()), [delete, open]);
        assert!(refused.contains("Cannot open it: this daemon has no thread 2"), "{refused}");
        assert!(!refused.contains("Write the notes"), "{refused}");
    }

    #[test]
    fn nothing_is_deleted_by_a_number_from_before_the_link_came_back_until_the_daemon_lists_its_threads() {
        let (app, sent) = listing(80, 24, threads());
        app.press("alt+l");
        app.proxy().send(dropped()).unwrap();
        app.proxy().send(Reconnected).unwrap();
        settled(&app);
        app.press("d");
        let waiting = settled(&app);
        app.press("right");
        app.press("enter");
        let sent_before = unnamed(&sent.borrow());
        let elsewhere = vec![summary(4, "/srv/other", "Another store's thread", ThreadState::Idle)];
        app.proxy()
            .send(WholeList {
                projects: projects_of(&elsewhere),
                remembered: Default::default(),
                agents: vec!["test".to_owned()],
                threads: elsewhere,
                choosing: Vec::new(),
                accounts: Vec::new(),
            })
            .unwrap();
        settled(&app);
        app.press("d");
        let asked = settled(&app);
        app.press("right");
        app.press("enter");

        assert!(waiting.contains("Not deleted, as the daemon had yet to list its threads again."), "{waiting}");
        assert!(
            !sent_before
                .contains(&ClientMessage::Delete(request::Delete { thread: ThreadId(4), remove_worktree: false })),
            "{sent_before:?}"
        );
        assert!(asked.contains("Delete “Another store's thread”?"), "{asked}");
        assert_eq!(
            sent.borrow().last(),
            Some(&ClientMessage::Delete(request::Delete { thread: ThreadId(4), remove_worktree: false }))
        );
    }

    fn delegating() -> (Thread, Thread, WholeList) {
        let mut parent = earlier();
        parent.tasks.push(lithium_protocol::Task {
            id: 1,
            child: ThreadId(5),
            machine: None,
            member: None,
            title: "Write the notes".to_owned(),
            agent: "test".to_owned(),
            selection: None,
            request: None,
            after: Some(ItemId(1)),
            ended: None,
            delivered: None,
            native: None,
            progress: None,
            started: None,
        });
        let mut child = notes(5);
        child.delegated_from = Some(lithium_protocol::DelegatedFrom {
            thread: THREAD,
            task: 1,
            title: "Write the notes".to_owned(),
            native: false,
        });
        let mut listed = summary(5, PROJECT, "Write the notes", ThreadState::Asking);
        listed.parent = Some(THREAD);
        let threads = vec![summary(THREAD.0, PROJECT, "Earlier question", ThreadState::Working), listed];
        (
            parent,
            child,
            WholeList {
                projects: projects_of(&threads),
                remembered: Default::default(),
                agents: vec!["test".to_owned()],
                threads,
                choosing: Vec::new(),
                accounts: Vec::new(),
            },
        )
    }

    fn delegating_twice() -> (Thread, Thread, Thread, WholeList) {
        let (mut parent, child, list) = delegating();
        let mut task = parent.tasks[0].clone();
        (task.id, task.child, task.title) = (2, ThreadId(6), "Review the notes".to_owned());
        parent.tasks.push(task);
        let mut other = notes(6);
        let title = "Review the notes".to_owned();
        other.delegated_from = Some(lithium_protocol::DelegatedFrom { thread: THREAD, task: 2, title, native: true });
        let WholeList { mut threads, .. } = list;
        let mut listed = summary(6, PROJECT, "Review the notes", ThreadState::Asking);
        listed.parent = Some(THREAD);
        threads.push(listed);
        let list = WholeList {
            projects: projects_of(&threads),
            remembered: Default::default(),
            agents: vec!["test".to_owned()],
            threads,
            choosing: Vec::new(),
            accounts: Vec::new(),
        };
        (parent, child, other, list)
    }

    #[test]
    fn a_childs_pane_shows_that_childs_conversation_as_it_goes_on_and_once_the_link_is_back() {
        let (parent, child, other, list) = delegating_twice();
        let (app, _) = showing(200, 30, parent.clone());
        app.proxy().send(list.clone()).unwrap();
        settled(&app);
        for thread in [child.clone(), other.clone()] {
            app.proxy().send(thread_given(thread)).unwrap();
        }
        settled(&app);
        app.press("alt+a");
        app.press("enter");
        let said = |item, text: &str| ThreadEvent::ItemStarted {
            item: ItemId(item),
            kind: ItemKind::AssistantText,
            text: text.into(),
            at: None,
        };
        app.proxy().send(event_of(ThreadId(6), said(3, "Reviewing the notes"))).unwrap();
        app.proxy().send(event_of(ThreadId(5), said(3, "Writing the notes"))).unwrap();
        let going = settled(&app);
        app.proxy().send(dropped()).unwrap();
        app.proxy().send(Reconnected).unwrap();
        let reviewed = changed(other, &[said(3, "Reviewing the notes"), said(4, "Reviewed, and all is well")]);
        app.proxy().send(list).unwrap();
        for thread in [parent, child, reviewed] {
            app.proxy().send(thread_given(thread)).unwrap();
        }
        let back = settled(&app);

        assert!(going.contains("Reviewing the notes"), "{going}");
        assert!(!going.contains("Writing the notes"), "the pane shows another child's conversation:\n{going}");
        assert_eq!(back.matches("Reviewing the notes").count(), 1, "{back}");
        assert!(back.contains("Reviewed, and all is well"), "{back}");
    }

    /// The quiet fault is an agent waiting on an answer the user cannot see to give: what the screen shows moved, and
    /// nothing in the library did, as the parent's copy was held all along by what was typed for it.
    #[test]
    fn a_childs_request_asks_again_on_its_parents_page_once_the_page_comes_back_to_the_parent() {
        let (parent, child, list) = delegating();
        let (app, _) = showing(80, 24, parent);
        app.proxy().send(list).unwrap();
        settled(&app);
        app.proxy().send(thread_given(child)).unwrap();
        settled(&app);
        app.type_text("draft");
        for key in ["alt+a", "ctrl+enter"] {
            app.press(key);
            settled(&app);
        }
        let on_child = settled(&app);
        app.press("alt+-");
        settled(&app);
        app.press("tab");
        let back = settled(&app);

        assert!(rows(&on_child)[0].contains("Write the notes"), "{on_child}");
        assert!(rows(&back)[0].contains("Earlier question"), "{back}");
        assert!(back.contains("? Write the notes: Write notes.txt"), "{back}");
    }

    #[test]
    fn a_childs_request_asks_on_its_parents_page_and_is_answered_in_the_child() {
        let (parent, child, list) = delegating();
        let (app, sent) = showing(80, 24, parent);
        app.proxy().send(list).unwrap();
        settled(&app);
        let asked_open = unnamed(&sent.borrow());
        app.proxy().send(thread_given(child)).unwrap();
        settled(&app);
        app.press("tab");
        let asking = settled(&app);
        app.press("ctrl+y");
        let answered = unnamed(&sent.borrow());
        let answer = ThreadEvent::Answered { item: ItemId(2), answer: Answer::Allow, at: None };
        app.proxy().send(event_of(ThreadId(5), answer)).unwrap();
        let after = settled(&app);

        assert_eq!(asked_open, [ClientMessage::Open(request::Open { thread: ThreadId(5) })]);
        assert!(asking.contains("? Write the notes: Write notes.txt"), "{asking}");
        let allow =
            ClientMessage::Answer(request::Answer { thread: ThreadId(5), item: ItemId(2), answer: Answer::Allow });
        assert_eq!(answered.last(), Some(&allow), "{answered:?}");
        assert!(!after.contains("Write notes.txt"), "{after}");
    }

    #[test]
    fn ctrl_k_shows_what_the_daemon_found_for_the_last_query_and_opens_a_message_match_at_find() {
        use lithium_protocol::{FoundMessage, FoundThread};
        let (app, sent) = listing(100, 24, threads());
        let found = |thread: u64| vec![FoundThread { thread: ThreadId(thread), hint: None }];
        let snippet = "I wrote the release notes for the site.";
        let marks = vec![lithium_protocol::MarkedSpan { start: 22, end: 27 }];
        let message = FoundMessage {
            thread: ThreadId(3),
            item: ItemId(1),
            user: false,
            snippet: snippet.to_owned(),
            marks,
            find: "notes".to_owned(),
        };

        let stale = FoundMessage { thread: ThreadId(2), snippet: "the notes, once".to_owned(), ..message.clone() };

        app.press("alt+k");
        app.type_text("the");
        app.advance(search::PAUSE);
        app.type_text(" notes");
        app.advance(search::PAUSE);
        let asked: Vec<String> = unnamed(&sent.borrow())
            .into_iter()
            .filter_map(|sent| match sent {
                ClientMessage::Search(request::Search { query, .. }) => Some(query),
                _ => None,
            })
            .collect();
        let [first, last] = searched()[..] else { panic!("not searched twice: {asked:?}") };
        app.proxy()
            .send(lithium_testing::reply(last, Ok(Found { threads: found(4), messages: vec![message] })))
            .unwrap();
        app.proxy()
            .send(lithium_testing::reply(first, Ok(Found { threads: found(2), messages: vec![stale] })))
            .unwrap();
        let shown = settled(&app);
        app.press("down");
        app.press("enter");
        let mut site = earlier();
        site.id = ThreadId(3);
        site.items[1].text =
            "First the plan.\n\nI wrote the release notes for the site, and **more notes** after.".to_owned();
        app.proxy().send(thread_given(site)).unwrap();
        let opened = settled(&app);

        assert_eq!(asked, ["the", "the notes"]);
        assert!(
            in_order(&shown, &["Threads", "Write the notes", "In messages", "Deploy the site", snippet]),
            "{shown}"
        );
        assert!(!shown.contains("Fix the flaky test"), "a late answer replaced the last:\n{shown}");
        assert_eq!(
            besides_leaving(&sent.borrow()).last(),
            Some(&ClientMessage::Open(request::Open { thread: ThreadId(3) }))
        );
        assert!(rows(&opened).iter().any(|row| row == "Find notes 1/2"), "{opened}");
    }

    #[test]
    fn a_turn_that_ends_unseen_shows_done_until_its_thread_shows_and_one_marked_unread_stays_so() {
        let (app, sent) = listing(80, 24, vec![summary(1, PROJECT, "Earlier question", ThreadState::Idle)]);
        let seen = |turn| ClientMessage::Seen(request::Seen { thread: THREAD, turn });
        for message in [waiting(2, "Ping"), event(ThreadEvent::TurnStarted { message: ItemId(2), at: None })] {
            app.proxy().send(message).unwrap();
        }
        app.press("alt+l");
        app.press("alt+k");
        app.proxy().send(event(ThreadEvent::TurnCompleted { at: None })).unwrap();
        let unseen = summary(1, PROJECT, "Earlier question", ThreadState::Idle);
        let unseen = lithium_protocol::ThreadSummary { unseen: true, ..unseen };
        app.proxy().send(listed(unseen)).unwrap();
        settled(&app);
        app.press("escape");
        let covered = settled(&app);
        let while_covered = sent.borrow().clone();
        app.press("escape");
        let on_showing = unnamed(&sent.borrow());
        app.proxy().send(event(ThreadEvent::Seen { turn: Some(ItemId(2)) })).unwrap();
        app.press("alt+l");
        app.press("u");
        app.proxy().send(event(ThreadEvent::Seen { turn: None })).unwrap();
        app.press("escape");
        settled(&app);

        assert!(rows(&covered).iter().any(|row| row.contains("done Earlier question")), "{covered}");
        assert!(!while_covered.contains(&seen(ItemId(2))), "seen while the list covered it");
        assert_eq!(on_showing.last(), Some(&seen(ItemId(2))), "{on_showing:?}");
        let marked = &sent.borrow()[on_showing.len()..];
        assert_eq!(
            marked,
            [ClientMessage::MarkUnread(request::MarkUnread { thread: THREAD })],
            "the mark did not stay"
        );
    }

    #[test]
    fn a_remote_approval_rings_through_the_hub_only_while_the_owner_is_connected() {
        let (app, machines, _) = among(104, 24, thread_page(earlier()), &["Desk", "Build"], |_| Machine::HERE);
        let owner = machines.named("Build").unwrap();
        in_settings(&app, &["General", "Sound only"]);
        (0..2).for_each(|_| app.press("escape"));
        let member = |name: &str, connected, other_links| Member {
            name: name.into(),
            addresses: Vec::new(),
            kind: Default::default(),
            off: false,
            connected,
            other_links: Some(other_links),
            last_connected: None,
        };
        let group = |online: bool| {
            GroupUpdate::Machines(lithium_protocol::MachinesListed {
                hub: "Desk".into(),
                members: vec![
                    member("Desk", true, if online { vec!["Build".into()] } else { vec![] }),
                    member("Build", false, if online { vec!["Desk".into()] } else { vec![] }),
                ],
                ..Default::default()
            })
        };
        let listing = |confirmed, state| GroupUpdate::Catalogue {
            listings: vec![lithium_protocol::CachedListing {
                machine: "Build".into(),
                confirmed,
                projects: vec![project("/build")],
                repositories: vec![],
                scratch: None,
                threads: vec![summary(1, "/build", "Deploy", state)],
            }],
        };
        let report = |update| {
            app.proxy().send(update).unwrap();
            settled(&app);
        };
        report(group(true));
        report(listing(1, ThreadState::Working));
        report(listing(2, ThreadState::Asking));
        assert_eq!(notifications(), ["bell"]);

        app.proxy().send(FromMachine { machine: owner, said: dropped() }).unwrap();
        settled(&app);
        report(listing(2, ThreadState::Asking));
        assert!(notifications().is_empty(), "the same approval rang again after a failed direct connection");

        report(listing(3, ThreadState::Working));
        report(group(false));
        report(listing(4, ThreadState::Asking));
        assert!(notifications().is_empty());
    }

    #[test]
    fn the_user_is_told_of_each_thread_that_comes_to_want_them_as_they_chose() {
        let (app, _) = listing(80, 24, threads());
        app.press("alt+l");
        let unseen = |summary| lithium_protocol::ThreadSummary { unseen: true, ..summary };
        app.proxy().send(listed(unseen(summary(2, PROJECT, "Fix the flaky test", ThreadState::Idle)))).unwrap();
        settled(&app);
        let while_off = notifications();
        app.proxy().send(listed(summary(2, PROJECT, "Fix the flaky test", ThreadState::Working))).unwrap();
        in_settings(&app, &["General", "Notifications with sound"]);
        (0..2).for_each(|_| app.press("escape"));
        app.event(opentui::input::Event::Focus(false));
        app.proxy().send(listed(unseen(summary(2, PROJECT, "Fix the flaky test", ThreadState::Idle)))).unwrap();
        app.proxy().send(listed(unseen(summary(9, PROJECT, "Arrived done", ThreadState::Idle)))).unwrap();
        settled(&app);
        let unfocused = notifications();
        app.event(opentui::input::Event::Focus(true));
        app.proxy().send(listed(summary(2, PROJECT, "Fix the flaky test", ThreadState::Asking))).unwrap();
        settled(&app);

        assert_eq!(while_off, Vec::<String>::new());
        assert_eq!(unfocused, ["bell", "Thread completed: Fix the flaky test"]);
        assert_eq!(notifications(), ["bell"]);
    }

    fn choose(app: &TestApp, title: &str) {
        let chosen = |frame: &str| rows(frame).into_iter().any(|row| row.starts_with('›') && row.contains(title));
        for key in std::iter::repeat_n("up", 12).chain(std::iter::repeat_n("down", 24)) {
            if chosen(&settled(app)) {
                return;
            }
            app.press(key);
        }
        panic!("no row holds {title:?}:\n{}", settled(app));
    }

    #[test]
    fn opening_lands_in_the_project_last_used_or_else_the_most_recent_of_every_machine_whichever_lists_first() {
        let list = |folder: Option<&str>, active| {
            let (agents, choosing, remembered) = (vec!["test".to_owned()], Vec::new(), Default::default());
            let projects =
                folder.map(|folder| Project { active: Some(active), ..project(folder) }).into_iter().collect();
            WholeList { agents, choosing, accounts: Vec::new(), remembered, projects, threads: Vec::new() }
        };
        for last in [None, Some("mini")] {
            if let Some(machine) = last {
                last_used(Some(machine), "/Users/someone/app");
            }
            let (app, machines, sent) =
                among(100, 24, StartPage::Home { agent: None }, &["framework", "mini"], |_| Machine::HERE);
            let (framework, mini) = (machines.named("framework").unwrap(), machines.named("mini").unwrap());
            let lists = [(framework, "/home/someone/app", 9), (mini, "/Users/someone/app", 1)];
            let first = usize::from(last.is_none());
            app.proxy()
                .send(GroupUpdate::Reachability {
                    needs_kind: false,
                    kind: MachineKind::Both,
                    by: None,
                    listening: Vec::new(),
                })
                .unwrap();
            app.proxy().send(list(None, 0)).unwrap();
            for (machine, folder, active) in [lists[first], lists[1 - first]] {
                app.proxy().send(FromMachine { machine, said: list(Some(folder), active) }).unwrap();
                settled(&app);
            }
            app.type_text("Hello");
            app.press("enter");
            settled(&app);

            let started = sent.borrow().iter().find_map(|(machine, message)| match message {
                ClientMessage::Start(request::Start { folder, .. }) => Some((*machine, folder.clone())),
                _ => None,
            });
            let (machine, folder, _) = lists[usize::from(last.is_some())];
            assert_eq!(started, Some((machine, folder.to_owned())), "last used: {last:?}");
        }
    }

    /// A controller is where the user sits and a worker takes only what agents send it: a thread started on either
    /// unasked would run an agent on a machine the user set to start none, and starting `lithium` asks for no machine.
    #[test]
    fn lithium_opens_in_another_machines_project_though_one_on_a_controller_or_a_worker_was_used_last() {
        let list = |folder: &str, active| {
            let (agents, choosing, remembered) = (vec!["test".to_owned()], Vec::new(), Default::default());
            let projects = vec![Project { active: Some(active), ..project(folder) }];
            WholeList { agents, choosing, accounts: Vec::new(), remembered, projects, threads: Vec::new() }
        };
        let (here, there) = ("/home/someone/app", "/Users/someone/app");
        let both = MachineKind::Both;
        for (kind, mini_is, last_on_mini) in [
            (both, both, false),
            (MachineKind::Controller, both, false),
            (MachineKind::Worker, both, false),
            (both, MachineKind::Worker, true),
        ] {
            let last = if last_on_mini { (Some("mini"), there) } else { (None, here) };
            let mut kept = Interface::kept_nowhere();
            kept.use_project(LastProject { machine: last.0.map(str::to_owned), folder: last.1.to_owned() });
            let linked = vec![Linked { name: "mini".to_owned(), kind: mini_is }];
            let group = Machines::new(linked.clone());
            group.here_is(kind);
            let avoided = group.avoided().contains(&Machine::HERE);
            let start = crate::home_page(None, &kept, avoided, || Ok(vec![project(here)])).unwrap();
            last_used(last.0, last.1);
            let (app, machines, sent) = among_linked(100, 24, start, linked, |_| Machine::HERE);
            let mini = machines.named("mini").unwrap();
            app.proxy()
                .send(GroupUpdate::Reachability { needs_kind: false, kind, by: None, listening: Vec::new() })
                .unwrap();
            app.proxy().send(list(here, 9)).unwrap();
            app.proxy().send(FromMachine { machine: mini, said: list(there, 1) }).unwrap();
            settled(&app);
            app.type_text("Hello");
            app.press("enter");
            settled(&app);

            let started = sent.borrow().iter().find_map(|(machine, message)| match message {
                ClientMessage::Start(request::Start { folder, .. }) => Some((*machine, folder.clone())),
                _ => None,
            });
            let wanted = if kind == both { (Machine::HERE, here) } else { (mini, there) };
            assert_eq!(started, Some((wanted.0, wanted.1.to_owned())), "{kind:?}, with mini {mini_is:?}");
        }
    }

    #[test]
    fn two_machines_threads_show_together_each_acted_on_at_its_own_machine_and_one_down_leaves_the_other() {
        let (app, machines, sent) = among(100, 24, thread_page(earlier()), &["mini"], |_| Machine::HERE);
        let mini = machines.named("mini").unwrap();
        let list = |projects, threads| {
            let (agents, choosing, remembered) = (vec!["test".to_owned()], Vec::new(), Default::default());
            WholeList { agents, choosing, accounts: Vec::new(), remembered, projects, threads }
        };
        app.proxy().send(list(projects_of(&threads()), threads())).unwrap();
        let far = vec![summary(1, "/Users/someone/app", "Port the app", ThreadState::Asking)];
        app.proxy().send(FromMachine { machine: mini, said: list(projects_of(&far), far) }).unwrap();
        app.press("alt+l");
        let both = settled(&app);
        choose(&app, "Port the app");
        app.press("enter");
        let opening = sent.borrow().last().cloned();
        let far_thread =
            Thread { folder: "/Users/someone/app".to_owned(), project: project_of("/Users/someone/app"), ..earlier() };
        app.proxy().send(FromMachine { machine: mini, said: thread_given(far_thread) }).unwrap();
        let far_page = settled(&app);
        app.proxy().send(FromMachine { machine: mini, said: dropped() }).unwrap();
        app.press("alt+l");
        let one_down = settled(&app);
        choose(&app, "Fix the flaky test");
        app.press("enter");

        assert_eq!(rows(&both)[0], "Projects 2 asking", "{both}");
        assert!(rows(&both).iter().any(|row| row.contains("Earlier question")), "{both}");
        assert!(rows(&both).iter().any(|row| row.contains("Port the app")), "{both}");
        assert_eq!(opening, Some((mini, ClientMessage::Open(request::Open { thread: THREAD }))));
        assert!(rows(&far_page)[0].ends_with("on mini · idle"), "{far_page}");
        assert_eq!(rows(&one_down)[0], "Projects mini reconnecting · 1 asking", "{one_down}");
        assert_eq!(
            sent.borrow().last(),
            Some(&(Machine::HERE, ClientMessage::Open(request::Open { thread: ThreadId(2) })))
        );
    }

    #[test]
    fn a_child_has_no_row_while_its_parent_is_held_archived_or_not_and_one_once_it_is_not() {
        const APP: &str = "/Users/someone/app";
        let machines = &["studio", "mini"];
        let (app, machines, _) = among(100, 24, thread_page(earlier()), machines, |_| Machine::HERE);
        let (studio, mini) = (machines.named("studio").unwrap(), machines.named("mini").unwrap());
        let list = |threads: Vec<ThreadSummary>| {
            let (agents, choosing, remembered) = (vec!["test".to_owned()], Vec::new(), Default::default());
            let projects = projects_of(&threads);
            WholeList { agents, choosing, accounts: Vec::new(), remembered, projects, threads }
        };
        let on_mini = |thread| vec![RemoteChild { machine: "mini".to_owned(), member: None, thread: ThreadId(thread) }];
        let parent = summary(2, PROJECT, "Plan the release", ThreadState::Working);
        let archived = summary(7, PROJECT, "Old plan", ThreadState::Idle);
        let here = vec![
            summary(1, PROJECT, "Earlier question", ThreadState::Idle),
            ThreadSummary { remote_children: on_mini(1), ..parent },
            ThreadSummary {
                remote_children: on_mini(2),
                place: ThreadPlace { archived: Some(1), ..ThreadPlace::default() },
                ..archived
            },
            ThreadSummary { parent: Some(ThreadId(7)), ..summary(8, PROJECT, "Check the old plan", ThreadState::Idle) },
        ];
        let far = vec![
            summary(1, APP, "Port the app", ThreadState::Working),
            summary(2, APP, "Review the port", ThreadState::Idle),
        ];
        app.proxy().send(FromMachine { machine: studio, said: list(here) }).unwrap();
        app.proxy().send(FromMachine { machine: mini, said: list(far) }).unwrap();
        app.press("alt+l");
        let listed = settled(&app);
        let unlisted = WorkspaceUpdate::Unlisted { thread: ThreadId(2) };
        app.proxy().send(FromMachine { machine: studio, said: unlisted }).unwrap();
        let unlisted = settled(&app);

        assert!(listed.contains("Plan the release") && !listed.contains("Port the app"), "{listed}");
        assert!(!listed.contains("Review the port") && !listed.contains("Check the old plan"), "{listed}");
        assert!(unlisted.contains("Port the app"), "{unlisted}");
    }

    #[test]
    fn a_child_on_another_machine_that_asks_is_told_of_on_its_parents_page() {
        let (app, machines, _) = among(100, 24, thread_page(earlier()), &["mini"], |_| Machine::HERE);
        let mini = machines.named("mini").unwrap();
        let list = |threads: Vec<ThreadSummary>| {
            let (agents, choosing, remembered) = (vec!["test".to_owned()], Vec::new(), Default::default());
            let projects = projects_of(&threads);
            WholeList { agents, choosing, accounts: Vec::new(), remembered, projects, threads }
        };
        let on_mini = vec![RemoteChild { machine: "mini".to_owned(), member: None, thread: ThreadId(1) }];
        let parent = summary(THREAD.0, PROJECT, "Earlier question", ThreadState::Working);
        app.proxy().send(list(vec![ThreadSummary { remote_children: on_mini, ..parent }])).unwrap();
        let far = vec![summary(1, "/Users/someone/app", "Port the app", ThreadState::Asking)];
        app.proxy().send(FromMachine { machine: mini, said: list(far) }).unwrap();
        let shown = settled(&app);

        assert_eq!(above_box(&shown), "another thread is asking · alt+l", "{shown}");
    }

    #[test]
    fn a_project_removed_from_the_list_while_the_page_drafts_in_it_leaves_the_page_out_of_it() {
        let (app, sent) = new_thread(Some("test"), PROJECT);
        let (agents, choosing, remembered) = (vec!["test".to_owned()], Vec::new(), Default::default());
        let projects = vec![project(PROJECT)];
        let listed = WholeList { agents, choosing, accounts: Vec::new(), remembered, projects, threads: vec![] };
        app.proxy().send(listed).unwrap();
        settled(&app);
        app.press("alt+l");
        app.press("d");
        app.press("right");
        app.press("enter");
        app.press("escape");
        let id = project_of(PROJECT);
        app.proxy().send(replying(|asked| matches!(asked, ClientMessage::RemoveProject(_)), Ok(()))).unwrap();
        app.proxy().send(WorkspaceUpdate::ProjectUnlisted { project: id }).unwrap();
        let shown = settled(&app);
        app.type_text("hello");
        app.press("enter");

        assert!(
            sent.borrow().contains(&ClientMessage::RemoveProject(request::RemoveProject { project: id })),
            "{shown}"
        );
        let starts_in = |message: &ClientMessage| matches!(message, ClientMessage::Start(request::Start { folder, .. }) if folder == PROJECT);
        assert!(!sent.borrow().iter().any(starts_in), "{shown}\n{:?}", sent.borrow());
    }

    /// The quiet fault is a page still drafting in a project gone from the list, as no change named the project: here
    /// it goes as the daemon lists everything anew.
    #[test]
    fn a_project_gone_from_a_listing_anew_while_the_page_drafts_in_it_leaves_the_page_out_of_it() {
        let (app, sent) = new_thread(Some("test"), PROJECT);
        let whole = |projects| WholeList {
            agents: vec!["test".to_owned()],
            choosing: Vec::new(),
            accounts: Vec::new(),
            remembered: Default::default(),
            projects,
            threads: Vec::new(),
        };
        app.proxy().send(whole(vec![project(PROJECT), project("/elsewhere")])).unwrap();
        settled(&app);
        app.proxy().send(whole(vec![project("/elsewhere")])).unwrap();
        let shown = settled(&app);
        app.type_text("hello");
        app.press("enter");

        let starts_in = |message: &ClientMessage| matches!(message, ClientMessage::Start(request::Start { folder, .. }) if folder == PROJECT);
        assert!(!sent.borrow().iter().any(starts_in), "{shown}\n{:?}", sent.borrow());
    }

    #[test]
    fn a_project_removed_while_one_of_its_threads_shows_leaves_the_page_out_of_it() {
        let (app, sent) = listing(80, 24, threads());
        let id = project_of(PROJECT);
        // As the daemon tells it, all before the screen draws again.
        for thread in [1, 2, 4] {
            app.proxy().send(WorkspaceUpdate::Unlisted { thread: ThreadId(thread) }).unwrap();
        }
        app.proxy().send(ThreadSaid::Gone(THREAD)).unwrap();
        app.proxy().send(WorkspaceUpdate::ProjectUnlisted { project: id }).unwrap();
        app.proxy().send(replying(|asked| matches!(asked, ClientMessage::RemoveProject(_)), Ok(()))).unwrap();
        let shown = settled(&app);
        app.type_text("hello");
        app.press("enter");

        let starts_in = |message: &ClientMessage| matches!(message, ClientMessage::Start(request::Start { folder, .. }) if folder == PROJECT);
        assert!(!sent.borrow().iter().any(starts_in), "{shown}\n{:?}", sent.borrow());
    }

    #[test]
    fn what_is_done_in_the_one_no_project_group_goes_to_the_machine_of_the_thread_or_of_the_page_shown() {
        const SCRATCH: &str = "/home/someone/.lithium/scratch";
        let alone = Thread { folder: format!("{SCRATCH}/sort"), project: project_of(SCRATCH), ..earlier() };
        let (app, machines, sent) = among(100, 24, thread_page(alone.clone()), &["mini"], |_| Machine::HERE);
        let mini = machines.named("mini").unwrap();
        let list = |title: &str| {
            let (agents, choosing, remembered) = (vec!["test".to_owned()], Vec::new(), Default::default());
            let threads = vec![summary(1, SCRATCH, title, ThreadState::Idle)];
            let projects = vec![Project { title: "No project".to_owned(), ..project(SCRATCH) }];
            WholeList { agents, choosing, accounts: Vec::new(), remembered, projects, threads }
        };
        app.proxy().send(list("Sort the photos").with_scratch(SCRATCH)).unwrap();
        app.proxy().send(FromMachine { machine: mini, said: list("Read the paper").with_scratch(SCRATCH) }).unwrap();
        app.press("alt+l");
        let grouped = settled(&app);
        choose(&app, "Read the paper");
        app.press("g");
        let retitled = sent.borrow().last().cloned();
        choose(&app, "No project");
        app.press("d");
        app.press("right");
        app.press("enter");
        let removed = sent.borrow().last().cloned();
        choose(&app, "Read the paper");
        app.press("enter");
        app.proxy().send(FromMachine { machine: mini, said: thread_given(alone) }).unwrap();
        settled(&app);
        app.press("alt+l");
        choose(&app, "No project");
        app.press("r");
        app.type_text(" of mine");
        app.press("enter");

        let named = rows(&grouped).into_iter().filter(|row| row.contains("No project")).count();
        assert_eq!(named, 1, "{grouped}");
        assert!(grouped.contains("Sort the photos") && grouped.contains("Read the paper"), "{grouped}");
        assert_eq!(retitled, Some((mini, ClientMessage::RegenerateTitle(request::RegenerateTitle { thread: THREAD }))));
        let project = project_of(SCRATCH);
        assert_eq!(removed, Some((Machine::HERE, ClientMessage::RemoveProject(request::RemoveProject { project }))));
        let renamed = ClientMessage::EditProject(request::EditProject {
            machine: Some("mini".to_owned()),
            project,
            change: request::ProjectChange::Rename("No project of mine".to_owned()),
        });
        assert_eq!(sent.borrow().last(), Some(&(Machine::HERE, renamed)));
    }

    #[test]
    fn the_projects_of_one_repository_on_two_machines_show_as_one_group_and_one_without_a_remote_stays_apart() {
        let (app, machines, _) = among(100, 24, thread_page(earlier()), &["mini"], |_| Machine::HERE);
        let mini = machines.named("mini").unwrap();
        let list = |threads: Vec<ThreadSummary>| {
            let (agents, choosing, remembered) = (vec!["test".to_owned()], Vec::new(), Default::default());
            let projects = projects_of(&threads);
            WholeList { agents, choosing, accounts: Vec::new(), remembered, projects, threads }
        };
        let here = vec![
            summary(1, "/home/someone/lithium", "Fix the list", ThreadState::Idle),
            summary(2, "/home/someone/notes", "Write it down", ThreadState::Idle),
        ];
        let far = vec![
            summary(1, "/Users/someone/lithium", "Port the app", ThreadState::Idle),
            summary(2, "/Users/someone/notes", "Read it back", ThreadState::Idle),
        ];
        app.proxy().send(list(here)).unwrap();
        app.proxy().send(FromMachine { machine: mini, said: list(far) }).unwrap();
        let repository = |folder: &str, repository: Option<&str>| ProjectRepository {
            project: project_of(folder),
            repository: repository.map(str::to_owned),
        };
        app.press("alt+l");
        for (machine, request) in repositories_asked() {
            let home = if machine == mini { "/Users/someone" } else { "/home/someone" };
            let projects = vec![
                repository(&format!("{home}/lithium"), Some("github.com/someone/lithium")),
                repository(&format!("{home}/notes"), None),
            ];
            let said = lithium_testing::reply(request, Ok(projects));
            app.proxy().send(FromMachine { machine, said }).unwrap();
        }
        let grouped = settled(&app);

        let rows = rows(&grouped);
        let titled = |title: &str| rows.iter().filter(|row| row.starts_with(title)).count();
        assert_eq!((titled("lithium"), titled("notes")), (1, 2), "{grouped}");
        let lithium = rows.iter().position(|row| row.starts_with("lithium")).unwrap();
        let under: Vec<&String> = rows[lithium + 1..].iter().take_while(|row| !row.starts_with("notes")).collect();
        assert!(under.iter().any(|row| row.contains("Fix the list")), "{grouped}");
        assert!(under.iter().any(|row| row.contains("Port the app")), "{grouped}");
    }

    /// A checkout drawn as a second project would show its copy of the name and settings as the project's, and a new
    /// thread started in one would run on a machine the user set to take delegated work only. A thread started in it
    /// before its machine was a worker must not leave the list with the project that held it.
    #[test]
    fn a_project_shows_once_by_its_home_with_a_workers_folder_as_its_checkout_and_a_new_thread_starts_on_the_home() {
        let worker = Linked { name: "mini".to_owned(), kind: MachineKind::Worker };
        let (app, machines, sent) = among_linked(100, 30, thread_page(earlier()), vec![worker], |_| Machine::HERE);
        let mini = machines.named("mini").unwrap();
        let (home, checkout) = ("/home/someone/atlas", "/Users/someone/atlas");
        let list = |project: Project, threads: Vec<ThreadSummary>| {
            let (agents, choosing, remembered) = (vec!["test".to_owned()], Vec::new(), Default::default());
            WholeList { agents, choosing, accounts: Vec::new(), remembered, projects: vec![project], threads }
        };
        let kept = Project { title: "Atlas".to_owned(), ..project(home) };
        app.proxy().send(list(kept, vec![summary(1, home, "Fix the list", ThreadState::Idle)])).unwrap();
        let far = list(
            Project { checkout: true, ..project(checkout) },
            vec![summary(1, checkout, "Port the app", ThreadState::Idle)],
        );
        app.proxy().send(FromMachine { machine: mini, said: far }).unwrap();
        app.press("alt+l");
        for (machine, request) in repositories_asked() {
            let folder = if machine == mini { checkout } else { home };
            let repository = Some("github.com/someone/atlas".to_owned());
            let projects = vec![ProjectRepository { project: project_of(folder), repository }];
            app.proxy().send(FromMachine { machine, said: lithium_testing::reply(request, Ok(projects)) }).unwrap();
        }
        let grouped = settled(&app);
        in_settings(&app, &["Projects"]);
        let settings = settled(&app);
        app.press("escape");
        app.press("escape");
        choose(&app, "Port the app");
        app.press("n");
        app.type_text("hello");
        app.press("enter");
        let started = sent.borrow().iter().find_map(|(machine, message)| match message {
            ClientMessage::Start(request::Start { folder, .. }) => Some((*machine, folder.clone())),
            _ => None,
        });

        let rows = rows(&grouped);
        let titled: Vec<&String> = rows.iter().filter(|row| row.to_lowercase().contains("atlas")).collect();
        assert_eq!(titled.len(), 1, "{grouped}");
        assert!(titled[0].starts_with("Atlas"), "{grouped}");
        assert!(grouped.contains("Fix the list") && grouped.contains("Port the app"), "{grouped}");
        assert_eq!(started, Some((Machine::HERE, home.to_owned())), "{:?}", sent.borrow());
        let entries = settings.lines().filter(|line| line.contains("Remove project")).count();
        let beside = settings.lines().any(|line| line.contains("Checkout on mini") && line.contains(checkout));
        assert!(entries == 1 && beside, "{settings}");
    }

    /// Reconnecting to the preferred machine while typing must never redirect the draft back to it.
    #[test]
    fn choosing_another_checkout_pins_the_new_thread_to_its_folder_when_the_preferred_machine_returns() {
        let (app, machines, sent) = among(100, 30, thread_page(earlier()), &["mini"], |_| Machine::HERE);
        let mini = machines.named("mini").unwrap();
        let (here, there) = ("/home/someone/atlas", "/Users/someone/atlas");
        let list = |project: Project, threads: Vec<ThreadSummary>| WholeList {
            agents: vec!["test".to_owned()],
            choosing: Vec::new(),
            accounts: Vec::new(),
            remembered: Default::default(),
            projects: vec![project],
            threads,
        };
        let local = Project { checkout: true, ..project(here) };
        app.proxy().send(list(local, vec![summary(1, here, "Fix the list", ThreadState::Idle)])).unwrap();
        app.proxy().send(FromMachine { machine: mini, said: list(project(there), vec![]) }).unwrap();
        app.press("alt+l");
        for (machine, request) in repositories_asked() {
            let folder = if machine == mini { there } else { here };
            let repository = Some("github.com/someone/atlas".to_owned());
            let projects = vec![ProjectRepository { project: project_of(folder), repository }];
            app.proxy().send(FromMachine { machine, said: lithium_testing::reply(request, Ok(projects)) }).unwrap();
        }
        settled(&app);
        app.proxy().send(FromMachine { machine: mini, said: dropped() }).unwrap();
        settled(&app);
        app.press("n");
        let alternatives = settled(&app);
        app.press("enter");
        app.type_text("Check the setup");
        app.proxy().send(FromMachine { machine: mini, said: Reconnected }).unwrap();
        app.proxy().send(FromMachine { machine: mini, said: list(project(there), vec![]) }).unwrap();
        settled(&app);
        app.press("enter");
        let starts: Vec<_> = sent
            .borrow()
            .iter()
            .filter_map(|(machine, message)| match message {
                ClientMessage::Start(request::Start { folder, .. }) => Some((*machine, folder.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(starts, vec![(Machine::HERE, here.to_owned())], "{alternatives}");
    }

    /// In the page's own machine and folder the work would land in the wrong place, and a wider mode than chosen would
    /// let the agent act unasked.
    #[test]
    fn a_new_thread_moved_to_another_machine_starts_there_in_that_machines_folder_and_mode() {
        let cases = [
            ("alt+y", "Supervised", (RuntimeMode::ApprovalRequired, false)),
            ("alt+y", "Propose a plan", (RuntimeMode::AutoAcceptEdits, true)),
            ("alt+m", "first", (RuntimeMode::AutoAcceptEdits, false)),
        ];
        for (opens, named, runs_in) in cases {
            let start = StartPage::New { agent: None, folder: "/home/someone/lithium".to_owned() };
            let (app, machines, sent) = among(80, 24, start, &["mini"], |_| Machine::HERE);
            let mini = machines.named("mini").unwrap();
            let list = |agent: &str, folder: &str| {
                let (agents, remembered) = (vec![agent.to_owned()], Default::default());
                let threads = vec![summary(1, folder, "Fix the list", ThreadState::Idle)];
                let projects = projects_of(&threads);
                WholeList { choosing: agents.clone(), agents, accounts: Vec::new(), remembered, projects, threads }
            };
            app.proxy()
                .send(FromMachine { machine: Machine::HERE, said: list("test", "/home/someone/lithium") })
                .unwrap();
            app.proxy().send(FromMachine { machine: mini, said: list("other", "/Users/someone/lithium") }).unwrap();
            let new_threads = WorkspaceUpdate::NewThreads { mode: RuntimeMode::AutoAcceptEdits, agent: None };
            app.proxy().send(FromMachine { machine: mini, said: new_threads }).unwrap();
            settled(&app);
            for (machine, request) in repositories_asked() {
                let home = if machine == mini { "/Users/someone" } else { "/home/someone" };
                let project = project_of(&format!("{home}/lithium"));
                let projects =
                    vec![ProjectRepository { project, repository: Some("github.com/someone/lithium".to_owned()) }];
                let said = lithium_testing::reply(request, Ok(projects));
                app.proxy().send(FromMachine { machine, said }).unwrap();
            }
            app.press(opens);
            if opens == "alt+m" {
                let model = |id: &str| lithium_protocol::Model {
                    id: id.to_owned(),
                    name: id.to_owned(),
                    description: String::new(),
                };
                let models = ModelList::Listed {
                    models: vec![model("first"), model("second")],
                    options: Default::default(),
                    default: Some("second".to_owned()),
                    resolved: Default::default(),
                };
                app.proxy().send(models_offered("test", models)).unwrap();
            }
            // The cursor moves a line a press, so as many presses each way as there are lines reach any of them.
            let on = || settled(&app).lines().any(|line| line.contains("› ") && line.contains(named));
            for key in ["up", "down"] {
                for _ in 0..8 {
                    if !on() {
                        app.press(key);
                    }
                }
            }
            assert!(on(), "{}", settled(&app));
            app.press("enter");
            app.type_text("Port it");
            app.press("alt+h");
            app.press("down");
            app.press("enter");
            let moved = settled(&app);
            sent.borrow_mut().clear();
            app.press("enter");
            let thread =
                Thread { selection: Some(Selection::default()), ..Thread::new(THREAD, "other", "/Users/someone") };
            app.proxy().send(FromMachine { machine: mini, said: thread_given(thread) }).unwrap();
            settled(&app);

            assert!(boxed(&moved).contains("Port it"), "{moved}");
            let started = sent.borrow().iter().find_map(|(machine, message)| match message {
                ClientMessage::Start(request::Start { folder, .. }) => Some((*machine, folder.clone())),
                _ => None,
            });
            assert_eq!(started, Some((mini, "/Users/someone/lithium".to_owned())));
            let modes: Vec<_> = sent
                .borrow()
                .iter()
                .filter_map(|(machine, message)| match message {
                    ClientMessage::Send(request::Send { selection, .. }) => {
                        Some((*machine, selection.as_ref().map(|chosen| (chosen.mode, chosen.plan))))
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(modes, [(mini, Some(runs_in))], "chosen: {named}");
        }
    }

    /// A project with no thread has no folder in the list, so the headline is the way to it, and what was typed must
    /// go with the thread to that project's machine and folder.
    #[test]
    fn a_new_thread_moved_to_another_machines_project_from_its_headline_starts_there_with_what_was_typed() {
        let start = StartPage::New { agent: None, folder: "/home/someone/lithium".to_owned() };
        let (app, machines, sent) = among(80, 24, start, &["mini"], |_| Machine::HERE);
        let mini = machines.named("mini").unwrap();
        let list = |projects, threads| {
            let (agents, remembered) = (vec!["test".to_owned()], Default::default());
            WholeList { choosing: agents.clone(), agents, accounts: Vec::new(), remembered, projects, threads }
        };
        let here = vec![summary(1, "/home/someone/lithium", "Fix the list", ThreadState::Idle)];
        app.proxy().send(FromMachine { machine: Machine::HERE, said: list(projects_of(&here), here) }).unwrap();
        app.proxy()
            .send(FromMachine { machine: mini, said: list(vec![project("/Users/someone/notes")], Vec::new()) })
            .unwrap();
        settled(&app);
        app.type_text("Write it down");
        app.press("ctrl+alt+k");
        app.type_text("not");
        app.press("enter");
        settled(&app);
        sent.borrow_mut().clear();
        app.press("enter");
        let thread = Thread::new(THREAD, "test", "/Users/someone/notes");
        app.proxy().send(FromMachine { machine: mini, said: thread_given(thread) }).unwrap();
        settled(&app);

        let sent = sent.borrow();
        let started = sent.iter().find_map(|(machine, message)| match message {
            ClientMessage::Start(request::Start { folder, .. }) => Some((*machine, folder.as_str())),
            _ => None,
        });
        assert_eq!(started, Some((mini, "/Users/someone/notes")));
        let said = sent.iter().find_map(|(machine, message)| match message {
            ClientMessage::Send(request::Send { text, .. }) => Some((*machine, text.as_str())),
            _ => None,
        });
        assert_eq!(said, Some((mini, "Write it down")));
    }

    #[test]
    fn the_issues_of_one_machine_neither_show_nor_act_on_another_machines_thread_of_the_same_number() {
        use lithium_protocol::{Binding, IssueRow, LinearAnswer, LinearAsk, LinearStatus, TeamIssues};
        let (app, machines, sent) = among(100, 24, thread_page(earlier()), &["mini"], |_| Machine::HERE);
        let mini = machines.named("mini").unwrap();
        let list = |projects, threads| {
            let (agents, choosing, remembered) = (vec!["test".to_owned()], Vec::new(), Default::default());
            WholeList { agents, choosing, accounts: Vec::new(), remembered, projects, threads }
        };
        app.proxy().send(list(projects_of(&threads()), threads())).unwrap();
        let far = vec![summary(1, "/Users/someone/app", "Port the app", ThreadState::Idle)];
        app.proxy().send(FromMachine { machine: mini, said: list(projects_of(&far), far) }).unwrap();
        let answer = |answer| {
            let Some((_, ClientMessage::Linear(request::Linear { .. }))) = sent.borrow().last().cloned() else {
                panic!()
            };
            let request = request_of(|asked| matches!(asked, ClientMessage::Linear(request::Linear { .. })));
            app.proxy().send(lithium_testing::reply(request, Ok(answer))).unwrap();
            settled(&app)
        };
        app.press("alt+i");
        settled(&app);
        let project = project_of(PROJECT);
        let teams = vec![lithium_protocol::Team { key: "ENG".to_owned(), name: "Engineering".to_owned() }];
        let bindings = vec![Binding { project, teams: vec!["ENG".to_owned()] }];
        let account = Some("ada".to_owned());
        let status = LinearStatus { connected: true, account, workspace: None, detail: None, teams, bindings };
        answer(LinearAnswer::Status { status });
        let issue = IssueRow {
            key: "ENG-7".to_owned(),
            title: "The flaky test".to_owned(),
            url: "https://linear.app/stand-in/issue/ENG-7".to_owned(),
            state: "Todo".to_owned(),
            closed: false,
            assignee: None,
            updated_at: "2026-01-01T00:00:00.000Z".to_owned(),
        };
        let here = answer(LinearAnswer::Issues {
            teams: vec![TeamIssues { team: "ENG".to_owned(), project, issues: vec![issue], error: None }],
        });
        app.press("escape");
        app.press("alt+l");
        choose(&app, "Port the app");
        app.press("enter");
        let far_thread =
            Thread { folder: "/Users/someone/app".to_owned(), project: project_of("/Users/someone/app"), ..earlier() };
        app.proxy().send(FromMachine { machine: mini, said: thread_given(far_thread) }).unwrap();
        settled(&app);
        app.press("alt+i");
        let there = settled(&app);
        let asked = sent.borrow().len();
        app.press("x");
        app.press("l");
        settled(&app);

        assert!(here.contains("ada") && here.contains("ENG-7"), "{here}");
        assert!(!there.contains("ada") && !there.contains("ENG-7"), "{there}");
        let status = matches!(&sent.borrow()[asked - 1], (on, ClientMessage::Linear(request::Linear { ask: LinearAsk::Status, .. })) if *on == mini);
        assert!(status, "{:?}", sent.borrow().last());
        let acted =
            |(_, message): &(Machine, ClientMessage)| matches!(message, ClientMessage::Linear(request::Linear { .. }));
        assert!(!sent.borrow()[asked..].iter().any(acted), "{:?}", &sent.borrow()[asked..]);
    }

    /// Typed and not yet taken, the first message would be lost with the machine.
    #[test]
    fn a_new_thread_starting_on_a_machine_that_leaves_the_group_gives_its_first_message_back() {
        let start = StartPage::New { agent: Some("test".to_owned()), folder: "/Users/someone/notes".to_owned() };
        let (app, machines, sent) = among(80, 24, start, &["mini"], |machines| machines.named("mini").unwrap());
        let mini = machines.named("mini").unwrap();
        let (agents, remembered) = (vec!["test".to_owned()], Default::default());
        let projects = vec![project("/Users/someone/notes")];
        let list = WholeList {
            choosing: agents.clone(),
            agents,
            accounts: Vec::new(),
            remembered,
            projects,
            threads: Vec::new(),
        };
        app.proxy().send(FromMachine { machine: Machine::HERE, said: list.clone() }).unwrap();
        app.proxy().send(FromMachine { machine: mini, said: list }).unwrap();
        settled(&app);
        app.type_text("Write it down");
        app.press("enter");
        let starting = settled(&app);
        let asked = sent
            .borrow()
            .iter()
            .any(|(on, message)| *on == mini && matches!(message, ClientMessage::Start(request::Start { .. })));
        app.proxy().send(GroupUpdate::Machines(Default::default())).unwrap();
        let back = settled(&app);
        assert!(asked && !boxed(&starting).contains("Write it down"), "{starting}");
        assert!(boxed(&back).contains("Write it down"), "the first message was lost:\n{back}");
    }

    #[test]
    fn a_machine_removed_leaves_each_other_machine_acted_on_at_its_own_daemon() {
        let (app, machines, sent) = among(100, 24, thread_page(earlier()), &["A", "B"], |_| Machine::HERE);
        let (a, b) = (machines.named("A").unwrap(), machines.named("B").unwrap());
        let list = |folder: &str, title: &str| {
            let (agents, choosing, remembered) = (vec!["test".to_owned()], Vec::new(), Default::default());
            let threads = vec![summary(1, folder, title, ThreadState::Idle)];
            let projects = projects_of(&threads);
            WholeList { agents, choosing, accounts: Vec::new(), remembered, projects, threads }
        };
        app.proxy().send(FromMachine { machine: a, said: list("/Users/a/app", "Port the app") }).unwrap();
        app.proxy().send(FromMachine { machine: b, said: list("/Users/b/web", "Fix the site") }).unwrap();
        let reached = |address: &str| {
            let addresses = vec![address.parse().unwrap()];
            let b = Member {
                name: "B".to_owned(),
                addresses,
                kind: Default::default(),
                off: false,
                connected: true,
                other_links: Some(Vec::new()),
                last_connected: None,
            };
            GroupUpdate::Machines(lithium_protocol::MachinesListed { members: vec![b], ..Default::default() })
        };
        app.proxy().send(reached("192.0.2.8:7300")).unwrap();
        app.press("alt+l");
        let left = settled(&app);
        choose(&app, "Fix the site");
        app.press("g");
        let retitled = sent.borrow().last().cloned();
        choose(&app, "web");
        app.press("r");
        app.type_text(" two");
        app.press("enter");
        let renamed = sent.borrow().last().cloned();
        let said = replying(|asked| matches!(asked, ClientMessage::EditProject(_)), Ok(()));
        app.proxy().send(said).unwrap();
        choose(&app, "Fix the site");
        app.press("enter");
        let far = Thread { folder: "/Users/b/web".to_owned(), project: project_of("/Users/b/web"), ..earlier() };
        app.proxy().send(FromMachine { machine: b, said: thread_given(far) }).unwrap();
        settled(&app);
        app.type_text("Hello");
        app.press("enter");
        let (on, last) = sent.borrow().last().cloned().unwrap();
        app.proxy().send(reached("192.0.2.9:7300")).unwrap();
        app.press("alt+l");
        let moved = settled(&app);

        assert!(!left.contains("Port the app") && left.contains("Fix the site"), "{left}");
        assert_eq!(retitled, Some((b, ClientMessage::RegenerateTitle(request::RegenerateTitle { thread: THREAD }))));
        let project = project_of("/Users/b/web");
        assert_eq!(
            renamed,
            Some((
                Machine::HERE,
                ClientMessage::EditProject(request::EditProject {
                    machine: Some("B".to_owned()),
                    project,
                    change: request::ProjectChange::Rename("web two".to_owned()),
                })
            ))
        );
        assert_eq!((on, unnamed(&[last])), (b, vec![message(THREAD, "Hello")]));
        assert!(moved.contains("Fix the site"), "{moved}");
    }

    /// A reply is acted on by the agent and cannot be taken back.
    #[test]
    fn a_click_opens_review_and_a_drag_cannot_answer() {
        let (app, sent) = waiting_question(80, 30, vec![library()]);
        let frame = settled(&app);
        let review = frame.lines().position(|line| line.contains("review")).unwrap() as u16;
        app.click(10, review);
        app.press("up");
        app.press("enter");
        app.type_text("Custom answer");
        let frame = settled(&app);
        let row = frame.lines().position(|line| line.contains("Luxon")).unwrap() as u16;
        app.click(12, row);
        settled(&app);
        app.mouse(MouseEventKind::Down(MouseButton::Left), 12, row);
        app.mouse(MouseEventKind::Up(MouseButton::Left), 12, row - 8);
        assert!(unnamed(&sent.borrow()).is_empty());
        settled(&app);
        app.press("enter");
        let replies = vec![Reply::Chose(vec![1])];
        assert_eq!(
            unnamed(&sent.borrow()),
            vec![ClientMessage::Reply(request::Reply { thread: THREAD, item: ItemId(3), first: 0, replies })]
        );
    }

    #[test]
    fn a_click_on_what_a_dialog_dims_puts_the_dialog_away_and_replies_to_nothing() {
        let (app, sent) = questioned(120, 30, vec![library()]);
        let frame = settled(&app);
        let row = frame.lines().position(|line| line.contains("Luxon")).unwrap() as u16;
        sent.borrow_mut().clear();
        app.press("alt+k");
        let dialog = settled(&app);
        app.click(110, row);
        let after = settled(&app);

        assert!(dialog.contains("Search commands"), "{dialog}");
        assert_eq!(unnamed(&sent.borrow()), Vec::new(), "a click through the dialog replied");
        assert!(!after.contains("Search commands") && after.contains("Which library?"), "{after}");
    }

    #[test]
    fn accepting_feedback_cannot_erase_the_same_words_in_the_draft() {
        let (app, sent) = screen_of_height(30);
        let words = "Please use the other folder";
        app.type_text(words);
        for message in [
            waiting(2, "Take notes"),
            event(ThreadEvent::TurnStarted { message: ItemId(2), at: None }),
            started(3, ItemKind::ToolCall, WRITE),
            event(ThreadEvent::Asked {
                item: ItemId(4),
                text: WRITE.to_owned(),
                call: Some(ItemId(3)),
                input: None,
                takes: AcceptedAnswers { session: false, words: true },
                at: None,
            }),
        ] {
            app.proxy().send(message).unwrap();
        }
        settled(&app);
        for key in ["tab", "f", "enter"] {
            app.press(key);
        }
        app.type_text(words);
        app.press("enter");
        let answer = Answer::DenyWith(words.to_owned());
        assert_eq!(
            unnamed(&sent.borrow()),
            [ClientMessage::Answer(request::Answer { thread: THREAD, item: ItemId(4), answer: answer.clone() })]
        );
        app.proxy().send(event(ThreadEvent::Answered { item: ItemId(4), answer, at: None })).unwrap();
        settled(&app);
        app.press("enter");
        assert_eq!(unnamed(&sent.borrow()).last(), Some(&message_into(THREAD, words, ItemId(2))));
    }

    #[test]
    fn a_childs_partial_answer_survives_a_parent_approval() {
        let (parent, mut child, list) = delegating();
        child.items.pop();
        child.apply(&ThreadEvent::Questioned { item: ItemId(2), questions: vec![library()], at: None });
        let (app, sent) = showing(90, 30, parent);
        app.proxy().send(list).unwrap();
        settled(&app);
        app.proxy().send(thread_given(child)).unwrap();
        settled(&app);
        for key in ["tab", "up", "enter"] {
            app.press(key);
        }
        app.type_text("Try another library");
        for message in [
            waiting(2, "New work"),
            event(ThreadEvent::TurnStarted { message: ItemId(2), at: None }),
            asks(3, "Run tests", None),
        ] {
            app.proxy().send(message).unwrap();
        }
        settled(&app);
        app.press("ctrl+y");
        assert!(!sent.borrow().iter().any(|msg| matches!(msg, ClientMessage::Answer(_) | ClientMessage::Reply(_))));
        app.proxy().send(event(ThreadEvent::Answered { item: ItemId(3), answer: Answer::Allow, at: None })).unwrap();
        settled(&app);
        for key in ["tab", "up", "enter", "enter"] {
            app.press(key);
        }
        let replies = vec![Reply::Wrote("Try another library".to_owned())];
        assert_eq!(
            sent.borrow().last(),
            Some(&ClientMessage::Reply(request::Reply { thread: ThreadId(5), item: ItemId(2), first: 0, replies }))
        );
    }

    #[test]
    fn a_side_chat_command_starts_a_side_chat_while_an_approval_waits() {
        let (app, sent) = screen_of_height(30);
        let asks = ThreadEvent::Asked {
            item: ItemId(4),
            text: WRITE.to_owned(),
            call: Some(ItemId(3)),
            input: None,
            takes: AcceptedAnswers { session: false, words: true },
            at: None,
        };
        for message in [
            waiting(2, "Take notes"),
            event(ThreadEvent::TurnStarted { message: ItemId(2), at: None }),
            started(3, ItemKind::ToolCall, WRITE),
            event(asks),
        ] {
            app.proxy().send(message).unwrap();
        }
        settled(&app);

        app.type_text("/side Which file is it?");
        app.press("enter");

        let sent = sent.borrow();
        assert!(
            sent.iter()
                .any(|message| matches!(message, ClientMessage::SideChat(request::SideChat { thread: THREAD, .. })))
        );
        assert!(
            !sent.iter().any(|message| matches!(message, ClientMessage::Answer(request::Answer { .. }))),
            "{sent:?}"
        );
    }

    fn side_chat_opened(app: &TestApp) {
        let from = ForkedFrom { thread: THREAD, turn: Some(ItemId(0)), title: "Side chat".to_owned(), side_chat: true };
        let side_chat = Thread {
            id: ThreadId(2),
            started_by: None,
            forked_from: Some(from),
            turns: Vec::new(),
            items: Vec::new(),
            ended: None,
            seen: None,
            ..earlier()
        };
        app.proxy().send(thread_given(side_chat)).unwrap();
        settled(app);
    }

    #[test]
    fn search_does_not_open_a_different_thread_after_the_list_moves() {
        let (app, sent) = listing(100, 25, threads());
        app.press("alt+k");
        app.type_text(">next thread");
        settled(&app);
        app.proxy().send(listed(summary(5, PROJECT, "Another task", ThreadState::Idle))).unwrap();
        settled(&app);
        let before = sent.borrow().len();
        app.press("enter");
        settled(&app);
        assert!(thread_requests(&sent.borrow()[before..]).is_empty(), "{:?}", &sent.borrow()[before..]);
        app.press("alt+k");
        app.type_text(">next thread");
        app.press("enter");
        settled(&app);
        assert_eq!(
            thread_requests(&sent.borrow()[before..]),
            [ClientMessage::Open(request::Open { thread: ThreadId(5) })]
        );
    }

    #[test]
    fn a_late_command_list_cannot_switch_a_marked_side_question_to_a_handoff() {
        let (app, sent) = screen_of_height(30);
        app.type_text("/");
        app.press("up");
        let commands = vec![lithium_protocol::Command { name: "compact".into(), description: None, hint: None }];
        app.proxy()
            .send(replying(
                |asked| matches!(asked, ClientMessage::Commands(_)),
                Ok(lithium_protocol::CommandList::Listed { commands, skills: vec![] }),
            ))
            .unwrap();
        settled(&app);
        app.press("enter");
        app.type_text("Which file?");
        app.press("enter");

        let requests = sent.borrow();
        assert!(requests.iter().any(|msg| matches!(msg, ClientMessage::SideChat(_))), "{requests:?}");
        assert!(!requests.iter().any(|msg| matches!(msg, ClientMessage::Send(_))), "{requests:?}");
    }

    #[test]
    fn opening_a_side_chat_keeps_the_draft_and_its_file_in_the_parent() {
        let (app, sent) = screen_of_height(30);
        let directory = TestDirectory::new("side-parent");
        let file = directory.0.join("notes.txt");
        std::fs::write(&file, "For the parent").unwrap();
        app.paste(&file.display().to_string());
        app.type_text("Continue");
        app.press("ctrl+alt+a");
        side_chat_opened(&app);
        app.type_text("An aside");
        app.press("enter");
        app.press("alt+o");
        app.press("enter");
        let sent = sent.borrow();
        let deliveries: Vec<_> = sent
            .iter()
            .filter_map(|message| match message {
                ClientMessage::Send(send) => Some((send.thread, send.text.as_str(), &send.attachments[..])),
                _ => None,
            })
            .collect();
        let [(ThreadId(2), "An aside", []), (THREAD, "Continue", [attachment])] = deliveries.as_slice() else {
            panic!("{deliveries:?}");
        };
        assert_eq!(attachment.bytes.0, b"For the parent");
    }

    #[test]
    fn a_refused_palette_action_leaves_the_message_and_its_file_for_the_next_send() {
        let (app, sent) = screen_of_height(30);
        let directory = TestDirectory::new("handoff-draft");
        let file = directory.0.join("notes.txt");
        std::fs::write(&file, "Draft notes").unwrap();
        app.paste(&file.display().to_string());
        app.type_text("Continue");
        app.press("alt+k");
        app.type_text(">handoff");
        app.press("enter");
        let request =
            request_of(|asked| matches!(asked, ClientMessage::Send(sent) if sent.text == crate::handoff::REQUEST));
        app.proxy().send(lithium_testing::reply::<()>(request, Err(Failure::refused("Agent unavailable")))).unwrap();
        settled(&app);
        app.press("enter");

        let sent = sent.borrow();
        let deliveries: Vec<_> = sent
            .iter()
            .filter_map(|message| match message {
                ClientMessage::Send(send) => Some((send.text.as_str(), &send.attachments[..])),
                _ => None,
            })
            .collect();
        let [(crate::handoff::REQUEST, []), ("Continue", [attachment])] = deliveries.as_slice() else {
            panic!("{deliveries:?}");
        };
        assert_eq!(attachment.bytes.0, b"Draft notes");
    }

    /// A side chat beside the thread shown, with the keys, whose first message waits.
    fn side_chat_with_a_message() -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
        let (app, sent) = screen_of_height(30);
        app.type_text("/side Which file is it?");
        app.press("enter");
        side_chat_opened(&app);
        let first = sent.borrow().iter().find_map(|message| match message {
            ClientMessage::Send(request::Send { thread: ThreadId(2), send_id, .. }) => Some(*send_id),
            _ => None,
        });
        let waits = ThreadEvent::MessageWaiting {
            agent: None,
            item: ItemId(1),
            text: "Which file is it?".to_owned(),
            send_id: Some(first.expect("the side chat is sent its first message")),
            selection: None,
            attachments: Vec::new(),
            held: false,
            unattended: false,
        };
        app.proxy().send(event_of(ThreadId(2), waits)).unwrap();
        (app, sent)
    }

    #[test]
    fn an_attachment_sent_alone_in_a_side_chat_goes_only_to_that_chat() {
        let (app, sent) = side_chat_with_a_message();
        settled(&app);
        sent.borrow_mut().clear();
        let directory = TestDirectory::new("side-attachment");
        let file = directory.0.join("notes.txt");
        std::fs::write(&file, "For the side chat").unwrap();

        app.paste(&file.display().to_string());
        app.press("enter");
        app.press("alt+o");
        app.type_text("Continue");
        app.press("enter");

        let sent = sent.borrow();
        let deliveries: Vec<_> = sent
            .iter()
            .filter_map(|message| match message {
                ClientMessage::Send(send) => Some((send.thread, send.text.as_str(), &send.attachments[..])),
                _ => None,
            })
            .collect();
        let [(ThreadId(2), "", [attachment]), (THREAD, "Continue", [])] = deliveries.as_slice() else {
            panic!("{deliveries:?}");
        };
        assert_eq!(attachment.bytes.0, b"For the side chat");
    }

    /// A message the user sent a side chat is their work, which closing its pane before the side chat has run would
    /// delete.
    #[test]
    fn closing_a_side_chat_whose_message_waits_keeps_it() {
        let (app, sent) = side_chat_with_a_message();
        let open = settled(&app);

        app.press("escape");
        let closed = settled(&app);

        assert!(open.contains(SIDE_CHAT_PLACEHOLDER) && !closed.contains(SIDE_CHAT_PLACEHOLDER), "{open}\n{closed}");
        let deleted =
            sent.borrow().iter().any(|message| matches!(message, ClientMessage::Delete(request::Delete { .. })));
        assert!(!deleted, "{:?}", sent.borrow());
    }

    /// A pane whose thread was left would go on showing a conversation that no longer changes.
    #[test]
    fn a_side_chat_is_followed_while_its_pane_shows_and_left_once_the_pane_closes() {
        let (app, sent) = side_chat_with_a_message();
        let left = || sent.borrow().contains(&leaving(ThreadId(2)));
        let (kind, text) = (ItemKind::AssistantText, "It is main.rs.".to_owned());
        for event in [
            ThreadEvent::TurnStarted { message: ItemId(1), at: None },
            ThreadEvent::ItemStarted { item: ItemId(2), kind, text, at: None },
        ] {
            app.proxy().send(event_of(ThreadId(2), event)).unwrap();
        }
        let beside = settled(&app);
        let left_beside = left();
        app.press("escape");
        settled(&app);

        assert!(beside.contains("It is main.rs.") && !left_beside, "{:?}\n{beside}", sent.borrow());
        assert!(left(), "{:?}", sent.borrow());
    }

    #[test]
    fn side_chat_deletion_defaults_to_keep() {
        let (app, sent) = side_chat_with_a_message();
        let deleted =
            || sent.borrow().iter().any(|message| matches!(message, ClientMessage::Delete(request::Delete { .. })));

        app.press("ctrl+alt+d");
        let asked = settled(&app);
        app.press("enter");
        let kept = settled(&app);
        let unasked = deleted();
        app.press("ctrl+alt+d");
        app.press("right");
        app.press("enter");
        let closed = settled(&app);

        assert!(asked.contains("Delete this side chat?"), "{asked}");
        assert!(!unasked && kept.contains(SIDE_CHAT_PLACEHOLDER), "{:?}\n{kept}", sent.borrow());
        let delete = ClientMessage::Delete(request::Delete { thread: ThreadId(2), remove_worktree: false });
        assert!(sent.borrow().contains(&delete), "{:?}", sent.borrow());
        assert!(!closed.contains(SIDE_CHAT_PLACEHOLDER), "{closed}");
    }

    /// A key a side chat's choosing does not use ends the choosing and goes on, so its keys line names the side chat's
    /// own keys again: still naming the choosing's, it would offer enter to copy where enter sends what the box holds.
    #[test]
    fn a_key_that_ends_a_side_chats_choosing_names_its_own_keys_again() {
        let (app, _) = screen_of_height(30);
        app.press("ctrl+alt+a");
        let from = ForkedFrom { thread: THREAD, turn: Some(ItemId(0)), title: "Side chat".to_owned(), side_chat: true };
        let side_chat =
            Thread { id: ThreadId(2), started_by: None, forked_from: Some(from), ended: None, seen: None, ..earlier() };
        app.proxy().send(thread_given(side_chat)).unwrap();
        settled(&app);

        app.press("alt+v");
        let choosing = settled(&app);
        app.press("left");
        let ended = settled(&app);

        assert!(choosing.contains("enter copy"), "{choosing}");
        assert!(!ended.contains("enter copy") && ended.contains("enter send"), "{ended}");
    }

    /// The costly fault is the user's words, or a deletion, reaching another conversation: a daemon back on other state
    /// holds another under the side chat's number, so its pane closes as the page says why, and neither the daemon coming
    /// back again nor the page coming back to the thread opens it.
    #[test]
    fn a_side_chat_whose_number_names_another_conversation_once_the_daemon_is_back_closes_for_good() {
        let (app, sent) = screen_of_height(30);
        app.type_text("/side Which file is it?");
        app.press("enter");
        let from = ForkedFrom { thread: THREAD, turn: Some(ItemId(0)), title: "Side chat".to_owned(), side_chat: true };
        let side_chat = Thread {
            id: ThreadId(2),
            started_by: Some(SendId::new().unwrap()),
            forked_from: Some(from),
            turns: Vec::new(),
            items: Vec::new(),
            ended: None,
            seen: None,
            ..earlier()
        };
        app.proxy().send(thread_given(side_chat)).unwrap();
        settled(&app);
        let other = || Thread {
            started_by: Some(SendId::new().unwrap()),
            ..asked_in(2, "/srv/other", "Another store's question")
        };
        let back = || {
            app.proxy().send(dropped()).unwrap();
            app.proxy().send(Reconnected).unwrap();
            app.proxy().send(opened_as(other())).unwrap();
            app.proxy().send(thread_given(earlier())).unwrap();
            settled(&app)
        };
        app.press("ctrl+alt+d");
        let closed = back();
        for key in ["right", "enter", "alt+o"] {
            app.press(key);
        }
        app.type_text("Meant for the side chat");
        app.press("enter");
        back();
        for key in ["alt+n", "alt+-"] {
            app.press(key);
            settled(&app);
        }
        app.proxy().send(opened_as(other())).unwrap();
        let returned = settled(&app);

        let why = "The daemon no longer has the thread “Side chat”: what it holds as thread 2 is another conversation";
        assert!(under_bar(&closed).contains(why), "{closed}");
        assert!(rows(&returned)[0].starts_with("Earlier question"), "{returned}");
        for frame in [&closed, &returned] {
            assert!(!frame.contains("Side chat ·") && !frame.contains("Its answer"), "{frame}");
        }
        let reached = |sent: &ClientMessage| match sent {
            ClientMessage::Send(request::Send { thread, .. })
            | ClientMessage::Delete(request::Delete { thread, .. }) => *thread == ThreadId(2),
            _ => false,
        };
        let words = sent.borrow().iter().filter(|sent| reached(sent)).count();
        assert_eq!(words, 1, "only the side chat's first message, before the daemon went: {:?}", sent.borrow());
    }
}
