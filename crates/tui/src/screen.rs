//! A thread is followed while something on screen draws from it, and each new connection is asked again for every
//! thread followed. While the link to a machine is down nothing is sent to it or kept to send later: what is typed
//! stays in the box.

use crate::actions::Actions;
use crate::agents::{self, Agent, Lineage};
use crate::asked::{Instance, PendingRequest, SideChatStart};
use crate::attach;
use crate::child::ChildPane;
use crate::chooser::{self, ChooserSubject, Part};
use crate::click::{Click, Clicks, PointerAction, RowClick};
use crate::companions::{self, Companions, PaneDrawFacts};
use crate::composer::{self, Label};
use crate::conversation::{self, Clipboard, Conversation, ConversationKeyOutcome, DelegatedRequest, Scrolled};
use crate::details::{self, Details};
use crate::dialog::{self, Layer};
use crate::dialogs::{DialogKind, DialogOutcome, DialogRequest, DialogSurroundings, Dialogs};
use crate::feature::{self, Ask, Context, Feature, Lent, Model, Owner};
use crate::find::{self, FindLine};
use crate::fit::{columns, cut_end, folder_as_shown, one_line, shown_reason, wrapped, wrapped_within};
use crate::frame::{self, Area, Column, Columns, Room};
use crate::group::NO_PROJECT;
use crate::interface::{Interface, LastProject};
use crate::issues::{self, Issues};
use crate::keys::{self, Command, CommandPlace, Hint, KeyResolution, Keys, PageOrder, Placed};
use crate::keys_line::{self, KeysLine};
use crate::launcher::{Aside, LauncherChoice, Offer};
use crate::limits::{self, Form, LimitsText};
use crate::links::{self, Target};
use crate::list::{
    List, ListChoice, PageContext, SPIN_EVERY, ThreadStanding, branch_shown, organizing, running_badge, standing_word,
};
use crate::machines_page;
use crate::menu;
use crate::message_box::{Draft, DraftLocation, Edit, EditOutcome, KeptMessage, MessageBox, above};
use crate::notify::{Notifications, WatchedThread};
use crate::opener;
use crate::page;
use crate::panes::{Axis, Companion, Pane, PaneDirection, Panes, StoredChild};
use crate::projects;
use crate::pull_request::{self, PullRequestId};
use crate::recall::Direction;
use crate::search::{self, KeysOrigin, capitalized};
use crate::settings::{self, Act, Section, SeparatePage};
use crate::shown::{EndedStart, LeavePermit, Page, PageContents, PageContentsMut, PendingStart, UnstartedThread};
use crate::terminal::{TerminalFocused, TerminalInput, TerminalPage};
use crate::theme::{self, BAR, BLOCK_SIDES, LEFT, Look, RIGHT, Switched};
use crate::viewer::{self, FileId};
use crate::visibility;
use crate::waker::Wake;
use crate::worktree::WorktreeChoice;
use lithium_client::comments::{self, MessageContext};
use lithium_client::daemons::{
    DaemonOffer, Daemons, DroppedConnection, Gone, Notice, ReceiveOutcome, SubmittedMessage, ThreadCopy, Ticket,
};
use lithium_client::drafts::Drafts;
use lithium_client::inbox::Inbox;
use lithium_client::link::{DROPPED, Disconnected, Transport, UNREACHED, down_word};
use lithium_client::machine::{ChildLocator, Machine, Machines, ProjectAt, ThreadAt};
use lithium_protocol::machines::{Member, UnusedCode};
use lithium_protocol::{
    Action, Answer, BranchList, ClientMessage, ContentHash, DaemonMessage, DefaultModel, Defaults, GitStanding, Head,
    ItemId, ItemKind, ModelList, NewWorktree, OptionValue, OrganizeAction, Project, PullRequestLink, RememberedChoice,
    Reply, Selection, SendId, Task, TaskStatus, TerminalNumber, Thread, ThreadEvent, ThreadId, ThreadState,
    ThreadSummary, Upload, Writer,
};
use opentui::input::{Event, KeyEvent, KeyEventKind, Modifiers, MouseButton, MouseEvent, MouseEventKind};
use opentui::native::{ClipboardOutcome, WrapMode};
use opentui::prelude::*;
use opentui::style::Span;
use std::cell::{Cell, Ref, RefCell};
use std::collections::BTreeSet;
use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::ops::Range;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Duration;

/// What a pane reaches of the screen: the screen's parts but the panes, so that the panes can be lent out beside it.
macro_rules! around {
    ($screen:ident, $keys_in:expr) => {
        companions::PaneSurroundings {
            on: $screen.on,
            shown: &$screen.shown,
            daemons: &$screen.daemons,
            list: &$screen.list,
            panes: &$screen.panes,
            keys_in: $keys_in,
            now: &*$screen.now,
            home: $screen.home.as_deref(),
            contexts: $screen.message_box.contexts(),
            keys: $screen.page_keys(),
            asked: companions::PaneAsks::default(),
        }
    };
}

pub enum StartPage {
    Thread(Box<Thread>),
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
    options
}

#[allow(clippy::too_many_arguments)]
pub fn build(
    app: &App,
    on: Machine,
    start: StartPage,
    home: Option<String>,
    machines: Machines,
    kept: Drafts,
    notifications: Notifications,
    visibility: visibility::StoredVisibility,
    mut look: Look,
    keys: Keys,
    interface: Interface,
    now: impl Fn() -> u64 + 'static,
    clipboard: impl Fn(&App, &str) -> bool + 'static,
    transport: Box<dyn Transport>,
    inbox: Inbox,
) {
    look.colors(app).apply(app);
    look.follow(app);
    crate::highlight::register();
    let (width, height) = app.size();
    let (room, lane) = (Room::new(width, height), Room::new(width, height));
    let (threads, beside) = (Room::new(width, height), Room::new(0, height));
    let title = Text::new(app, "").wrap(WrapMode::None);
    let status = Text::new(app, "").wrap(WrapMode::None);
    let margins = |row: View| row.padding_edge(Edge::Left, LEFT).padding_edge(Edge::Right, RIGHT);
    let bar = margins(View::new(app).row().justify(Justify::SpaceBetween)).child(&title).child(&status);
    let limits = Text::new(app, "").wrap(WrapMode::None);
    let session = margins(View::new(app).row().justify(Justify::End)).child(&limits);
    session.visible(false);
    // Broken into rows by hand before it is shown.
    let refusal = Text::new(app, "").wrap(WrapMode::None);
    let refusal_row = margins(View::new(app)).child(&refusal).visible(false);
    // Alt+Enter is unbound so that it does nothing where neither the queue nor background sends work, rather than
    // OpenTUI's default of submitting.
    let message = Textarea::new(app)
        .bind("enter", EditorAction::Submit)
        .bind("shift+enter", EditorAction::Newline)
        .unbind("alt+enter");
    let subagent_lead = Text::new(app, "").wrap(WrapMode::None);
    let runs_alone = Text::new(app, RUNS_ALONE).wrap(WrapMode::None);
    let subagent_bar =
        View::new(app).row().justify(Justify::SpaceBetween).child(&subagent_lead).child(&runs_alone).visible(false);
    let asks = Text::new(app, "").wrap(WrapMode::None);
    let aside = Text::new(app, "").wrap(WrapMode::None);
    let hero = View::new(app)
        .column()
        .grow(1.0)
        .justify(Justify::End)
        .align_items(Align::Center)
        .padding_edge(Edge::Bottom, 1)
        .child(&asks)
        .child(&aside);
    let clicks = Clicks::default();
    let footer = composer::Row::new(app, &clicks);
    footer.view.padding_edge(Edge::Top, page::FOOTER_ROWS - 1);
    let mut message_box = MessageBox::new(app, message.clone(), kept, &lane, &clicks, [&subagent_bar, &footer.view]);
    let composer =
        View::new(app).padding_edge(Edge::Left, BAR).padding_edge(Edge::Right, RIGHT).child(&message_box.view);
    let strip = composer::Row::new(app, &clicks);
    let within = LEFT - BAR - 1;
    strip
        .view
        .padding_edge(Edge::Top, STRIP_ROWS - 1)
        .padding_edge(Edge::Left, LEFT)
        .padding_edge(Edge::Right, RIGHT + within)
        .visible(false);
    // A column outside the page's words at each end, for the space that leads the keys and the one that ends them.
    let cue = Text::new(app, "").wrap(WrapMode::None);
    let cue_row = View::new(app)
        .padding_edge(Edge::Left, LEFT - 1)
        .padding_edge(Edge::Right, RIGHT - 1)
        .child(&cue)
        .visible(false);
    let below = View::new(app).visible(false);
    let others = Text::new(app, "").wrap(WrapMode::None);
    let others_row = margins(View::new(app)).child(&others).visible(false);
    let choice = WorktreeChoice::new(app, &lane, &message);
    let find = FindLine::new(app, &lane);
    let body = View::new(app).column();
    let foot = View::new(app)
        .column()
        .child(&others_row)
        .child(&cue_row)
        .child(&choice.view)
        .child(&composer)
        .child(&strip.view)
        .child(&below)
        .child(&message_box.menu.view);
    let page = View::new(app)
        .column()
        .grow(1.0)
        .child(&bar)
        .child(&session)
        .child(&refusal_row)
        .child(&find.view)
        .child(&body)
        .child(&foot);
    let now: Rc<dyn Fn() -> u64> = Rc::new(now);
    let clipboard: Clipboard = Rc::new(clipboard);
    let keys = Rc::new(RefCell::new(keys));
    let mut list = List::new(app, &threads, home.clone(), machines.clone(), keys.clone(), &clicks, {
        let now = now.clone();
        move || now()
    });
    list.list_every_project(interface.lists_every_project());
    let named = || KeysLine::new(&keys, &clicks);
    let mut companions = Companions::new(app, height, &keys, &clicks);
    let popup = Layer::new(app, &clicks, dialog::VIEW);
    #[cfg(test)]
    let heard_in_tests = inbox.clone();
    let mut daemons = Daemons::new(transport, inbox, machines.clone());
    let models = daemons.models().clone();
    let dialogs = Dialogs::new(app, &popup, named, &clicks, now.clone(), home.clone(), &daemons);
    let page_keys = named();
    page_keys.clicked_in(&cue);
    let aside_keys = named();
    aside_keys.clicked_in(&aside);
    let asks_keys = keys_line::NamedKeys::new(&clicks);
    asks_keys.clicked_in(&asks);
    let details = Details::new(app, &beside, &clicks);
    let rules = Text::new(app, "").wrap(WrapMode::None).absolute().position(Edge::Left, 0).position(Edge::Top, 0);
    let refused_text = Text::new(app, "").wrap(WrapMode::None);
    let refused = View::new(app).absolute().height(1).z_index(1).child(&refused_text).visible(false);
    let main = View::new(app).row().grow(1.0).child(&rules).child(&page);
    companions.mount(&main);
    main.add(&refused);
    app.root().add(&View::new(app).row().grow(1.0).child(&list.view).child(&main).child(&details.view));
    app.root().add(&popup.view);
    // Added last, over everything, as they ask only while it has the keyboard.
    app.root().add(&list.popup.view);
    app.root().add(&list.menu.view);
    let homing = matches!(start, StartPage::Home { .. });
    let shown = match start {
        StartPage::Thread(thread) => {
            let copy = daemons.follow(ThreadAt::new(on, thread.id), *thread);
            PageContents::Thread(Conversation::new(
                app,
                &room,
                copy,
                true,
                ChildLocator::new(on, machines.clone(), models.clone()),
                &clicks,
                now.clone(),
                clipboard.clone(),
                visibility.chosen(),
            ))
        }
        StartPage::New { agent, folder } => PageContents::New(UnstartedThread::named(agent, folder)),
        StartPage::Home { agent } => PageContents::New(UnstartedThread::named(agent, String::new())),
    };
    match &shown {
        PageContents::Thread(conversation) => {
            let conversation = conversation.borrow();
            body.add(&conversation.view);
            let thread = conversation.thread();
            if let Some(Draft { text, files, contexts, .. }) =
                message_box.draft_of(ThreadAt::new(on, thread.id), thread.started_by)
            {
                message_box.put_back(text, files, contexts);
            }
        }
        PageContents::New(_) => {
            body.add(&hero);
        }
    }
    let touched = now();
    let screen = Rc::new_cyclic(|this| {
        RefCell::new(Screen {
            this: this.clone(),
            side_chat_wanted: None,
            shown: Page::new(shown),
            homing,
            over: Overlay::default(),
            acting: false,
            wanted: None,
            onward: None,
            notes: Vec::new(),
            daemons,
            list,
            panes: Panes::default(),
            laid: frame::PaneLayout::default(),
            companions,
            rules,
            refused,
            refused_text,
            dialogs: Rc::new(RefCell::new(dialogs)),
            rewinding: HashMap::new(),
            find_after: None,
            home,
            machines,
            on,
            look,
            bar,
            title,
            status,
            session,
            limits,
            session_said: RefCell::default(),
            session_room: Cell::new(false),
            details,
            detailed: Cell::new(false),
            previous_agents: None,
            now,
            clipboard,
            composer,
            message_box,
            footer,
            strip,
            cue,
            cue_row,
            hero,
            asks,
            asks_keys,
            aside,
            aside_keys,
            below,
            subagent_bar,
            subagent_lead,
            runs_alone,
            others,
            others_row,
            choice,
            find,
            body,
            page,
            main,
            popup,
            room,
            lane,
            foot,
            threads,
            beside,
            columns: Columns::default(),
            interface,
            refusal,
            refusal_row,
            visited: None,
            history: Vec::new(),
            history_at: 0,
            stepping: None,
            focused: true,
            touched,
            clicks: clicks.clone(),
            pressed: None,
            notifications,
            visibility,
            keys,
            named: page_keys,
            asked: HashMap::new(),
            queued: Vec::new(),
            turn: 0,
        })
    });
    // So that the page the screen starts on is the first that back can go to.
    screen.borrow_mut().moved_to_page();
    screen.borrow_mut().restore_panes(app);
    screen.borrow_mut().reveal(app);
    app.set_interval(AGES_EVERY, {
        let screen = Rc::downgrade(&screen);
        move |cx| {
            if let Some(screen) = screen.upgrade() {
                let mut screen = screen.borrow_mut();
                if screen.over.dialog == Some(DialogKind::Schedules) {
                    screen.draw_over(cx.app());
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
                screen.draw_if(cx.app(), DialogKind::Machines);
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
                && screen.companions.terminals().get(&typed.number).is_some_and(|page| page.takes(typed))
            {
                screen.daemons.send(screen.on, typed.into());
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
            screen.refresh(cx.app());
            screen.draw_companions(cx.app());
        }
    });
    app.on_message({
        let screen = screen.clone();
        move |cx, Clipped(outcome): &Clipped| screen.borrow_mut().clipped(cx.app(), outcome.clone())
    });
    app.on_message({
        let screen = screen.clone();
        move |cx, RewindLate(id, message): &RewindLate| screen.borrow_mut().rewind_late(cx.app(), *id, *message)
    });
    app.on_message({
        let screen = screen.clone();
        move |cx, colored: &viewer::FileHighlight| screen.borrow_mut().file_colored(cx.app(), colored)
    });
    app.on_message({
        let screen = screen.clone();
        move |cx, opener::EditorFailure(why): &opener::EditorFailure| {
            let mut screen = screen.borrow_mut();
            screen.note(why.clone());
            screen.refresh(cx.app());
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
            if let Some(companion) = screen.keys_in()
                && let Some(pane) = screen.companions.get_mut(companion)
            {
                let done = pane.paste(cx.app(), text);
                screen.companion_done(cx.app(), companion, done);
            }
            if let Some(kind) = screen.over.dialog {
                screen.drive(cx.app(), kind, |dialogs, _| dialogs.get_mut(kind).paste(cx.app(), text));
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
        let (screen, drawing) = (screen.clone(), Rc::new(Cell::new(false)));
        move |cx, event| {
            let then = screen.borrow_mut().mouse(cx.app(), event);
            match then {
                // Deferred until the mouse event is done with, as a key from the terminal is.
                Some(FollowUp::Press(key)) => cx.app().defer(move |cx| cx.app().dispatch(Event::Key(key))),
                // Drawn once, with the next frame, however many turns of the wheel come before it.
                Some(FollowUp::Draw) if !drawing.replace(true) => {
                    let (screen, drawing) = (screen.clone(), drawing.clone());
                    cx.app().animate(move |cx, _| {
                        drawing.set(false);
                        screen.borrow_mut().draw(cx.app());
                        false
                    });
                }
                Some(FollowUp::Draw) | None => {}
            }
        }
    });
    // Runs before the message box takes the paste as text, so that a paste naming files, or a long one, can attach
    // instead.
    message.on_paste({
        let screen = screen.clone();
        move |cx, text| {
            if screen.borrow_mut().paste(cx.app(), text) {
                cx.prevent_default();
                cx.stop_propagation();
            }
        }
    });
    message.on_change({
        let screen = screen.clone();
        move |cx, _| screen.borrow_mut().follow_box(cx.app(), true)
    });
    message.on_cursor_change({
        let screen = screen.clone();
        move |cx, _, _| screen.borrow_mut().follow_box(cx.app(), false)
    });
    // A change the screen makes itself, as it opens either, finds the screen borrowed and is skipped, waiting for
    // nothing.
    screen.borrow().dialogs.borrow().search.on_typed(after_pause(
        &screen,
        search::PAUSE,
        |screen| screen.dialogs.borrow_mut().search.typed(),
        Screen::search_due,
    ));
    screen.borrow().find.on_typed(after_pause(&screen, find::PAUSE, |screen| screen.find.changed(), Screen::find_due));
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
    message.on_submit(move |cx, text| screen.borrow_mut().send_typed(cx.app(), text, SendMode::Steering));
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
            screen.draw_over(cx.app());
        }
    }
}

/// `due` acts on a change only if it is the last, once typing has paused for `pause`.
fn after_pause(
    screen: &Rc<RefCell<Screen>>,
    pause: Duration,
    typed: impl Fn(&mut Screen) -> u64 + 'static,
    due: fn(&mut Screen, &App, u64),
) -> impl FnMut(&mut Cx<'_>) + 'static {
    let screen: Weak<RefCell<Screen>> = Rc::downgrade(screen);
    move |cx| {
        let Some(held) = screen.upgrade() else { return };
        let Ok(mut held) = held.try_borrow_mut() else { return };
        let change = typed(&mut held);
        let screen = screen.clone();
        cx.app().set_timeout(pause, move |cx| {
            if let Some(screen) = screen.upgrade() {
                due(&mut screen.borrow_mut(), cx.app(), change);
            }
        });
    }
}

enum FollowUp {
    Press(KeyEvent),
    Draw,
}

struct Clipped(ClipboardOutcome);

/// Sent once [`REWIND_WITHIN`] has passed since a rewind of a thread to before a message was asked.
struct RewindLate(ThreadAt, ItemId);

/// What covers the page: a column with the keys, and a dialog that may show over that column or over the page.
#[derive(Default)]
struct Overlay {
    /// The column a dialog shows over, which has the keys again once it goes.
    beneath: Option<Column>,
    dialog: Option<DialogKind>,
    /// While the palette or the keys view shows, the dialog it went over, if it went over one, with what had the
    /// keyboard in it, for escape to give back.
    searched_from: Option<(Option<DialogKind>, Option<AnyWidget>)>,
}

impl Overlay {
    fn is_none(&self) -> bool {
        self.beneath.is_none() && self.dialog.is_none()
    }

    /// The column that has the keys, which it has while no dialog shows.
    fn column(&self) -> Option<Column> {
        self.beneath.filter(|_| self.dialog.is_none())
    }

    /// Whether something but the list shows over the page.
    fn past_the_list(&self) -> bool {
        !self.is_none() && self.column() != Some(Column::Threads)
    }
}

/// As T3 Code's does, the page leaves a thread settled or archived while it shows, for the first open thread of `then`
/// or, when none is, a new thread in its project.
#[derive(PartialEq, Eq)]
enum PageMoveOn {
    /// For a thread settled, the threads listed after it as they stood when it was asked, since it then leaves its row.
    /// For a thread archived, none.
    Leaving { from: ThreadAt, then: Vec<ThreadAt> },
    /// The page going on, behind the list, to this thread or, for `None`, a new thread. The list keeps the keys.
    Listed(Option<ThreadAt>),
}

/// What came of lending a feature a context.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Reached {
    Acted,
    /// It is no longer on the screen, and what it was given goes nowhere.
    Gone,
    /// It is there but not yet a feature, so what it was given goes where it went before.
    NotAFeature,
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

#[derive(Clone, Copy, Default)]
struct Queue {
    editing: bool,
    held: bool,
}

/// T3 Code's placeholder for a side chat's composer, whose own words ask anything.
const SIDE_CHAT_PLACEHOLDER: &str = "Ask a side question";

const DELETED: &str = "this conversation was deleted";

const REWINDING: &str = "rewinding conversation";

const REWIND_WITHIN: Duration = Duration::from_secs(120);

const REWIND_LATE: &str = "Timed out waiting for the thread to rewind.";

const GAVE_UP: &str = "The link to the daemon dropped for good before the daemon showed it took what is back in the box. \
                       The daemon may or may not have it, so look before sending it again.";

const BUILD_IN: &str = "What should we build in ";

/// What the page asks, the key to start another way, and a blank row.
const HERO_ROWS: u16 = 3;

/// A blank row between the strip and the box, and the strip's own.
const STRIP_ROWS: u16 = 2;

fn around_box(rows: u16) -> (u16, u16) {
    let above = if rows < HERO_ROWS { rows } else { (rows / 2).max(HERO_ROWS) };
    (above, rows - above)
}

struct Screen {
    shown: Page,
    homing: bool,
    over: Overlay,
    /// The list has the keys only for the actions of the thread shown, and gives them back once it asks nothing more.
    acting: bool,
    wanted: Option<ThreadAt>,
    onward: Option<PageMoveOn>,
    notes: Vec<String>,
    daemons: Daemons,
    list: List,
    panes: Panes,
    laid: frame::PaneLayout,
    companions: Companions,
    rules: Text,
    /// Why the pane that has the keys was not split, until the next key or click.
    refused: View,
    refused_text: Text,
    /// Lent out, with the screen around them, while one of them acts.
    dialogs: Rc<RefCell<Dialogs>>,
    /// The timer of each rewind in flight, which gives up after [`REWIND_WITHIN`].
    rewinding: HashMap<(ThreadAt, ItemId), TimerId>,
    find_after: Option<(ThreadAt, String, ItemId)>,
    home: Option<String>,
    machines: Machines,
    on: Machine,
    look: Look,
    bar: View,
    title: Text,
    status: Text,
    session: View,
    limits: Text,
    session_said: RefCell<SessionLine>,
    session_room: Cell<bool>,
    details: Details,
    /// The details then say all the session row would, so the row is not drawn.
    detailed: Cell<bool>,
    /// The thread whose ended agents list in the details, as T3 Code keeps them open for one thread at a time.
    previous_agents: Option<ThreadAt>,
    /// Seconds since the Unix epoch.
    now: Rc<dyn Fn() -> u64>,
    clipboard: Clipboard,
    composer: View,
    message_box: MessageBox,
    footer: composer::Row,
    strip: composer::Row,
    cue: Text,
    cue_row: View,
    hero: View,
    asks: Text,
    /// A click on the project the page names chooses another.
    asks_keys: keys_line::NamedKeys,
    aside: Text,
    aside_keys: KeysLine,
    below: View,
    subagent_bar: View,
    subagent_lead: Text,
    runs_alone: Text,
    others: Text,
    others_row: View,
    choice: WorktreeChoice,
    find: FindLine,
    body: View,
    page: View,
    main: View,
    popup: Layer,
    room: Room,
    lane: Room,
    foot: View,
    threads: Room,
    beside: Room,
    columns: Columns,
    interface: Interface,
    refusal: Text,
    refusal_row: View,
    /// The last turn of the thread shown to end while the user had it on screen.
    visited: Option<ItemId>,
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
    visibility: visibility::StoredVisibility,
    keys: Rc<RefCell<Keys>>,
    named: KeysLine,
    /// What was asked of a daemon and awaits its answer, by the ticket the answer comes back under.
    asked: HashMap<Ticket, PendingRequest>,
    /// What the dialog lent out asked of the screen.
    queued: Vec<Ask>,
    /// The spinner's steps so far, which every turning mark is drawn at.
    turn: usize,
    /// For what a widget made after the screen tells it, as a side chat's message box tells what is typed.
    this: Weak<RefCell<Screen>>,
    /// A side chat asked for while its thread was not shown, which opens beside that thread once it shows.
    side_chat_wanted: Option<ThreadAt>,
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

fn ordered(command: Command, order: PageOrder) -> bool {
    keys::entry_of(command).page_order == Some(order)
}

/// As tmux's resize-pane keys with alt move an edge.
const RESIZE_STEP: u16 = 5;

#[derive(Clone, Copy, PartialEq, Eq)]
enum SendMode {
    Steering,
    Queued,
    ThenNew,
}

const RUNS_ALONE: &str = "Runs on its own";

const PROJECT_LEAST: usize = 12;

const TITLE_LEAST: usize = 2;

fn ran(thread: &Thread) -> &'static str {
    let stopped = thread.items.last().is_some_and(|last| last.kind == ItemKind::Interruption);
    match thread.state() {
        ThreadState::Working | ThreadState::Asking | ThreadState::Waiting => "running",
        ThreadState::Failed => conversation::outcome(TaskStatus::Failed),
        ThreadState::Idle if stopped => conversation::outcome(TaskStatus::Cancelled),
        ThreadState::Idle => conversation::outcome(TaskStatus::Completed),
    }
}

fn bar(app: &App, title: &str, project: &str, branch: &str, agent: &str, room: usize) -> (String, String) {
    let rest = [project, branch, agent].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ");
    let after =
        |title: &str, rest: String| if title.is_empty() || rest.is_empty() { rest } else { format!(" · {rest}") };
    let rest = after(title, rest);
    if columns(app, title) + columns(app, &rest) <= room {
        return (title.to_owned(), rest);
    }
    let beside_branch = room.checked_sub(3 + columns(app, branch)).filter(|_| !branch.is_empty());
    if let Some((title, project)) = beside_branch.and_then(|room| with_project(app, title, project, room)) {
        return (title, format!(" · {project} · {branch}"));
    }
    if let Some((title, project)) = with_project(app, title, project, room) {
        return (title, format!(" · {project}"));
    }
    let whole = columns(app, title) <= room;
    (if whole || room >= TITLE_LEAST { cut_end(app, title, room) } else { String::new() }, String::new())
}

fn pull_request_named(link: &PullRequestLink, theme: &Theme) -> String {
    let stands = link.standing().map_or(String::new(), |standing| format!(" {}", standing_word(standing, theme).0));
    let watched = if link.watching().is_some() { ", watched" } else { "" };
    format!("PR #{}{stands}{watched}", link.number)
}

fn with_project(app: &App, title: &str, project: &str, room: usize) -> Option<(String, String)> {
    if columns(app, title) + 3 + columns(app, project) <= room {
        return Some((title.to_owned(), project.to_owned()));
    }
    let length = columns(app, project);
    let kept = length.min(room / 2);
    if kept < length.min(PROJECT_LEAST) || room < kept + 3 + TITLE_LEAST {
        return None;
    }
    let project = cut_end(app, project, kept);
    Some((cut_end(app, title, room.saturating_sub(3 + columns(app, &project))), project))
}

type SessionLine = Vec<Span<'static>>;

const AGES_EVERY: Duration = Duration::from_secs(30);

const COUNTS_EVERY: Duration = Duration::from_secs(1);

const KEYS_EVERY: Duration = Duration::from_secs(1);

const HEADS_EVERY: Duration = Duration::from_secs(2);

/// How often the panes of pull requests are asked whether they are due to be read again.
const PULL_REQUESTS_EVERY: Duration = Duration::from_secs(5);

/// So the start of a long name, such as a cloud provider's model identifier, still fits the footer.
const SETTING_MOST: usize = 24;

/// Forms are tried in one order at every width, so a narrower row never shows what a wider one did not.
fn session<'a>(app: &App, said: &'a LimitsText, room: usize) -> Option<&'a Form> {
    said.fuller.iter().chain(&said.kept).find(|form| form.columns(app) <= room)
}

struct RunSettings {
    model: String,
    options: Vec<String>,
    mode: String,
}

impl RunSettings {
    fn model_and_options(&self) -> String {
        let parts = [&self.model].into_iter().chain(&self.options).filter(|part| !part.is_empty());
        parts.map(String::as_str).collect::<Vec<_>>().join(" · ")
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PrimaryAction {
    /// A command the table puts on the button.
    Halt(Command),
    Save,
    Resume,
    Send,
    Idle,
}

const IDLE_BUTTON: f32 = 0.64;

fn primary_word(primary: PrimaryAction) -> String {
    match primary {
        PrimaryAction::Halt(command) => capitalized(keys::entry_of(command).hint),
        PrimaryAction::Save => "Save".to_owned(),
        PrimaryAction::Resume => "Resume".to_owned(),
        PrimaryAction::Send | PrimaryAction::Idle => "Send".to_owned(),
    }
}

const STRIP_LEAD: &str = " │ ";

fn down_said(app: &App, Disconnected { reason, retrying, .. }: &Disconnected) -> String {
    let reason = shown_reason(app, reason);
    match retrying {
        true => format!(
            "No link to the daemon: {reason}. Reconnecting; until then nothing is sent, and what you type stays in the box."
        ),
        false => format!(
            "No link to the daemon, and lithium will not reconnect: {reason}. Nothing is sent, and what you type \
             stays in the box."
        ),
    }
}

impl Screen {
    /// Everything heard that waits, each as the library applied it.
    fn hear(&mut self, app: &App) {
        while let Some(notice) = self.daemons.next(self.shown_id()) {
            match notice {
                Notice::Said { machine, message, outcome } => {
                    self.apply_message(app, machine, &message, outcome);
                    self.ask_models();
                }
                Notice::Dropped { machine, disconnected, dropped } => {
                    self.disconnect(app, machine, &disconnected, dropped);
                }
                Notice::Reconnected(machine) => self.reconnect(app, machine),
                Notice::Machines { ticket, answer } => {
                    if let Some(PendingRequest::Heard { by, .. }) = self.asked.remove(&ticket) {
                        self.heard_by(app, &by, ticket, Machine::HERE, feature::Answer::Machines(&answer));
                    }
                }
            }
        }
    }

    /// Whether the daemon was asked, which then answers once.
    fn ask_daemon(&mut self, machine: Machine, message: ClientMessage, asked: PendingRequest) -> bool {
        let Some(ticket) = self.daemons.ask(machine, message) else { return false };
        self.asked.insert(ticket, asked);
        true
    }

    /// Whether the thread is being opened, asked now or before.
    fn open_thread(&mut self, id: ThreadAt) -> bool {
        let Some(ticket) = self.daemons.open(id) else { return false };
        self.asked.insert(ticket, PendingRequest::Thread(id.id));
        true
    }

    fn apply_message(&mut self, app: &App, machine: Machine, message: &DaemonMessage, outcome: ReceiveOutcome) {
        match outcome {
            ReceiveOutcome::Nothing => self.pass_to_views(app, machine, message),
            ReceiveOutcome::Facts => {
                self.pass_to_views(app, machine, message);
                self.refresh(app);
            }
            ReceiveOutcome::Switched(branch) => {
                self.notes.retain(|note| *note != still_switching(&branch));
                self.pass_to_views(app, machine, message);
                self.refresh(app);
            }
            ReceiveOutcome::Answered(ticket) => {
                match ticket.and_then(|ticket| Some((ticket, self.asked.remove(&ticket)?))) {
                    Some((ticket, PendingRequest::Heard { by, .. })) => {
                        if self.heard_by(app, &by, ticket, machine, feature::Answer::Said(message))
                            == Reached::NotAFeature
                        {
                            self.answer_to(app, machine, None, message);
                        }
                    }
                    asked => self.answer_to(app, machine, asked.map(|(_, asked)| asked), message),
                }
            }
            // Heard once, unless the feature keeps hearing it; where it is not yet a feature, its answers go where they
            // went before.
            ReceiveOutcome::Requested(ticket) => {
                let reached = match self.asked.remove(&ticket) {
                    Some(PendingRequest::Heard { by, .. }) => {
                        self.heard_by(app, &by, ticket, machine, feature::Answer::Said(message))
                    }
                    _ => Reached::NotAFeature,
                };
                if reached == Reached::NotAFeature {
                    self.requested(app, machine, ticket, message);
                }
            }
            ReceiveOutcome::NotRewound(id, rewound_to) => {
                if let DaemonMessage::NotRewound { reason, .. } = message {
                    self.rewound(app, id, rewound_to, Some(reason));
                }
            }
            ReceiveOutcome::Replaced(id) => self.install(app, id),
            ReceiveOutcome::Reopened(id) => self.reopened(app, id),
            ReceiveOutcome::Another(id, thread) => self.another(app, id, *thread),
            ReceiveOutcome::NotReopened(id, reason) => {
                self.let_go(app, id, shown_reason(app, &reason));
                self.list_changed(app);
            }
            ReceiveOutcome::Paired(gone) => {
                if let DaemonMessage::Machines { members, dialed_at, codes } = message {
                    self.machines_listed(app, gone, members, dialed_at, codes);
                }
            }
        }
        if !matches!(
            message,
            DaemonMessage::Terminal { .. } | DaemonMessage::Diff { .. } | DaemonMessage::PullRequestDiff { .. }
        ) {
            self.follow_shown(app);
        }
        // Settings' choices may show anything a daemon tells.
        self.draw_if(app, DialogKind::Settings);
        self.visit();
    }

    /// Answers to what was asked, each under the ticket of what it answers.
    fn answer_to(&mut self, app: &App, machine: Machine, asked: Option<PendingRequest>, message: &DaemonMessage) {
        match message {
            DaemonMessage::Opened { thread } => self.opened(app, ThreadAt::new(machine, thread.id), asked),
            DaemonMessage::Refused { reason } => {
                if let Some(asked) = asked {
                    self.refused(app, machine, asked, reason);
                }
            }
            DaemonMessage::Project { project } => self.project_answered(app, machine, asked, project.clone()),
            DaemonMessage::ProjectRemoved { project } => {
                self.project_gone(app, ProjectAt::new(machine, *project));
                match asked {
                    Some(PendingRequest::RemoveProject(asked)) if asked == *project => {
                        self.list.removed(ProjectAt::new(machine, asked));
                    }
                    Some(PendingRequest::RemoveProject(asked)) => self.list.not_removed(ProjectAt::new(machine, asked)),
                    _ => {}
                }
                self.list_changed(app);
            }
            DaemonMessage::Organized { thread } => {
                if let Some(PendingRequest::Organize(asked, change)) = asked
                    && asked == *thread
                {
                    self.list.organized(app, ThreadAt::new(machine, asked), &change);
                    if matches!(change, OrganizeAction::Settle | OrganizeAction::Archive) {
                        self.go_on(app, ThreadAt::new(machine, asked));
                    }
                }
                self.list_changed(app);
            }
            DaemonMessage::Deleted { thread, not_removed } => {
                match asked {
                    Some(PendingRequest::Delete(asked)) if asked == *thread => {
                        if let Some(started_by) =
                            self.list.deleted(app, ThreadAt::new(machine, asked), not_removed.as_deref())
                        {
                            self.forget(started_by);
                        }
                    }
                    Some(PendingRequest::Delete(asked)) => self.list.not_deleted(ThreadAt::new(machine, asked)),
                    _ => {}
                }
                self.list_changed(app);
            }
            _ => {}
        }
    }

    /// Answers to what was sent under a ticket, in whatever order they come.
    fn requested(&mut self, app: &App, machine: Machine, ticket: Ticket, message: &DaemonMessage) {
        match message {
            // The panes' own.
            DaemonMessage::File { .. }
            | DaemonMessage::NoFile { .. }
            | DaemonMessage::Diff { .. }
            | DaemonMessage::NoDiff { .. }
            | DaemonMessage::PullRequest { .. }
            | DaemonMessage::NoPullRequest { .. }
            | DaemonMessage::PullRequestDiff { .. }
            | DaemonMessage::NoPullRequestDiff { .. }
            | DaemonMessage::PullRequestActed { .. }
            | DaemonMessage::PullRequestNotActed { .. }
            | DaemonMessage::Terminal { .. } => {
                let heard = self
                    .with_panes(app, |companions, around| companions.receive(app, machine, ticket, message, around));
                if let Some((companion, done)) = heard {
                    self.companion_done(app, companion, done);
                }
            }
            DaemonMessage::GitStatus { status, .. } => self.git_said(app, |actions| {
                actions.status_read(ticket, Ok(status));
                false
            }),
            DaemonMessage::NoGitStatus { reason, .. } => self.git_said(app, |actions| {
                actions.status_read(ticket, Err(reason));
                false
            }),
            DaemonMessage::GitProgress { step, .. } => self.git_said(app, |actions| {
                actions.progressed(ticket, step);
                false
            }),
            DaemonMessage::GitActed { done, .. } => self.git_said(app, |actions| actions.ended(ticket, Ok(done))),
            DaemonMessage::GitFailed { title, reason, .. } => {
                self.git_said(app, |actions| actions.ended(ticket, Err((title, reason))));
            }
            DaemonMessage::Browsed { listed, .. } => {
                if self.list.browsed(machine, ticket, listed.clone()) {
                    self.list_changed(app);
                }
            }
            DaemonMessage::Files { entries, .. } => {
                self.message_box.menu.found(ticket, entries.clone());
                self.refresh(app);
            }
            DaemonMessage::Linear { answer, .. } => self.linear_said(app, ticket, answer),
            DaemonMessage::Found { threads, messages, .. } => {
                let found = self.dialogs.borrow_mut().search.found(ticket, threads, messages);
                if found {
                    self.draw_if(app, DialogKind::Search);
                }
            }
            DaemonMessage::ScheduleActed { refused, .. } => {
                self.dialogs.borrow_mut().schedules.acted(ticket, refused.as_deref());
                self.draw_if(app, DialogKind::Schedules);
            }
            DaemonMessage::Repositories { projects, .. } => {
                self.list.repositories(machine, ticket, projects.clone());
                self.list_changed(app);
            }
            _ => {}
        }
    }

    /// What only the views hold of what a daemon says.
    fn pass_to_views(&mut self, app: &App, machine: Machine, message: &DaemonMessage) {
        match message {
            // Answers, and whole copies of threads followed, which the daemons hand on.
            DaemonMessage::Snapshot { .. }
            | DaemonMessage::Opened { .. }
            | DaemonMessage::Refused { .. }
            | DaemonMessage::Project { .. }
            | DaemonMessage::ProjectRemoved { .. }
            | DaemonMessage::Organized { .. }
            | DaemonMessage::AccountChanged { .. }
            | DaemonMessage::Deleted { .. }
            | DaemonMessage::NotRewound { .. }
            | DaemonMessage::File { .. }
            | DaemonMessage::NoFile { .. }
            | DaemonMessage::Diff { .. }
            | DaemonMessage::NoDiff { .. }
            | DaemonMessage::PullRequest { .. }
            | DaemonMessage::NoPullRequest { .. }
            | DaemonMessage::PullRequestDiff { .. }
            | DaemonMessage::NoPullRequestDiff { .. }
            | DaemonMessage::PullRequestActed { .. }
            | DaemonMessage::PullRequestNotActed { .. }
            | DaemonMessage::Terminal { .. }
            | DaemonMessage::GitStatus { .. }
            | DaemonMessage::NoGitStatus { .. }
            | DaemonMessage::GitProgress { .. }
            | DaemonMessage::GitActed { .. }
            | DaemonMessage::GitFailed { .. }
            | DaemonMessage::Browsed { .. }
            | DaemonMessage::Files { .. }
            | DaemonMessage::Linear { .. }
            | DaemonMessage::Found { .. }
            | DaemonMessage::ScheduleActed { .. }
            | DaemonMessage::Repositories { .. } => {}
            DaemonMessage::Event { thread, event }
                if let Some(conversation) = self.conversation_of(ThreadAt::new(machine, *thread)) =>
            {
                conversation.borrow_mut().apply(app, event);
                if let ThreadEvent::Rewound { message } = event {
                    self.rewound(app, ThreadAt::new(machine, *thread), *message, None);
                }
                self.follow_edit(app);
                self.answer_taken(ThreadAt::new(machine, *thread), event);
                self.refresh(app);
                for (companion, done) in self.with_panes(app, |companions, around| companions.event(app, event, around))
                {
                    self.companion_done(app, companion, done);
                }
                if let ThreadEvent::IssueLinked { .. } | ThreadEvent::IssueUnlinked { .. } = event {
                    self.draw_if(app, DialogKind::Issues);
                }
            }
            DaemonMessage::Event { thread, event } => {
                let id = ThreadAt::new(machine, *thread);
                if let Some(conversation) = self.child(id) {
                    conversation.borrow_mut().apply(app, event);
                    self.answer_taken(id, event);
                    self.follow_typed(app);
                    self.draw_companion(app, Companion::Child(id));
                }
                if let ThreadEvent::Rewound { message } = event {
                    self.rewound(app, ThreadAt::new(machine, *thread), *message, None);
                }
            }
            DaemonMessage::List { projects, threads, .. } => {
                if machine == self.on {
                    self.ask_head();
                }
                self.accounts_listed(app, machine);
                let shown = self.shown_id();
                self.list.replace(machine, projects.clone(), threads.clone(), shown);
                self.ask_repositories(machine);
                self.list_changed(app);
            }
            DaemonMessage::NotLoaded { threads } => {
                self.list.not_loaded(machine, threads.clone());
                self.refresh(app);
            }
            DaemonMessage::Scratch { folder } => {
                self.list.scratch(machine, folder.clone());
                self.list_changed(app);
            }
            DaemonMessage::ProjectListed { project } => {
                self.list.update_project(machine, project.clone());
                self.ask_repositories(machine);
                self.list_changed(app);
            }
            DaemonMessage::ProjectUnlisted { project } => {
                self.project_gone(app, ProjectAt::new(machine, *project));
                self.list.remove_project(ProjectAt::new(machine, *project));
                self.list_changed(app);
            }
            DaemonMessage::Accounts { .. } => self.accounts_listed(app, machine),
            DaemonMessage::Retitled { retitled, .. } => {
                self.list.retitled(app, retitled);
                self.list_changed(app);
            }
            DaemonMessage::Writer { writer, writers } => {
                let shows = self.over.dialog == Some(DialogKind::Writer);
                let mut dialogs = self.dialogs.borrow_mut();
                if machine == dialogs.writer.on() {
                    dialogs.writer.set_writer(writer.clone(), writers.clone());
                    if shows {
                        dialogs.writer.draw(app);
                    }
                }
            }
            DaemonMessage::Remembered { .. } | DaemonMessage::NewThreads { .. } => {}
            DaemonMessage::Listed { thread } => {
                self.list.update(machine, thread.clone());
                self.list_changed(app);
            }
            DaemonMessage::Content { sha256, text } => self.took_content(app, *sha256, Ok(text)),
            DaemonMessage::NoContent { sha256, reason } => self.took_content(app, *sha256, Err(reason)),
            DaemonMessage::Unlisted { thread } => {
                self.list.remove(ThreadAt::new(machine, *thread));
                self.list_changed(app);
            }
            DaemonMessage::Worktree { thread, removable } => {
                self.list.offered(ThreadAt::new(machine, *thread), removable.clone());
                self.list_changed(app);
            }
            DaemonMessage::Gone { thread } => self.gone(app, ThreadAt::new(machine, *thread)),
            DaemonMessage::NotStopped { thread, task, reason } => {
                self.not_stopped(app, ThreadAt::new(machine, *thread), *task, reason)
            }
            DaemonMessage::NotKept { thread, send_id, reason } => {
                self.not_kept(app, ThreadAt::new(machine, *thread), *send_id, reason);
            }
            DaemonMessage::NotChanged { thread, text, reason, .. } => {
                self.not_changed(app, ThreadAt::new(machine, *thread), text.as_deref(), reason);
            }
            DaemonMessage::Models { agent, .. } => {
                self.name_models(app);
                let mut dialogs = self.dialogs.borrow_mut();
                if machine == dialogs.chooser.on() && self.over.dialog == Some(DialogKind::Chooser) {
                    dialogs.chooser.listed(app, agent);
                }
                if machine == dialogs.writer.on() && self.over.dialog == Some(DialogKind::Writer) {
                    dialogs.writer.listed(agent);
                    dialogs.writer.draw(app);
                }
            }
            DaemonMessage::Commands { agent, folder, commands } if machine == self.on => {
                self.message_box.menu.listed(agent, folder, commands.clone());
                self.refresh(app);
            }
            DaemonMessage::Commands { .. } => {}
            DaemonMessage::Head { folder, standing } => {
                let shown = machine == self.on && self.shown_folder().as_ref() == Some(folder);
                if shown && matches!(standing, GitStanding::At(_)) && self.daemons.branches(machine, folder).is_none() {
                    self.ask_branches();
                }
            }
            DaemonMessage::Branches { folder, .. } => {
                self.notes.retain(|note| note != BRANCHES_LOADING);
                if machine == self.on && self.shown_folder().as_ref() == Some(folder) {
                    self.draw_if(app, DialogKind::Branches);
                }
            }
            DaemonMessage::Switched { folder, refused, .. } => {
                if machine == self.on && self.shown_folder().as_ref() == Some(folder) {
                    // The folder's own branch has changed, and with it what a new worktree may start from.
                    self.ask_branches();
                    if let Some(refused) = refused {
                        self.note(shown_reason(app, refused));
                    }
                }
            }
            DaemonMessage::Schedules { tasks, time_zone } => {
                let (tasks, zone) = (tasks.clone(), time_zone.clone());
                self.drive(app, DialogKind::Schedules, |dialogs, _| {
                    dialogs.schedules.receive_tasks(machine, tasks, zone)
                });
            }
            DaemonMessage::Reachability { by, listening } if machine == Machine::HERE => {
                self.dialogs.borrow_mut().machines.reached(*by, listening.clone());
                self.redraw(app);
            }
            // Of another machine's daemon, which this one has no say in.
            DaemonMessage::Reachability { .. } => {}
            // This machine's daemon's are the library's to pair with, and another's this one has no say in.
            DaemonMessage::Machines { .. } => {}
        }
    }

    /// Says whether it took the key, which the message box then does not see.
    fn key(&mut self, app: &App, key: &KeyEvent) -> bool {
        if key.kind == KeyEventKind::Release {
            return false;
        }
        self.touch(app);
        self.refused.visible(false);
        if key.matches("ctrl+c") {
            self.message_box.flush();
        }
        if self.over.column() == Some(Column::Details) {
            if self.details_key(app, key) {
                return true;
            }
            self.reveal(app);
        }
        if let KeyResolution::Runs(_) =
            self.command_key(app, key, |command| keys::entry_of(command).place == CommandPlace::Anywhere)
        {
            return true;
        }
        if !self.over.is_none() {
            return self.over_key(app, key);
        }
        if let Some(companion) = self.keys_in() {
            return self.companion_key(app, companion, key);
        }
        if let Some(chooser) = (!self.find.is_open()).then(|| self.message_box.menu_key(key)).flatten() {
            if chooser {
                self.show_models(app, false);
            }
            self.follow_box(app, false);
            return true;
        }
        // A key of these that runs nothing now is still not the message box's.
        if self.command_key(app, key, |command| ordered(command, PageOrder::First)) != KeyResolution::Unbound {
            return true;
        }
        if self.find.is_open() {
            return self.find_key(app, key);
        }
        // The last chip shown goes, and the contexts show after the files.
        if self.message_box.unattaches(self.editing().is_some()) && key.matches("backspace") {
            self.message_box.unattach();
            self.refresh(app);
            self.draw_companions(app);
            return true;
        }
        if self.edit_key(app, key) {
            return true;
        }
        // Choosing among the steps or the links takes every key until it ends, but the one that ends it.
        let (steps, links) = match &*self.shown {
            PageContents::Thread(conversation) => {
                let conversation = conversation.borrow();
                (conversation.chooses_steps(), conversation.chooses_links())
            }
            PageContents::New(_) => (false, false),
        };
        let choosing = steps || links;
        let commands: fn(Command) -> bool = match (steps, links) {
            (true, _) => |command| command == Command::Steps,
            (_, true) => |command| command == Command::Links,
            _ => |command| ordered(command, PageOrder::AfterFind),
        };
        if let KeyResolution::Runs(_) = self.command_key(app, key, commands) {
            return true;
        }
        if let Some(parent) = self.subagent_parent().filter(|_| !choosing)
            && key.matches("enter")
        {
            self.open(app, parent);
            return true;
        }
        let conversation = match &*self.shown {
            PageContents::Thread(conversation) => conversation,
            PageContents::New(new) if new.starting().is_some() => return false,
            PageContents::New(_) if self.choice.is_on() && key.matches("tab") => {
                self.choice.switch(&self.message_box.message);
                self.refresh(app);
                return true;
            }
            PageContents::New(_) => return false,
        };
        // As T3 Code lets a side chat command win over a request that would take the words as its answer.
        let text = self.message_box.text();
        if key.matches("enter") && self.editing().is_none() && self.side_chats() && side_command(&text).is_some() {
            self.send_typed(app, &text, SendMode::Steering);
            return true;
        }
        let words = key.matches("enter") && !text.trim().is_empty();
        if words && self.message_box.carries() && conversation.borrow().takes_words() {
            self.note("Send approval feedback without attachments or added context.".to_owned());
            self.refresh(app);
            return true;
        }
        let did = conversation.borrow_mut().key(app, key);
        let direction = match () {
            () if key.matches("up") => Some(Direction::Back),
            () if key.matches("down") => Some(Direction::Forward),
            () => None,
        };
        let recalls = did == ConversationKeyOutcome::Passed && self.shown_allows(Action::Send);
        let recalled = recalls && direction.is_some_and(|direction| self.recall(direction));
        self.refresh(app);
        match did {
            ConversationKeyOutcome::Passed => recalled,
            did => {
                self.act_on(app, self.on, did);
                true
            }
        }
    }

    /// What a conversation's key or click asks for, of the daemon on `machine`, which holds its thread.
    fn act_on(&mut self, app: &App, machine: Machine, did: ConversationKeyOutcome) {
        match did {
            ConversationKeyOutcome::Passed | ConversationKeyOutcome::Taken => {}
            ConversationKeyOutcome::Sends(messages) => {
                for message in messages {
                    self.daemons.send(machine, message);
                }
            }
            ConversationKeyOutcome::Opens(thread) => self.open(app, thread),
            ConversationKeyOutcome::OpensBeside(thread) => self.open_beside(app, thread),
            ConversationKeyOutcome::Follows { target, elsewhere } => self.follow(app, target, elsewhere),
        }
    }

    /// A click is the left button pressed and let go on the same thing with no text selected between, so that selecting
    /// text to copy it is not taken for a click. The right button, which selects nothing, clicks a thread's row, and
    /// text, which is the left button's to select.
    fn mouse(&mut self, app: &App, event: &MouseEvent) -> Option<FollowUp> {
        self.touch(app);
        if self.over.column() == Some(Column::Details) && matches!(event.kind, MouseEventKind::Down(_)) {
            self.reveal(app);
        }
        let right =
            matches!(event.kind, MouseEventKind::Down(MouseButton::Right) | MouseEventKind::Up(MouseButton::Right));
        let on = self.clicks.under(event).filter(|click| right || !matches!(click, Click::Text(_)));
        // A link in a row, such as a review thread's, is followed rather than the row marked; a key clicked still wins.
        let on = match on {
            Some(Click::Key(_)) => on,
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
                return self.clicks.turned(event).then_some(FollowUp::Draw);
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
        let listing = self.over.column() == Some(Column::Threads);
        if beside && listing && !self.list.asks_the_user() && self.works(app, Command::Threads) {
            self.run(app, Command::Threads);
        } else if event.x < self.columns.threads && self.over.is_none() && self.works(app, Command::Threads) {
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
            return Some(FollowUp::Draw);
        }
        match on {
            Some(Click::Key(key)) => Some(FollowUp::Press(key)),
            Some(Click::Link(target)) => {
                self.follow(app, target, false);
                Some(FollowUp::Draw)
            }
            Some(Click::Row(row) | Click::Text(row)) => Some(match self.point(app, row)? {
                PointerAction::Press(key) => FollowUp::Press(key),
                PointerAction::Marked => FollowUp::Draw,
            }),
            // It may have given a text box the keyboard, which a view's keys line then says.
            None => Some(FollowUp::Draw),
        }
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
                if !self.over.is_none() {
                    self.reveal(app);
                }
                if self.works(app, command) {
                    self.run(app, command);
                }
            }
            details::DetailsAction::PullRequest(id) => self.open_pull_request(app, id),
            details::DetailsAction::PreviousAgents => self.run(app, Command::PreviousAgents),
            details::DetailsAction::MoreAgents(group) => {
                self.cover(app, DialogKind::Agents);
                self.dialogs.borrow_mut().agents.show_whole(group);
                self.draw_over(app);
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
        if self.command_key(app, key, |command| matches!(command, Command::Focus(_))) != KeyResolution::Unbound {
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
        let Some(Click::Row(row)) = on.filter(|_| !self.starting()) else { return };
        if !self.list.mark_thread(row) {
            return;
        }
        if event.x < self.columns.threads && self.over.is_none() && self.works(app, Command::Threads) {
            self.cover_column(app, Column::Threads);
        }
        self.run(app, Command::ThreadActions);
    }

    /// Every view with rows but the threads, which [`Self::mouse`] takes, has the keyboard, so the key that chooses
    /// reaches it.
    fn point(&mut self, app: &App, row: RowClick) -> Option<PointerAction> {
        if let Some(kind) = self.over.dialog {
            return self.dialogs.borrow_mut().get_mut(kind).point(app, row);
        }
        if !self.over.is_none() {
            return None;
        }
        let Some(companion) = self.keys_in() else { return self.point_page(app, row) };
        let (pointed, done) = self.with_panes(app, |companions, around| {
            companions.lend(companion, around, |pane, around| pane.point(app, row, around))
        })?;
        self.companion_done(app, companion, done);
        pointed
    }

    fn point_page(&mut self, app: &App, row: RowClick) -> Option<PointerAction> {
        if let Some(pointed) = self.message_box.menu.point(row) {
            return Some(pointed);
        }
        let PageContents::Thread(conversation) = &*self.shown else { return None };
        let did = conversation.borrow_mut().point(app, row)?;
        self.act_on(app, self.on, did);
        Some(PointerAction::Marked)
    }

    fn over_key(&mut self, app: &App, key: &KeyEvent) -> bool {
        let dialog = self.over.dialog;
        let listing = self.over.column() == Some(Column::Threads);
        let shown_by = dialog.and_then(|kind| self.dialogs.borrow().get(kind).opened_by());
        let others: &[Command] = match listing {
            true => &[
                Command::ThreadsColumn,
                Command::DetailsColumn,
                Command::Settings,
                Command::Focus(PaneDirection::Right),
            ],
            // The list's own key that gives the page back is among its commands.
            false => &[],
        };
        let commands: Vec<Command> = shown_by.into_iter().chain(others.iter().copied()).collect();
        // A question the list asks takes every key itself.
        let asks = self.list.asks_the_user();
        let pressed = self.pressed(key, |command| match listing {
            // A key bound to one of the list's own commands after these is the list's.
            true => Some(self.works(app, command) && !(asks && self.leaves_the_list(command))),
            false => commands.contains(&command).then_some(true),
        });
        let back = matches!(pressed, KeyResolution::Runs(command) if Some(command) == shown_by);
        if let KeyResolution::Runs(command) = pressed
            && !back
            && (commands.contains(&command) || self.leaves_the_list(command))
        {
            self.run(app, command);
            return true;
        }
        // The app's own keys, such as ctrl+c, still reach it.
        match dialog {
            Some(kind) => {
                let took = self.drive(app, kind, |dialogs, around| dialogs.get_mut(kind).key(app, key, back, around));
                took && !key.matches("ctrl+c")
            }
            None if listing => {
                let acting = std::mem::take(&mut self.acting);
                let took = self.list_key(app, key) && !key.matches("ctrl+c");
                if acting && self.over.column() == Some(Column::Threads) {
                    match self.list.asks_the_user() {
                        true => self.acting = true,
                        false => self.reveal(app),
                    }
                }
                took
            }
            None => self.details_key(app, key),
        }
    }

    fn companion_key(&mut self, app: &App, companion: Companion, key: &KeyEvent) -> bool {
        let answered = self.with_panes(app, |companions, around| {
            companions.lend(companion, around, |pane, around| pane.answer(app, key, around))
        });
        match answered {
            None => return false,
            Some(Some(done)) => {
                self.companion_done(app, companion, done);
                return true;
            }
            Some(None) => {}
        }
        let Some(pane) = self.companions.get(companion) else { return false };
        let (opened_by, commands) = (pane.opened_by(), pane.commands());
        // The key that opened it closes it whether the daemon can be reached or not.
        let works =
            |command| commands.contains(&command).then(|| Some(command) == opened_by || self.works(app, command));
        let pressed = self.pressed(key, works);
        let back = opened_by.is_some_and(|opened_by| pressed == KeyResolution::Runs(opened_by));
        match pressed {
            KeyResolution::Runs(command) if !back => {
                self.run(app, command);
                return true;
            }
            // A move with nowhere to go is not the pane's key either, which in the terminal would be its shell's.
            KeyResolution::Idle if self.moves(key) => return true,
            _ => {}
        }
        let taken = self.with_panes(app, |companions, around| {
            companions.lend(companion, around, |pane, around| pane.key(app, key, back, around))
        });
        let Some((took, done)) = taken else { return false };
        self.companion_done(app, companion, done);
        took
    }

    /// What a pane wants done once it has taken a key, a click, or what the daemon said.
    fn companion_done(&mut self, app: &App, companion: Companion, done: companions::PaneOutcome) {
        use companions::PaneOutcome;
        match done {
            PaneOutcome::Nothing => {}
            PaneOutcome::Draw => self.draw_companion(app, companion),
            PaneOutcome::DrawAll => self.draw_companions(app),
            PaneOutcome::Close => self.close_companion(app, companion),
            PaneOutcome::HideTerminals => self.hide_terminals(app),
            PaneOutcome::CloseTerminal(number) => self.close_one_terminal(app, number),
            PaneOutcome::DeleteSideChat(id) => self.delete_side_chat(app, id),
            PaneOutcome::Launch(launched) => self.launch(app, launched),
            PaneOutcome::Edit(path, line) => {
                self.edit(app, path, line);
                self.draw_companion(app, companion);
            }
            PaneOutcome::Comment(comment) => {
                self.message_box.comment(comment);
                self.refresh(app);
                self.draw_companions(app);
            }
            PaneOutcome::Uncomment(comment) => {
                self.message_box.uncomment(&comment);
                self.refresh(app);
                self.draw_companions(app);
            }
            PaneOutcome::Act(machine, did) => {
                self.act_on(app, machine, did);
                self.draw_companions(app);
            }
            PaneOutcome::Open(id) => {
                self.open(app, id);
                self.draw_companions(app);
            }
            PaneOutcome::Send { thread, typed, running } => {
                self.send_side_chat(app, thread, &typed, running);
                self.draw_companions(app);
            }
            PaneOutcome::Draft(id, text) => self.keep_draft(id, text),
        }
    }

    fn send_side_chat(&mut self, app: &App, id: ThreadAt, typed: &str, running: Option<ItemId>) {
        if !self.up(id.machine) || !self.daemons.follows(id) {
            return;
        }
        if typed.trim().is_empty() {
            if self.holds_queue(id) {
                self.resume(app, id);
            }
            return;
        }
        match self.daemons.submit(id, typed, Vec::new(), Vec::new(), running) {
            Ok(()) => {
                if let Some(pane) = self.companions.children().get(&id) {
                    pane.writing.set_text("");
                }
            }
            Err(error) => self.note(format!("Not sent, as the system gave nothing to name it by: {error}.")),
        }
        self.refresh(app);
    }

    fn pressed(&self, key: &KeyEvent, works: impl Fn(Command) -> Option<bool>) -> KeyResolution {
        let context = self.context();
        self.keys.borrow().pressed(key, self.place(), works, |name| context.holds(name))
    }

    /// Whether the key is bound to a move, wherever the move would go.
    fn moves(&self, key: &KeyEvent) -> bool {
        self.pressed(key, |command| matches!(command, Command::Focus(_)).then_some(false)) == KeyResolution::Idle
    }

    fn command_key(&mut self, app: &App, key: &KeyEvent, commands: impl Fn(Command) -> bool) -> KeyResolution {
        let pressed = self.pressed(key, |command| commands(command).then(|| self.works(app, command)));
        if let KeyResolution::Runs(command) = pressed {
            self.run(app, command);
        }
        pressed
    }

    fn place(&self) -> CommandPlace {
        if self.over.column() == Some(Column::Threads) { CommandPlace::List } else { CommandPlace::Page }
    }

    fn context(&self) -> keys::KeyContext {
        let thread = match &*self.shown {
            PageContents::Thread(conversation) => Some(conversation.borrow()),
            PageContents::New(_) => None,
        };
        let terminal_open = thread.as_ref().is_some_and(|conversation| !conversation.thread().terminals.is_empty());
        let turn = thread.as_ref().is_some_and(|conversation| conversation.thread().running_turn.is_some());
        let editing = thread.as_ref().is_some_and(|conversation| conversation.editing().is_some());
        let composer = self.over.is_none() && self.keys_in().is_none() && self.message_box.is_focused();
        keys::KeyContext {
            terminal_focus: matches!(self.keys_in(), Some(Companion::Terminal(_))),
            terminal_open,
            composer,
            turn,
            draft: matches!(*self.shown, PageContents::New(_)),
            empty: composer && self.message_box.is_empty() && !editing,
        }
    }

    fn works(&self, app: &App, command: Command) -> bool {
        match keys::entry_of(command).owner {
            Owner::Screen => self.works_unmoved(app, command),
            Owner::Shell => self.shell_works(app, command),
            owner => {
                self.reading(owner, Seat::Keys, |feature, model| feature.available(app, command, model)) == Some(true)
            }
        }
    }

    fn works_unmoved(&self, app: &App, command: Command) -> bool {
        let reachable = self.reachable();
        let thread = match &*self.shown {
            PageContents::Thread(conversation) => Some(conversation.borrow()),
            PageContents::New(_) => None,
        };
        let views = self.has_views();
        let editing = thread.as_ref().is_some_and(|conversation| conversation.editing().is_some());
        let choosing = self.to_start();
        let takes = thread.as_ref().is_some_and(|conversation| conversation.thread().allows(Action::Send));
        if self.lists(command) {
            let (folder, agent, project) = self.here();
            return self.list.works(app, command, &self.list_here(&folder, agent.as_deref(), project));
        }
        let in_terminal = matches!(self.keys_in(), Some(Companion::Terminal(_)));
        match command {
            Command::Palette => !in_terminal && self.over.dialog != Some(DialogKind::Search),
            Command::Keys => !in_terminal && self.over.dialog != Some(DialogKind::Keys),
            Command::Threads | Command::AddProject | Command::Settings => !self.starting(),
            Command::NewLocal => thread.is_some(),
            Command::NewWithoutProject => self.starts_alone().is_some(),
            Command::ThreadsColumn | Command::DetailsColumn => true,
            Command::Changes => self.has_changes(),
            Command::PullRequest => views && self.current_pull_request().is_some(),
            Command::Terminal => views,
            Command::TerminalNew => in_terminal && reachable,
            Command::TerminalClose => in_terminal,
            // Where there is no history to scroll through, as while a program fills the screen, the key is its own.
            Command::TerminalScroll(_) => self.terminal_with_keys().is_some_and(TerminalPage::has_history),
            Command::SplitRight | Command::SplitDown => self.panes_have_the_screen() && views,
            // In the terminal its key closes the shell, and the thread's pane is never closed.
            Command::ClosePane => self.keys_in().is_some_and(|companion| !matches!(companion, Companion::Terminal(_))),
            // Only where the panes show side by side, zoomed or not.
            Command::ResizePane(_) => {
                let (middle, height) = self.panes_room(app);
                let fits = frame::fits(self.panes.tree(), middle, height);
                self.panes_have_the_screen() && !self.panes.companions().is_empty() && fits
            }
            Command::Focus(toward) => self.focus_to(toward).is_some(),
            Command::Rewind => self.rewinds(),
            Command::SideChat => self.side_chats(),
            Command::AddToChat => self.adds_to_chat().is_some(),
            Command::Agents => thread.is_some(),
            Command::PreviousAgents => {
                let previous = || self.agents_of().is_some_and(|(_, agents)| !agents.previous.is_empty());
                self.columns.details > 0 && previous()
            }
            Command::Model | Command::Effort | Command::Mode => {
                let chooses = self.selection().is_some() && self.shown_agent().is_some();
                reachable && !self.starting() && chooses && (thread.is_none() || takes)
            }
            Command::Find => thread.is_some(),
            Command::SettleCurrent => {
                self.shown_summary().is_some_and(|thread| thread.allows(crate::list::settling(thread)))
            }
            Command::ThreadActionsCurrent => {
                !self.starting() && self.shown_id().is_some_and(|thread| self.list.has_row(thread))
            }
            Command::Git => thread.is_some() && !self.alone(),
            Command::Worktree => choosing && self.offers_workspace(),
            Command::Project => matches!(&*self.shown, PageContents::New(new) if new.starting().is_none()),
            Command::Host | Command::CycleHost => choosing && self.run_on().len() > 1,
            Command::Branch => reachable && choosing && self.picks_branch(),
            Command::Issues => reachable,
            Command::Image => self.message_box.attaching(editing),
            Command::Queue => reachable && takes && !editing,
            Command::SendNow | Command::EditQueued => reachable && takes,
            Command::Links => matches!(*self.shown, PageContents::Thread(_)) && self.keys_in().is_none(),
            Command::Steps => self.keyed_conversation().is_some_and(|conversation| {
                let conversation = conversation.borrow();
                conversation.has_steps() || conversation.chooses_steps()
            }),
            Command::SendInBackground => reachable && choosing && self.message_box.typed_any(),
            Command::SendAndNew => reachable && thread.is_some() && !editing && self.message_box.typed_any(),
            Command::Back => !self.starting() && self.step_to(true).is_some(),
            Command::Forward => !self.starting() && self.step_to(false).is_some(),
            Command::Jump(row) => !self.starting() && self.list.nth_thread(row, self.shown_id()).is_some(),
            // The list's own, which [`List::works`] answers for.
            _ => false,
        }
    }

    /// Whether the thread shown has views to show beside it, whatever has the keys.
    fn has_views(&self) -> bool {
        self.reachable() && matches!(*self.shown, PageContents::Thread(_))
    }

    fn has_changes(&self) -> bool {
        self.has_views() && !self.alone()
    }

    /// Whether the list answers for the command and runs it: its own commands, while it has the keys.
    fn lists(&self, command: Command) -> bool {
        let own = keys::entry_of(command).place == CommandPlace::List
            || matches!(command, Command::Threads | Command::Jump(_));
        self.place() == CommandPlace::List && own
    }

    /// Whether a command of the page gives the page the keys back before it runs from the list.
    fn leaves_the_list(&self, command: Command) -> bool {
        let stays =
            matches!(command, Command::ThreadsColumn | Command::DetailsColumn | Command::Settings | Command::Focus(_));
        let either = keys::entry_of(command).place == CommandPlace::PageOrList;
        self.over.column() == Some(Column::Threads) && either && !self.lists(command) && !stays
    }

    fn panes_have_the_screen(&self) -> bool {
        self.over.is_none() || self.over.column() == Some(Column::Threads)
    }

    /// The pane across that edge of the one that has the keys, and past the panes' own edge the column on that side:
    /// the projects list, which shows for it, and the details, which take the keys only where a row of theirs does
    /// something.
    fn focus_to(&self, toward: PaneDirection) -> Option<Focus> {
        if !self.over.is_none() {
            return match (self.over.column(), toward) {
                (Some(Column::Threads), PaneDirection::Right) if !self.list.asks_the_user() => {
                    Some(Focus::Panes(PaneDirection::Left))
                }
                (Some(Column::Details), PaneDirection::Left) => Some(Focus::Panes(PaneDirection::Right)),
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

    fn starts_alone(&self) -> Option<Machine> {
        if self.starting() || matches!(self.keys_in(), Some(Companion::Terminal(_))) {
            return None;
        }
        let offers = |machine: &Machine| {
            self.up(*machine) && self.offered(*machine).is_some_and(|offered| offered.scratch.is_some())
        };
        let offering: Vec<Machine> = self.machines.all().into_iter().filter(offers).collect();
        let first = [Machine::HERE, self.on].into_iter().find(|machine| offering.contains(machine));
        first.or(if let [only] = offering[..] { Some(only) } else { None })
    }

    /// A thread without a project is one whose project is its daemon's scratch folder.
    fn alone(&self) -> bool {
        let offered = self.offered(self.on);
        let Some(scratch) = offered.as_ref().and_then(|offered| offered.scratch.as_deref()) else { return false };
        match &*self.shown {
            PageContents::Thread(conversation) => {
                let project = self.list.on(self.on).project(conversation.borrow().thread().project);
                project.is_some_and(|project| project.folder == scratch)
            }
            PageContents::New(new) => new.folder == scratch,
        }
    }

    fn run(&mut self, app: &App, command: Command) {
        let owner = keys::entry_of(command).owner;
        if owner == Owner::Screen {
            return self.run_unmoved(app, command);
        }
        if self.leaves_the_list(command) {
            self.reveal(app);
        }
        match owner {
            Owner::Shell => self.shell_run(app, command),
            owner => self.act(app, owner, |feature, cx| feature.run(app, command, cx)),
        }
    }

    fn run_unmoved(&mut self, app: &App, command: Command) {
        if self.lists(command) {
            let (folder, agent, project) = self.here();
            let here = self.list_here(&folder, agent.as_deref(), project);
            let chosen = self.list.run(app, command, &here);
            return self.list_chose(app, chosen);
        }
        if self.leaves_the_list(command) {
            self.reveal(app);
        }
        match command {
            Command::Palette => self.show_search(app, DialogKind::Search),
            Command::Keys => self.show_search(app, DialogKind::Keys),
            Command::Threads => self.show_list(app),
            Command::ThreadsColumn => self.toggle_column(app, Column::Threads),
            Command::DetailsColumn => self.toggle_column(app, Column::Details),
            Command::Settings => self.open_settings(app, None),
            // The list's own, run from the palette on a page: the list shows, and runs it.
            Command::AddProject => {
                self.show_list(app);
                self.run(app, command);
            }
            Command::ThreadActionsCurrent => {
                if let Some(thread) = self.shown_id() {
                    self.show_list(app);
                    if self.list.mark(thread) {
                        self.run(app, Command::ThreadActions);
                        self.acting = self.list.asks_the_user();
                    }
                }
            }
            Command::NewLocal => self.new_in_project(app),
            Command::NewWithoutProject => {
                if let Some(machine) = self.starts_alone() {
                    self.ask_daemon(machine, ClientMessage::NoProject, PendingRequest::NoProject);
                }
            }
            Command::Changes if self.panes.shows(Companion::Changes) => self.close_companion(app, Companion::Changes),
            Command::Terminal if !self.companions.terminals().is_empty() => self.hide_terminals(app),
            Command::Changes => {
                if self.shown_id().is_some() && self.reachable() {
                    self.engage(app, Companion::Changes);
                    self.open_companion(app, Companion::Changes);
                }
            }
            Command::Terminal => self.show_terminals(app),
            Command::TerminalNew => self.open_terminal(app, self.next_terminal()),
            Command::PullRequest => {
                if let Some(id) = self.current_pull_request() {
                    match self.panes.shows(Companion::PullRequest(id)) {
                        true => self.close_companion(app, Companion::PullRequest(id)),
                        false => self.open_pull_request(app, id),
                    }
                }
            }
            Command::SplitRight => self.split(app, Axis::Across),
            Command::SplitDown => self.split(app, Axis::Down),
            Command::ClosePane => {
                if let Some(companion) = self.keys_in() {
                    self.close_companion(app, companion);
                }
            }
            Command::ResizePane(toward) => {
                let (middle, height) = self.panes_room(app);
                if self.panes.resize(toward, RESIZE_STEP, middle, height) {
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
            Command::TerminalClose => self.close_terminal(app),
            Command::TerminalScroll(scroll) => {
                if let Some(page) = self.terminal_with_keys() {
                    page.scroll(scroll);
                }
            }
            Command::Rewind => self.cover(app, DialogKind::Rewind),
            Command::SideChat => {
                let text = self.message_box.text();
                self.start_side_chat(app, &text);
            }
            Command::AddToChat => self.add_to_chat(app),
            Command::Agents => self.cover(app, DialogKind::Agents),
            Command::PreviousAgents => {
                self.previous_agents = if self.previous_open() { None } else { self.shown_id() };
                self.draw(app);
            }
            Command::Model => self.show_models(app, false),
            Command::Effort => self.show_models(app, true),
            Command::Mode => self.show_modes(app),
            Command::Find => match self.keys_in() {
                Some(Companion::File(id)) => {
                    if let Some(pane) = self.companions.file_mut(id) {
                        pane.find(app);
                    }
                    self.draw_companion(app, Companion::File(id));
                }
                _ => self.open_find(app, None, None),
            },
            Command::SettleCurrent => {
                let chosen = self.shown_id().and_then(|id| self.list.settle(id));
                self.list_chose(app, chosen);
            }
            Command::Git => self.show_actions(app),
            Command::Worktree => {
                self.choice.toggle(&self.message_box.message);
                self.refresh(app);
            }
            Command::Project => self.show_project_picker(app),
            Command::Host => self.show_run_context(app),
            Command::Branch => self.show_branch_picker(app),
            Command::CycleHost => {
                let machines = self.run_on();
                let at = machines.iter().position(|(machine, _)| *machine == self.on).unwrap_or_default();
                if let Some((machine, folder)) = machines.into_iter().cycle().nth(at + 1) {
                    self.move_new(app, machine, folder);
                }
            }
            Command::Issues => self.show_issues(app, Issues::show),
            Command::Image => Self::clip(app),
            Command::Links => {
                let PageContents::Thread(conversation) = &*self.shown else { return };
                let mut conversation = conversation.borrow_mut();
                let (was, began) = (conversation.chooses_links(), conversation.choose_links(app));
                drop(conversation);
                if !was && !began {
                    self.note("No reply here names a file or a web address.".to_owned());
                }
                self.refresh(app);
            }
            Command::Steps => {
                let Some(conversation) = self.keyed_conversation() else { return };
                conversation.borrow_mut().choose_steps(app);
                self.refresh(app);
                self.draw_companions(app);
            }
            Command::EditQueued => {
                let PageContents::Thread(conversation) = &*self.shown else { return };
                let text = conversation.borrow_mut().edit_next(app, self.message_box.text());
                if let Some(text) = text {
                    self.message_box.message.set_text(comments::typed(&text));
                    self.refresh(app);
                }
            }
            Command::SendNow => self.send_now(app),
            Command::Queue => {
                let text = self.message_box.text();
                self.send_typed(app, &text, SendMode::Queued);
            }
            Command::SendAndNew | Command::SendInBackground => {
                let text = self.message_box.text();
                self.send_typed(app, &text, SendMode::ThenNew);
            }
            Command::Back | Command::Forward => {
                if let Some(to) = self.step_to(command == Command::Back) {
                    self.stepping = Some(to);
                    self.open(app, self.history[to]);
                }
            }
            Command::Jump(row) => {
                if let Some(thread) = self.list.nth_thread(row, self.shown_id()) {
                    self.open(app, thread);
                }
            }
            // The list's own, which it runs while it shows.
            _ => {}
        }
    }

    /// The layout's, which is the shell's own.
    fn shell_works(&self, _app: &App, command: Command) -> bool {
        match command {
            Command::NextPane | Command::PreviousPane | Command::ZoomPane => {
                self.panes_have_the_screen() && !self.panes.companions().is_empty()
            }
            _ => false,
        }
    }

    fn shell_run(&mut self, app: &App, command: Command) {
        match command {
            Command::NextPane | Command::PreviousPane => {
                if self.panes.step(command == Command::PreviousPane) {
                    self.reveal(app);
                }
            }
            Command::ZoomPane => {
                self.panes.zoom();
                self.reveal(app);
            }
            _ => {}
        }
    }

    /// The word the page names the command's key by, as what the page shows of the command's owner says.
    fn names(&self, app: &App, command: Command) -> Option<&'static str> {
        let owner = keys::entry_of(command).owner;
        self.reading(owner, Seat::Page, |feature, model| feature.hint(app, command, model)).flatten()
    }

    fn model(&self) -> Model<'_> {
        Model::new(&self.daemons, self.on, self.shown_id(), true)
    }

    /// A side chat's whose pane has the keys, and else the page's, with the machine of its thread.
    fn conversation_with_keys(&self) -> Option<(Rc<RefCell<Conversation>>, Machine)> {
        match self.keys_in() {
            Some(Companion::Child(id)) if self.is_side_chat_pane(id) => {
                self.child(id).map(|shown| (shown.clone(), id.machine))
            }
            _ => self.page_conversation().map(|shown| (shown, self.on)),
        }
    }

    fn page_conversation(&self) -> Option<Rc<RefCell<Conversation>>> {
        match &*self.shown {
            PageContents::Thread(conversation) => Some(conversation.clone()),
            PageContents::New(_) => None,
        }
    }

    /// The feature that answers for `owner`'s commands, as the keys or the page have them.
    fn instance(&self, owner: Owner, seat: Seat) -> Option<Instance> {
        Some(match owner {
            Owner::Screen | Owner::Shell => return None,
            Owner::Conversation => Instance::Conversation(Rc::downgrade(&match seat {
                Seat::Keys => self.conversation_with_keys()?.0,
                Seat::Page => self.page_conversation()?,
            })),
            Owner::List => Instance::List,
            Owner::MessageBox => Instance::MessageBox,
            Owner::Dialog(kind) => Instance::Dialog(kind),
            Owner::Pane => Instance::Pane(self.companions.opened(self.keys_in()?)?),
        })
    }

    /// The machine of the thread the feature acts on, and the pane it shows in. `None` once it is gone.
    fn placing(&self, instance: &Instance) -> Option<(Machine, Option<Companion>)> {
        match instance {
            Instance::Conversation(conversation) => {
                let conversation = conversation.upgrade()?;
                if self.page_conversation().is_some_and(|page| Rc::ptr_eq(&page, &conversation)) {
                    return Some((self.on, None));
                }
                let mut children = self.children_shown();
                let (id, _) = children.find(|(_, child)| Rc::ptr_eq(child, &conversation))?;
                Some((id.machine, Some(Companion::Child(id))))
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

    /// A feature on the page has the keys beneath the list or a dialog, as the page has them again once that goes.
    fn has_keys(&self, instance: &Instance) -> bool {
        let keys = self.page_keys();
        match instance {
            Instance::Conversation(conversation) => {
                let Some(conversation) = conversation.upgrade() else { return false };
                let keyed = match keys {
                    Some(Pane::Thread) => self.page_conversation(),
                    Some(Pane::Companion(Companion::Child(id))) => self.child(id).cloned(),
                    _ => None,
                };
                keyed.is_some_and(|keyed| Rc::ptr_eq(&keyed, &conversation))
            }
            Instance::Pane(opened) => {
                keys == Some(Pane::Companion(opened.companion))
                    && self.companions.opened(opened.companion) == Some(*opened)
            }
            Instance::List => self.place() == CommandPlace::List,
            Instance::MessageBox => keys == Some(Pane::Thread),
            Instance::Dialog(kind) => self.over.dialog == Some(*kind),
        }
    }

    /// Where the page's keys are, beneath the list or a dialog; `None` while the details have them.
    fn page_keys(&self) -> Option<Pane> {
        (self.over.beneath != Some(Column::Details)).then(|| self.panes.keys())
    }

    /// `None` where the owner is not there to answer: a conversation not shown, or a pane without the keys.
    fn reading<R>(&self, owner: Owner, seat: Seat, read: impl FnOnce(&dyn Feature, &Model) -> R) -> Option<R> {
        let instance = self.instance(owner, seat)?;
        let (on, _) = self.placing(&instance)?;
        let model = Model::new(&self.daemons, on, self.shown_id(), self.has_keys(&instance));
        match &instance {
            Instance::Conversation(conversation) => Some(read(&*conversation.upgrade()?.borrow(), &model)),
            Instance::Pane(opened) => self.companions.there(*opened)?.feature().map(|feature| read(feature, &model)),
            Instance::List => Some(read(&self.list, &model)),
            Instance::MessageBox => Some(read(&self.message_box, &model)),
            Instance::Dialog(kind) => self.dialogs.borrow().get(*kind).feature().map(|feature| read(feature, &model)),
        }
    }

    /// Runs a command in the feature that answers for `owner` where the keys are.
    fn act(&mut self, app: &App, owner: Owner, act: impl FnOnce(&mut dyn Feature, &mut dyn Context)) {
        if let Some(instance) = self.instance(owner, Seat::Keys) {
            self.act_in(app, &instance, act);
        }
    }

    /// Lends the feature a context, carries out what it asked of the screen, and draws it again.
    fn act_in(
        &mut self,
        app: &App,
        instance: &Instance,
        act: impl FnOnce(&mut dyn Feature, &mut dyn Context),
    ) -> Reached {
        let Some((on, pane)) = self.placing(instance) else { return Reached::Gone };
        let (shown, has_keys) = (self.shown_id(), self.has_keys(instance));
        let mut cx = Lent::new(Model::new(&self.daemons, on, shown, has_keys));
        let acted = match instance {
            Instance::Conversation(conversation) => {
                conversation.upgrade().map(|conversation| act(&mut *conversation.borrow_mut(), &mut cx)).is_some()
            }
            Instance::Pane(opened) => {
                let feature = self.companions.there_mut(*opened).and_then(|pane| pane.feature_mut());
                feature.map(|feature| act(feature, &mut cx)).is_some()
            }
            Instance::List => {
                act(&mut self.list, &mut cx);
                true
            }
            Instance::MessageBox => {
                act(&mut self.message_box, &mut cx);
                true
            }
            Instance::Dialog(kind) => {
                let mut dialogs = self.dialogs.borrow_mut();
                dialogs.get_mut(*kind).feature_mut().map(|feature| act(feature, &mut cx)).is_some()
            }
        };
        let asks = cx.done();
        self.carry_out(app, instance, asks);
        if !acted {
            return Reached::NotAFeature;
        }
        self.draw_again(app, instance, pane);
        Reached::Acted
    }

    /// What the feature itself shows, and the page's bar and keys, which name what it can do.
    fn draw_again(&mut self, app: &App, instance: &Instance, pane: Option<Companion>) {
        match instance {
            Instance::List => self.list_changed(app),
            Instance::Dialog(kind) => self.draw_if(app, *kind),
            Instance::Conversation(_) | Instance::Pane(_) | Instance::MessageBox => {
                self.refresh(app);
                if let Some(pane) = pane {
                    self.draw_companion(app, pane);
                }
            }
        }
    }

    /// `from` is the feature that asked.
    fn carry_out(&mut self, app: &App, from: &Instance, asks: Vec<Ask>) {
        for ask in asks {
            match ask {
                Ask::Close => match from {
                    Instance::Dialog(kind) if self.over.dialog == Some(*kind) => self.put_away(app),
                    Instance::Pane(opened) if self.companions.opened(opened.companion) == Some(*opened) => {
                        self.close_companion(app, opened.companion);
                    }
                    _ => {}
                },
                Ask::Cover(kind) => self.cover(app, kind),
                Ask::Show(id) => {
                    if let Some(thread) = self.daemons.copy(id) {
                        self.show_thread(app, id.machine, thread);
                    }
                }
                Ask::Note(note) => {
                    self.note(note);
                    self.refresh(app);
                }
                Ask::Typed => self.follow_box(app, false),
                Ask::Hear(ticket, machine) => {
                    self.asked.insert(ticket, PendingRequest::Heard { by: from.clone(), from: machine });
                }
            }
        }
    }

    /// Gives what came back under `ticket` to the feature `by` that asked, wherever the keys are.
    fn heard_by(
        &mut self,
        app: &App,
        by: &Instance,
        ticket: Ticket,
        machine: Machine,
        answer: feature::Answer,
    ) -> Reached {
        self.act_in(app, by, |feature, cx| feature.heard(app, ticket, machine, answer, cx))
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

    fn clip(app: &App) {
        app.read_clipboard_as(&attach::CLIPBOARD_IMAGES, |cx, outcome| {
            let _ = cx.app().proxy().send(Clipped(outcome));
        });
    }

    fn clipped(&mut self, app: &App, outcome: ClipboardOutcome) {
        if let Err(why) = self.message_box.clipped(outcome) {
            self.note(why);
        }
        self.refresh(app);
    }

    /// Says whether it attached the text, or what it named, in place of typing it in.
    fn paste(&mut self, app: &App, text: &str) -> bool {
        if self.editing().is_some() {
            return false;
        }
        // A terminal's paste carries only text, so with an image on the clipboard some send an empty paste.
        if text.is_empty() {
            Self::clip(app);
            return true;
        }
        match self.message_box.paste(text, self.home.as_deref()) {
            Ok(false) => return false,
            Ok(true) => {}
            Err(why) => self.note(why),
        }
        self.refresh(app);
        true
    }

    fn recall(&mut self, direction: Direction) -> bool {
        let Some(id) = self.shown_id() else { return false };
        let PageContents::Thread(conversation) = &*self.shown else { return false };
        if !self.message_box.recall(id, conversation, direction) {
            return false;
        }
        self.follow_menu(false);
        true
    }

    fn follow_box(&mut self, app: &App, edited: bool) {
        self.follow_menu(edited);
        self.refresh(app);
    }

    fn follow_menu(&mut self, edited: bool) {
        let context = self.menu_context();
        let (daemons, on) = (&self.daemons, self.on);
        self.message_box.follow_menu(edited, context, |ask| daemons.send(on, ask), |ask| daemons.request(on, ask));
    }

    fn menu_context(&self) -> Option<menu::MenuContext> {
        if !self.reachable() || self.starting() {
            return None;
        }
        let chooses = self.selection().is_some();
        Some(match &*self.shown {
            PageContents::Thread(conversation) => {
                let conversation = conversation.borrow();
                let thread = conversation.thread();
                let at_rest = thread.running_turn.is_none() && thread.state() != ThreadState::Working;
                let compacts = at_rest && !thread.items.is_empty();
                let (agent, folder) = (Some(thread.agent.clone()), thread.folder.clone());
                drop(thread);
                drop(conversation);
                menu::MenuContext { agent, folder, chooses, compacts, side_chats: self.side_chats() }
            }
            PageContents::New(new) => {
                let agent = self.new_agent(self.on, new);
                menu::MenuContext { agent, folder: new.folder.clone(), chooses, compacts: false, side_chats: false }
            }
        })
    }

    fn follow_typed(&self, app: &App) {
        let page = match &*self.shown {
            PageContents::Thread(conversation) => Some(conversation),
            PageContents::New(_) => None,
        };
        let panes = self.companions.children().values().filter(|pane| pane.is_side_chat());
        let panes = panes.filter_map(|pane| Some((pane.conversation()?, &pane.writing)));
        self.message_box.follow_typed(app, page, panes);
    }

    fn refresh(&self, app: &App) {
        let theme = app.theme();
        self.apply_theme(app);
        self.follow_typed(app);
        let width = usize::from(self.room.width());
        let (title, project, branch, agent, state, (scrolls, away), queue) = match &*self.shown {
            PageContents::Thread(conversation) => {
                let conversation = conversation.borrow();
                let thread = conversation.thread();
                let state = match ThreadStanding::of(&thread) {
                    _ if self.rewinding_shown() => REWINDING,
                    // The count of commands beside it says so in full.
                    ThreadStanding::Running => "",
                    stands => stands.word(&theme).0,
                };
                let state = state.to_owned();
                let project = self.list.on(self.on).project(thread.project);
                let (project, agent) = (project.map(|project| project.title.clone()), thread.agent.clone());
                let (title, branch) =
                    (self.list.titled(self.on, &thread), branch_shown(app, thread.head.as_ref(), thread.worktree));
                let badge = issues::badge(&thread.issues);
                let pulls = thread.shown_pull_requests().iter().map(|link| pull_request_named(link, &theme));
                let branch = [branch, one_line(app, &badge)].into_iter().chain(pulls);
                let branch = branch.filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ");
                let scrolled = (conversation.scrolls(), conversation.away_from_end());
                let queue = Queue { editing: conversation.editing().is_some(), held: thread.holds_queue() };
                (title, project, branch, agent, state, scrolled, queue)
            }
            PageContents::New(new) => {
                let state = if new.starting().is_some() { "starting" } else { "idle" }.to_owned();
                let project = self.list.project_in(self.on, &new.folder).map(|project| project.title.clone());
                let agent = self.new_agent(self.on, new).unwrap_or_default();
                let nothing = (false, false);
                (String::new(), project, String::new(), agent, state, nothing, Queue::default())
            }
        };
        let alone = self.alone();
        let project = if alone { Some(NO_PROJECT.to_owned()) } else { project };
        let terminals = match &*self.shown {
            PageContents::Thread(conversation) => conversation.borrow().thread().terminals.len(),
            PageContents::New(_) => 0,
        };
        let commands = match &*self.shown {
            PageContents::Thread(conversation) => conversation.borrow().thread().commands_running(),
            PageContents::New(_) => 0,
        };
        let among_steps = match &*self.shown {
            PageContents::Thread(conversation) => {
                let conversation = conversation.borrow();
                conversation.steps_hints().or_else(|| conversation.links_hints())
            }
            PageContents::New(_) => None,
        };
        let status_color = match (&*self.shown, self.daemons.down(self.on).is_some()) {
            (_, true) => theme.warning,
            (PageContents::Thread(conversation), false) if !self.rewinding_shown() => {
                ThreadStanding::of(&conversation.borrow().thread()).word(&theme).1
            }
            _ => theme.muted,
        };
        let status = match self.daemons.down(self.on) {
            Some(disconnected) => down_word(&disconnected).to_owned(),
            None => {
                let running = Some(running_badge(0, commands, false)).filter(|running| !running.is_empty());
                let terminal = match terminals {
                    0 => None,
                    1 => Some("terminal open".to_owned()),
                    terminals => Some(format!("{terminals} terminals open")),
                };
                let state = Some(state).filter(|state| !state.is_empty());
                [state, running, terminal].into_iter().flatten().collect::<Vec<_>>().join(" · ")
            }
        };
        let status = match self.machines.several() {
            true => format!("on {} · {status}", one_line(app, &self.machines.name(self.on))),
            false => status,
        };
        let margins = usize::from(LEFT + RIGHT);
        let status = cut_end(app, &status, width.saturating_sub(margins));
        let agent = self.offered(self.on).map_or_else(|| agent.clone(), |offered| offered.name_of(&agent).to_owned());
        let (title, agent) = (one_line(app, &title), one_line(app, &agent));
        let title = if title.is_empty() { "new thread" } else { &title };
        let project = one_line(app, &project.unwrap_or_default());
        // The bar's margins, and a gap before the status.
        let room = width.saturating_sub(margins + 2 + columns(app, &status));
        let (title, rest) = bar(app, title, &project, &branch, &agent, room);
        // An empty title would still take a column of the bar, which the status may need.
        self.title.visible(!title.is_empty() || !rest.is_empty());
        self.title.set_text(vec![title.fg(theme.foreground).bold(), rest.into()]);
        self.status.fg(status_color).set_text(status);
        self.detailed.set(self.say_details(app));
        let session = !self.detailed.get() && self.say_session(app, width);
        let about = self.about_daemon(app);
        let reachable = self.reachable();
        let choosing = self.to_start();
        let worktree = choosing && self.choice.is_on() && self.offers_workspace();
        let naming = choosing && self.choice.has_keyboard();
        let Queue { editing, held } = queue;
        let subagent = self.subagent_parent().is_some();
        let takes = matches!(*self.shown, PageContents::New(_)) || self.shown_allows(Action::Send);
        let sends = reachable && !naming && !self.rewinding_shown() && takes && !self.unplaced();
        let resumes = held && self.message_box.text().trim().is_empty() && !self.message_box.carries();
        let sendable = self.message_box.typed_any();
        let on_button = keys::COMMANDS.iter().filter(|entry| entry.placed == Placed::Button);
        let halts = on_button.map(|entry| entry.command).find(|command| self.names(app, *command).is_some());
        let primary = match halts {
            Some(command) if !sendable && !editing => PrimaryAction::Halt(command),
            _ if sends && editing => PrimaryAction::Save,
            _ if sends && resumes => PrimaryAction::Resume,
            _ if sends && sendable && !self.starting() => PrimaryAction::Send,
            _ => PrimaryAction::Idle,
        };
        let bindings = self.keys.borrow();
        let works = |command| self.works(app, command);
        let named = |command: Command, word: &'static str| bindings.hint(command, word, works);
        let cue = [
            (sends && editing).then(|| Hint::own("enter", "save")),
            (reachable && editing).then(|| Hint::own("esc", "cancel")),
            subagent.then(|| Hint::own("enter", "open parent")),
            naming.then(|| Hint::own("tab", "message")),
            (worktree && !naming).then(|| Hint::own("tab", "branch")),
        ];
        let quit = Hint::own("ctrl+c", "quit");
        // The page names no command's key here: the keys view lists every command's, and the cue its own.
        let hints = [
            (sends && !editing).then(|| Hint::own("enter", if resumes { "resume" } else { "send" })),
            (reachable && editing).then(|| Hint::own("ctrl+x", "remove")),
            away.then(|| Hint::own("ctrl+end", "latest")),
            self.message_box.unattaches(editing).then(|| Hint::own("backspace", "unattach")),
            Some(quit.clone()),
            (!naming && !subagent).then(|| Hint::own("shift+enter", "new line")),
            scrolls.then(|| Hint::own("pgup pgdn", "scroll")),
        ];
        // As T3 Code offers its project picker below the headline of a thread without one.
        let aside = match () {
            () if alone => named(Command::Project, "choose a project"),
            () if choosing => named(Command::NewWithoutProject, "start without a project"),
            () => None,
        };
        let project_key = bindings.key_of(Command::Project, works).and_then(|key| keys::key_named(&key));
        let threads_key = bindings.key_of(Command::Threads, works);
        let agents_key = bindings.key_of(Command::Agents, works);
        drop(bindings);
        let menu = self.message_box.menu_shown();
        let untaken = |hint: &Hint| menu.is_none_or(|menu| !menu.takes(&hint.key));
        let finding = self.find.is_open() && self.shown_id().is_some();
        let (hints, cue): (Vec<Hint>, Vec<Hint>) = match (among_steps, finding) {
            (Some(cue), _) => (cue.iter().cloned().chain([quit]).collect(), cue),
            (None, true) => {
                let scroll = scrolls.then(|| Hint::own("pgup pgdn", "scroll"));
                let cue =
                    vec![Hint::own("enter", "next"), Hint::own("shift+enter", "previous"), Hint::own("esc", "close")];
                (cue.iter().cloned().chain(scroll).chain([quit]).collect(), cue)
            }
            (None, false) => {
                let cue: Vec<Hint> = cue.into_iter().flatten().filter(untaken).collect();
                let menu = self.message_box.menu_hints().iter().cloned();
                (menu.chain(cue.iter().cloned()).chain(hints.into_iter().flatten().filter(untaken)).collect(), cue)
            }
        };
        if let PageContents::Thread(conversation) = &*self.shown {
            self.find.show_count(app, conversation.borrow().found());
        }
        let (hints, cue, aside) = match self.over.column() {
            _ if self.over.is_none() && self.keys_in().is_none() => (hints, cue, aside),
            Some(Column::Details) => (details::HINTS.to_vec(), details::HINTS.to_vec(), None),
            _ => (Vec::new(), Vec::new(), None),
        };
        let width = usize::from(self.lane.width());
        let room = width.saturating_sub(margins);
        let (asks, chooses) = self.asks(app, room);
        self.asks.set_text(asks);
        let chooses = chooses.zip(project_key);
        self.asks_keys.show(vec![keys_line::Line::keyed(chooses.into_iter().collect())]);
        self.aside.set_text(self.aside_keys.beside(app, &Vec::from_iter(aside), room));
        // The box's sides, which the strip's words keep to as well.
        self.say_composer(app, primary, usize::from(self.lane.width().saturating_sub(BLOCK_SIDES)));
        if let PageContents::Thread(conversation) = &*self.shown
            && subagent
        {
            let conversation = conversation.borrow();
            let thread = conversation.thread();
            let model = thread.selection.as_ref().and_then(|selection| selection.model.as_ref());
            let model = model.map(|model| self.daemons.models().name(self.on, &thread.agent, model));
            let lead = format!("{} · {}", one_line(app, model.as_deref().unwrap_or("default model")), ran(&thread));
            // The box's border and margins, and a gap before the words at the row's end.
            let room = width.saturating_sub(5 + columns(app, RUNS_ALONE));
            self.subagent_lead.set_text(cut_end(app, &lead, room));
        }
        self.named.take(hints);
        // The row's margins, less the column its words begin with.
        let cue = self.named.beside(app, &cue, width.saturating_sub(margins - 2));
        let cued = !keys_line::plain(&cue).is_empty();
        self.cue.set_text(cue);
        let others = self.list.asking_besides(self.shown_id());
        // As T3 Code's thread says its side chat waits: one whose pane is not on screen asks nowhere to be seen.
        let side_chats = self.shown_id().map(|shown| self.list.side_chats(shown)).unwrap_or_default();
        let asking = |(id, summary): &(ThreadAt, &ThreadSummary)| {
            summary.state == ThreadState::Asking && self.laid.area(Pane::Companion(Companion::Child(*id))).is_none()
        };
        let side_chats = side_chats.iter().filter(|chat| asking(chat)).count();
        // Under a dialog, the key reaches no page.
        let reached = |key: Option<String>| {
            let key = key.filter(|_| self.over.dialog.is_none());
            key.map(|key| format!(" · {key}")).unwrap_or_default()
        };
        let (threads_key, agents_key) = (reached(threads_key), reached(agents_key));
        let says = match (side_chats, others) {
            (0, 0) => Vec::new(),
            (1, _) => vec![format!("a side chat is asking{agents_key}"), "a side chat is asking".to_owned()],
            (0, 1) => vec![format!("another thread is asking{threads_key}"), "another thread is asking".to_owned()],
            (0, others) => {
                vec![format!("{others} other threads are asking{threads_key}"), format!("{others} others are asking")]
            }
            (chats, _) => vec![format!("{chats} side chats are asking{agents_key}"), format!("{chats} side chats ask")],
        };
        let said = says.into_iter().find(|said| columns(app, said) <= width.saturating_sub(margins));
        let notice = said.is_some();
        self.others.set_text(said.unwrap_or_default());
        self.lay_out(app, about.as_deref(), notice, cued, session);
        if !self.companions.terminals().is_empty() {
            let (around, drawing) = (self.pane_surroundings(), self.drawing(app));
            for page in self.companions.terminals().values() {
                page.draw_around(app, &around, &drawing);
            }
        }
    }

    fn say_session(&self, app: &App, width: usize) -> bool {
        let said = self.session_says(app, width);
        let says = !said.is_empty();
        self.limits.visible(says).set_text(said.clone());
        *self.session_said.borrow_mut() = said;
        says
    }

    /// Says whether the details said all the session row would, so the row is drawn only where they did not and the
    /// limits stay in view.
    fn say_details(&self, app: &App) -> bool {
        if self.columns.details == 0 {
            return false;
        }
        let conversation = match &*self.shown {
            PageContents::Thread(conversation) => Some(conversation.borrow()),
            PageContents::New(_) => None,
        };
        let thread = conversation.as_ref().map(|conversation| conversation.thread());
        let offered = self.offered(self.on);
        let said = details::DetailsContent {
            thread: thread.as_deref(),
            runs_on: self.runs_on(app).map(|runs_on| (runs_on.model_and_options(), runs_on.mode)),
            agents: self.agents_of().map(|(_, agents)| agents).unwrap_or_default(),
            accounts: self
                .shown_agent()
                .zip(offered.as_ref())
                .map(|(agent, offered)| offered.provider_accounts(&agent))
                .unwrap_or_default(),
            now: (self.now)(),
            turn: self.turn,
            previous_open: self.previous_open(),
            panes: self.panes_said(),
        };
        self.details.draw(app, &said)
    }

    /// Whatever has the keys, so that the rows stay as they are under a view that takes them.
    fn panes_said(&self) -> Vec<details::PaneEntry> {
        let views = self.has_views();
        let rows = [
            (Command::SplitRight, "New pane", self.panes.shows(Companion::Launcher), views),
            (Command::Changes, "Changes", self.panes.shows(Companion::Changes), self.has_changes()),
            (Command::Terminal, "Terminal", !self.companions.terminals().is_empty(), views),
        ];
        let bindings = self.keys.borrow();
        let said = rows.into_iter().filter(|row| row.3).map(|(command, name, open, _)| details::PaneEntry {
            name,
            command,
            key: bindings.key_of(command, |other| other == command),
            open,
        });
        said.collect()
    }

    fn session_says(&self, app: &App, width: usize) -> SessionLine {
        let PageContents::Thread(conversation) = &*self.shown else { return Vec::new() };
        let conversation = conversation.borrow();
        let thread = conversation.thread();
        let theme = app.theme();
        let said = limits::text(&thread.limits, (self.now)(), &theme);
        let said = limits::with_context(said, thread.context, &theme);
        session(app, &said, width.saturating_sub(usize::from(LEFT + RIGHT)))
            .map(|form| form.0.clone())
            .unwrap_or_default()
    }

    /// The footer, the strip, and the details all take it from here, so they cannot differ.
    fn runs_on(&self, app: &App) -> Option<RunSettings> {
        let shown = |part: Option<&str>| part.map(|part| cut_end(app, &one_line(app, part), SETTING_MOST));
        let listed = self.shown_agent().and_then(|agent| self.daemons.models().list(self.on, &agent));
        let listed = listed.as_ref();
        let default = || match listed? {
            ModelList::Listed { models, default, .. } => {
                models.iter().find(|model| Some(&model.id) == default.as_ref()).map(|model| model.name.as_str())
            }
            ModelList::Unavailable { .. } => None,
        };
        fn name<'a>(listed: Option<&'a ModelList>, id: &'a str) -> &'a str {
            listed.and_then(|listed| listed.model(id)).map_or(id, |model| &model.name)
        }
        let chosen = |Selection { model, mode, plan, options }: Selection, reported: Option<&str>| {
            let mode = chooser::mode_name(mode);
            let mode = if plan { format!("{mode} · {}", chooser::PLAN) } else { mode.to_owned() };
            let id = model.as_deref().or(reported);
            let model = shown(id.map(|id| name(listed, id))).or_else(|| shown(default())).unwrap_or_default();
            // Until the model's options are listed, only options chosen otherwise than their default can be named.
            let values: Vec<&OptionValue> = match listed.map_or(&[][..], |listed| listed.options_of(id)) {
                [] => options.values().filter(|value| !value.default).collect(),
                offered => offered
                    .iter()
                    .enumerate()
                    .filter_map(|(at, option)| {
                        let value =
                            options.get(&option.id).or_else(|| option.values.iter().find(|value| value.default));
                        value.filter(|value| at == 0 || !value.default)
                    })
                    .collect(),
            };
            let options = values.into_iter().filter_map(|value| shown(Some(&value.label)));
            RunSettings { model, options: options.filter(|option| !option.is_empty()).collect(), mode }
        };
        match &*self.shown {
            PageContents::Thread(conversation) => {
                let conversation = conversation.borrow();
                let thread = conversation.thread();
                Some(match self.selection() {
                    Some(mut selection) => {
                        // A message sent in the mode the thread runs in goes to the program's session as it is, which
                        // the program may have moved into another mode by itself.
                        let held = thread.selection.as_ref().map(|held| (held.mode, held.plan));
                        if held == Some((selection.mode, selection.plan)) {
                            match (thread.settings.runtime_mode, thread.settings.plan) {
                                (Some(mode), _) => (selection.mode, selection.plan) = (mode, false),
                                (None, plan) => selection.plan |= plan,
                            }
                        }
                        chosen(selection, thread.settings.model.as_deref())
                    }
                    None => {
                        let (model, mode) = (thread.settings.model.as_deref(), thread.settings.mode.as_deref());
                        let (model, mode) = (
                            shown(model.map(|id| name(listed, id))).unwrap_or_default(),
                            shown(mode).unwrap_or_default(),
                        );
                        RunSettings { model, options: Vec::new(), mode }
                    }
                })
            }
            PageContents::New(_) => Some(chosen(self.selection()?, None)),
        }
    }

    fn say_composer(&self, app: &App, primary: PrimaryAction, room: usize) {
        let runs_on = self.runs_on(app);
        let bindings = self.keys.borrow();
        let works = |command| self.works(app, command);
        let key = |command| bindings.key_of(command, works).and_then(|key| keys::key_named(&key));
        let label = |text: &str, color, lead, key, gives_way| {
            let style = Style::new().fg(color);
            (!text.is_empty()).then(|| Label { text: one_line(app, text), style, lead, key, gives_way })
        };
        let theme = app.theme();
        let new = match &*self.shown {
            PageContents::New(new) => Some(new),
            PageContents::Thread(_) => None,
        };
        let mut left = Vec::new();
        if let Some(RunSettings { model, options, mode }) = &runs_on {
            left.extend(label(model, theme.foreground, "", key(Command::Model), 0));
            let effort = key(Command::Effort).or_else(|| key(Command::Model));
            left.extend(label(&options.join(" · "), theme.muted, " · ", effort, 2));
            if new.is_none() {
                left.extend(label(mode, theme.muted, " · ", key(Command::Mode), 3));
            }
        }
        let pressed = match primary {
            PrimaryAction::Halt(command) => key(command),
            PrimaryAction::Idle => None,
            PrimaryAction::Save | PrimaryAction::Resume | PrimaryAction::Send => keys::key_named("enter"),
        };
        let fill = if matches!(primary, PrimaryAction::Halt(_)) { theme.error } else { theme.accent };
        // The theme keeps the accent and the error color legible on the page, so the page's color is legible on them.
        let ink = theme::painted(&theme).background;
        // A send that cannot go yet is the same button faded into the box, at the opacity T3 Code gives it.
        let shown = |color| {
            if primary == PrimaryAction::Idle { theme::mixed(theme.input_bg, color, IDLE_BUTTON) } else { color }
        };
        let style = Style::new().fg(shown(ink)).bg(shown(fill));
        let text = format!(" {} ", primary_word(primary));
        let button = Label { text, style, lead: "", key: pressed, gives_way: 0 };
        self.footer.show(app, left, vec![button], room);
        let Some(new) = new.filter(|new| !new.folder.is_empty()) else { return };
        let host = key(Command::Host);
        let shows_machine = self.on != Machine::HERE || self.run_on().len() > 1;
        let (mut left, mut right) = (Vec::new(), Vec::new());
        if shows_machine {
            left.extend(label(&self.machines.name(self.on), theme.muted, "", host, 0));
        }
        if self.offers_workspace() {
            let worktree = self.choice.is_on();
            let workspace = if worktree { chooser::NEW_WORKTREE } else { chooser::CURRENT_CHECKOUT };
            let chooses = host.or_else(|| key(Command::Worktree));
            left.extend(label(workspace, theme.muted, STRIP_LEAD, chooses, 2));
            if let Some(branch) = self.strip_branch(app, new) {
                right.extend(label(&branch, theme.muted, STRIP_LEAD, key(Command::Branch), 3));
            }
        }
        if let Some(RunSettings { mode, .. }) = &runs_on {
            right.extend(label(mode, theme.muted, STRIP_LEAD, key(Command::Mode), 1));
        }
        self.strip.show(app, left, right, room);
    }

    fn head_of(&self, new: &UnstartedThread) -> Option<GitStanding> {
        self.daemons.head(self.on, &new.folder)
    }

    fn shown_folder(&self) -> Option<String> {
        let PageContents::New(new) = &*self.shown else { return None };
        (!new.folder.is_empty()).then(|| new.folder.clone())
    }

    fn branches_of(&self, new: &UnstartedThread) -> Option<BranchList> {
        self.daemons.branches(self.on, &new.folder)
    }

    fn ask_branches(&mut self) {
        let Some(folder) = self.shown_folder().filter(|_| !self.alone()) else { return };
        self.daemons.ask_branches(self.on, folder);
    }

    /// None, until the daemon has listed the branches, stands for the commit the folder is at.
    fn base_of(&self, new: &UnstartedThread) -> Option<String> {
        if let Some(base) = &new.base {
            return Some(base.clone());
        }
        let Some(BranchList::Listed { branches }) = self.branches_of(new) else { return None };
        let found =
            branches.iter().find(|branch| branch.default).or_else(|| branches.iter().find(|branch| branch.current));
        found.map(|branch| branch.name.clone())
    }

    fn switching_of(&self, new: &UnstartedThread) -> Option<String> {
        self.daemons.switching(self.on, &new.folder)
    }

    fn strip_branch(&self, app: &App, new: &UnstartedThread) -> Option<String> {
        let Some(GitStanding::At(head)) = self.head_of(new) else { return None };
        if self.choice.is_on() {
            let from = self.base_of(new).unwrap_or_else(|| branch_shown(app, Some(&head), false));
            return Some(format!("From {from}"));
        }
        Some(self.switching_of(new).unwrap_or_else(|| branch_shown(app, Some(&head), false)))
    }

    /// A thread waits while its folder moves to another branch, which would change under it, and in a new worktree
    /// until its base branch is known, without which it would start from the folder's commit. A folder outside any
    /// repository is the daemon's to refuse.
    fn start_waits(&self, app: &App) -> Option<String> {
        let PageContents::New(new) = &*self.shown else { return None };
        if let Some(branch) = self.switching_of(new) {
            return Some(still_switching(&branch));
        }
        let unknown = matches!(self.head_of(new), None | Some(GitStanding::At(_)));
        if self.choice.wanted().is_none() || !unknown || self.base_of(new).is_some() {
            return None;
        }
        Some(match self.branches_of(new) {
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

    fn picks_branch(&self) -> bool {
        let PageContents::New(new) = &*self.shown else { return false };
        let in_repository = matches!(self.head_of(new), Some(GitStanding::At(_)));
        self.offers_workspace() && in_repository && self.switching_of(new).is_none()
    }

    fn show_branch_picker(&mut self, app: &App) {
        let PageContents::New(new) = &*self.shown else { return };
        let base = self.choice.is_on();
        let chosen = match (base, self.head_of(new)) {
            (true, _) => self.base_of(new),
            (false, Some(GitStanding::At(Head::Branch(branch)))) => Some(branch),
            (false, _) => None,
        };
        self.cover(app, DialogKind::Branches);
        self.dialogs.borrow_mut().branches.show(base, chosen);
        self.ask_branches();
        self.draw_over(app);
    }

    /// The strip names the branch as `shown` until the daemon has answered.
    fn switch_folder(&mut self, app: &App, branch: String, shown: String, create: bool) {
        self.reveal(app);
        let Some(folder) = self.shown_folder() else { return };
        self.daemons.switch(self.on, folder, branch, shown, create);
        self.refresh(app);
    }

    /// A new worktree already chosen stays offered where the daemon later says there is no repository, and goes with
    /// the first message for the daemon to refuse, rather than start the thread in the folder unasked.
    fn offers_workspace(&self) -> bool {
        let PageContents::New(new) = &*self.shown else { return false };
        let outside = self.head_of(new) == Some(GitStanding::Outside);
        !new.folder.is_empty() && !self.alone() && (!outside || self.choice.is_on())
    }

    fn ask_head(&mut self) {
        let PageContents::New(new) = &*self.shown else { return };
        if new.folder.is_empty() || self.alone() {
            return;
        }
        self.daemons.ask_head(self.on, new.folder.clone());
    }

    fn look_at_head(&mut self) {
        if self.daemons.head_unasked() && self.page_shows() {
            self.ask_head();
        }
    }

    fn run_on(&self) -> Vec<(Machine, String)> {
        let PageContents::New(new) = &*self.shown else { return Vec::new() };
        if new.folder.is_empty() {
            return Vec::new();
        }
        let mut machines: Vec<(Machine, String)> = match self.alone() {
            true => {
                let scratch = |machine| Some((machine, self.offered(machine)?.scratch.clone()?));
                self.machines.all().into_iter().filter(|machine| self.up(*machine)).filter_map(scratch).collect()
            }
            false => self.list.group_folders(self.on, &new.folder),
        };
        machines.retain(|(machine, _)| *machine != self.on);
        machines.push((self.on, new.folder.clone()));
        let name = |machine: Machine| self.machines.name(machine).to_lowercase();
        machines.sort_by_key(|(machine, _)| (*machine != Machine::HERE, name(*machine)));
        machines
    }

    fn show_run_context(&mut self, app: &App) {
        let machines = self.run_on().into_iter().map(|(machine, _)| (machine, self.machines.name(machine).to_owned()));
        let (machines, on) = (machines.collect(), self.on);
        let worktree = self.offers_workspace().then(|| self.choice.is_on());
        self.cover_with_chooser(app, None, ChooserSubject::RunOn { machines, on, worktree });
    }

    /// The project the new thread shown is in, which is none while it has no folder.
    fn new_project(&self) -> Option<ProjectAt> {
        let PageContents::New(new) = &*self.shown else { return None };
        self.list.project_in(self.on, &new.folder).map(|project| ProjectAt::new(self.on, project.id))
    }

    /// With no project to choose, the headline adds one, as T3 Code's does.
    fn show_project_picker(&mut self, app: &App) {
        if !projects::any_to_choose(&self.list.pickable(self.on, None)) {
            return self.run(app, Command::AddProject);
        }
        self.cover(app, DialogKind::Projects);
        self.dialogs.borrow_mut().projects.show();
        self.draw_over(app);
    }

    /// What was typed stays in the box, as T3 Code moves a draft.
    fn move_new(&mut self, app: &App, machine: Machine, folder: String) {
        let PageContents::New(UnstartedThread { folder: from, .. }) = &*self.shown else { return };
        if (machine, &folder) == (self.on, from) || self.starting() {
            return;
        }
        let runs = |agent: &String| self.offered(machine).is_some_and(|offered| offered.agent_names.contains(agent));
        let PageContents::New(new) = &*self.shown else { return };
        let named = new.named.clone().filter(runs);
        let choice = new.choice.clone().filter(|_| named.is_some());
        let carried = new.carried.clone().filter(|carried| runs(&carried.0));
        if let PageContentsMut::New(new) = self.shown.parts() {
            (new.folder, new.named, new.choice, new.carried, new.base) = (folder, named, choice, carried, None);
        }
        // A place chosen by hand no longer follows the default one.
        self.homing = false;
        // The menu's commands are the old daemon's, offered in its folder.
        self.message_box.menu.forget();
        self.on = machine;
        self.ask_models();
        self.ask_head();
        self.redraw(app);
    }

    fn count_running(&mut self, app: &App) {
        for (_, conversation) in self.children_shown() {
            conversation.borrow().tick(app);
        }
        let PageContents::Thread(conversation) = &*self.shown else { return };
        let conversation = conversation.clone();
        let conversation = conversation.borrow();
        if conversation.thread().tasks.iter().all(|task| task.ended.is_some() || task.started.is_none()) {
            return;
        }
        conversation.tick(app);
        drop(conversation);
        if self.over.dialog == Some(DialogKind::Agents) {
            self.draw_over(app);
        } else if self.page_shows() && self.say_details(app) != self.detailed.get() {
            self.refresh(app);
        }
    }

    /// Changes only the turning marks: those in the list without drawing its rows again, and the details' by drawing
    /// them again only while they show one.
    fn spin(&mut self, app: &App) {
        self.turn = self.turn.wrapping_add(1);
        if self.threads_show() {
            self.list.spin(self.turn);
        }
        if self.details.spins() && self.page_shows() && self.say_details(app) != self.detailed.get() {
            self.refresh(app);
        }
    }

    /// Leaves the rest of the page as it is, unless the session row appears or disappears, which changes how the page
    /// shares its rows.
    fn age(&self, app: &App) {
        if !self.page_shows() {
            return;
        }
        if self.say_details(app) != self.detailed.get() {
            return self.refresh(app);
        }
        if self.detailed.get() || !self.session_room.get() {
            return;
        }
        let width = usize::from(self.room.width());
        let said = self.session_says(app, width);
        let before = self.session_said.borrow().clone();
        if said == before {
            return;
        }
        if said.is_empty() == before.is_empty() {
            self.say_session(app, width);
        } else {
            self.refresh(app);
        }
    }

    fn about_daemon(&self, app: &App) -> Option<String> {
        let link = match self.daemons.down(self.on) {
            Some(disconnected) => Some(down_said(app, &disconnected)),
            None if !self.reachable() => Some("Catching up with the daemon; nothing is sent until then.".to_owned()),
            None => None,
        };
        let kept =
            self.message_box.kept_said(|command| self.keys.borrow().key_of(command, |other| self.works(app, other)));
        let about: Vec<String> =
            link.into_iter().chain(self.list.not_listed(app)).chain(self.notes.iter().cloned()).chain(kept).collect();
        (!about.is_empty()).then(|| about.join("\n"))
    }

    fn reachable(&self) -> bool {
        self.daemons.up(self.on) && self.shown_id().is_none_or(|id| self.daemons.follows(id))
    }

    fn up(&self, machine: Machine) -> bool {
        self.daemons.up(machine)
    }

    fn lay_out(&self, app: &App, about: Option<&str>, notice: bool, cue: bool, session: bool) {
        let (width, height) = self.room.size();
        let room = usize::from(width).saturating_sub(usize::from(LEFT + RIGHT));
        let refusal = about.map(|about| (about, wrapped(app, about, room)));
        let conversation = match &*self.shown {
            PageContents::Thread(conversation) => Some(conversation),
            PageContents::New(_) => None,
        };
        let inside = self.lane.width().saturating_sub(BLOCK_SIDES);
        let words = conversation.is_some_and(|conversation| conversation.borrow().takes_words());
        let typed = self.message_box.rows_wanted(app, inside, words);
        let subagent = self.subagent_parent().is_some();
        let tray = u16::from(!subagent && self.message_box.carries() && self.editing().is_none());
        let rows = |count: usize| u16::try_from(count).unwrap_or(u16::MAX);
        // While the menu shows, what asks neither shows nor answers, since its keys must be seen to act. The menu takes
        // no key while find is open, so it does not show then.
        let menu = if self.find.is_open() { 0 } else { self.message_box.menu.wants() };
        let wants = page::WantedRows {
            session,
            request: conversation.filter(|_| menu == 0).and_then(|conversation| conversation.borrow().wants(app)),
            refusal: refusal.as_ref().map_or(0, |(_, lines)| rows(lines.len())),
            notice,
            cue,
            choice: match conversation {
                None => u16::from(self.choice.is_on() && self.offers_workspace()),
                Some(_) if self.find.is_open() => find::ROWS,
                Some(_) => 0,
            },
            message: if subagent { 1 } else { typed + tray },
            footer: !subagent,
        };
        let covered = self.thread_covered();
        let given = if covered { page::over_companion(height) } else { page::share(height, wants) };
        self.session_room.set(page::has_room_for_session(given));
        self.bar.height(given.bar).visible(given.bar > 0);
        self.session.height(given.session).visible(given.session > 0);
        let refusal = refusal.map(|(refusal, _)| wrapped_within(app, refusal, room, usize::from(given.refusal)));
        self.refusal.set_text(refusal.unwrap_or_default().join("\n"));
        self.refusal_row.height(given.refusal).visible(given.refusal > 0);
        let unplaced = self.unplaced();
        let stripped = conversation.is_none() && !unplaced && given.message > 0 && given.conversation >= STRIP_ROWS;
        let strip = if stripped { STRIP_ROWS } else { 0 };
        let (body, below) = match conversation {
            Some(_) => (given.conversation + given.gap + given.line + given.glance + given.keys, 0),
            None => around_box(given.conversation - strip),
        };
        self.body.height(body);
        self.hero.visible(conversation.is_none() && given.conversation - strip >= HERO_ROWS);
        self.strip.view.height(strip).visible(strip > 0);
        self.below.height(below).visible(below > 0);
        // Covered, the conversation keeps the rows it had, which it has again once it shows.
        if let Some(conversation) = conversation.filter(|_| !covered) {
            conversation.borrow_mut().fit(app, given);
        }
        self.body.visible(!covered);
        self.foot.visible(!covered);
        self.others_row.height(given.notice).visible(given.notice > 0);
        self.cue_row.height(given.cue).visible(given.cue > 0);
        self.choice.lay_out(app, if conversation.is_none() { given.choice } else { 0 });
        self.find.lay_out(app, if conversation.is_some() { given.choice } else { 0 });
        let composer = if given.message > 0 { given.message + page::BOX_ROWS + given.footer } else { 0 };
        let over = height.saturating_sub(given.bar + composer + strip + below);
        let menu = if composer > 0 && over > menu::AROUND { menu.min(over - menu::AROUND) } else { 0 };
        self.message_box.lay_out_menu(app, menu, composer + strip + below);
        let shows = !subagent && !unplaced;
        self.message_box.lay_out(app, inside, given.message, tray, shows, given.footer);
        self.subagent_bar.visible(subagent);
        self.footer.view.height(given.footer).visible(given.footer > 0);
        self.composer.visible(given.message > 0 && !unplaced);
        // A hidden widget loses the keyboard, so the message box is given it again whenever it should have it.
        let naming = self.choice.has_keyboard();
        let takes = !naming && !self.find.is_open() && !subagent && !unplaced;
        let keys = self.over.is_none() && self.keys_in().is_none();
        if given.message > 0 && keys && !self.message_box.is_focused() && takes {
            self.message_box.focus();
        }
    }

    fn shown_id(&self) -> Option<ThreadAt> {
        match &*self.shown {
            PageContents::Thread(conversation) => Some(ThreadAt::new(self.on, conversation.borrow().thread().id)),
            PageContents::New(_) => None,
        }
    }

    fn previous_open(&self) -> bool {
        self.previous_agents.is_some_and(|thread| Some(thread) == self.shown_id())
    }

    fn shown_summary(&self) -> Option<&ThreadSummary> {
        self.list.summary(self.shown_id()?)
    }

    /// `None` until its pane has its thread, and once its thread is gone.
    fn child(&self, id: ThreadAt) -> Option<&Rc<RefCell<Conversation>>> {
        self.companions.children().get(&id).and_then(ChildPane::conversation)
    }

    /// Those of the children's panes that have their thread.
    fn children_shown(&self) -> impl Iterator<Item = (ThreadAt, &Rc<RefCell<Conversation>>)> {
        self.companions.conversations()
    }

    /// A child's whose pane has the keys, and else the thread shown's.
    fn keyed_conversation(&self) -> Option<Rc<RefCell<Conversation>>> {
        match (self.panes.keys(), &*self.shown) {
            (Pane::Companion(Companion::Child(id)), _) => self.child(id).cloned(),
            (_, PageContents::Thread(conversation)) => Some(conversation.clone()),
            (_, PageContents::New(_)) => None,
        }
    }

    fn conversation_of(&self, id: ThreadAt) -> Option<Rc<RefCell<Conversation>>> {
        match &*self.shown {
            PageContents::Thread(conversation) if self.shown_id() == Some(id) => Some(conversation.clone()),
            _ => None,
        }
    }

    fn to_start(&self) -> bool {
        matches!(&*self.shown, PageContents::New(new) if new.starting().is_none() && !new.folder.is_empty())
    }

    fn unplaced(&self) -> bool {
        matches!(&*self.shown, PageContents::New(new) if new.folder.is_empty())
    }

    /// With the columns that choose another project, which are the project's name or the words asking for one.
    fn asks(&self, app: &App, room: usize) -> (Vec<Span<'static>>, Option<Range<usize>>) {
        let PageContents::New(new) = &*self.shown else { return (Vec::new(), None) };
        let project = self.list.project_in(self.on, &new.folder).map(|project| one_line(app, &project.title));
        let asks = match project {
            _ if self.alone() => "What should we work on?",
            _ if new.folder.is_empty() && self.homing && self.unlisted() => "",
            _ if new.folder.is_empty() => {
                let asks = cut_end(app, "Add a project to start", room);
                let chooses = 0..columns(app, &asks);
                return (vec![asks.into()], Some(chooses));
            }
            Some(project) if columns(app, &format!("{BUILD_IN}{project}?")) <= room => {
                let chooses = columns(app, BUILD_IN)..columns(app, &format!("{BUILD_IN}{project}"));
                return (vec![BUILD_IN.into(), project.bold(), "?".into()], Some(chooses));
            }
            _ => "What should we build?",
        };
        (vec![cut_end(app, asks, room).into()], None)
    }

    fn starting(&self) -> bool {
        self.shown.starting().is_some()
    }

    /// Held, where the page cannot be left.
    fn show_thread(&mut self, app: &App, machine: Machine, thread: ThreadCopy) {
        let id = ThreadAt::new(machine, thread.read().id);
        let Some(leave) = self.shown.leave() else {
            return self.show_child(app, id);
        };
        let reachable = self.daemons.follows(id);
        let children = self.children_on(machine);
        // A conversation of its own, so that a request of the thread before cannot pass for one of this thread's, nor
        // its answer keys act here early.
        let conversation = Conversation::new(
            app,
            &self.room,
            thread,
            reachable,
            children,
            &self.clicks,
            self.now.clone(),
            self.clipboard.clone(),
            self.visibility.chosen(),
        );
        self.leave_for(app, leave, machine, PageContents::Thread(conversation));
    }

    /// Whether the page was left for `shown`, which it is not while a new thread on it is starting.
    #[must_use = "what follows showing a page must not run where the page was not left"]
    fn show_page(&mut self, app: &App, machine: Machine, shown: PageContents) -> bool {
        let Some(leave) = self.shown.leave() else { return false };
        self.leave_for(app, leave, machine, shown);
        true
    }

    fn leave_for(&mut self, app: &App, leave: LeavePermit, machine: Machine, shown: PageContents) {
        self.homing = false;
        let listed = self.over.column() == Some(Column::Threads);
        let edited = match &*self.shown {
            PageContents::Thread(conversation) => conversation.borrow_mut().end_edit(app),
            PageContents::New(_) => None,
        };
        let typed = self.message_box.take(edited, std::mem::take(&mut self.notes));
        self.body.clear();
        let draft = match &shown {
            PageContents::Thread(conversation) => {
                let conversation = conversation.borrow();
                self.body.add(&conversation.view);
                let thread = conversation.thread();
                self.message_box.draft_of(ThreadAt::new(machine, thread.id), thread.started_by)
            }
            PageContents::New(_) => {
                self.choice.reset();
                self.body.add(&self.hero);
                None
            }
        };
        let left_on = self.on;
        match self.replace_shown(app, leave, machine, shown) {
            PageContents::Thread(left) => {
                let left = left.borrow();
                let left = left.thread();
                self.message_box.park(ThreadAt::new(left_on, left.id), left.started_by, typed);
            }
            // Nothing else keeps a new thread's page, so what was typed on it is kept here.
            PageContents::New(new)
                if !typed.text.is_empty() || !typed.files.is_empty() || !typed.contexts.is_empty() =>
            {
                let (agent, folder) = (self.new_agent(left_on, &new), new.folder);
                let place = self.place_of(app, left_on, &folder, agent.as_deref());
                let whose = format!("a new thread in {place}, which was not started");
                self.message_box.keep(KeptMessage {
                    text: typed.text,
                    files: typed.files,
                    contexts: typed.contexts,
                    whose,
                });
            }
            PageContents::New(_) => {}
        }
        let Draft { text, files, contexts, notes, edit } = draft.unwrap_or_default();
        self.notes = notes;
        let text = match edit {
            Some(edit) => self.edit_again(app, edit, text),
            None => text,
        };
        self.message_box.put_back(text, files, contexts);
        self.follow_menu(false);
        self.ask_head();
        self.reveal(app);
        if let Some(chat) = self.side_chat_wanted.take()
            && self.side_chat_parent(chat) == self.shown_id()
        {
            self.open_beside(app, chat);
        }
        self.follow_shown(app);
        self.find_waiting(app);
        let went_on = self.onward.take_if(|onward| matches!(onward, PageMoveOn::Listed(_)));
        if listed && went_on == Some(PageMoveOn::Listed(self.shown_id())) {
            self.cover_column(app, Column::Threads);
        }
    }

    fn keep_draft(&mut self, id: ThreadAt, text: String) {
        let started_by = self.daemons.thread(id).and_then(|thread| thread.started_by);
        self.message_box.keep_draft(id, started_by, text);
    }

    fn show_list(&mut self, app: &App) {
        let (folder, agent, project) = self.here();
        self.list.choose(&self.list_here(&folder, agent.as_deref(), project));
        self.cover_column(app, Column::Threads);
    }

    fn frame(&mut self, app: &App) {
        let (width, height) = app.size();
        let listing = self.over.beneath == Some(Column::Threads);
        self.columns = self.share(app, self.panes.zoomed());
        if self.over.column() == Some(Column::Details) && self.columns.details == 0 {
            return self.reveal(app);
        }
        self.laid = frame::lay_out(&self.panes, self.columns.middle, height);
        let beside = self.columns.threads > 0;
        let thread = self.laid.area(Pane::Thread).unwrap_or_default();
        self.room.set(thread.width, height);
        self.fit_lane();
        // A companion that covers the thread's pane leaves it its bar and its session row.
        let page_height = if self.thread_covered() { Length::from(thread.height) } else { Length::Auto };
        self.page.grow(0.0).width(thread.width).height(page_height);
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
        self.details.view.width(self.columns.details).visible(self.columns.details > 0);
        self.threads.set(if beside { self.columns.threads } else { width }, height);
        self.list.set_column(beside);
        self.list.view.width(self.threads.width()).visible(beside || listing);
        self.main.visible(beside || !listing);
        self.popup.fit(app, width, height);
        self.popup.view.visible(self.over.dialog.is_some());
        self.list.popup.fit(app, width, height);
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
            listing: self.over.beneath == Some(Column::Threads),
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

    fn fit_lane(&self) {
        let (page, height) = self.room.size();
        let (before, lane) = frame::lane(page, matches!(*self.shown, PageContents::New(_)));
        self.lane.set(lane, height);
        for view in [&self.find.view, &self.foot, &self.hero] {
            view.margin_edge(Edge::Left, before).width(lane);
        }
    }

    fn toggle_column(&mut self, app: &App, column: Column) {
        let columns = |shared: Columns| match column {
            Column::Threads => shared.threads,
            Column::Details => shared.details,
        };
        let (were, shows) = (columns(self.columns), self.interface.toggle(column));
        self.frame(app);
        let said = (columns(self.columns) == were).then(|| column_said(column, shows));
        self.notes.retain(|note| *note != column_said(column, !shows));
        match (self.over.column(), said) {
            (Some(Column::Threads), Some(said)) => self.list.say(said),
            (Some(Column::Threads), None) => self.list.unsay(),
            (_, Some(said)) => self.note(said),
            (_, None) => {}
        }
        self.draw(app);
    }

    fn page_shows(&self) -> bool {
        match self.over.beneath {
            None | Some(Column::Details) => true,
            Some(Column::Threads) => self.columns.threads > 0,
        }
    }

    fn threads_show(&self) -> bool {
        self.columns.threads > 0 || self.over.beneath == Some(Column::Threads)
    }

    fn draw_threads(&mut self, app: &App) {
        if !self.threads_show() {
            return;
        }
        let (folder, agent, project) = self.here();
        let here = self.list_here(&folder, agent.as_deref(), project);
        self.list.draw(app, &here);
    }

    /// Only the conversation whose pane has the keys shows, and none under a dialog, so that the answer keys act only on
    /// a request seen where they are pressed.
    fn tell_showing(&self, app: &App) {
        let keys = self.over.is_none().then(|| self.panes.keys());
        if let PageContents::Thread(conversation) = &*self.shown {
            conversation.borrow_mut().set_showing(app, keys == Some(Pane::Thread));
        }
        for (id, pane) in self.companions.children().iter().filter(|(_, pane)| pane.is_side_chat()) {
            if let Some(conversation) = pane.conversation() {
                conversation.borrow_mut().set_showing(app, keys == Some(Pane::Companion(Companion::Child(*id))));
            }
        }
    }

    /// The dialog shows over what showed, the column with the keys staying beneath it.
    fn cover(&mut self, app: &App, kind: DialogKind) {
        match self.over.dialog.take() {
            Some(shown) => self.hide(shown),
            None if self.over.beneath == Some(Column::Threads) => self.list.hide(),
            None => {}
        }
        self.put_up(app, kind);
    }

    fn put_up(&mut self, app: &App, kind: DialogKind) {
        self.acting = false;
        self.over.dialog = Some(kind);
        self.tell_showing(app);
        app.blur();
        self.ask_models();
        self.frame(app);
        self.draw_threads(app);
        self.refresh(app);
        self.draw_companions(app);
        // Shown, and given the keyboard, once it covers the page.
        self.lend(app, kind, |dialogs, around| dialogs.get_mut(kind).shown(app, around));
    }

    /// The column has the keys, and whatever showed over the page goes.
    fn cover_column(&mut self, app: &App, column: Column) {
        self.acting = false;
        let dialog = self.over.dialog.take();
        let beneath = self.over.beneath.replace(column);
        self.tell_showing(app);
        if let Some(dialog) = dialog {
            self.hide(dialog);
        }
        // A column a dialog showed over keeps its place as it gets the keys back.
        if let Some(beneath) = beneath.filter(|beneath| dialog.is_none() || *beneath != column) {
            self.hide_column(beneath);
        }
        app.blur();
        if column == Column::Threads {
            let (folder, agent, project) = self.here();
            let here = self.list_here(&folder, agent.as_deref(), project);
            self.list.show(&here);
        }
        self.ask_models();
        self.frame(app);
        self.draw_threads(app);
        self.refresh(app);
        self.draw_companions(app);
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
        self.done(app, kind, done);
        took
    }

    fn done(&mut self, app: &App, kind: DialogKind, done: DialogOutcome) {
        match done {
            DialogOutcome::Passed | DialogOutcome::Took => {}
            DialogOutcome::Draw => self.draw_if(app, kind),
            DialogOutcome::Close => self.put_away(app),
            DialogOutcome::Settings(said) => {
                self.back_to_settings(app);
                if let Some(said) = said {
                    self.dialogs.borrow_mut().settings.tell(said);
                }
            }
            DialogOutcome::List => self.show_list(app),
            DialogOutcome::Open(thread) => self.open(app, thread),
            DialogOutcome::OpenBeside(thread) => self.open_beside(app, thread),
            DialogOutcome::Found { thread, find } => {
                self.find_after = find.map(|(query, item)| (thread, query, item));
                self.open(app, thread);
                self.find_waiting(app);
            }
            DialogOutcome::New { machine, folder, text } => {
                let (_, agent, _) = self.here();
                let new = self.new_from_here(machine, agent, folder);
                if self.show_page(app, machine, PageContents::New(new))
                    && let Some(text) = text
                {
                    self.message_box.message.set_text(&text);
                    self.follow_box(app, false);
                }
            }
            DialogOutcome::Run(command) => {
                self.put_away(app);
                // A command runs where the palette was opened, in the list or else on the page, but one that works
                // anywhere runs over the view the palette covered.
                let anywhere = keys::entry_of(command).place == CommandPlace::Anywhere;
                if self.over.past_the_list() && !anywhere {
                    self.reveal(app);
                }
                if self.works(app, command) {
                    self.run(app, command);
                }
            }
            DialogOutcome::OpenSettings(section) => {
                self.put_away(app);
                if self.over.past_the_list() {
                    self.reveal(app);
                }
                if self.works(app, Command::Settings) {
                    self.open_settings(app, Some(section));
                }
            }
            DialogOutcome::Take { agent, selection, part } => {
                self.take_choice(agent, selection, part);
                self.reveal(app);
            }
            DialogOutcome::Pick { agent, selection } => {
                self.take_choice(agent, selection, Part::Model);
                self.refresh(app);
            }
            DialogOutcome::RunOn(machine) => {
                self.reveal(app);
                if let Some((machine, folder)) = self.run_on().into_iter().find(|(listed, _)| *listed == machine) {
                    self.move_new(app, machine, folder);
                }
            }
            DialogOutcome::Worktree(worktree) => {
                self.reveal(app);
                if self.choice.is_on() != worktree && self.works(app, Command::Worktree) {
                    self.run(app, Command::Worktree);
                }
            }
            DialogOutcome::MoveTo(project) => {
                self.reveal(app);
                if let Some(folder) =
                    self.list.on(project.machine).project(project.id).map(|found| found.folder.clone())
                {
                    self.move_new(app, project.machine, folder);
                }
            }
            DialogOutcome::Base(branch) => {
                if let PageContentsMut::New(new) = self.shown.parts() {
                    new.base = Some(branch);
                }
                self.reveal(app);
            }
            DialogOutcome::Switch { branch, shown, create } => self.switch_folder(app, branch, shown, create),
            DialogOutcome::Rewind { thread, message, files, prompt } => {
                let id = ThreadAt::new(self.on, thread);
                if self.reachable() && self.daemons.rewind(id, message, files, prompt) {
                    let late = app.set_timeout(REWIND_WITHIN, move |cx| {
                        let _ = cx.app().proxy().send(RewindLate(id, message));
                    });
                    self.rewinding.insert((id, message), late);
                }
                self.reveal(app);
            }
            DialogOutcome::Act(act) => self.settings_act(app, act),
            DialogOutcome::Apart(apart) => self.show_apart(app, apart),
        }
    }

    fn open_settings(&mut self, app: &App, at: Option<Section>) {
        let from_list = self.over.column() == Some(Column::Threads);
        self.dialogs.borrow_mut().settings.open(at.unwrap_or(Section::General), from_list);
        self.cover(app, DialogKind::Settings);
        if let Some(section) = at {
            self.drive(app, DialogKind::Settings, |dialogs, _| {
                let chosen = dialogs.settings.enter(section);
                dialogs.settings.chose(chosen)
            });
        }
    }

    fn back_to_settings(&mut self, app: &App) {
        if self.over.column() == Some(Column::Threads) && !self.dialogs.borrow().settings.opened_from_list() {
            self.reveal(app);
        }
        self.cover(app, DialogKind::Settings);
    }

    fn project_settings(&mut self, app: &App, id: ProjectAt) {
        self.open_settings(app, Some(Section::Projects));
        self.dialogs.borrow_mut().settings.choose(Act::Project(id));
        self.settings_act(app, Act::Project(id));
    }

    fn show_apart(&mut self, app: &App, apart: SeparatePage) {
        match apart {
            SeparatePage::Keys => self.show_search(app, DialogKind::Keys),
            SeparatePage::Schedules => self.cover(app, DialogKind::Schedules),
            SeparatePage::Linear => self.show_issues(app, Issues::show_key),
            SeparatePage::Machines => {
                let asked = self.dialogs.borrow_mut().machines.open();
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

    fn settings_act(&mut self, app: &App, act: Act) {
        match act {
            Act::Notify(mode) => {
                if let Some(refused) = self.notifications.choose(app, mode) {
                    self.dialogs.borrow_mut().settings.tell(refused);
                }
            }
            Act::Mode(mode) => {
                let on = self.on;
                if !self.daemons.set_default_mode(on, mode) {
                    self.dialogs.borrow_mut().settings.tell("Not changed, as the daemon could not be reached.");
                }
            }
            Act::Theme(choice) => {
                self.look.choose(app, choice);
                self.retheme(app);
            }
            Act::Visibility(visibility) => {
                self.visibility.choose(visibility);
                let children = self.children_shown().map(|(_, conversation)| conversation);
                let shown = match &*self.shown {
                    PageContents::Thread(conversation) => Some(conversation),
                    PageContents::New(_) => None,
                };
                for conversation in shown.into_iter().chain(children) {
                    conversation.borrow_mut().set_visibility(app, visibility);
                }
            }
            Act::EveryProject(every) => {
                self.interface.list_every_project(every);
                self.list.list_every_project(every);
                self.list_changed(app);
            }
            Act::Accounts => self.cover(app, DialogKind::Accounts),
            Act::Writer => self.cover(app, DialogKind::Writer),
            Act::Project(project) => self.show_defaults(app, project),
            Act::Setup(project) => self.show_setup(app, project),
            Act::Remove(project) => {
                if !self.remove_project(app, project) {
                    self.dialogs.borrow_mut().settings.tell("Not removed, as the daemon could not be reached.");
                }
            }
        }
        self.draw_over(app);
    }

    fn machine_named(&self, app: &App, machine: Machine) -> Option<String> {
        self.machines.several().then(|| one_line(app, &self.machines.name(machine)))
    }

    fn show_issues(&mut self, app: &App, show: fn(&mut Issues) -> issues::IssuesRequest) {
        let asked = {
            let mut dialogs = self.dialogs.borrow_mut();
            dialogs.issues.open_on(self.on);
            show(&mut dialogs.issues)
        };
        self.cover(app, DialogKind::Issues);
        self.drive(app, DialogKind::Issues, |dialogs, around| dialogs.issues.asked(Some(asked), around));
    }

    fn machines_listed(
        &mut self,
        app: &App,
        gone: Vec<Gone>,
        members: &[Member],
        dialed_at: &[SocketAddr],
        codes: &[UnusedCode],
    ) {
        for gone in gone {
            self.forget_machine(app, gone);
        }
        if let PageContents::Thread(conversation) = &*self.shown {
            conversation.borrow_mut().set_children(app, self.children());
        }
        for (id, conversation) in self.children_shown() {
            conversation.borrow_mut().set_children(app, self.children_on(id.machine));
        }
        let listed = self.dialogs.borrow_mut().machines.listed(members.to_vec(), dialed_at.to_vec(), codes.to_vec());
        if let Some(machines_page::MachinesPageChoice::Ask(asks)) = listed {
            for asked in asks {
                let ticket = self.daemons.ask_machines(asked.clone());
                let by = Instance::Dialog(DialogKind::Machines);
                self.asked.insert(ticket, PendingRequest::Heard { by, from: None });
                self.dialogs.borrow_mut().machines.sent(asked, ticket);
            }
        }
        self.redraw(app);
    }

    /// Of a machine the group no longer has.
    fn forget_machine(&mut self, app: &App, Gone { machine, disconnected, dropped }: Gone) {
        let why = one_line(app, &disconnected.reason);
        self.disconnect(app, machine, &disconnected, dropped);
        let shown = self.shown_id().filter(|id| id.machine == machine);
        let others = self.daemons.held_on(machine).into_iter().map(|id| ThreadAt::new(machine, id));
        let mut held: Vec<ThreadAt> = others.filter(|id| Some(*id) != shown).collect();
        held.extend(shown);
        for id in held {
            self.let_go(app, id, why.clone());
        }
        self.list.forget(app, machine, self.shown_id());
        if self.on == machine {
            let (listing, machines) =
                (self.over.column() == Some(Column::Threads), self.over.dialog == Some(DialogKind::Machines));
            let (named, carried) = match &*self.shown {
                PageContents::New(new) => (new.named.clone(), new.carried.clone()),
                PageContents::Thread(_) => (None, None),
            };
            if self.show_home(app, None, named, carried) {
                self.find_home(app);
                if machines {
                    self.cover(app, DialogKind::Machines);
                } else if listing {
                    self.show_list(app);
                }
            }
        }
        self.daemons.forget(machine);
        self.dialogs.borrow_mut().schedules.forget_machine(machine);
        self.wanted.take_if(|id| id.machine == machine);
        self.message_box.forget_machine(machine);
        self.find_after.take_if(|(id, ..)| id.machine == machine);
        self.rewinding.retain(|(id, _), timer| {
            let kept = id.machine != machine;
            if !kept {
                app.cancel_timer(*timer);
            }
            kept
        });
        let kept_through = self.history.iter().take(self.history_at + 1).filter(|id| id.machine != machine).count();
        self.history.retain(|id| id.machine != machine);
        (self.history_at, self.stepping) = (kept_through.saturating_sub(1), None);
    }

    fn show_setup(&mut self, app: &App, id: ProjectAt) {
        let Some(project) = self.list.on(id.machine).project(id.id).filter(|_| self.up(id.machine)).cloned() else {
            self.dialogs.borrow_mut().settings.tell("Not opened, as the daemon could not be reached.");
            return;
        };
        let name = self.list.project_named(app, id).map(|(title, on)| format!("{title}{on}")).unwrap_or_default();
        self.cover(app, DialogKind::Setup);
        self.dialogs.borrow_mut().setup.show(app, id, &project, &name);
    }

    fn choosing(&self) -> Option<(Selection, String)> {
        let chooses = self.reachable() && !self.starting();
        Some((self.selection().filter(|_| chooses)?, self.shown_agent()?))
    }

    fn show_models(&mut self, app: &App, effort: bool) {
        let Some((selection, agent)) = self.choosing() else { return };
        let (agents, reported) = match &*self.shown {
            PageContents::Thread(conversation) => {
                let reported = conversation.borrow().thread().settings.model.as_deref().map(str::to_owned);
                (vec![agent.clone()], reported)
            }
            PageContents::New(_) => {
                let offered = self.offered(self.on).map(|offered| offered.offered_to_choose(Some(&agent)));
                (offered.unwrap_or_default(), None)
            }
        };
        self.cover_with_chooser(app, None, ChooserSubject::Model { agents, agent, selection, reported, effort });
    }

    fn show_modes(&mut self, app: &App) {
        let Some((selection, agent)) = self.choosing() else { return };
        self.cover_with_chooser(app, None, ChooserSubject::Mode { agent, selection });
    }

    fn show_defaults(&mut self, app: &App, id: ProjectAt) {
        let Some(project) = self.list.on(id.machine).project(id.id).filter(|_| self.up(id.machine)) else { return };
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
            self.daemons.send(on, ClientMessage::Models { agent });
        }
    }

    fn show_actions(&mut self, app: &App) {
        if let Some(thread) = self.shown_id().filter(|_| self.reachable()) {
            self.lend(app, DialogKind::Actions, |dialogs, around| dialogs.actions.show(thread, around));
            self.cover(app, DialogKind::Actions);
        }
    }

    fn shown_agent(&self) -> Option<String> {
        match &*self.shown {
            PageContents::Thread(conversation) => Some(conversation.borrow().thread().agent.clone()),
            PageContents::New(new) => self.new_agent(self.on, new),
        }
    }

    fn take_choice(&mut self, agent: String, selection: Selection, part: Part) {
        match (self.shown.parts(), part) {
            (PageContentsMut::Thread(conversation), _) => {
                let thread = conversation.borrow().thread().id;
                self.daemons.choose(ThreadAt::new(self.on, thread), selection);
            }
            (PageContentsMut::New(new), Part::Mode) => new.mode = Some(selection.mode),
            (PageContentsMut::New(new), Part::Plan) => new.plan = Some(selection.plan),
            (PageContentsMut::New(new), Part::Model) => {
                (new.named, new.choice) = (Some(agent), Some(Box::new(selection)))
            }
        }
    }

    /// What the last waiting message was sent to run on comes before what the thread holds, as the daemon hands each
    /// its turn in order.
    fn selection(&self) -> Option<Selection> {
        match &*self.shown {
            PageContents::Thread(conversation) => {
                let conversation = conversation.borrow();
                let thread = conversation.thread();
                let waiting = thread.waiting.iter().rev().find_map(|waiting| waiting.selection.as_ref());
                let held = thread.selection.as_ref()?;
                let chosen = self.daemons.chosen(ThreadAt::new(self.on, thread.id));
                Some(chosen.unwrap_or_else(|| waiting.unwrap_or(held).clone()))
            }
            PageContents::New(new) => {
                let agent = self.new_agent(self.on, new)?;
                let carried = new.carried.as_deref().filter(|(carried, _)| *carried == agent);
                let carried = carried.and_then(|(_, selection)| selection.as_ref());
                let starts = self.starts_on(self.on, &agent, &new.folder, carried)?;
                let (mode, plan) = (new.mode.unwrap_or(starts.mode), new.plan.unwrap_or(starts.plan));
                let chosen = new.choice.as_deref().cloned().unwrap_or(starts);
                Some(Selection { mode, plan, ..chosen })
            }
        }
    }

    fn offered(&self, machine: Machine) -> Option<DaemonOffer> {
        self.daemons.offered(machine)
    }

    /// Only the agents whose models the screen names are asked, since a provider may start its program to list them.
    fn ask_models(&mut self) {
        let mut named: Vec<(Machine, String)> = self.shown_agent().map(|agent| (self.on, agent)).into_iter().collect();
        let shown = match &*self.shown {
            PageContents::Thread(conversation) => Some((self.on, conversation)),
            PageContents::New(_) => None,
        };
        for (machine, conversation) in
            shown.into_iter().chain(self.children_shown().map(|(id, pane)| (id.machine, pane)))
        {
            let (children, conversation) = (self.children_on(machine), conversation.borrow());
            let chose = |task: &&Task| task.selection.as_ref().is_some_and(|selection| selection.model.is_some());
            let thread = conversation.thread();
            let tasks = thread.tasks.iter().filter(chose);
            named.extend(tasks.filter_map(|task| Some((children.machine_of(task)?, task.agent.clone()))));
        }
        if self.over.dialog == Some(DialogKind::Settings) {
            let writer = self.offered(self.on).and_then(|offered| Some(offered.writer.as_ref()?.0.agent.clone()));
            named.extend(writer.map(|agent| (self.on, agent)));
            let projects = self.machines.all().into_iter().flat_map(|machine| {
                let defaults =
                    self.list.on(machine).projects().into_iter().filter_map(|project| project.defaults.model);
                defaults.map(move |model| (machine, model.agent))
            });
            named.extend(projects);
        }
        for (machine, agent) in named {
            self.daemons.ask_models(machine, agent);
        }
    }

    /// Draws again what names a model, once the list that names it is in.
    fn name_models(&mut self, app: &App) {
        if let PageContents::Thread(conversation) = &*self.shown {
            conversation.borrow_mut().set_children(app, self.children());
        }
        for (id, conversation) in self.children_shown() {
            conversation.borrow_mut().set_children(app, self.children_on(id.machine));
        }
        self.draw_over(app);
    }

    fn new_agent(&self, machine: Machine, new: &UnstartedThread) -> Option<String> {
        let offered = self.offered(machine);
        let offered = offered.as_ref();
        let names = offered.map_or(&[][..], |offered| &offered.agent_names[..]);
        let known = |agent: &String| names.contains(agent);
        let default = self.project_defaults(machine, &new.folder).model.map(|model| model.agent);
        new.named
            .clone()
            .or_else(|| default.filter(known))
            .or_else(|| Some(new.carried.as_ref()?.0.clone()))
            .or_else(|| offered?.last_agent.clone().filter(known))
            .or_else(|| names.first().cloned())
    }

    fn starts_on(&self, machine: Machine, agent: &str, folder: &str, carried: Option<&Selection>) -> Option<Selection> {
        let offered = self.offered(machine)?;
        if !offered.choosing.iter().any(|choosing| choosing == agent) {
            return None;
        }
        let Defaults { model, mode } = self.project_defaults(machine, folder);
        let own = model.filter(|model| model.agent == agent);
        let own = own.map(|DefaultModel { model, options, .. }| Selection {
            model: Some(model),
            options,
            ..Selection::default()
        });
        let remembered = || offered.remembered.get(agent).map(RememberedChoice::selection);
        let started = own.or_else(|| carried.cloned()).or_else(remembered).unwrap_or_default();
        let plan = carried.is_some_and(|carried| carried.plan);
        Some(Selection { mode: mode.unwrap_or(offered.default_mode), plan, ..started })
    }

    fn project_defaults(&self, machine: Machine, folder: &str) -> Defaults {
        self.list.project_in(machine, folder).map(|project| project.defaults.clone()).unwrap_or_default()
    }

    fn accounts_listed(&mut self, app: &App, machine: Machine) {
        let writes = self.over.dialog == Some(DialogKind::Writer);
        let mut dialogs = self.dialogs.borrow_mut();
        if machine == dialogs.accounts.on() {
            dialogs.accounts.listed(app);
        }
        if machine == dialogs.writer.on() && writes {
            dialogs.writer.draw(app);
        }
    }

    fn rewinds(&self) -> bool {
        self.reachable() && self.shown_allows(Action::Rewind) && !self.rewinding_shown()
    }

    fn side_chats(&self) -> bool {
        self.reachable() && !self.starting() && self.shown_allows(Action::SideChat)
    }

    /// As the copy of the thread shown says; nothing where no thread shows.
    fn shown_allows(&self, action: Action) -> bool {
        let PageContents::Thread(conversation) = &*self.shown else { return false };
        conversation.borrow().thread().allows(action)
    }

    /// The thread `id` is a side chat beside, as its summary or its copy here says.
    fn side_chat_parent(&self, id: ThreadAt) -> Option<ThreadAt> {
        let listed = self.list.summary(id).filter(|summary| summary.side_chat).and_then(|summary| summary.parent);
        let held = || self.daemons.thread(id).and_then(|thread| thread.side_chat_of());
        listed.or_else(held).map(|parent| ThreadAt::new(id.machine, parent))
    }

    /// Yes while neither the list nor a copy of the thread has come, as they have not as the interface starts, so that
    /// a pane remembered then is not lost before it can be told.
    fn may_be_side_chat_of(&self, id: ThreadAt, parent: ThreadAt) -> bool {
        let known = self.list.summary(id).is_some() || self.daemons.thread(id).is_some();
        !known || self.side_chat_parent(id) == Some(parent)
    }

    fn is_side_chat_pane(&self, id: ThreadAt) -> bool {
        self.companions.children().get(&id).is_some_and(ChildPane::is_side_chat)
    }

    /// The side chat whose pane has the keys, once it has been sent a message, as T3 Code offers "Add to chat" only
    /// then.
    fn adds_to_chat(&self) -> Option<(ThreadAt, String)> {
        let Some(Companion::Child(id)) = self.keys_in() else { return None };
        let thread = self.child(id)?.borrow().thread().clone();
        let parent = thread.side_chat_of().map(|parent| ThreadAt::new(id.machine, parent));
        let said = thread.items.iter().any(|item| item.kind == ItemKind::UserMessage);
        (said && parent == self.shown_id()).then(|| (id, thread.title().into_owned()))
    }

    /// As T3 Code's "Add to chat": the side chat goes on the thread's message box as a reference to read, after what is
    /// typed, and once only.
    fn add_to_chat(&mut self, app: &App) {
        let Some((id, title)) = self.adds_to_chat() else { return };
        self.message_box.add_thread(id.id, one_line(app, &title));
        self.keys_to(app, Pane::Thread);
        self.refresh(app);
        self.draw_companions(app);
    }

    /// Its pane closes as the daemon is asked, as T3 Code closes it once deleted.
    fn delete_side_chat(&mut self, app: &App, id: ThreadAt) {
        match self.ask_to_delete(id) {
            true => self.close_companion(app, Companion::Child(id)),
            false => {
                self.note("Not deleted, as the daemon could not be reached.".to_owned());
                self.refresh(app);
                self.draw_companion(app, Companion::Child(id));
            }
        }
    }

    /// Of a side chat, whose deletion the list neither asked for nor tells of.
    fn ask_to_delete(&mut self, id: ThreadAt) -> bool {
        let delete = ClientMessage::Delete { thread: id.id, remove_worktree: false };
        self.up(id.machine) && self.ask_daemon(id.machine, delete, PendingRequest::Delete(id.id))
    }

    /// Starts a side chat beside the thread shown, with `text`, and what the box carries, as its first message. The box
    /// empties, as what it held was that message or the command that asked for the side chat.
    fn start_side_chat(&mut self, app: &App, text: &str) {
        let Some(parent) = self.shown_id().filter(|_| self.side_chats()) else { return };
        let (send_id, first_id) = match (SendId::new(), SendId::new()) {
            (Ok(send_id), Ok(first_id)) => (send_id, first_id),
            (Err(error), _) | (_, Err(error)) => {
                return self.note(format!("Not started, as the system gave nothing to name it by: {error}."));
            }
        };
        // The box holds a waiting message being edited, whose words are that message's.
        let words = self.editing().is_none() && (!text.trim().is_empty() || self.message_box.carries());
        let (files, contexts) = self.message_box.carried();
        let first = words.then(|| SubmittedMessage {
            send_id: first_id,
            text: text.to_owned(),
            files,
            contexts,
            selection: self.daemons.chosen(parent),
            steer: None,
            handed: false,
        });
        let asked = PendingRequest::SideChat(Box::new(SideChatStart { parent: parent.id, first }));
        if !self.ask_daemon(parent.machine, ClientMessage::SideChat { thread: parent.id, send_id }, asked) {
            return self.note("Cannot start a side chat: the daemon cannot be reached.".to_owned());
        }
        if self.editing().is_none() {
            self.empty_box();
        }
        self.refresh(app);
    }

    fn rewinding_shown(&self) -> bool {
        self.shown_id().is_some_and(|shown| self.daemons.rewinding(shown))
    }

    fn not_stopped(&mut self, app: &App, id: ThreadAt, task: u32, reason: &str) {
        if self.over.dialog == Some(DialogKind::Agents) && self.shown_id() == Some(id) {
            self.dialogs.borrow_mut().agents.not_stopped(task, reason);
            self.draw_over(app);
        } else {
            self.tell(id, &agents::not_stopped(reason));
        }
    }

    fn rewound(&mut self, app: &App, id: ThreadAt, message: ItemId, refused: Option<&str>) {
        let Some(prompt) = self.daemons.rewound(id, message) else { return };
        if let Some(late) = self.rewinding.remove(&(id, message)) {
            app.cancel_timer(late);
        }
        match refused {
            Some(reason) => self.tell(id, &format!("Not rewound: {}", shown_reason(app, reason))),
            None => {
                let held = self.box_text(Some(id));
                let text = if held.is_empty() { prompt } else { format!("{held}\n\n{prompt}") };
                match self.shown_id() == Some(id) {
                    true => {
                        self.message_box.message.set_text(text);
                        self.follow_menu(false);
                    }
                    false => self.message_box.parked(id).text = text,
                }
            }
        }
        self.refresh(app);
    }

    fn rewind_late(&mut self, app: &App, id: ThreadAt, message: ItemId) {
        self.rewinding.remove(&(id, message));
        if self.daemons.rewound(id, message).is_some() {
            self.tell(id, REWIND_LATE);
            self.refresh(app);
        }
    }

    fn new_from_here(&self, machine: Machine, agent: Option<String>, folder: String) -> UnstartedThread {
        let offered = |agent: &String| self.offered(machine).is_some_and(|offered| offered.agent_names.contains(agent));
        let agent = agent.filter(|agent| machine == self.on || offered(agent));
        let carried = self.selection().filter(|_| agent.is_some() && agent == self.shown_agent());
        UnstartedThread::carried(agent, carried, folder)
    }

    fn linear_said(&mut self, app: &App, ticket: Ticket, answer: &lithium_protocol::LinearAnswer) {
        self.drive(app, DialogKind::Issues, |dialogs, around| {
            let asked = dialogs.issues.answered(ticket, answer);
            dialogs.issues.asked(asked, around)
        });
    }

    fn git_said(&mut self, app: &App, taking: impl FnOnce(&mut Actions) -> bool) {
        self.drive(app, DialogKind::Actions, |dialogs, around| {
            let taken = taking(&mut dialogs.actions);
            dialogs.actions.act_finished(taken, around)
        });
    }

    fn agents_of(&self) -> Option<(String, Lineage)> {
        let PageContents::Thread(conversation) = &*self.shown else { return None };
        let conversation = conversation.borrow();
        let thread = conversation.thread();
        let related = |id: ThreadId, state: &'static str| {
            let summary = self.list.summary(ThreadAt::new(self.on, id))?;
            let (title, runs_on) = (summary.title.clone(), summary.agent.clone());
            let (thread, task, ran, stops, subagent) = (Some(ThreadAt::new(self.on, id)), None, None, false, false);
            Some(Agent { thread, task, state, stops, subagent, title, runs_on, ran })
        };
        let parent = thread.delegated_from.as_ref().and_then(|from| related(from.thread, "parent"));
        let source = thread.forked_from.as_ref().and_then(|from| related(from.thread, "forked from"));
        // As T3 Code lists a thread's side chats among its relationships, where each opens beside it.
        let side_chats = self.list.side_chats(ThreadAt::new(self.on, thread.id));
        let side_chats = side_chats.into_iter().filter_map(|(at, summary)| {
            let state = if summary.state == ThreadState::Asking { "side chat, asking" } else { "side chat" };
            related(at.id, state)
        });
        let mut children: Vec<&Task> = Vec::new();
        for task in &thread.tasks {
            match children.iter_mut().find(|child| child.child == task.child && child.machine == task.machine) {
                Some(child) => *child = task,
                None => children.push(task),
            }
        }
        let now = (self.now)().saturating_mul(1000);
        let reached = self.children();
        let children = children.into_iter().rev().map(|task| {
            let at = reached.of(task);
            let child = at.and_then(|at| self.list.summary(at)).map(|child| child.state);
            let (state, runs) = match (&task.ended, child) {
                (Some(ended), _) => (conversation::outcome(ended.status), false),
                (None, Some(ThreadState::Asking)) => ("asking", true),
                (None, Some(_)) => ("running", true),
                (None, None) => ("starting", true),
            };
            let model = reached.model(task);
            let mut runs_on = format!("{} · {}", task.agent, model.as_deref().unwrap_or("default"));
            if let Some(machine) = &task.machine {
                runs_on = format!("{runs_on} · on {machine}");
            }
            let (stops, subagent, title) = (runs, task.is_native(), task.title.clone());
            Agent { thread: at, task: Some(task.id), state, stops, subagent, title, runs_on, ran: task.ran_for(now) }
        });
        Some((
            thread.title().into_owned(),
            Lineage::new(parent.into_iter().chain(source).chain(side_chats).collect(), children.collect()),
        ))
    }

    fn children(&self) -> ChildLocator {
        self.children_on(self.on)
    }

    fn children_on(&self, machine: Machine) -> ChildLocator {
        ChildLocator::new(machine, self.machines.clone(), self.daemons.models().clone())
    }

    fn subagent_parent(&self) -> Option<ThreadAt> {
        let PageContents::Thread(conversation) = &*self.shown else { return None };
        let from = conversation.borrow().thread().delegated_from.clone()?;
        from.native.then(|| ThreadAt::new(self.on, from.thread))
    }

    /// The threads of the unended tasks under the thread shown, as far down as the screen has a copy of each.
    fn delegated(&self) -> Vec<ThreadId> {
        let PageContents::Thread(conversation) = &*self.shown else { return Vec::new() };
        let unended = |thread: &Thread| -> Vec<ThreadId> {
            // A child on another machine asks on that machine's page.
            let here = |task: &&Task| task.ended.is_none() && task.machine.is_none();
            thread.tasks.iter().filter(here).map(|task| task.child).collect()
        };
        let mut under: VecDeque<ThreadId> = unended(&conversation.borrow().thread()).into();
        let mut delegated = Vec::new();
        while let Some(id) = under.pop_front() {
            if let Some(child) = self.daemons.thread(ThreadAt::new(self.on, id)) {
                under.extend(unended(&child));
            }
            delegated.push(id);
        }
        delegated
    }

    /// Leaves each thread nothing on screen draws from, as T3 Code ends a thread's subscription once no view of it is
    /// mounted: neither a pane's, nor one whose requests the page shows. A thread the screen still holds something for
    /// stays too, since only the thread's own events settle it or say that it has gone: a message or a rewind it has
    /// yet to show it took, and what was typed for it and not sent.
    fn leave_unshown(&mut self, delegated: &[ThreadId]) {
        let held_for =
            |id: &ThreadAt| self.daemons.unsettled(*id) || self.daemons.rewinding(*id) || self.message_box.parks(*id);
        let shown = |id: &ThreadAt| {
            Some(*id) == self.shown_id()
                || self.companions.children().contains_key(id)
                || (id.machine == self.on && delegated.contains(&id.id))
                || held_for(id)
        };
        let unshown: Vec<ThreadAt> = self.daemons.followed().into_iter().filter(|id| !shown(id)).collect();
        for id in unshown {
            self.daemons.leave(id);
        }
    }

    /// Follows what the screen draws from, and nothing else.
    fn follow_shown(&mut self, app: &App) {
        let under = self.delegated();
        self.leave_unshown(&under);
        let PageContents::Thread(conversation) = &*self.shown else { return };
        let conversation = conversation.clone();
        let (mut delegated, mut unopened) = (Vec::new(), Vec::new());
        for id in under {
            match self.daemons.thread(ThreadAt::new(self.on, id)) {
                Some(child) => {
                    if let Some(item) = conversation::asking(&child) {
                        let title = child.title().into_owned();
                        delegated.push(DelegatedRequest { thread: id, title, item: item.clone() });
                    }
                }
                None if !self.daemons.follows(ThreadAt::new(self.on, id)) => unopened.push(id),
                None => {}
            }
        }
        let on = self.on;
        for id in unopened {
            self.open_thread(ThreadAt::new(on, id));
        }
        if conversation.borrow_mut().set_delegated(app, delegated) {
            self.refresh(app);
        }
        self.draw_if(app, DialogKind::Agents);
    }

    /// As T3 Code's drawer shows every terminal the thread has, or else starts its first.
    fn show_terminals(&mut self, app: &App) {
        let PageContents::Thread(conversation) = &*self.shown else { return };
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
        let running = match &*self.shown {
            PageContents::Thread(conversation) => conversation.borrow().thread().terminals.clone(),
            PageContents::New(_) => Vec::new(),
        };
        let open = self.companions.terminals().keys().copied();
        let taken: BTreeSet<TerminalNumber> = running.into_iter().chain(open).collect();
        taken
            .into_iter()
            .fold(TerminalNumber(1), |next, number| if number == next { TerminalNumber(next.0 + 1) } else { next })
    }

    /// One that has ended closes at once, as T3 Code closes it once its shell exits.
    fn close_terminal(&mut self, app: &App) {
        let Some(Companion::Terminal(number)) = self.keys_in() else { return };
        let reachable = self.reachable();
        let Some(page) = self.companions.terminal_mut(number) else { return };
        if !page.may_run() {
            // Its history goes with it, as the question for one that runs says.
            if let Some(close) = page.close().filter(|_| reachable) {
                self.daemons.send(self.on, close);
            }
            return self.close_one_terminal(app, number);
        }
        if reachable {
            page.ask_to_close(app);
            self.draw_companion(app, Companion::Terminal(number));
        }
    }

    /// As T3 Code gives the keys to the terminal after it among those open, or else to the one before.
    fn close_one_terminal(&mut self, app: &App, number: TerminalNumber) {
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

    fn terminal_with_keys(&self) -> Option<&TerminalPage> {
        let Some(Companion::Terminal(number)) = self.keys_in() else { return None };
        self.companions.terminals().get(&number)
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
        pane.writing.on_change(move |cx, _| {
            if let Some(screen) = this.upgrade()
                && let Ok(screen) = screen.try_borrow()
            {
                screen.follow_typed(cx.app());
                if let Some(pane) = screen.companions.children().get(&id) {
                    pane.draw_around(cx.app(), &screen.pane_surroundings(), &screen.drawing(cx.app()));
                }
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
        let PageContents::Thread(conversation) = &*self.shown else { return None };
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
        let PageContents::Thread(conversation) = &*self.shown else { return };
        let folder = conversation.borrow().thread().folder.clone();
        match target {
            Target::PullRequest { at, .. } if !elsewhere => {
                self.open_pull_request(app, PullRequestId::named(&at.host, &at.repository(), at.number));
            }
            Target::Web(url) | Target::PullRequest { url, .. } => {
                if let Err(why) = opener::browse(&url) {
                    self.note(why);
                    self.refresh(app);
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
            self.refresh(app);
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
            self.draw_companion(app, companion);
        } else {
            self.open_companion(app, companion);
        }
    }

    /// Each pane showing the file the editor had reads it again, as `r` does.
    fn file_edited(&mut self, app: &App, path: &std::path::Path) {
        let PageContents::Thread(conversation) = &*self.shown else { return };
        let folder = conversation.borrow().thread().folder.clone();
        for id in self.companions.files_showing(&folder, path) {
            self.with_panes(app, |companions, around| companions.read_file(app, id, around));
            self.draw_companion(app, Companion::File(id));
        }
    }

    fn file_colored(&mut self, app: &App, colored: &viewer::FileHighlight) {
        if let Some(companion) = self.companions.file_colored(colored) {
            self.draw_companion(app, companion);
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
        let PageContents::Thread(conversation) = &*self.shown else { return Panes::default() };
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
                let listed = !self.list.has_listed(id.machine) || self.list.summary(id).is_some();
                let beside = matches!(beside, StoredChild::Task(_)) || self.may_be_side_chat_of(id, here);
                (listed && beside).then_some(id)
            }),
        })
    }

    fn restore_panes(&mut self, app: &App) {
        self.panes = self.remembered_panes();
        // So that each companion engaged has its room.
        self.frame(app);
        for companion in self.panes.companions() {
            self.engage(app, companion);
        }
    }

    fn keep_panes(&mut self) {
        let PageContents::Thread(conversation) = &*self.shown else { return };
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
        self.interface.keep_panes(started_by, kept.as_ref());
    }

    fn show_child(&mut self, app: &App, id: ThreadAt) {
        let reachable = self.up(id.machine) && self.daemons.follows(id);
        let has_keys = self.keys_in() == Some(Companion::Child(id));
        let Some(thread) = self.daemons.copy(id) else { return };
        let (started_by, side_chat) = (thread.read().started_by, thread.read().side_chat_of().is_some());
        let takes = side_chat && self.companions.children().get(&id).is_some_and(|pane| !pane.is_side_chat());
        // As the page's box takes the draft of the thread it shows.
        let draft = takes.then(|| self.message_box.draft_of(id, started_by).unwrap_or_default());
        let Some(pane) = self.companions.child_mut(id) else { return };
        if let Some(Draft { text, notes, .. }) = draft {
            pane.take_messages(SIDE_CHAT_PLACEHOLDER);
            pane.writing.set_text(text);
            if has_keys {
                app.blur();
                pane.writing.focus();
            }
            for note in notes {
                if !self.notes.contains(&note) {
                    self.notes.push(note);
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
        self.refresh(app);
        self.draw_companion(app, Companion::Child(id));
    }

    fn unopened(&mut self, app: &App, id: ThreadAt, reason: &str) {
        if let Some(pane) = self.companions.child_mut(id) {
            pane.say(format!("Cannot open it: {}", shown_reason(app, reason)));
            self.draw_companion(app, Companion::Child(id));
        }
    }

    fn open_companion(&mut self, app: &App, companion: Companion) {
        self.open_companions(app, [companion]);
    }

    /// Laid out and drawn once all are placed, so that none is sized or opened for a layout between two of them.
    fn open_companions(&mut self, app: &App, companions: impl IntoIterator<Item = Companion>) {
        let (middle, height) = self.panes_room(app);
        for companion in companions {
            self.panes.open(companion, middle, height);
        }
        self.reveal(app);
    }

    fn close_companion(&mut self, app: &App, companion: Companion) {
        self.close_companions(app, [companion]);
    }

    /// As [`Screen::open_companions`], laid out and drawn once all are gone.
    fn close_companions(&mut self, app: &App, companions: impl IntoIterator<Item = Companion>) {
        let (middle, height) = self.panes_room(app);
        for companion in companions {
            let unused = matches!(companion, Companion::Child(id) if self.unused_side_chat(id));
            if self.panes.close(companion, middle, height) {
                self.release_companion(app, companion);
                if let Companion::Child(id) = companion
                    && unused
                {
                    self.ask_to_delete(id);
                }
            }
        }
        self.reveal(app);
        self.follow_shown(app);
    }

    fn unused_side_chat(&self, id: ThreadAt) -> bool {
        self.companions.children().get(&id).is_some_and(|pane| pane.unused(&self.model()))
    }

    fn release_companion(&mut self, app: &App, companion: Companion) {
        let released = self.with_panes(app, |companions, around| companions.release(companion, around));
        if let companions::PaneOutcome::Draft(id, text) = released {
            self.keep_draft(id, text);
        }
    }

    fn split(&mut self, app: &App, axis: Axis) {
        let (middle, height) = self.panes_room(app);
        let refused = match () {
            () if self.panes.shows(Companion::Launcher) => "Choose what the new pane shows first.".to_owned(),
            () if self.offers(app).is_empty() => "Everything the new pane could show shows already.".to_owned(),
            () => match self.panes.split(axis, Companion::Launcher, middle, height) {
                Ok(()) => return self.reveal(app),
                Err(Axis::Across) => {
                    format!("No room to split this pane: each pane keeps {} columns.", frame::COMPANION_LEAST)
                }
                Err(Axis::Down) => {
                    format!("No room to split this pane: each pane keeps {} rows.", frame::COMPANION_ROWS)
                }
            },
        };
        let Some(Area { x, y, width, .. }) = self.laid.area(self.panes.keys()) else { return };
        let theme = app.theme();
        let said = cut_end(app, &format!(" {refused}"), usize::from(width));
        self.refused_text.fg(theme.error).set_text(said);
        self.refused.position(Edge::Left, x).position(Edge::Top, y).width(width).bg(theme.surface).visible(true);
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
        if let PageContents::Thread(conversation) = &*self.shown {
            let conversation = conversation.borrow();
            let thread = conversation.thread();
            if self.works(app, Command::Terminal) {
                for &number in &thread.terminals {
                    let (companion, name) = (Companion::Terminal(number), format!("Terminal {}", number.0));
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
            for (id, summary) in self.list.side_chats(ThreadAt::new(self.on, thread.id)) {
                let (companion, name) = (Companion::Child(id), one_line(app, &summary.title));
                others.push(Offer { companion, name, aside: Aside::Kind("side chat") });
            }
        }
        views.chain(others).filter(|offer| !self.panes.shows(offer.companion)).collect()
    }

    fn launch(&mut self, app: &App, launched: Option<LauncherChoice>) {
        match launched {
            Some(LauncherChoice::Back) => self.close_companion(app, Companion::Launcher),
            Some(LauncherChoice::Chose(Companion::Changes)) => self.run(app, Command::Changes),
            Some(LauncherChoice::Chose(Companion::Terminal(number))) => self.open_terminal(app, number),
            Some(LauncherChoice::Chose(Companion::Child(id))) => self.open_beside(app, id),
            Some(LauncherChoice::Chose(Companion::PullRequest(id))) => self.open_pull_request(app, id),
            Some(LauncherChoice::Chose(Companion::File(id))) => self.open_file(app, id, None),
            Some(LauncherChoice::Chose(Companion::Launcher)) | None => self.draw_companions(app),
        }
    }

    fn keys_in(&self) -> Option<Companion> {
        match self.panes.keys() {
            Pane::Companion(companion) if self.over.is_none() => Some(companion),
            _ => None,
        }
    }

    fn keys_to(&mut self, app: &App, pane: Pane) {
        if self.panes.give(pane) && self.over.is_none() {
            self.reveal(app);
        }
    }

    fn pane_at(&self, event: &MouseEvent) -> Option<Pane> {
        let listed_over = self.over.beneath == Some(Column::Threads) && self.columns.threads == 0;
        if self.over.dialog.is_some() || listed_over {
            return None;
        }
        let (x, y) = (f64::from(event.x), f64::from(event.y));
        self.laid.panes.iter().map(|(pane, _)| *pane).find(|pane| match pane {
            Pane::Thread => self.page.rect().contains(x, y),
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

    fn replace_shown(&mut self, app: &App, leave: LeavePermit, machine: Machine, shown: PageContents) -> PageContents {
        // Hidden first, so that what it tells the daemon as it goes reaches the daemon of its own thread.
        let dialog = self.over.dialog;
        let about = match dialog {
            Some(kind) => self.dialogs.borrow().get(kind).about_the_thread(),
            None => self.over.beneath == Some(Column::Details),
        };
        if about && let Some(kind) = self.over.dialog.take() {
            self.hide(kind);
        }
        let companions = self.panes.close_all();
        for companion in &companions {
            self.release_companion(app, *companion);
        }
        // The details are the thread's, and the list goes with the dialog it showed under.
        let goes = |beneath: &Column| *beneath == Column::Details || (dialog.is_some() && self.over.dialog.is_none());
        if let Some(beneath) = self.over.beneath.filter(goes) {
            self.over.beneath = None;
            self.hide_column(beneath);
        }
        let was = self.shown.replace(leave, shown);
        self.fit_lane();
        // The menu's commands are one daemon's, though another machine may have a folder of the same path.
        if machine != self.on {
            self.message_box.menu.forget();
        }
        self.on = machine;
        self.ask_models();
        self.find.close();
        self.visited = None;
        self.moved_to_page();
        self.restore_panes(app);
        let changed = !companions.is_empty() || !self.panes.companions().is_empty();
        if about || (changed && self.over.is_none()) {
            self.reveal(app);
        } else {
            if changed {
                self.frame(app);
                self.draw_companions(app);
            }
            self.draw_threads(app);
        }
        was
    }

    /// The palette and the keys view hide what they went over as they go.
    fn hide(&mut self, kind: DialogKind) {
        self.dialogs.borrow_mut().get_mut(kind).hide();
        if matches!(kind, DialogKind::Search | DialogKind::Keys)
            && let Some((Some(from), _)) = self.over.searched_from.take()
        {
            self.hide(from);
        }
    }

    fn hide_column(&mut self, column: Column) {
        match column {
            Column::Threads => self.list.hide(),
            Column::Details => self.details.unmark(),
        }
    }

    fn draw_over(&mut self, app: &App) {
        if self.over.beneath == Some(Column::Threads) {
            self.draw_threads(app);
        }
        if let Some(kind) = self.over.dialog {
            self.lend(app, kind, |dialogs, around| dialogs.get_mut(kind).draw(app, around));
        }
    }

    fn draw_if(&mut self, app: &App, kind: DialogKind) {
        if self.over.dialog == Some(kind) {
            self.draw_over(app);
        }
    }

    fn draw_companions(&mut self, app: &App) {
        let shown = self.panes.companions();
        if shown.is_empty() {
            return;
        }
        let drawing = self.drawing(app);
        self.with_panes(app, |companions, around| {
            for companion in shown {
                companions.lend(companion, around, |pane, around| {
                    pane.placed(around);
                    pane.draw(app, around, &drawing);
                });
            }
        });
    }

    fn draw_companion(&mut self, app: &App, companion: Companion) {
        let drawing = self.drawing(app);
        self.with_panes(app, |companions, around| {
            companions.lend(companion, around, |pane, around| pane.draw(app, around, &drawing));
        });
    }

    /// What a pane reaches of the screen.
    fn pane_surroundings(&self) -> companions::PaneSurroundings<'_> {
        around!(self, self.keys_in())
    }

    /// Lends the panes, with what each reaches of the screen around them, then carries out what each asked.
    fn with_panes<R>(
        &mut self,
        app: &App,
        lent: impl FnOnce(&mut Companions, &mut companions::PaneSurroundings) -> R,
    ) -> R {
        let keys_in = self.keys_in();
        let mut around = around!(self, keys_in);
        let made = lent(&mut self.companions, &mut around);
        for (by, ask) in around.asked.done() {
            self.carry_out(app, &Instance::Pane(by), vec![ask]);
        }
        made
    }

    /// Which commands work, for the keys the panes' bars name, and what the launcher offers where it shows.
    fn drawing(&self, app: &App) -> PaneDrawFacts {
        let works = keys::COMMANDS.iter().map(|entry| entry.command).filter(|command| self.works(app, *command));
        PaneDrawFacts {
            keys: self.keys.clone(),
            works: works.collect(),
            offers: if self.panes.shows(Companion::Launcher) { self.offers(app) } else { Vec::new() },
            terminals: self.companions.terminals().len(),
        }
    }

    fn reveal(&mut self, app: &App) {
        self.wanted = None;
        self.acting = false;
        if let Some(dialog) = self.over.dialog.take() {
            self.hide(dialog);
        }
        if let Some(column) = self.over.beneath.take() {
            self.hide_column(column);
        }
        self.frame(app);
        self.draw_threads(app);
        let keys = self.keys_in();
        self.tell_showing(app);
        match keys {
            None if self.find.is_open() => self.find.focus(),
            None => self.message_box.focus(),
            Some(companion) => {
                // A pane with a box of its own gives it the keyboard. While it opens a terminal has no widget to take
                // the keyboard, so the screen keeps its keys.
                app.blur();
                if let Some(pane) = self.companions.get(companion) {
                    pane.focus(app);
                }
            }
        }
        self.message_box.view.border_color(self.box_edge(&app.theme()));
        self.draw_companions(app);
        self.refresh(app);
        self.visit();
        self.find_home(app);
    }

    /// Sent once per turn ended, so that a thread marked unread as it shows stays so until it is shown again or another
    /// turn ends.
    fn visit(&mut self) {
        let PageContents::Thread(conversation) = &*self.shown else { return };
        let covered = self.over.beneath == Some(Column::Threads) && self.columns.threads == 0;
        if !self.focused || covered || !self.reachable() {
            return;
        }
        let (id, ended, unseen) = {
            let conversation = conversation.borrow();
            let thread = conversation.thread();
            (thread.id, thread.ended, thread.unseen())
        };
        if self.visited == ended {
            return;
        }
        if let Some(turn) = ended.filter(|_| unseen)
            && !self.daemons.send(self.on, ClientMessage::Seen { thread: id, turn })
        {
            return;
        }
        self.visited = ended;
    }

    fn list_here<'a>(&self, folder: &'a str, agent: Option<&'a str>, project: Option<ProjectAt>) -> PageContext<'a> {
        let alone = self.starts_alone().is_some();
        PageContext { machine: self.on, thread: self.shown_id(), folder, agent, project, alone }
    }

    fn here(&self) -> (String, Option<String>, Option<ProjectAt>) {
        match &*self.shown {
            PageContents::Thread(conversation) => {
                let conversation = conversation.borrow();
                let thread = conversation.thread();
                (thread.folder.clone(), Some(thread.agent.clone()), Some(ProjectAt::new(self.on, thread.project)))
            }
            PageContents::New(new) => {
                (new.folder.clone(), new.named.clone().or_else(|| Some(new.carried.as_ref()?.0.clone())), None)
            }
        }
    }

    /// The folder is the project's, where a thread's own may be a worktree of it.
    fn project_here(&self) -> (String, Option<String>) {
        let (folder, agent, project) = self.here();
        let project = project.and_then(|project| self.list.on(project.machine).project(project.id));
        (project.map_or(folder, |project| project.folder.clone()), agent)
    }

    fn list_key(&mut self, app: &App, key: &KeyEvent) -> bool {
        if self.list.passes(key) {
            return false;
        }
        let (folder, agent, project) = self.here();
        let here = self.list_here(&folder, agent.as_deref(), project);
        let chosen = self.list.key(app, key, &here);
        self.list_chose(app, chosen);
        true
    }

    /// Whether the daemon was asked.
    fn remove_project(&mut self, app: &App, project: ProjectAt) -> bool {
        let remove = ClientMessage::RemoveProject { project: project.id };
        let asked = self.ask_daemon(project.machine, remove, PendingRequest::RemoveProject(project.id));
        if asked {
            self.list.removing(app, project);
        }
        asked
    }

    fn list_chose(&mut self, app: &App, chosen: Option<ListChoice>) {
        match chosen {
            Some(ListChoice::Open(id)) => self.open(app, id),
            Some(ListChoice::New { machine, agent, folder }) => {
                let new = self.new_from_here(machine, agent, folder);
                _ = self.show_page(app, machine, PageContents::New(new));
            }
            Some(ListChoice::Defaults(project)) => return self.project_settings(app, project),
            Some(ListChoice::Back) => self.reveal(app),
            Some(ListChoice::LeftArchive) => return self.back_to_settings(app),
            Some(ListChoice::Add { machine, folder }) => {
                if self.ask_daemon(
                    machine,
                    ClientMessage::AddProject { folder: folder.clone() },
                    PendingRequest::AddProject(folder),
                ) {
                } else {
                    self.list.tell("Not added, as the daemon could not be reached.".to_owned());
                }
            }
            Some(ListChoice::Rename { project, title }) => {
                if self.ask_daemon(
                    project.machine,
                    ClientMessage::RenameProject { project: project.id, title },
                    PendingRequest::RenameProject,
                ) {
                } else {
                    self.list.tell("Not renamed, as the daemon could not be reached.".to_owned());
                }
            }
            Some(ListChoice::Remove(project)) => {
                if !self.remove_project(app, project) {
                    self.list.tell("Not removed, as the daemon could not be reached.".to_owned());
                }
            }
            Some(ListChoice::Organize { thread, change }) => {
                let organize = ClientMessage::Organize { thread: thread.id, change: change.clone() };
                if self.ask_daemon(thread.machine, organize, PendingRequest::Organize(thread.id, change.clone())) {
                    self.leave(thread, &change);
                } else {
                    let (_, done) = organizing(&change);
                    self.tell_organizing(thread, format!("Not {done}, as the daemon could not be reached."));
                }
            }
            Some(ListChoice::ArchiveSettled(threads)) => {
                for thread in threads {
                    let archive = ClientMessage::Organize { thread: thread.id, change: OrganizeAction::Archive };
                    if self.ask_daemon(
                        thread.machine,
                        archive,
                        PendingRequest::Organize(thread.id, OrganizeAction::Archive),
                    ) {
                        self.leave(thread, &OrganizeAction::Archive);
                    } else {
                        self.not_organized(app, thread, &OrganizeAction::Archive, UNREACHED);
                    }
                }
            }
            Some(ListChoice::TurnIntoProject(thread, title)) => {
                let asked = ClientMessage::ProjectFromThread { thread: thread.id };
                if !self.ask_daemon(thread.machine, asked, PendingRequest::ProjectFromThread(title)) {
                    self.list.tell("Not turned into a project, as the daemon could not be reached.".to_owned());
                }
            }
            Some(ListChoice::Run(command)) => return self.run(app, command),
            Some(ListChoice::Ask(id)) => {
                if !self.daemons.send(id.machine, ClientMessage::Worktree { thread: id.id }) {
                    self.list.unasked();
                }
            }
            Some(ListChoice::Delete { thread: id, remove_worktree }) => {
                if self.ask_daemon(
                    id.machine,
                    ClientMessage::Delete { thread: id.id, remove_worktree },
                    PendingRequest::Delete(id.id),
                ) {
                    self.list.deleting(id, remove_worktree);
                } else {
                    self.list.tell("Not deleted, as the daemon could not be reached.".to_owned());
                }
            }
            None => {}
        }
        self.list_changed(app);
    }

    /// Each conversation on screen takes only what it asked for.
    fn took_content(&mut self, app: &App, sha256: ContentHash, content: Result<&String, &String>) {
        let content = content.map(String::as_str).map_err(String::as_str);
        if let PageContents::Thread(conversation) = &*self.shown {
            conversation.borrow_mut().took_content(app, sha256, content);
        }
        for (_, conversation) in self.children_shown() {
            conversation.borrow_mut().took_content(app, sha256, content);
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
                self.daemons.send(on, ClientMessage::Look { thread: id.id });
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
    fn opened(&mut self, app: &App, id: ThreadAt, asked: Option<PendingRequest>) {
        let machine = id.machine;
        let Some(thread) = self.daemons.copy(id) else { return };
        match asked {
            Some(PendingRequest::Start) => {
                let Some(EndedStart { starting, folder, leave }) = self.shown.end_start() else {
                    return self.show_child(app, id);
                };
                let PendingStart { first, files, contexts, first_id, selection, then_new, .. } = starting;
                self.choice.reset();
                let agent = thread.read().agent.clone();
                let children = self.children_on(machine);
                let conversation = Conversation::new(
                    app,
                    &self.room,
                    thread,
                    true,
                    children,
                    &self.clicks,
                    self.now.clone(),
                    self.clipboard.clone(),
                    self.visibility.chosen(),
                );
                self.body.add(&conversation.borrow().view);
                self.replace_shown(app, leave, machine, PageContents::Thread(conversation));
                self.reveal(app);
                if let Some(selection) =
                    selection.map(|selection| *selection).or_else(|| self.starts_on(machine, &agent, &folder, None))
                {
                    self.daemons.choose(id, selection);
                }
                let selection = self.daemons.chosen(id);
                let first = SubmittedMessage {
                    send_id: first_id,
                    text: first,
                    files,
                    contexts,
                    selection,
                    steer: None,
                    handed: false,
                };
                self.daemons.hand(id, first);
                if then_new {
                    let new = self.new_from_here(machine, Some(agent), folder);
                    if self.show_page(app, machine, PageContents::New(new)) {
                        self.note("Started in background.".to_owned());
                    }
                    self.refresh(app);
                }
            }
            Some(PendingRequest::SideChat(start)) => {
                let SideChatStart { parent, first } = *start;
                if let Some(first) = first {
                    self.daemons.hand(id, first);
                }
                match self.shown_id() == Some(ThreadAt::new(machine, parent)) {
                    true => self.open_beside(app, id),
                    false => self.show_child(app, id),
                }
                self.refresh(app);
            }
            _ if self.wanted == Some(id) => self.show_thread(app, machine, thread),
            _ => self.show_child(app, id),
        }
    }

    /// What the daemon opened again under the number of a thread followed is another conversation, which is followed
    /// in its place.
    fn another(&mut self, app: &App, id: ThreadAt, thread: Thread) {
        let folder = one_line(app, &folder_as_shown(&thread.folder, self.home.as_deref()));
        self.let_go(app, id, format!("what it holds as thread {} is another conversation, in {folder}", id.id.0));
        self.daemons.hold(id, thread);
        self.refresh(app);
    }

    /// A thread followed when the link dropped, followed again on the new connection.
    fn reopened(&mut self, app: &App, id: ThreadAt) {
        let machine = id.machine;
        let Some(running) = self.daemons.thread(id).map(|thread| thread.terminals.clone()) else { return };
        self.install(app, id);
        if let Some(conversation) = self.conversation_of(id) {
            conversation.borrow_mut().set_reachable(app, true);
            for page in self.companions.terminals_mut() {
                page.follow_again(id.id, |asked| self.daemons.request(machine, asked));
            }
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
                    self.release_companion(app, Companion::Terminal(number));
                }
            }
        }
        self.redraw(app);
    }

    /// Once the held copy is the daemon's whole copy, which settles any rewind asked here that it shows done.
    fn install(&mut self, app: &App, id: ThreadAt) {
        let Some(thread) = self.daemons.copy(id) else { return };
        let rewound = self.daemons.rewinds_done(id);
        match self.conversation_of(id) {
            Some(conversation) => {
                conversation.borrow_mut().show(app, thread);
                self.follow_edit(app);
                self.refresh(app);
            }
            None => self.show_child(app, id),
        }
        for message in rewound {
            self.rewound(app, id, message, None);
        }
    }

    fn project_answered(&mut self, app: &App, machine: Machine, asked: Option<PendingRequest>, project: Project) {
        let (id, folder) = (ProjectAt::new(machine, project.id), project.folder.clone());
        self.list.update_project(machine, project);
        let (_, agent, _) = self.here();
        let drafted =
            matches!(&*self.shown, PageContents::New(new) if new.starting().is_none()) && self.message_box.typed_any();
        match asked {
            // As T3 Code moves a draft with something in it to the project added, rather than leave it behind.
            Some(PendingRequest::AddProject(_)) if self.over.column() == Some(Column::Threads) && drafted => {
                self.reveal(app);
                self.move_new(app, machine, folder);
                self.list.choose_project(id);
            }
            Some(PendingRequest::AddProject(_)) if self.over.column() == Some(Column::Threads) => {
                match self.list.newest_in(id) {
                    Some(thread) => self.open(app, thread),
                    None => {
                        if self.show_page(
                            app,
                            machine,
                            PageContents::New(UnstartedThread::carried(agent, None, folder)),
                        ) {
                            self.list.choose_project(id);
                        }
                    }
                }
            }
            Some(PendingRequest::NoProject) => {
                let new = self.new_from_here(machine, agent, folder);
                if self.show_page(app, machine, PageContents::New(new)) {
                    self.list.choose_project(id);
                }
            }
            Some(PendingRequest::ProjectFromThread(title)) => self.list.turned(app, &title),
            _ => {}
        }
        self.list_changed(app);
    }

    fn project_gone(&mut self, app: &App, id: ProjectAt) {
        let PageContents::New(UnstartedThread { named, carried, folder, .. }) = &*self.shown else { return };
        if id.machine != self.on || self.list.project_in(id.machine, folder).is_none_or(|project| project.id != id.id) {
            return;
        }
        let (named, carried) = (named.clone(), carried.clone());
        let listed = self.over.column() == Some(Column::Threads);
        if self.show_home(app, Some(id), named, carried) && listed {
            self.show_list(app);
        }
    }

    #[must_use = "what follows showing a page must not run where the page was not left"]
    fn show_home(
        &mut self,
        app: &App,
        besides: Option<ProjectAt>,
        named: Option<String>,
        carried: Option<Box<(String, Option<Selection>)>>,
    ) -> bool {
        let home = self.home(besides);
        let (machine, folder) = home.clone().unwrap_or((Machine::HERE, String::new()));
        let left = self.show_page(app, machine, PageContents::New(UnstartedThread::with(named, carried, folder)));
        if left {
            self.homing = home.is_none();
        }
        left
    }

    fn find_home(&mut self, app: &App) {
        let PageContents::New(UnstartedThread { named, carried, folder, .. }) = &*self.shown else { return };
        if !self.homing || !self.over.is_none() || !self.message_box.is_empty() {
            return;
        }
        let alone = || {
            let machine = self.starts_alone()?;
            Some((machine, self.offered(machine)?.scratch.clone()?))
        };
        // Which project was at work most recently is not known until every machine has listed its own.
        let home = match self.unlisted() {
            true => self.last_used(None),
            false => self.home(None).or_else(|| alone().filter(|_| folder.is_empty())),
        };
        let Some((machine, folder)) = home.filter(|(machine, home)| (*machine, home) != (self.on, folder)) else {
            return;
        };
        let alone = self.offered(machine).is_some_and(|offered| offered.scratch.as_ref() == Some(&folder));
        let new = UnstartedThread::with(named.clone(), carried.clone(), folder);
        if self.show_page(app, machine, PageContents::New(new)) {
            self.homing = alone;
        }
    }

    /// The project the user last sent a message in, or else the one most recently at work.
    fn home(&self, besides: Option<ProjectAt>) -> Option<(Machine, String)> {
        let recent = || self.list.home(besides).map(|(machine, project)| (machine, project.folder.clone()));
        self.last_used(besides).or_else(recent)
    }

    fn last_used(&self, besides: Option<ProjectAt>) -> Option<(Machine, String)> {
        let last = self.interface.last_project()?;
        let machine = match &last.machine {
            Some(name) => self.machines.named(name)?,
            None => Machine::HERE,
        };
        let project = self.list.project_in(machine, &last.folder)?;
        (Some(ProjectAt::new(machine, project.id)) != besides).then(|| (machine, last.folder.clone()))
    }

    fn unlisted(&self) -> bool {
        self.machines.all().into_iter().any(|machine| self.up(machine) && !self.list.has_listed(machine))
    }

    /// A thread followed before the link dropped that the daemon will not open again is one it no longer has.
    fn refused(&mut self, app: &App, machine: Machine, asked: PendingRequest, reason: &str) {
        match asked {
            PendingRequest::Start => {
                self.start_refused(app, format!("Cannot start the thread: {}", shown_reason(app, reason)))
            }
            PendingRequest::SideChat(start) => {
                self.note(format!("Cannot start a side chat: {}", shown_reason(app, reason)));
                if let Some(SubmittedMessage { text, files, contexts, .. }) = start.first {
                    self.put_in_box(Some(ThreadAt::new(machine, start.parent)), vec![text], files, contexts);
                }
                self.refresh(app);
            }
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
            PendingRequest::AddProject(folder) => {
                self.list.tell(format!("Cannot add it: {}", shown_reason(app, reason)));
                if self.over.column() == Some(Column::Threads) {
                    let (here_folder, agent, project) = self.here();
                    let here = self.list_here(&here_folder, agent.as_deref(), project);
                    self.list.add_again(machine, &folder, &here);
                }
            }
            PendingRequest::NoProject => {
                let said = format!("Could not start without a project: {}", shown_reason(app, reason));
                match (self.over.column(), self.over.dialog) {
                    (Some(Column::Threads), _) => self.list.tell(said),
                    (_, Some(DialogKind::Search)) => self.dialogs.borrow_mut().search.tell(said),
                    _ => self.note(said),
                }
            }
            PendingRequest::RenameProject => {
                self.list.tell(format!("Cannot rename it: {}", shown_reason(app, reason)));
            }
            PendingRequest::ProjectFromThread(_) => {
                self.list.tell(format!("Could not turn thread into a project: {}", shown_reason(app, reason)));
            }
            PendingRequest::SetDefaults => {
                self.list.tell(format!("Cannot set its defaults: {}", shown_reason(app, reason)));
            }
            PendingRequest::SetActions => {
                let said = format!("Cannot keep its setup command: {}", shown_reason(app, reason));
                self.dialogs.borrow_mut().settings.tell(&said);
                self.draw_over(app);
            }
            PendingRequest::RemoveProject(id) => {
                self.list.not_removed(ProjectAt::new(machine, id));
                let said = format!("Cannot remove it: {}", shown_reason(app, reason));
                if self.over.dialog == Some(DialogKind::Settings) {
                    self.dialogs.borrow_mut().settings.tell(&said);
                    self.draw_over(app);
                }
                self.list.tell(said);
            }
            PendingRequest::Organize(id, change) => {
                self.not_organized(app, ThreadAt::new(machine, id), &change, reason)
            }
            PendingRequest::ChangeAccount if machine == self.dialogs.borrow().accounts.on() => {
                self.dialogs.borrow_mut().accounts.tell(app, reason);
                self.draw_over(app);
            }
            PendingRequest::ChangeAccount | PendingRequest::Heard { .. } => {}
        }
        self.list_changed(app);
    }

    fn not_kept(&mut self, app: &App, id: ThreadAt, send_id: SendId, reason: &str) {
        let Some(SubmittedMessage { text, files, contexts, .. }) = self.daemons.not_kept(id, send_id) else { return };
        self.put_in_box(Some(id), vec![text], files, contexts);
        self.tell(
            id,
            &format!("Not taken, as the daemon could not keep it: {}. It is in the box.", shown_reason(app, reason)),
        );
        self.refresh(app);
    }

    fn not_changed(&mut self, app: &App, id: ThreadAt, text: Option<&str>, reason: &str) {
        let reason = shown_reason(app, reason);
        match text {
            Some(text) => {
                // Its contexts went with the message as first sent.
                self.put_in_box(Some(id), vec![comments::typed(text).to_owned()], Vec::new(), Vec::new());
                self.tell(id, &format!("Not edited: {reason}. The edit is in the box."));
            }
            None => self.tell(id, &format!("Not removed: {reason}.")),
        }
        self.refresh(app);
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
        self.message_box.forget(started_by);
        self.interface.keep_panes(started_by, None);
    }

    fn start_refused(&mut self, app: &App, note: String) {
        let Some(EndedStart { starting: PendingStart { first, files, contexts, .. }, .. }) = self.shown.end_start()
        else {
            return;
        };
        self.put_in_box(None, vec![first], files, contexts);
        self.note(note);
        self.refresh(app);
    }

    fn give_back(&mut self, app: &App, id: ThreadAt, submitted: Vec<SubmittedMessage>) {
        let (texts, files, contexts) = unsent(submitted);
        if !texts.is_empty() {
            self.put_in_box(Some(id), texts, files, contexts);
            self.tell(id, GAVE_UP);
        }
        self.refresh(app);
    }

    fn holds_queue(&self, id: ThreadAt) -> bool {
        self.daemons.thread(id).is_some_and(|thread| thread.holds_queue())
    }

    fn send_typed(&mut self, app: &App, text: &str, how: SendMode) {
        let empty = text.trim().is_empty() && (!self.message_box.carries() || self.editing().is_some());
        if !self.reachable() || self.starting() || self.rewinding_shown() || self.unplaced() {
            return;
        }
        if let Some(shown) =
            self.shown_id().filter(|shown| empty && self.editing().is_none() && self.holds_queue(*shown))
        {
            return self.resume(app, shown);
        }
        if empty {
            return;
        }
        if self.editing().is_some() {
            return self.end_edit(app, EditOutcome::Saved);
        }
        if let Some(rest) = side_command(text).filter(|_| self.side_chats()) {
            return self.start_side_chat(app, rest);
        }
        if let Some(why) = self.start_waits(app) {
            self.note(why);
            return self.refresh(app);
        }
        let worktree = match &*self.shown {
            PageContents::New(new) => {
                self.choice.wanted().map(|wanted| NewWorktree { base: self.base_of(new), ..wanted })
            }
            PageContents::Thread(_) => None,
        };
        let alone = self.alone();
        // A thread without a project is in none to come back to.
        let used = (!alone)
            .then(|| LastProject { machine: self.machines.paired_name(self.on), folder: self.project_here().0 });
        let (files, contexts) = self.message_box.carried();
        // What a new thread starts on is settled as its first message is sent, and holds however often it is sent
        // again.
        let starts = match &*self.shown {
            PageContents::New(new) => (self.new_agent(self.on, new), self.selection()),
            PageContents::Thread(_) => (None, None),
        };
        // What is sent and not taken, the connection having ended, is sent again on the next, as is what the daemon has
        // yet to show it took.
        let sent = match self.shown.parts() {
            PageContentsMut::New(new) => {
                PendingStart::new(starts, worktree, text, (files, contexts)).map(|mut starting| {
                    starting.then_new = how == SendMode::ThenNew;
                    starting.alone = alone;
                    if let Some(ticket) = self.daemons.ask(self.on, starting.message(&new.folder)) {
                        self.asked.insert(ticket, PendingRequest::Start);
                    }
                    new.start(starting);
                })
            }
            PageContentsMut::Thread(conversation) => {
                let (thread, running) = {
                    let conversation = conversation.borrow();
                    (conversation.thread().id, conversation.thread().running_turn)
                };
                let steer = running.filter(|_| how != SendMode::Queued);
                self.daemons.submit(ThreadAt::new(self.on, thread), text, files, contexts, steer)
            }
        };
        match sent {
            Ok(()) => {
                if let Some(used) = used {
                    self.interface.use_project(used);
                }
                self.empty_box();
                self.notes.clear();
                self.draw_companions(app);
                if how == SendMode::ThenNew && self.shown_id().is_some() {
                    self.new_in_project(app);
                }
            }
            Err(error) => self.note(format!("Not sent, as the system gave nothing to name it by: {error}.")),
        }
        self.refresh(app);
    }

    fn leave(&mut self, thread: ThreadAt, change: &OrganizeAction) {
        if self.shown_id() != Some(thread) {
            return;
        }
        let then = match change {
            OrganizeAction::Settle => self.list.after(thread),
            OrganizeAction::Archive => Vec::new(),
            _ => return,
        };
        self.onward = Some(PageMoveOn::Leaving { from: thread, then });
    }

    fn go_on(&mut self, app: &App, left: ThreadAt) {
        let Some(PageMoveOn::Leaving { then, .. }) =
            self.onward.take_if(|onward| matches!(onward, PageMoveOn::Leaving { from, .. } if *from == left))
        else {
            return;
        };
        if self.shown_id() != Some(left) {
            return;
        }
        let next = self.list.first_open(&then);
        if self.over.column() == Some(Column::Threads) {
            self.onward = Some(PageMoveOn::Listed(next));
        }
        match next {
            Some(next) => self.open(app, next),
            None => self.new_in_project(app),
        }
    }

    fn new_in_project(&mut self, app: &App) {
        let (folder, agent) = self.project_here();
        let new = self.new_from_here(self.on, agent, folder);
        _ = self.show_page(app, self.on, PageContents::New(new));
    }

    fn resume(&mut self, app: &App, id: ThreadAt) {
        self.daemons.send(id.machine, ClientMessage::Resume { thread: id.id });
        self.refresh(app);
    }

    fn editing(&self) -> Option<(ThreadId, ItemId)> {
        let PageContents::Thread(conversation) = &*self.shown else { return None };
        let conversation = conversation.borrow();
        conversation.editing().map(|editing| (conversation.thread().id, editing.message))
    }

    fn edit_key(&mut self, app: &App, key: &KeyEvent) -> bool {
        let PageContents::Thread(conversation) = &*self.shown else { return false };
        let choosing = conversation.borrow().chooses_steps() || conversation.borrow().chooses_links();
        if !self.reachable() || choosing || self.editing().is_none() {
            return false;
        }
        if key.matches("enter") {
            let text = self.message_box.text();
            self.send_typed(app, &text, SendMode::Queued);
        } else if key.matches("escape") {
            self.end_edit(app, EditOutcome::Cancelled);
        } else if key.matches("ctrl+x") {
            self.end_edit(app, EditOutcome::Removed);
        } else {
            return false;
        }
        true
    }

    fn send_now(&mut self, app: &App) {
        let PageContents::Thread(conversation) = &*self.shown else { return };
        if self.editing().is_some() {
            return self.end_edit(app, EditOutcome::SentNow);
        }
        let (thread, first) = {
            let conversation = conversation.borrow();
            (conversation.thread().clone(), conversation.users_waiting().first().copied())
        };
        if let (Some(item), Some(turn)) = (first, thread.running_turn) {
            self.daemons.send(self.on, ClientMessage::SendNow { thread: thread.id, item, turn });
        }
    }

    fn end_edit(&mut self, app: &App, how: EditOutcome) {
        let PageContents::Thread(conversation) = &*self.shown else { return };
        let (thread, running) = {
            let conversation = conversation.borrow();
            (conversation.thread().id, conversation.thread().running_turn)
        };
        let Some(editing) = conversation.borrow_mut().end_edit(app) else { return };
        let (daemons, on) = (&self.daemons, self.on);
        self.message_box.end_edit(editing, how, (thread, running), |ask| {
            daemons.send(on, ask);
        });
        self.refresh(app);
    }

    fn follow_edit(&mut self, app: &App) {
        let PageContents::Thread(conversation) = &*self.shown else { return };
        let Some(editing) = conversation.borrow_mut().edit_gone(app) else { return };
        self.message_box.edit_gone(editing);
    }

    fn edit_again(&mut self, app: &App, edit: Edit, draft: String) -> String {
        let PageContents::Thread(conversation) = &*self.shown else { return draft };
        let (text, note) = edit.take_up(app, conversation, draft);
        if let Some(note) = note {
            self.note(note.to_owned());
        }
        text
    }

    fn empty_box(&mut self) {
        self.message_box.empty();
        self.follow_menu(false);
    }

    /// Where what is typed for `id` is: the page's box for the thread shown, or for a new thread without an `id`, or
    /// else its side chat pane's, and without either in the thread's draft.
    fn holder(&self, id: Option<ThreadAt>) -> DraftLocation {
        let Some(id) = id.filter(|id| self.shown_id() != Some(*id)) else { return DraftLocation::Page };
        match self.companions.children().get(&id).filter(|pane| pane.is_side_chat()) {
            Some(pane) => DraftLocation::Beside(id, pane.writing.clone()),
            None => DraftLocation::Parked(id),
        }
    }

    fn box_text(&self, id: Option<ThreadAt>) -> String {
        self.message_box.text_of(&self.holder(id))
    }

    /// Words sent as a reply, or with a denial, leave the box only once the thread has taken them, so an answer refused
    /// loses nothing typed. What is attached waits for a message, which an answer is not.
    fn answer_taken(&mut self, id: ThreadAt, event: &ThreadEvent) {
        let (ThreadEvent::Replied { reply: Reply::Wrote(words), .. }
        | ThreadEvent::Answered { answer: Answer::DenyWith(words), .. }) = event
        else {
            return;
        };
        let typed = self.message_box.box_of(&self.holder(Some(id)));
        if let Some(typed) = typed.filter(|typed| typed.text() == *words) {
            typed.set_text("");
            self.follow_menu(false);
        }
    }

    /// Said on the page wherever the thread's box is on screen, as a side chat's pane has no line of its own for it.
    fn tell(&mut self, id: ThreadAt, note: &str) {
        match self.holder(Some(id)) {
            DraftLocation::Parked(id) => self.message_box.park_note(id, note),
            DraftLocation::Page | DraftLocation::Beside(..) => self.note(note.to_owned()),
        }
    }

    fn put_in_box(
        &mut self,
        id: Option<ThreadAt>,
        texts: Vec<String>,
        files: Vec<Upload>,
        contexts: Vec<MessageContext>,
    ) {
        let holder = self.holder(id);
        let started_by = match &holder {
            DraftLocation::Page => None,
            DraftLocation::Beside(id, _) | DraftLocation::Parked(id) => {
                self.daemons.thread(*id).and_then(|thread| thread.started_by)
            }
        };
        if self.message_box.put(holder, texts, files, contexts, started_by) {
            self.follow_menu(false);
        }
    }

    fn place_of(&self, app: &App, machine: Machine, folder: &str, agent: Option<&str>) -> String {
        let folder = self.folder_on(app, machine, folder);
        match agent {
            Some(agent) => format!("{folder}, on {}", one_line(app, agent)),
            None => folder,
        }
    }

    fn folder_on(&self, app: &App, machine: Machine, folder: &str) -> String {
        let folder = one_line(app, &folder_as_shown(folder, self.home.as_deref()));
        match self.machines.paired_name(machine) {
            Some(name) => format!("{folder} on {}", one_line(app, &name)),
            None => folder,
        }
    }

    fn not_organized(&mut self, app: &App, thread: ThreadAt, change: &OrganizeAction, reason: &str) {
        self.onward.take_if(|onward| matches!(onward, PageMoveOn::Leaving { from, .. } if *from == thread));
        if let Some(said) = self.list.not_organized(app, thread, change, reason) {
            self.tell_organizing(thread, said);
        }
    }

    /// Said where the user is, since a thread is settled from its page as well as from the list.
    fn tell_organizing(&mut self, thread: ThreadAt, said: String) {
        match self.over.column() {
            Some(Column::Threads) => self.list.tell(said),
            _ => self.tell(thread, &said),
        }
    }

    fn note(&mut self, note: String) {
        if !self.notes.contains(&note) {
            self.notes.push(note);
        }
    }

    /// For a thread the daemon no longer has. `why` is in words for the user.
    fn let_go(&mut self, app: &App, id: ThreadAt, why: String) {
        let (held, submitted) = self.daemons.let_go(id);
        let (mut texts, mut files, mut contexts) = unsent(submitted);
        let thread = match self.conversation_of(id).zip(self.shown.leave()) {
            Some((conversation, leave)) => {
                let thread = conversation.borrow().thread();
                let typed = self.message_box.take(None, Vec::new());
                texts.push(typed.text);
                files.extend(typed.files);
                contexts.extend(typed.contexts);
                self.body.clear();
                // Not the thread's own folder, which may be a worktree deleted with it, or one made for it alone where
                // it had no project.
                let project = self.list.on(id.machine).project(thread.project);
                let folder = project.map_or_else(|| thread.folder.clone(), |project| project.folder.clone());
                let new = PageContents::New(UnstartedThread::named(Some(thread.agent.clone()), folder));
                self.replace_shown(app, leave, id.machine, new);
                self.empty_box();
                self.notes =
                    vec![format!("The daemon no longer has this thread: {why}. Enter starts a new thread here.")];
                thread
            }
            None => {
                texts.push(self.box_text(Some(id)));
                if let Some(pane) = self.companions.child_mut(id) {
                    pane.writing.set_text("");
                    pane.say(format!("The daemon no longer has this thread: {why}."));
                    self.draw_companion(app, Companion::Child(id));
                }
                let draft = self.message_box.unpark(id);
                files.extend(draft.files);
                contexts.extend(draft.contexts);
                let Some(thread) = held else { return };
                thread.read()
            }
        };
        texts.retain(|text| !text.is_empty());
        if !texts.is_empty() || !files.is_empty() || !contexts.is_empty() {
            let whose = match one_line(app, &thread.title()) {
                title if title.is_empty() => {
                    let place = self.place_of(app, id.machine, &thread.folder, Some(&thread.agent));
                    format!("the new thread in {place}, which the daemon no longer has ({why})")
                }
                title => {
                    let folder = self.folder_on(app, id.machine, &thread.folder);
                    format!("the thread “{title}”, in {folder}, which the daemon no longer has ({why})")
                }
            };
            self.message_box.keep(KeptMessage { text: above(texts, ""), files, contexts, whose });
        }
        self.refresh(app);
    }

    /// The connection that ended answers nothing it was asked: an open waiting on it is refused, and what the daemon
    /// had yet to show it took is sent again on the next connection or, if none is to come, given back.
    fn disconnect(
        &mut self,
        app: &App,
        machine: Machine,
        disconnected: &Disconnected,
        DroppedConnection { unanswered, unsent }: DroppedConnection,
    ) {
        let retrying = disconnected.retrying;
        self.list.set_down(machine, Some(down_word(disconnected)));
        self.list.unlist(machine);
        if !retrying {
            for (thread, submitted) in unsent {
                self.give_back(app, ThreadAt::new(machine, thread), submitted);
            }
            if self.on == machine {
                self.start_refused(app, GAVE_UP.to_owned());
            }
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
            if let PendingRequest::Thread(_)
            | PendingRequest::SideChat(_)
            | PendingRequest::AddProject(_)
            | PendingRequest::NoProject
            | PendingRequest::RenameProject
            | PendingRequest::ProjectFromThread(_)
            | PendingRequest::SetDefaults
            | PendingRequest::SetActions = asked
            {
                self.refused(app, machine, asked, DROPPED);
            }
        }
        if self.on == machine {
            self.with_panes(app, |companions, around| companions.disconnected(app, around));
            let mut dialogs = self.dialogs.borrow_mut();
            dialogs.actions.unanswered(DROPPED);
            dialogs.issues.unanswered(DROPPED);
            dialogs.search.unanswered(DROPPED);
            drop(dialogs);
            if let PageContents::Thread(conversation) = &*self.shown {
                conversation.borrow_mut().set_reachable(app, false);
            }
        }
        for (_, conversation) in self.children_shown().filter(|(id, _)| id.machine == machine) {
            conversation.borrow_mut().set_reachable(app, false);
        }
        if machine == Machine::HERE {
            self.dialogs.borrow_mut().machines.daemon_lost();
        }
        // A machine that is down no longer holds up `find_home`, which waits for every machine to list.
        self.find_home(app);
        self.redraw(app);
    }

    /// The terminal shown is followed again once its thread is opened again, not here.
    fn reconnect(&mut self, app: &App, machine: Machine) {
        self.list.set_down(machine, None);
        if self.on == machine {
            self.message_box.menu.unasked();
        }
        if self.dialogs.borrow().schedules.follows(machine) {
            self.daemons.send(machine, ClientMessage::Schedules);
        }
        let children = self.companions.children().keys();
        let unopened = children.filter(|id| id.machine == machine && self.child(**id).is_none());
        for id in unopened.copied().collect::<Vec<_>>() {
            self.open_child(app, id);
        }
        if self.on == machine {
            self.with_panes(app, |companions, around| companions.reconnected(app, around));
        }
        if let PageContents::New(new) = &*self.shown
            && let Some(starting) = new.starting()
            && self.on == machine
        {
            self.ask_daemon(machine, starting.message(&new.folder), PendingRequest::Start);
        }
        self.redraw(app);
    }

    /// The other of the palette and the keys view goes first, so that this one shows over what that one covered.
    fn show_search(&mut self, app: &App, which: DialogKind) {
        if matches!(self.over.dialog, Some(DialogKind::Search | DialogKind::Keys)) {
            self.put_away(app);
        }
        // Asked before the view covers it, since what works depends on what has the keyboard.
        let (offered, from) = match which {
            DialogKind::Keys => (Vec::new(), Some(self.keys_here())),
            _ => (self.palette_commands(app), None),
        };
        let settings = self.works(app, Command::Settings);
        let focused = app.focused();
        if !self.over.is_none() {
            let dialog = self.over.dialog.take();
            match dialog {
                Some(dialog) => {
                    self.dialogs.borrow().get(dialog).view().visible(false);
                }
                None if self.over.beneath == Some(Column::Threads) => self.list.covered(),
                None => {}
            }
            self.over.searched_from = Some((dialog, focused));
        }
        self.put_up(app, which);
        {
            let search = &mut self.dialogs.borrow_mut().search;
            match from {
                Some(from) => search.show_keys(from, &self.keys.borrow()),
                None => search.show(self.shown_id().map(|shown| shown.id), offered, settings),
            }
        }
        self.draw_over(app);
    }

    fn keys_here(&self) -> KeysOrigin {
        // While find is open its keys take the place of those that answer what the thread asks.
        let finding = self.over.is_none() && self.keys_in().is_none() && self.find.is_open();
        let (heading, hints) = match (self.over.dialog, self.over.beneath) {
            (Some(kind), _) => self.dialogs.borrow().get(kind).keys(),
            (None, Some(Column::Threads)) => ("Here, in the projects list", self.list.named.all()),
            (None, Some(Column::Details)) => ("Here, in the details", details::HINTS.to_vec()),
            (None, None) if let Some(pane) = self.keys_in().and_then(|companion| self.companions.get(companion)) => {
                pane.keys()
            }
            (None, None) if finding => ("Here, on the page", self.named.all()),
            (None, None) => ("Here, on the page", self.answer_hints().into_iter().chain(self.named.all()).collect()),
        };
        KeysOrigin { heading, own: hints.into_iter().filter(|hint| hint.command.is_none()).collect() }
    }

    fn answer_hints(&self) -> Vec<Hint> {
        match &*self.shown {
            PageContents::Thread(conversation) => conversation.borrow().answer_hints().to_vec(),
            PageContents::New(_) => Vec::new(),
        }
    }

    fn palette_commands(&self, app: &App) -> Vec<search::OfferedCommand> {
        let place = self.place();
        let works = |command| self.works(app, command);
        let bindings = self.keys.borrow();
        let offered = keys::COMMANDS.iter().filter(|entry| entry.offered(place) && works(entry.command));
        let offered = offered.map(|entry| search::OfferedCommand {
            command: entry.command,
            title: self.command_title(app, entry.command),
            key: bindings.key_of(entry.command, works).filter(|_| entry.place.holds(place)),
        });
        offered.collect()
    }

    fn command_title(&self, app: &App, command: Command) -> &'static str {
        let entry = keys::entry_of(command);
        if !matches!(entry.owner, Owner::Screen | Owner::Shell) {
            let title = self.reading(entry.owner, Seat::Keys, |feature, model| feature.title(app, command, model));
            return title.unwrap_or(entry.title);
        }
        match command {
            Command::ThreadsColumn if !self.interface.shows(Column::Threads) => "Show projects column",
            Command::DetailsColumn if !self.interface.shows(Column::Details) => "Show details column",
            Command::PreviousAgents if self.previous_open() => "Hide previous agents",
            _ if self.lists(command) => self.list.title(app, command),
            Command::Worktree if self.choice.is_on() => "Start without a worktree",
            Command::SettleCurrent if self.shown_summary().is_some_and(|thread| thread.place.settled.is_some()) => {
                "Un-settle thread"
            }
            command => keys::entry_of(command).title,
        }
    }

    /// The palette or the keys view goes, and what it went over shows again as it was.
    fn put_away(&mut self, app: &App) {
        let Some((dialog, focused)) = self.over.searched_from.take() else { return self.reveal(app) };
        self.hide(DialogKind::Search);
        self.over.dialog = dialog;
        if let Some(dialog) = dialog {
            self.dialogs.borrow().get(dialog).view().visible(true);
        }
        self.frame(app);
        match dialog {
            Some(dialog) => self.dialogs.borrow_mut().get_mut(dialog).shown_again(app),
            None if self.over.beneath == Some(Column::Threads) => self.list.shown_again(),
            None => {}
        }
        if let Some(focused) = focused {
            app.focus(&focused);
        }
        self.draw_over(app);
        // The page beside the threads gets back its room beside the details.
        if self.page_shows() {
            self.refresh(app);
        }
    }

    fn search_due(&mut self, app: &App, typed: u64) {
        let ask = self.dialogs.borrow_mut().search.due(typed);
        if let Some(ask) = ask {
            let ticket = self.up(self.on).then(|| self.daemons.request(self.on, ask)).flatten();
            self.dialogs.borrow_mut().search.asking(ticket);
        }
        if matches!(self.over.dialog, Some(DialogKind::Search | DialogKind::Keys)) {
            self.draw_over(app);
        }
    }

    fn refuse_open(&mut self, app: &App, reason: &str) {
        self.find_after = None;
        if self.over.dialog == Some(DialogKind::Search) {
            self.dialogs.borrow_mut().search.tell(format!("Cannot open it: {}", shown_reason(app, reason)));
            self.draw_over(app);
        } else {
            self.list.refuse(app, reason);
        }
    }

    fn open_find(&mut self, app: &App, query: Option<&str>, from: Option<ItemId>) {
        let PageContents::Thread(conversation) = &*self.shown else { return };
        self.find.open(query);
        conversation.borrow_mut().find(app, &self.find.query(), from);
        self.find.ran();
        self.refresh(app);
    }

    /// A side chat's hit is lit in its pane, as the thread shown's is on the page.
    fn find_waiting(&mut self, app: &App) {
        let Some((thread, query, item)) = self.find_after.take() else { return };
        let beside = self.child(thread).filter(|_| self.is_side_chat_pane(thread)).cloned();
        match beside {
            _ if !self.over.is_none() => {}
            _ if self.shown_id() == Some(thread) => return self.open_find(app, Some(&query), Some(item)),
            Some(conversation) => {
                conversation.borrow_mut().find(app, &query, Some(item));
                return self.draw_companion(app, Companion::Child(thread));
            }
            None => {}
        }
        let opening = self.side_chat_wanted == Some(thread) || self.companions.children().contains_key(&thread);
        if self.wanted == Some(thread) || opening {
            self.find_after = Some((thread, query, item));
        }
    }

    fn find_due(&mut self, app: &App, typed: u64) {
        if !self.find.due(typed) {
            return;
        }
        if let PageContents::Thread(conversation) = &*self.shown {
            conversation.borrow_mut().find(app, &self.find.query(), None);
        }
        self.find.ran();
        self.refresh(app);
    }

    fn find_key(&mut self, app: &App, key: &KeyEvent) -> bool {
        let PageContents::Thread(conversation) = &*self.shown else { return false };
        let conversation = conversation.clone();
        let forward = match () {
            () if key.matches("escape") => {
                self.find.close();
                conversation.borrow_mut().end_find(app);
                self.message_box.focus();
                self.refresh(app);
                return true;
            }
            () if key.matches("enter") => true,
            () if key.matches("shift+enter") => false,
            () if conversation.borrow().scroll_key(key) => {
                self.refresh(app);
                return true;
            }
            () => return false,
        };
        if self.find.looked() {
            conversation.borrow_mut().find_step(app, forward);
        } else {
            self.find_due(app, self.find.latest());
        }
        self.refresh(app);
        true
    }

    fn list_changed(&mut self, app: &App) {
        self.find_home(app);
        self.browse();
        let rows = self.list.row_threads().map(|(id, thread, asks)| {
            (id, thread.title.as_str(), WatchedThread { state: thread.state, asks, unseen: thread.unseen })
        });
        self.notifications.watch(app, self.focused, rows);
        self.draw_threads(app);
        if self.over.dialog == Some(DialogKind::Search) {
            self.draw_over(app);
        }
        self.refresh(app);
    }

    fn browse(&mut self) {
        let daemons = &self.daemons;
        self.list.browse(|machine, request| daemons.up(machine).then(|| daemons.request(machine, request)).flatten());
    }

    fn ask_repositories(&mut self, machine: Machine) {
        let ticket = self.daemons.request(machine, ClientMessage::Repositories);
        self.list.asking_repositories(machine, ticket);
    }

    fn list_typed(&mut self, app: &App) {
        self.list.typed_anew();
        self.list_changed(app);
    }

    /// Only the widgets whose colors stay as they are drawn.
    fn apply_theme(&self, app: &App) {
        let theme = app.theme();
        for quiet in [&self.title, &self.status, &self.runs_alone, &self.aside, &self.cue] {
            quiet.fg(theme.muted);
        }
        for plain in [&self.asks, &self.subagent_lead, &self.limits] {
            plain.fg(theme.foreground);
        }
        self.refusal.fg(theme.error);
        self.others.fg(theme.warning);
        self.message_box.apply_theme(&theme, self.box_edge(&theme));
    }

    fn box_edge(&self, theme: &Theme) -> Color {
        if matches!(self.panes.keys(), Pane::Companion(_)) { theme.border } else { theme.accent }
    }

    /// Each view takes the new theme as it next shows.
    fn retheme(&mut self, app: &App) {
        let colors = self.look.colors(app);
        if colors.in_force(app) {
            return;
        }
        colors.apply(app);
        if let PageContents::Thread(conversation) = &*self.shown {
            conversation.borrow_mut().retheme(app);
        }
        for (_, conversation) in self.children_shown() {
            conversation.borrow_mut().retheme(app);
        }
        self.companions.retheme(app);
        self.redraw(app);
    }

    fn redraw(&mut self, app: &App) {
        self.frame(app);
        self.draw(app);
    }

    fn draw(&mut self, app: &App) {
        if self.over.beneath != Some(Column::Threads) {
            self.draw_threads(app);
        }
        self.draw_companions(app);
        self.draw_over(app);
        self.refresh(app);
    }
}

/// The context of the dialog lent out, whose asks wait in `queued` until the dialogs are given back.
impl Context for Screen {
    fn model(&self) -> Model<'_> {
        Screen::model(self)
    }

    fn queue(&mut self, ask: Ask) {
        self.queued.push(ask);
    }
}

impl DialogSurroundings for Screen {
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
        self.daemons.down(self.on).as_ref().map(down_word)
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

    fn branches(&self) -> Option<BranchList> {
        self.shown_folder().and_then(|folder| self.daemons.branches(self.on, &folder))
    }

    fn agents(&self) -> Option<(String, Lineage)> {
        self.agents_of()
    }

    fn writer(&self, machine: Machine) -> Option<(Writer, Vec<String>)> {
        self.offered(machine).and_then(|offered| offered.writer)
    }

    fn held(&self, app: &App) -> settings::SettingsValues {
        let offered = self.offered(self.on);
        let projects = self.machines.all().into_iter().flat_map(|machine| {
            let on = Screen::machine_named(self, app, machine).map(|name| format!(" on {name}"));
            let projects = self.list.on(machine).projects().into_iter();
            projects.map(move |project| {
                let name = format!("{}{}", one_line(app, &project.title), on.as_deref().unwrap_or_default());
                (ProjectAt::new(machine, project.id), name, project)
            })
        });
        settings::SettingsValues {
            on: self.on,
            models: self.daemons.models().clone(),
            machine: Screen::machine_named(self, app, self.on),
            theme: self.look.choice(),
            themes: self.look.offered(),
            notify: self.notifications.mode(),
            visibility: self.visibility.chosen(),
            every_project: self.interface.lists_every_project(),
            mode: offered.as_ref().map(|offered| offered.default_mode).unwrap_or_default(),
            writer: offered.as_ref().and_then(|offered| offered.writer.clone()).map(|(writer, _)| writer),
            accounts: offered.map(|offered| offered.accounts).unwrap_or_default(),
            projects: projects.collect(),
        }
    }

    fn bindings(&self) -> Ref<'_, Keys> {
        self.keys.borrow()
    }

    fn disconnected(&self, name: &str) -> Option<Disconnected> {
        self.machines.named(name).and_then(|machine| self.daemons.down(machine))
    }

    fn ask_awaiting(&mut self, machine: Machine, message: ClientMessage, awaited: DialogRequest) -> bool {
        let asked = match awaited {
            DialogRequest::SetDefaults => PendingRequest::SetDefaults,
            DialogRequest::SetActions => PendingRequest::SetActions,
            DialogRequest::ChangeAccount => PendingRequest::ChangeAccount,
        };
        self.ask_daemon(machine, message, asked)
    }
}

/// T3 Code's `parseSideChatCommand`: `/side` or `/btw`, alone or before what the side chat is sent first.
fn side_command(text: &str) -> Option<&str> {
    let rest = text.trim_start().strip_prefix('/')?;
    let (name, after) = rest.split_at(rest.find(char::is_whitespace).unwrap_or(rest.len()));
    (name.eq_ignore_ascii_case("side") || name.eq_ignore_ascii_case("btw")).then(|| after.trim())
}

fn unsent(submitted: Vec<SubmittedMessage>) -> (Vec<String>, Vec<Upload>, Vec<MessageContext>) {
    let (mut texts, mut files, mut contexts) = (Vec::new(), Vec::new(), Vec::new());
    for sent in submitted {
        texts.push(sent.text);
        files.extend(sent.files);
        contexts.extend(sent.contexts);
    }
    (texts, files, contexts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::ARM_AFTER;
    use crate::message_box::PLACEHOLDER;
    use crate::testing::*;
    use lithium_protocol::Bytes;
    use lithium_protocol::{
        AcceptedAnswers, Answer, Change, Contents, DaemonLine, Diff, FileDiff, FileEntry, ForkedFrom, Head, ItemId,
        ItemKind, Limit, LimitReading, Limits, Models, NewWorktree, ProjectRepository, Question, RemoteChild, Reply,
        RequestId, RuntimeMode, Setting, Settings, Since, ThreadEvent, ThreadPlace, ThreadState, ThreadSummary,
        UsedPercent, Window,
    };
    use opentui::testing::TestApp;
    use std::num::NonZeroU32;
    use std::time::Duration;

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
        let ClientMessage::Send { text: typed, attachments, .. } = &unnamed(&sent.borrow())[0] else { panic!() };
        assert_eq!((typed.as_str(), &attachments[..]), ("Look", &[image, text][..]));
    }

    /// A comment's words, file, and lines are what the agent is told the code is, and they are the user's own work.
    #[test]
    fn a_threads_draft_and_its_comments_are_in_its_box_after_the_interface_quits_and_starts_again_until_sent() {
        let directory = TestDirectory::new("drafts");
        let open = || starting_with(80, 20, StartPage::Thread(Box::new(earlier())), Drafts::in_state(&directory.0));
        let typed = |app: &TestApp| boxed(&settled(app)).contains("Half a thought");
        let (first, _) = open();
        first.type_text("Half a thought");
        first.press("alt+c");
        let request = request_of(|message| matches!(message, ClientMessage::Diff { .. }));
        let hunks = Contents::Hunks("@@ -1,2 +1,3 @@\n fn main() {\n+    run();\n }\n".to_owned());
        let file = FileDiff {
            path: "src/lib.rs".to_owned(),
            from: None,
            change: Change::Modified,
            lines: None,
            contents: hunks,
        };
        let diff = Diff { since: Since::Started("abc1234".to_owned()), files: vec![file], cut: vec![] };
        first.proxy().send(DaemonLine::answer(request, DaemonMessage::Diff { thread: THREAD, diff })).unwrap();
        settled(&first);
        for key in ["c", "down", "enter"] {
            first.press(key);
        }
        first.type_text("Call it once");
        for key in ["enter", "escape", "ctrl+c"] {
            first.press(key);
        }

        let (again, sent) = open();
        let kept = typed(&again) && boxed(&settled(&again)).contains("lib.rs");
        again.press("enter");
        again.press("ctrl+c");

        assert!(kept, "the draft is not in the box:\n{}", settled(&again));
        let [ClientMessage::Send { text, .. }] = &unnamed(&sent.borrow())[..] else { panic!("{:?}", sent.borrow()) };
        for told in ["Half a thought", "src/lib.rs", "Call it once", "+    run();"] {
            assert!(text.contains(told), "{told:?} is not in what the agent is sent:\n{text}");
        }
        let reopened = boxed(&settled(&open().0));
        assert!(
            !reopened.contains("Half a thought") && !reopened.contains("lib.rs"),
            "what was sent is back:\n{reopened}"
        );
    }

    #[test]
    fn up_recalls_the_prompts_sent_newest_first_and_never_replaces_what_is_typed() {
        let mut thread = earlier();
        thread.apply(&ThreadEvent::MessageWaiting {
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
            |sent| matches!(sent, ClientMessage::Files { folder, query } if folder == "/home/someone/project" && query == "mai"),
        );
        let entries = vec![FileEntry { path: "src/main.rs".to_owned(), folder: false }];
        app.proxy().send(DaemonLine::answer(request, DaemonMessage::Files { entries, truncated: false })).unwrap();
        settled(&app);

        app.press("enter");
        let sends = |sent: &[ClientMessage]| {
            unnamed(sent).into_iter().filter(|sent| matches!(sent, ClientMessage::Send { .. })).collect::<Vec<_>>()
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
            DaemonMessage::List { agents, choosing, accounts: Vec::new(), remembered, projects, threads: threads() }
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

        assert_eq!(rows(&unlisted)[0], "Earlier question · test idle", "{unlisted}");
        assert_eq!(rows(&unknown)[0], "Earlier question · Lithium · test idle", "{unknown}");
        let expected = [
            "Earlier question · Lithium · main · test idle",
            "Earlier question · Lithium · 1a2b3c4 · test idle",
            "Earlier question · Lithium · test idle",
        ];
        assert_eq!(heads, expected);
        assert_eq!(in_worktree, "new thread · Lithium · worktree lithium-1 · test idle");
        assert_eq!(worktree_gone, "new thread · Lithium · worktree · test idle");
    }

    #[test]
    fn the_bar_is_one_row_and_its_state_is_never_run_into() {
        let mut thread = Thread::new(THREAD, "test", "/");
        thread.apply(&ThreadEvent::MessageWaiting {
            item: ItemId(0),
            text: "Fix the flaky test".to_owned(),
            send_id: None,
            selection: None,
            attachments: Vec::new(),
            held: false,
            unattended: false,
        });
        for width in [10, 30, 52, 80] {
            let (app, _) = showing(width, 10, thread.clone());
            app.proxy().send(dropped()).unwrap();
            let frame = settled(&app);

            let status = cut_end(&app, "reconnecting", usize::from(width - LEFT - RIGHT));
            let bar = frame.lines().next().unwrap().trim_end();
            let before = bar.strip_suffix(status.as_str()).unwrap_or_else(|| panic!("{width}: {bar:?}\n{frame}"));
            assert!(before.ends_with(' '), "{width}: the state was run into: {bar:?}");
            assert!(!before.trim().starts_with('·'), "{width}: a separator with no title: {bar:?}");
            // Skips the session row, which here says only that the limits are not yet known.
            let mut under = frame.lines().skip(1).map(str::trim_start).skip_while(|row| row.starts_with("limits:"));
            let under = under.next().unwrap();
            assert!(under.starts_with("No"), "{width}: the bar took two rows\n{frame}");
        }
    }

    #[test]
    fn while_the_link_is_down_the_page_says_why_and_that_it_reconnects_and_a_message_stays_in_the_box() {
        let (app, sent) = asked();
        app.proxy().send(dropped()).unwrap();

        app.type_text("Are you there?");
        for key in ["enter", "escape", "ctrl+y", "ctrl+n"] {
            app.press(key);
        }
        let frame = settled(&app);
        app.press("alt+l");
        let list = settled(&app);

        assert!(sent.borrow().is_empty(), "sent {:?} while the link was down", sent.borrow());
        assert!(rows(&frame)[0].ends_with("· test reconnecting"), "{frame}");
        let said = "No link to the daemon: the daemon closed the connection. Reconnecting; until then nothing is sent, \
                    and what you type stays in the box.";
        assert_eq!(under_bar(&frame), said, "{frame}");
        assert!(boxed(&frame).contains("Are you there?"), "the message left the box:\n{frame}");
        assert_eq!(rows(&list)[0], "Projects reconnecting", "{list}");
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
        app.proxy().send(DaemonLine::answer(request, DaemonMessage::Found { threads, messages: Vec::new() })).unwrap();
        settled(app);
        app.press("enter");
    }

    /// The id each search sent carries, in the order sent.
    fn searched() -> Vec<RequestId> {
        let searches = requests().into_iter().filter(|(_, sent)| matches!(sent, ClientMessage::Search { .. }));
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
        app.proxy().send(DaemonMessage::Opened { thread: notes(4) }).unwrap();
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

    #[test]
    fn once_the_link_is_back_each_thread_followed_is_opened_again_and_shows_what_happened_meanwhile_once() {
        let (app, sent) = listing(80, 30, threads());
        app.press("alt+l");
        app.press("enter");
        app.proxy().send(DaemonMessage::Opened { thread: notes(4) }).unwrap();
        settled(&app);
        // What is typed for it keeps it followed once it no longer shows.
        app.type_text("Typed for the notes");
        app.press("alt+l");
        for key in ["down", "down", "enter"] {
            app.press(key);
        }
        app.proxy().send(DaemonMessage::Opened { thread: earlier() }).unwrap();
        app.proxy().send(dropped()).unwrap();
        settled(&app);
        let sent_down = besides_leaving(&sent.borrow());
        let before = sent.borrow().len();
        app.proxy().send(Reconnected).unwrap();
        settled(&app);
        let sent_back = sent.borrow()[before..].to_vec();
        let answered = [
            ThreadEvent::Answered { item: ItemId(2), answer: Answer::Allow, at: None },
            ThreadEvent::TurnCompleted { at: None },
        ];
        for message in [
            DaemonMessage::List {
                projects: projects_of(&threads()),
                remembered: Default::default(),
                agents: vec!["test".to_owned()],
                threads: threads(),
                choosing: Vec::new(),
                accounts: Vec::new(),
            },
            DaemonMessage::Opened { thread: earlier_and_meanwhile() },
            DaemonMessage::Opened { thread: changed(notes(4), &answered) },
        ] {
            app.proxy().send(message).unwrap();
        }
        let shown = settled(&app);
        app.press("alt+l");
        app.press("enter");
        let other = settled(&app);

        let open = |id| ClientMessage::Open { thread: ThreadId(id) };
        assert_eq!(sent_down, [open(4), open(1)]);
        assert_eq!(sent_back, [ClientMessage::List, open(1), open(4)]);
        let then = besides_leaving(&besides_visits(&sent.borrow()[before + sent_back.len()..]));
        assert_eq!(then, [ClientMessage::Look { thread: ThreadId(4) }], "going back to the other asked for it again");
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
    fn a_reply_lost_as_the_link_drops_leaves_the_question_asking_and_the_words_in_the_box() {
        let (app, sent) = questioned(80, 30, vec![library()]);
        app.type_text("Neither");
        for key in ["shift+tab", "ctrl+y"] {
            app.press(key);
        }
        let reply = sent.borrow().last().cloned().unwrap();
        app.proxy().send(dropped()).unwrap();
        app.proxy().send(Reconnected).unwrap();
        app.proxy().send(DaemonMessage::Opened { thread: questioning(vec![library()], &[]) }).unwrap();
        let caught_up = settled(&app);
        app.press("ctrl+y");
        let sent_at_once = unnamed(&sent.borrow());
        app.advance(ARM_AFTER);
        let armed = settled(&app);
        app.press("ctrl+y");

        assert_eq!(panel(&caught_up)[0], "? Which library?", "{caught_up}");
        assert_eq!(panel(&armed)[3], "› In your own words · Neither", "{armed}");
        assert!(boxed(&caught_up).contains("Neither"), "the words typed left the box:\n{caught_up}");
        let open = ClientMessage::Open { thread: THREAD };
        assert_eq!(sent_at_once, [reply.clone(), ClientMessage::List, open.clone()]);
        assert_eq!(unnamed(&sent.borrow()), [reply.clone(), ClientMessage::List, open, reply]);
    }

    #[test]
    fn questions_replied_to_while_the_link_was_down_show_the_next_once_caught_up_with_a_fresh_mark() {
        let (app, sent) = questioned(80, 30, vec![features(), library()]);
        for key in ["tab", "ctrl+y"] {
            app.press(key);
        }
        app.proxy().send(dropped()).unwrap();
        app.proxy().send(Reconnected).unwrap();
        let meanwhile = questioning(vec![features(), library()], &[Reply::Chose(vec![0])]);
        app.proxy().send(DaemonMessage::Opened { thread: meanwhile }).unwrap();
        let caught_up = settled(&app);
        app.press("ctrl+y");
        let sent_at_once = sent.borrow().len();
        app.advance(ARM_AFTER);
        let armed = settled(&app);
        app.press("ctrl+y");

        assert!(!caught_up.contains("no longer has"), "the copy held was let go:\n{caught_up}");
        assert!(in_order(&caught_up, &["Answered: Which features?", "  Dark mode", "? 2 of 2 · Which library?"]));
        assert_eq!(panel(&armed)[1], "› date-fns · Small and modular", "{armed}");
        assert_eq!(sent_at_once, 2, "a key acted the moment the thread was caught up");
        let reply = ClientMessage::Reply { thread: THREAD, item: ItemId(3), question: 1, reply: Reply::Chose(vec![0]) };
        assert_eq!(sent.borrow().last(), Some(&reply));
    }

    #[test]
    fn until_the_thread_shown_is_caught_up_nothing_is_sent_to_it_and_its_keys_act_after_their_moment() {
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
            if let DaemonMessage::Event { event, .. } = message {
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
        let sent_catching_up = unnamed(&sent.borrow());
        app.proxy().send(DaemonMessage::Opened { thread }).unwrap();
        settled(&app);
        app.press("ctrl+y");
        let sent_at_once = sent.borrow().len();
        app.advance(ARM_AFTER);
        app.press("ctrl+y");
        app.press("enter");

        assert_eq!(sent_catching_up, [ClientMessage::List, ClientMessage::Open { thread: THREAD }]);
        assert_eq!(rows(&catching_up)[2], "Catching up with the daemon; nothing is sent until then.", "{catching_up}");
        assert!(boxed(&catching_up).contains("Too soon"), "{catching_up}");
        assert_eq!(sent_at_once, 2, "an answer key acted the moment the thread was caught up");
        let allow = ClientMessage::Answer { thread: THREAD, item: ItemId(4), answer: Answer::Allow };
        let send = message_into(THREAD, "Too soon", ItemId(2));
        assert_eq!(unnamed(&sent.borrow())[2..], [allow, send]);
    }

    fn asked_in(id: u64, folder: &str, text: &str) -> Thread {
        let thread = Thread::new(ThreadId(id), "test", folder);
        changed(
            thread,
            &[
                ThreadEvent::MessageWaiting {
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
            .send(DaemonMessage::List {
                agents,
                remembered,
                projects,
                threads,
                choosing: Vec::new(),
                accounts: Vec::new(),
            })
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
        app.proxy().send(DaemonMessage::Opened { thread: elsewhere() }).unwrap();
        let let_go = settled(&app);
        app.press("alt+r");
        app.press("enter");
        let sent_then = besides_leaving(&sent.borrow());

        assert_eq!(rows(&let_go)[0], "new thread · project · test idle", "{let_go}");
        let gone = "what it holds as thread 1 is another conversation, in /srv/other";
        let said = format!(
            "The daemon no longer has this thread: {gone}. Enter starts a new thread here. Kept: what you had typed \
             for the thread “Earlier question”, in ~/project, which the daemon no longer has ({gone}). alt+r puts it \
             in the box."
        );
        assert_eq!(under_bar(&let_go), said, "{let_go}");
        assert!(!boxed(&let_go).contains("Typed for the earlier thread"), "{let_go}");
        assert!(!let_go.contains("Earlier answer") && !let_go.contains("Another store's"), "{let_go}");
        let open = ClientMessage::Open { thread: THREAD };
        assert_eq!(sent_then, [ClientMessage::List, open, start(Some("test"), PROJECT)]);

        let (app, sent) = screen();
        app.type_text("Typed for the earlier thread");
        back(&app, listed());
        app.proxy().send(DaemonMessage::Opened { thread: elsewhere() }).unwrap();
        settled(&app);
        app.press("alt+l");
        app.press("enter");
        app.proxy().send(DaemonMessage::Opened { thread: elsewhere() }).unwrap();
        let other = settled(&app);
        app.press("enter");

        assert_eq!(rows(&other)[0], "Another store's question · test idle", "{other}");
        assert!(other.contains("Its answer") && !other.contains("Earlier answer"), "{other}");
        assert!(!boxed(&other).contains("Typed for"), "what was typed for the thread let go went to another:\n{other}");
        let open = ClientMessage::Open { thread: THREAD };
        let asked: Vec<ClientMessage> = besides_leaving(&sent.borrow())
            .into_iter()
            .filter(|sent| !matches!(sent, ClientMessage::Seen { .. }))
            .collect();
        assert_eq!(asked, [ClientMessage::List, open.clone(), open], "choosing the other only opens it");
    }

    #[test]
    fn a_thread_the_daemon_does_not_have_is_forgotten_and_its_number_is_free_for_a_thread_of_the_daemons() {
        let (app, sent) = screen();
        app.type_text("Typed for the earlier thread");
        back(&app, Vec::new());
        app.proxy().send(DaemonMessage::Refused { reason: "this daemon has no thread 1".to_owned() }).unwrap();
        let forgotten = settled(&app);
        app.proxy().send(listed(summary(1, PROJECT, "Made anew", ThreadState::Idle))).unwrap();
        settled(&app);
        app.press("alt+l");
        app.press("enter");
        let chosen = settled(&app);
        app.proxy().send(DaemonMessage::Opened { thread: asked_in(1, PROJECT, "Made anew") }).unwrap();
        let opened = settled(&app);
        let before = sent.borrow().len();
        back(&app, Vec::new());
        settled(&app);

        let said = "The daemon no longer has this thread: this daemon has no thread 1. Enter starts a new thread here.";
        assert!(under_bar(&forgotten).starts_with(said), "{forgotten}");
        assert!(under_bar(&forgotten).contains("Kept: what you had typed for the thread “Earlier question”"));
        assert!(!forgotten.contains("Earlier answer"), "{forgotten}");
        assert!(!chosen.contains("Earlier answer"), "the thread forgotten showed for the daemon's:\n{chosen}");
        assert_eq!(rows(&opened)[0], "Made anew · test idle", "{opened}");
        let open = ClientMessage::Open { thread: THREAD };
        assert_eq!(besides_visits(&sent.borrow()[..before]), [ClientMessage::List, open.clone(), open.clone()]);
        assert_eq!(besides_visits(&sent.borrow()[before..]), [ClientMessage::List, open]);
    }

    #[test]
    fn a_thread_started_with_the_number_of_one_forgotten_is_asked_for_once_on_the_next_connection() {
        let (app, sent) = screen();
        app.type_text("Typed for the earlier thread");
        back(&app, Vec::new());
        app.proxy().send(DaemonMessage::Refused { reason: "this daemon has no thread 1".to_owned() }).unwrap();
        settled(&app);
        app.press("alt+r");
        app.press("enter");
        app.proxy().send(DaemonMessage::Opened { thread: Thread::new(THREAD, "test", PROJECT) }).unwrap();
        settled(&app);
        let before = sent.borrow().len();
        back(&app, Vec::new());
        settled(&app);

        let first = message(THREAD, "Typed for the earlier thread");
        assert_eq!(unnamed(&sent.borrow())[before - 2..before], [start(Some("test"), PROJECT), first]);
        assert_eq!(unnamed(&sent.borrow())[before..], [ClientMessage::List, ClientMessage::Open { thread: THREAD }]);
    }

    #[test]
    fn what_was_typed_for_a_thread_not_shown_that_the_daemon_no_longer_has_is_kept_and_the_page_shown_says_so() {
        let (app, sent) = listing(80, 30, threads());
        app.press("alt+l");
        app.press("enter");
        app.proxy().send(DaemonMessage::Opened { thread: notes(4) }).unwrap();
        settled(&app);
        app.type_text("Typed for the notes");
        app.press("alt+l");
        for key in ["down", "down", "enter"] {
            app.press(key);
        }
        app.proxy().send(DaemonMessage::Opened { thread: earlier() }).unwrap();
        settled(&app);
        app.type_text("Typed here");
        back(&app, threads());
        app.proxy().send(DaemonMessage::Opened { thread: earlier() }).unwrap();
        app.proxy().send(DaemonMessage::Refused { reason: "this daemon has no thread 4".to_owned() }).unwrap();
        let frame = settled(&app);
        app.press("alt+r");
        let taken = settled(&app);

        assert_eq!(rows(&frame)[0], "Earlier question · project · test idle", "{frame}");
        let said = "Kept: what you had typed for the thread “Write the notes”, in ~/project, which the daemon no longer \
                    has (this daemon has no thread 4). alt+r puts it in the box.";
        assert_eq!(under_bar(&frame), said, "{frame}");
        assert!(!boxed(&frame).contains("Typed for the notes") && boxed(&frame).contains("Typed here"), "{frame}");
        assert!(in_order(&boxed(&taken), &["Typed for the notes", "Typed here"]), "{taken}");
        assert_eq!(sent.borrow().iter().filter(|sent| matches!(sent, ClientMessage::Send { .. })).count(), 0);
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
        app.proxy().send(DaemonMessage::Opened { thread: earlier() }).unwrap();
        let caught_up = settled(&app);

        assert!(!down.contains("Not taken") && boxed(&down).contains("Typed after"), "{down}");
        assert_eq!(
            unnamed(&sent.borrow()),
            [ClientMessage::List, ClientMessage::Open { thread: THREAD }, message(THREAD, "Not taken")]
        );
        assert!(!boxed(&caught_up).contains("Not taken"), "{caught_up}");
    }

    #[test]
    fn a_message_the_daemon_had_not_shown_it_took_as_the_link_dropped_is_sent_again_unless_the_thread_holds_its_name() {
        let asked = |held: &dyn Fn(SendId) -> Option<SendId>| {
            let (app, sent) = screen();
            app.type_text("Asked as it dropped");
            app.press("enter");
            let ClientMessage::Send { send_id, .. } = sent.borrow()[0] else { panic!("{:?}", sent.borrow()) };
            app.proxy().send(dropped()).unwrap();
            app.proxy().send(Reconnected).unwrap();
            let waiting = ThreadEvent::MessageWaiting {
                item: ItemId(2),
                text: "Asked as it dropped".to_owned(),
                send_id: held(send_id),
                selection: None,
                attachments: Vec::new(),
                held: false,
                unattended: false,
            };
            app.proxy().send(DaemonMessage::Opened { thread: changed(earlier(), &[waiting]) }).unwrap();
            let frame = settled(&app);
            let again = sent.borrow()[3..].to_vec();
            (frame, send_id, again)
        };
        let (taken, _, sent_again) = asked(&Some);
        let (anothers, send_id, sent_after_anothers) = asked(&|_| Some(SendId::new().unwrap()));
        let (unnamed_one, unnamed_id, sent_after_unnamed) = asked(&|_| None);

        assert_eq!(sent_again, [], "a message the thread holds was sent again");
        assert_eq!(taken.matches("Asked as it dropped").count(), 1, "{taken}");
        let again = |send_id| ClientMessage::Send {
            steer: None,
            thread: THREAD,
            text: "Asked as it dropped".to_owned(),
            send_id,
            selection: None,
            attachments: Vec::new(),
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
        let ClientMessage::Send { send_id, .. } = sent.borrow()[0] else { panic!("{:?}", sent.borrow()) };
        let reason = "File too large (os error 27)".to_owned();
        app.proxy().send(DaemonMessage::NotKept { thread: THREAD, send_id, reason }).unwrap();
        let told = settled(&app);
        app.proxy().send(dropped()).unwrap();
        app.proxy().send(Reconnected).unwrap();
        app.proxy().send(DaemonMessage::Opened { thread: earlier() }).unwrap();
        let caught_up = settled(&app);
        app.proxy().send(Disconnected { retrying: false, ..dropped() }).unwrap();
        let ended = settled(&app);

        assert!(boxed(&told).contains("Not kept"), "{told}");
        let said = "Not taken, as the daemon could not keep it: File too large (os error 27). It is in the box.";
        assert!(rows(&told).join(" ").contains(said), "{told}");
        assert_eq!(unnamed(&sent.borrow()[1..]), [ClientMessage::List, ClientMessage::Open { thread: THREAD }]);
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
        let ClientMessage::Start { send_id, .. } = sent.borrow()[0] else { panic!("{:?}", sent.borrow()) };
        let started = || Thread { started_by: Some(send_id), ..Thread::new(ThreadId(7), "test", PROJECT) };
        app.proxy().send(DaemonMessage::Opened { thread: started() }).unwrap();
        settled(&app);
        app.proxy().send(dropped()).unwrap();
        app.proxy().send(Reconnected).unwrap();
        app.proxy().send(DaemonMessage::Opened { thread: started() }).unwrap();
        let frame = settled(&app);

        let sent = sent.borrow();
        assert_eq!(unnamed(&sent[1..2]), [message(ThreadId(7), "Hello")]);
        assert_eq!(sent[2..], [ClientMessage::List, ClientMessage::Open { thread: ThreadId(7) }, sent[1].clone()]);
        assert!(!boxed(&frame).contains("Hello"), "the first message is back in the box:\n{frame}");
    }

    #[test]
    fn a_snapshot_settles_what_was_handed_to_the_daemon_as_a_catch_up_does() {
        let (app, sent) = screen();
        app.type_text("Asked before falling behind");
        app.press("enter");
        let ClientMessage::Send { send_id, .. } = sent.borrow()[0] else { panic!("{:?}", sent.borrow()) };
        let answered = changed(
            earlier(),
            &[
                ThreadEvent::MessageWaiting {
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
        app.proxy().send(DaemonMessage::Snapshot { thread: answered }).unwrap();
        let caught_up = settled(&app);
        app.proxy().send(Disconnected { retrying: false, ..dropped() }).unwrap();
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
        app.proxy().send(Disconnected { reason, retrying: false }).unwrap();
        let frame = settled(&app);

        assert!(boxed(&frame).contains("Asked as it dropped"), "{frame}");
        assert!(rows(&frame).join(" ").contains("may or may not have it"), "{frame}");
    }

    #[test]
    fn what_was_typed_for_a_thread_let_go_behind_the_list_is_kept_wherever_the_user_goes_next() {
        let kept = "Kept: what you had typed for the thread “Earlier question”, in ~/project, which the daemon no \
                    longer has (this daemon has no thread 1). alt+r puts it in the box.";
        for next in ["enter", "n"] {
            let (app, _) = screen();
            app.type_text("Typed for the earlier thread");
            app.press("alt+l");
            back(&app, vec![summary(2, "/srv/site", "Deploy the site", ThreadState::Idle)]);
            app.proxy().send(DaemonMessage::Refused { reason: "this daemon has no thread 1".to_owned() }).unwrap();
            settled(&app);
            app.press(next);
            if next == "enter" {
                app.proxy()
                    .send(DaemonMessage::Opened { thread: asked_in(2, "/srv/site", "Deploy the site") })
                    .unwrap();
            }
            let elsewhere = settled(&app);
            app.press("alt+r");
            let taken = settled(&app);

            assert!(under_bar(&elsewhere).contains(kept), "{next}:\n{elsewhere}");
            assert!(boxed(&taken).contains("Typed for the earlier thread"), "{next}:\n{taken}");
            assert!(!taken.contains("Kept:"), "{next}:\n{taken}");
            let said = "In the box: what you had typed for the thread “Earlier question”, in ~/project, which the \
                        daemon no longer has (this daemon has no thread 1).";
            assert!(under_bar(&taken).contains(said), "{next}:\n{taken}");
        }
    }

    #[test]
    fn each_text_kept_says_whose_it_was_for_as_long_as_it_is_kept_or_in_the_box() {
        let (app, _) = listing(80, 30, threads());
        app.press("alt+l");
        app.press("enter");
        app.proxy().send(DaemonMessage::Opened { thread: notes(4) }).unwrap();
        settled(&app);
        app.type_text("Typed for the notes");
        app.press("alt+l");
        for key in ["down", "down", "enter"] {
            app.press(key);
        }
        app.proxy().send(DaemonMessage::Opened { thread: earlier() }).unwrap();
        settled(&app);
        app.type_text("Typed for the earlier thread");
        back(&app, Vec::new());
        app.proxy().send(DaemonMessage::Refused { reason: "this daemon has no thread 1".to_owned() }).unwrap();
        app.proxy().send(DaemonMessage::Refused { reason: "this daemon has no thread 4".to_owned() }).unwrap();
        let both = settled(&app);
        app.press("alt+r");
        app.press("alt+r");
        let taken = settled(&app);

        let said = rows(&both).join(" ");
        assert!(said.contains("Kept: what you had typed for the thread “Earlier question”"), "{both}");
        assert!(said.contains("1 more is kept after it."), "{both}");
        let said = rows(&taken).join(" ");
        assert!(said.contains("In the box: what you had typed for the thread “Earlier question”"), "{taken}");
        assert!(said.contains("In the box: what you had typed for the thread “Write the notes”"), "{taken}");
        assert!(in_order(&boxed(&taken), &["Typed for the notes", "Typed for the earlier thread"]), "{taken}");
    }

    #[test]
    fn what_was_typed_for_a_new_thread_left_or_one_with_no_message_yet_is_kept_and_named_by_what_it_has() {
        let (app, _) = new_thread(Some("test"), PROJECT);
        app.proxy()
            .send(DaemonMessage::List {
                projects: projects_of(&threads()),
                remembered: Default::default(),
                agents: vec!["test".to_owned()],
                threads: threads(),
                choosing: Vec::new(),
                accounts: Vec::new(),
            })
            .unwrap();
        app.type_text("An idea for later");
        app.press("alt+l");
        app.press("enter");
        app.proxy().send(DaemonMessage::Opened { thread: notes(4) }).unwrap();
        let left = settled(&app);

        let said = "Kept: what you had typed for a new thread in ~/project, on test, which was not started. alt+r \
                    puts it in the box.";
        assert!(rows(&left).join(" ").contains(said), "{left}");

        let (app, _) = new_thread(Some("test"), PROJECT);
        app.type_text("Hello");
        app.press("enter");
        app.proxy().send(DaemonMessage::Opened { thread: Thread::new(ThreadId(7), "test", PROJECT) }).unwrap();
        settled(&app);
        back(&app, Vec::new());
        app.proxy().send(DaemonMessage::Refused { reason: "this daemon has no thread 7".to_owned() }).unwrap();
        let gone = settled(&app);

        let said = "Kept: what you had typed for the new thread in ~/project, on test, which the daemon no longer \
                    has (this daemon has no thread 7).";
        assert!(rows(&gone).join(" ").contains(said), "{gone}");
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
        app.proxy().send(DaemonMessage::Refused { reason: reason.to_owned() }).unwrap();
        let list = settled(&app);

        let said = "No link to the daemon: off by this. Reconnecting; until then nothing is sent, and what you type \
                    stays in the box.";
        assert_eq!(rows(&down)[2..4].join(" "), said, "{down}");
        assert!(list.contains("Cannot open it: off by this"), "{list}");
    }

    #[test]
    fn a_thread_starting_as_the_link_drops_is_started_by_the_same_start_sent_again_once_the_link_is_back() {
        let (app, sent) = new_thread(Some("test"), PROJECT);
        app.type_text("Hello");
        app.press("enter");
        app.proxy().send(dropped()).unwrap();
        let down = settled(&app);
        app.proxy().send(Reconnected).unwrap();
        app.proxy()
            .send(DaemonMessage::List {
                projects: Vec::new(),
                remembered: Default::default(),
                agents: vec!["test".to_owned()],
                threads: Vec::new(),
                choosing: Vec::new(),
                accounts: Vec::new(),
            })
            .unwrap();
        let back = settled(&app);
        app.proxy().send(DaemonMessage::Opened { thread: Thread::new(ThreadId(7), "test", PROJECT) }).unwrap();
        let hello = ThreadEvent::MessageWaiting {
            item: ItemId(0),
            text: "Hello".to_owned(),
            send_id: None,
            selection: None,
            attachments: Vec::new(),
            held: false,
            unattended: false,
        };
        app.proxy().send(DaemonMessage::Event { thread: ThreadId(7), event: hello }).unwrap();
        let started = settled(&app);

        for frame in [&down, &back] {
            assert!(rows(frame)[0].ends_with("starting") || rows(frame)[0].ends_with("reconnecting"), "{frame}");
            assert!(!boxed(frame).contains("Hello") && !frame.contains("Cannot start"), "{frame}");
        }
        assert_eq!(rows(&back)[0], "new thread · test starting", "{back}");
        assert_eq!(rows(&started)[0], "Hello · test working", "{started}");
        let sent = sent.borrow();
        assert_eq!(
            unnamed(&sent),
            [
                start(Some("test"), PROJECT),
                ClientMessage::List,
                start(Some("test"), PROJECT),
                message(ThreadId(7), "Hello")
            ]
        );
        assert_eq!(sent[0], sent[2], "the start was sent again by another name");
    }

    /// Matches the thread 4 of [`threads`].
    fn notes(id: u64) -> Thread {
        let mut thread = Thread::new(ThreadId(id), "test", PROJECT);
        for event in [
            ThreadEvent::MessageWaiting {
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
            .send(DaemonMessage::List {
                projects: projects_of(&threads),
                remembered: Default::default(),
                agents: vec!["test".to_owned()],
                threads,
                choosing: Vec::new(),
                accounts: Vec::new(),
            })
            .unwrap();
        app.advance(ARM_AFTER);
        settled(&app);
        app.press("alt+l");
        app.press("enter");
        let asked = settled(&app);
        let sent_asking = unnamed(&sent.borrow());
        app.proxy().send(DaemonMessage::Opened { thread: notes(5) }).unwrap();
        let opened = settled(&app);
        app.press("ctrl+y");
        let sent_at_once = besides_leaving(&sent.borrow()).len();
        app.advance(ARM_AFTER);
        app.press("ctrl+y");

        assert_eq!(sent_asking, [ClientMessage::Open { thread: ThreadId(5) }]);
        assert!(lists(&asked), "the list went before the thread was opened:\n{asked}");
        assert_eq!(rows(&opened)[0], "Write the notes · test asking", "{opened}");
        assert!(opened.contains("? Write notes.txt · asking"), "{opened}");
        assert_eq!(sent_at_once, 1, "an answer key acted the moment the thread showed");
        let allow = ClientMessage::Answer { thread: ThreadId(5), item: ItemId(2), answer: Answer::Allow };
        assert_eq!(besides_leaving(&sent.borrow())[1..], [allow]);
    }

    #[test]
    fn a_request_that_comes_while_the_list_shows_is_not_answered_until_it_has_shown_for_a_moment() {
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
        app.advance(ARM_AFTER);
        app.proxy().send(attached(4, inline(INPUT))).unwrap();
        app.advance(ARM_AFTER);
        app.press("escape");
        app.advance(Duration::from_millis(20));
        app.press("ctrl+y");
        let sent_early = unnamed(&sent.borrow());
        app.advance(ARM_AFTER);
        app.press("ctrl+y");

        assert_eq!(sent_early, [], "a request never seen was answered");
        let allow = ClientMessage::Answer { thread: THREAD, item: ItemId(4), answer: Answer::Allow };
        assert_eq!(unnamed(&sent.borrow())[..], [allow]);
    }

    #[test]
    fn coming_back_to_a_request_from_the_list_starts_its_moment_over_whichever_way_it_comes_back() {
        for back in ["escape", "alt+l", "enter"] {
            let (app, sent) = asked();
            app.proxy().send(DaemonMessage::ProjectListed { project: project(PROJECT) }).unwrap();
            app.proxy().send(listed(summary(1, PROJECT, "Earlier question", ThreadState::Asking))).unwrap();
            settled(&app);
            // Choosing the thread asks the daemon to look where it stands, which is not an answer.
            let answers = || -> Vec<ClientMessage> {
                sent.borrow().iter().filter(|sent| matches!(sent, ClientMessage::Answer { .. })).cloned().collect()
            };
            app.press("alt+l");
            app.press(back);
            app.press("ctrl+y");
            let sent_early = answers();
            app.advance(ARM_AFTER);
            app.press("ctrl+y");

            assert_eq!(sent_early, [], "{back} back from the list left the keys acting");
            let allow = ClientMessage::Answer { thread: THREAD, item: ItemId(4), answer: Answer::Allow };
            assert_eq!(answers(), [allow], "{back}");
        }
    }

    #[test]
    fn going_back_to_a_thread_shows_at_once_what_happened_while_away_and_what_was_typed_for_it() {
        let (app, sent) = listing(80, 24, threads());
        app.type_text("Half a thought");
        app.press("alt+l");
        app.press("enter");
        app.proxy().send(DaemonMessage::Opened { thread: notes(4) }).unwrap();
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

        let look = |id| ClientMessage::Look { thread: ThreadId(id) };
        assert_eq!(unnamed(&sent.borrow()), [ClientMessage::Open { thread: ThreadId(4) }, look(1), look(4)]);
        assert!(!opened.contains("Half a thought"), "what was typed for one thread shows in another:\n{opened}");
        assert!(!away.contains("Answered while away"), "{away}");
        assert_eq!(rows(&back)[0], "Earlier question · project · test working", "{back}");
        assert!(in_order(&back, &["Earlier answer", "While away", "Answered while away"]), "{back}");
        assert!(boxed(&back).contains("Half a thought") && !back.contains("For the notes"), "{back}");
        assert_eq!(rows(&again)[0], "Write the notes · test asking", "{again}");
        assert!(boxed(&again).contains("For the notes") && !again.contains("Half a thought"), "{again}");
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

    fn in_repository(app: &TestApp) {
        let head = GitStanding::At(Head::Branch("main".to_owned()));
        app.proxy().send(DaemonMessage::Head { folder: PROJECT.to_owned(), standing: head }).unwrap();
        let main = lithium_protocol::Branch { name: "main".to_owned(), remote: None, current: true, default: true };
        let listed = BranchList::Listed { branches: vec![main] };
        app.proxy().send(DaemonMessage::Branches { folder: PROJECT.to_owned(), listed }).unwrap();
        settled(app);
    }

    fn new_thread(agent: Option<&str>, folder: &str) -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
        starting(80, 24, StartPage::New { agent: agent.map(str::to_owned), folder: folder.to_owned() })
    }

    fn start(agent: Option<&str>, folder: &str) -> ClientMessage {
        ClientMessage::Start {
            agent: agent.map(str::to_owned),
            folder: folder.to_owned(),
            worktree: None,
            first: None,
            send_id: unnamed_id(),
        }
    }

    fn start_in_worktree(branch: Option<&str>, base: Option<&str>) -> ClientMessage {
        let worktree = Some(NewWorktree { branch: branch.map(str::to_owned), base: base.map(str::to_owned) });
        ClientMessage::Start {
            agent: Some("test".to_owned()),
            folder: PROJECT.to_owned(),
            worktree,
            first: None,
            send_id: unnamed_id(),
        }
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
        app.proxy().send(DaemonMessage::Opened { thread: Thread::new(ThreadId(7), "test", PROJECT) }).unwrap();
        let hello = ThreadEvent::MessageWaiting {
            item: ItemId(0),
            text: "Hello".to_owned(),
            send_id: None,
            selection: None,
            attachments: Vec::new(),
            held: false,
            unattended: false,
        };
        app.proxy().send(DaemonMessage::Event { thread: ThreadId(7), event: hello }).unwrap();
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
    fn a_new_thread_started_while_a_fork_is_answered_is_sent_its_first_message() {
        let (app, sent) = screen();
        app.press("ctrl+alt+e");
        app.press("enter");
        app.press("alt+n");
        app.type_text("Hello");
        app.press("enter");
        app.proxy().send(DaemonMessage::Opened { thread: Thread::new(ThreadId(8), "test", PROJECT) }).unwrap();
        settled(&app);
        app.proxy().send(DaemonMessage::Opened { thread: Thread::new(ThreadId(7), "test", PROJECT) }).unwrap();
        settled(&app);

        let sent = unnamed(&sent.borrow());
        let messages: Vec<&ClientMessage> =
            sent.iter().filter(|sent| matches!(sent, ClientMessage::Send { .. })).collect();
        assert_eq!(messages, [&message(ThreadId(7), "Hello")]);
    }

    #[test]
    fn a_new_thread_that_names_no_agent_shows_the_daemons_first_once_the_daemon_has_named_it() {
        let (app, sent) = new_thread(None, PROJECT);
        let no_agent = settled(&app);
        let agents = vec!["claude".to_owned(), "test".to_owned()];
        app.proxy()
            .send(DaemonMessage::List {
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
        app.proxy().send(DaemonMessage::Refused { reason: "this daemon has no agent nope".to_owned() }).unwrap();
        let refused = settled(&app);
        app.press("enter");

        assert!(refused.contains("Cannot start the thread: this daemon has no agent nope"), "{refused}");
        assert!(in_order(&boxed(&refused), &["Hello", "And then"]), "the first message is lost:\n{refused}");
        assert_eq!(rows(&refused)[0], "new thread · nope idle", "{refused}");
        assert_eq!(unnamed(&sent.borrow()), [start(Some("nope"), PROJECT), start(Some("nope"), PROJECT)]);

        let (app, _) = new_thread(Some("test"), PROJECT);
        app.type_text("Hello");
        app.press("enter");
        app.proxy().send(Disconnected { retrying: false, ..dropped() }).unwrap();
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
            app.proxy().send(DaemonMessage::Head { folder: PROJECT.to_owned(), standing: standing.clone() }).unwrap();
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
        app.proxy().send(DaemonMessage::Refused { reason }).unwrap();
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
        app.proxy().send(DaemonMessage::Opened { thread: Thread::new(ThreadId(9), "test", PROJECT) }).unwrap();
        settled(&app);

        let Some(ClientMessage::Send { thread, text, attachments, .. }) = unnamed(&sent.borrow()).pop() else {
            panic!("the first message was not sent")
        };
        assert_eq!((thread, text.as_str(), attachments.len()), (ThreadId(9), "Hello", 1));
        assert_eq!(attachments[0].bytes, Bytes(pasted.into_bytes()));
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
        app.proxy().send(DaemonMessage::Opened { thread: Thread::new(THREAD, "test", PROJECT) }).unwrap();
        settled(&app);
        back(&app, Vec::new());
        app.proxy().send(DaemonMessage::Refused { reason: "this daemon has no thread 1".to_owned() }).unwrap();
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
            app.proxy().send(DaemonMessage::Opened { thread: Thread::new(ThreadId(2), "test", PROJECT) }).unwrap();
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
        let edited = ClientMessage::EditWaiting { thread: THREAD, item: ItemId(3), text: "Queued, changed".to_owned() };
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
        app.proxy().send(DaemonMessage::Opened { thread: notes(4) }).unwrap();
        let first = settled(&app);
        let mut fixing = Thread::new(ThreadId(2), "test", PROJECT);
        fixing.apply(&ThreadEvent::MessageWaiting {
            item: ItemId(0),
            text: "Fix the flaky test".to_owned(),
            send_id: None,
            selection: None,
            attachments: Vec::new(),
            held: false,
            unattended: false,
        });
        app.proxy().send(DaemonMessage::Opened { thread: fixing }).unwrap();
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
            item: ItemId(0),
            text: "Deploy the site".to_owned(),
            send_id: None,
            selection: None,
            attachments: Vec::new(),
            held: false,
            unattended: false,
        });
        app.proxy().send(DaemonMessage::Opened { thread: deploying }).unwrap();
        let after_going_back = settled(&app);

        let open = |id| ClientMessage::Open { thread: ThreadId(id) };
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
        assert!(app.is_quitting(), "ctrl+c in the list did not quit");
    }

    #[test]
    fn a_thread_that_cannot_be_opened_says_why_in_the_list_and_one_opened_before_still_shows() {
        let (app, sent) = listing(80, 24, threads());
        app.press("alt+l");
        app.press("enter");
        app.proxy().send(DaemonMessage::Refused { reason: "this daemon has no thread 4".to_owned() }).unwrap();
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
        assert_eq!(unnamed(&sent.borrow()), [ClientMessage::Open { thread: ThreadId(4) }]);
        assert!(rows(&shown)[0].starts_with("Earlier question · project · test reconnecting"), "{shown}");
    }

    #[test]
    fn a_woken_turn_draws_in_its_page_and_the_notice_shows_while_a_thread_woken_elsewhere_asks() {
        let why = "Background command \"Wait\" completed";
        let notice = "another thread is asking · alt+l";
        for height in [24, 9] {
            let (app, _) = showing(40, height, earlier());
            let woken = [
                event(ThreadEvent::Woke { item: ItemId(2), text: why.to_owned(), at: None }),
                started(3, ItemKind::AssistantText, "It printed done."),
                event(ThreadEvent::ItemCompleted { item: ItemId(3), at: None }),
            ];
            for message in woken {
                app.proxy().send(message).unwrap();
            }
            app.proxy().send(listed(summary(5, PROJECT, "Write the notes", ThreadState::Asking))).unwrap();
            let drawn = settled(&app);
            for message in [started(4, ItemKind::ToolCall, "Bash ls"), asks(6, "Bash ls", Some(ItemId(4)))] {
                app.proxy().send(message).unwrap();
            }
            settled(&app);
            app.advance(ARM_AFTER);
            let asking = settled(&app);

            for frame in [&drawn, &asking] {
                assert_eq!(frame.lines().count(), usize::from(height), "{frame}");
                assert_eq!(above_box(frame), notice, "{frame}");
            }
            if height == 24 {
                let reason = ["Background command", "completed", "It printed done."];
                assert!(in_order(&drawn, &reason), "the reason does not open the turn:\n{drawn}");
            }
            assert!(in_order(&asking, &["? Bash ls", "ctrl+y allow", "ctrl+n deny", notice, PLACEHOLDER]), "{asking}");
        }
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
        app.advance(ARM_AFTER);
        settled(&app);
        (app, sent)
    }

    fn cut_in_panel(frame: &str) -> bool {
        frame.lines().any(|row| row.trim_start().starts_with('┃') && row.trim_end().ends_with('…'))
    }

    #[test]
    fn on_a_terminal_too_short_for_the_keys_they_do_nothing_and_nothing_names_them() {
        let (app, sent) = asked_long(7, false);
        let frame = settled(&app);
        app.press("ctrl+n");
        app.press("ctrl+y");
        let sent_short = unnamed(&sent.borrow());
        app.resize(30, 24);
        settled(&app);
        app.press("ctrl+n");
        let sent_at_once = unnamed(&sent.borrow());
        app.advance(ARM_AFTER);
        settled(&app);
        app.press("ctrl+n");

        assert_eq!(frame.lines().count(), 7, "{frame}");
        assert!(in_order(&frame, &["? Run cargo", PLACEHOLDER]), "{frame}");
        assert!(cut_in_panel(&frame), "the request's line is not cut to its rows:\n{frame}");
        assert!(!frame.contains("ctrl+y") && !frame.contains("ctrl+n"), "keys named that cannot act:\n{frame}");
        assert_eq!(sent_short, [], "a key acted that the screen had no room for");
        assert_eq!(sent_at_once, [], "a key acted the moment it came on screen");
        let deny = ClientMessage::Answer { thread: THREAD, item: ItemId(4), answer: Answer::Deny };
        assert_eq!(unnamed(&sent.borrow())[..], [deny]);
    }

    fn in_session(settings: Settings, limits: Limits) -> Thread {
        let mut thread = Thread::new(THREAD, "claude", "/home/someone/Projects/Apps/Lithium");
        let text = "Fix the flaky test in the socket module".to_owned();
        thread.apply(&ThreadEvent::MessageWaiting {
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
    fn a_limit_says_how_old_it_is_once_that_matters_and_its_reset_draws_nearer_as_time_passes() {
        let limits = Limits::Heard { windows: vec![heard(300, 12, 2 * 3600 + 900)] };
        let (app, _) = showing(100, 10, in_session(claude_settings(), limits));
        let mut shown = Vec::new();
        for later in [0, 20 * 60, 2 * 3600 + 900] {
            set_now(EPOCH + later);
            app.advance(AGES_EVERY);
            shown.push(rows(&settled(&app))[1].clone());
        }
        set_now(EPOCH);

        let expected = ["5h 12%, resets in 2h", "5h 12%, resets in 115m (21m ago)", "5h has reset (2h ago)"];
        assert_eq!(shown, expected);
    }

    #[test]
    fn a_thread_deleted_while_it_shows_is_let_go_and_what_was_typed_for_it_is_kept() {
        let (app, sent) = listing(80, 24, threads());
        app.type_text("Sent and not shown");
        app.press("enter");
        app.type_text("Typed for it");
        app.proxy().send(DaemonMessage::Gone { thread: THREAD }).unwrap();
        app.proxy().send(DaemonMessage::Unlisted { thread: THREAD }).unwrap();
        let gone = settled(&app);
        app.press("alt+r");
        let taken = settled(&app);
        app.press("enter");

        assert_eq!(rows(&gone)[0], "new thread · project · test idle", "{gone}");
        let said = "The daemon no longer has this thread: this conversation was deleted. Enter starts a new thread \
                    here. Kept: what you had typed for the thread “Earlier question”, in ~/project, which the daemon no \
                    longer has (this conversation was deleted). alt+r puts it in the box.";
        assert_eq!(under_bar(&gone), said, "{gone}");
        assert!(!gone.contains("Earlier answer"), "the deleted conversation still shows:\n{gone}");
        assert!(!boxed(&gone).contains("Typed for it"), "{gone}");
        assert!(in_order(&boxed(&taken), &["Sent and not shown", "Typed for it"]), "{taken}");
        let send = message(THREAD, "Sent and not shown");
        assert_eq!(unnamed(&sent.borrow()), [send, start(Some("test"), PROJECT)]);
    }

    #[test]
    fn a_thread_followed_and_not_shown_that_is_deleted_is_let_go_and_its_draft_kept() {
        let (app, sent) = listing(80, 24, threads());
        app.type_text("Draft for the earlier thread");
        app.press("alt+l");
        app.press("enter");
        app.proxy().send(DaemonMessage::Opened { thread: notes(4) }).unwrap();
        settled(&app);
        app.proxy().send(DaemonMessage::Gone { thread: THREAD }).unwrap();
        let gone = settled(&app);
        app.press("alt+l");
        for _ in 0..2 {
            app.press("down");
        }
        app.press("enter");

        let said = "Kept: what you had typed for the thread “Earlier question”, in ~/project, which the daemon no \
                    longer has (this conversation was deleted). alt+r puts it in the box.";
        assert!(under_bar(&gone).contains(said), "{gone}");
        assert!(gone.contains("Write the notes"), "the thread shown changed:\n{gone}");
        let open = |id| ClientMessage::Open { thread: ThreadId(id) };
        assert_eq!(unnamed(&sent.borrow()), [open(4), open(1)]);
    }

    #[test]
    fn a_deletion_confirmed_is_sent_and_answered_in_the_order_asked() {
        let (app, sent) = listing(80, 24, threads());
        app.press("alt+l");
        app.press("d");
        app.advance(ARM_AFTER);
        app.press("ctrl+y");
        app.press("down");
        app.press("enter");
        app.proxy().send(DaemonMessage::Unlisted { thread: ThreadId(4) }).unwrap();
        app.proxy().send(DaemonMessage::Deleted { thread: ThreadId(4), not_removed: None }).unwrap();
        app.proxy().send(DaemonMessage::Refused { reason: "this daemon has no thread 2".to_owned() }).unwrap();
        let refused = settled(&app);

        let (delete, open) = (
            ClientMessage::Delete { thread: ThreadId(4), remove_worktree: false },
            ClientMessage::Open { thread: ThreadId(2) },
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
        app.advance(ARM_AFTER);
        app.press("ctrl+y");
        let sent_before = unnamed(&sent.borrow());
        let elsewhere = vec![summary(4, "/srv/other", "Another store's thread", ThreadState::Idle)];
        app.proxy()
            .send(DaemonMessage::List {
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
        app.advance(ARM_AFTER);
        app.press("ctrl+y");

        assert!(waiting.contains("Not deleted, as the daemon had yet to list its threads again."), "{waiting}");
        assert!(
            !sent_before.contains(&ClientMessage::Delete { thread: ThreadId(4), remove_worktree: false }),
            "{sent_before:?}"
        );
        assert!(asked.contains("Delete “Another store's thread”?"), "{asked}");
        assert_eq!(sent.borrow().last(), Some(&ClientMessage::Delete { thread: ThreadId(4), remove_worktree: false }));
    }

    fn delegating() -> (Thread, Thread, DaemonMessage) {
        let mut parent = earlier();
        parent.tasks.push(lithium_protocol::Task {
            id: 1,
            child: ThreadId(5),
            machine: None,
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
            DaemonMessage::List {
                projects: projects_of(&threads),
                remembered: Default::default(),
                agents: vec!["test".to_owned()],
                threads,
                choosing: Vec::new(),
                accounts: Vec::new(),
            },
        )
    }

    fn delegating_twice() -> (Thread, Thread, Thread, DaemonMessage) {
        let (mut parent, child, list) = delegating();
        let mut task = parent.tasks[0].clone();
        (task.id, task.child, task.title) = (2, ThreadId(6), "Review the notes".to_owned());
        parent.tasks.push(task);
        let mut other = notes(6);
        let title = "Review the notes".to_owned();
        other.delegated_from = Some(lithium_protocol::DelegatedFrom { thread: THREAD, task: 2, title, native: true });
        let DaemonMessage::List { mut threads, .. } = list else { unreachable!("delegating lists") };
        let mut listed = summary(6, PROJECT, "Review the notes", ThreadState::Asking);
        listed.parent = Some(THREAD);
        threads.push(listed);
        let list = DaemonMessage::List {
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
        for thread in [child.clone(), other.clone()] {
            app.proxy().send(DaemonMessage::Opened { thread }).unwrap();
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
        app.proxy().send(DaemonMessage::Event { thread: ThreadId(6), event: said(3, "Reviewing the notes") }).unwrap();
        app.proxy().send(DaemonMessage::Event { thread: ThreadId(5), event: said(3, "Writing the notes") }).unwrap();
        let going = settled(&app);
        app.proxy().send(dropped()).unwrap();
        app.proxy().send(Reconnected).unwrap();
        let reviewed = changed(other, &[said(3, "Reviewing the notes"), said(4, "Reviewed, and all is well")]);
        let opened = |thread| DaemonMessage::Opened { thread };
        for message in [list, opened(parent), opened(child), opened(reviewed)] {
            app.proxy().send(message).unwrap();
        }
        let back = settled(&app);

        assert!(going.contains("Reviewing the notes"), "{going}");
        assert!(!going.contains("Writing the notes"), "the pane shows another child's conversation:\n{going}");
        assert_eq!(back.matches("Reviewing the notes").count(), 1, "{back}");
        assert!(back.contains("Reviewed, and all is well"), "{back}");
    }

    #[test]
    fn a_childs_request_asks_on_its_parents_page_and_is_answered_in_the_child() {
        let (parent, child, list) = delegating();
        let (app, sent) = showing(80, 24, parent);
        app.proxy().send(list).unwrap();
        settled(&app);
        let asked_open = unnamed(&sent.borrow());
        app.proxy().send(DaemonMessage::Opened { thread: child }).unwrap();
        app.advance(ARM_AFTER);
        let asking = settled(&app);
        app.press("ctrl+y");
        let answered = unnamed(&sent.borrow());
        let answer = ThreadEvent::Answered { item: ItemId(2), answer: Answer::Allow, at: None };
        app.proxy().send(DaemonMessage::Event { thread: ThreadId(5), event: answer }).unwrap();
        let after = settled(&app);

        assert_eq!(asked_open, [ClientMessage::Open { thread: ThreadId(5) }]);
        assert!(asking.contains("? Write the notes: Write notes.txt"), "{asking}");
        let allow = ClientMessage::Answer { thread: ThreadId(5), item: ItemId(2), answer: Answer::Allow };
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
                ClientMessage::Search { query, .. } => Some(query),
                _ => None,
            })
            .collect();
        let [first, last] = searched()[..] else { panic!("not searched twice: {asked:?}") };
        let said = DaemonMessage::Found { threads: found(4), messages: vec![message] };
        app.proxy().send(DaemonLine::answer(last, said)).unwrap();
        let said = DaemonMessage::Found { threads: found(2), messages: vec![stale] };
        app.proxy().send(DaemonLine::answer(first, said)).unwrap();
        let shown = settled(&app);
        app.press("down");
        app.press("enter");
        let mut site = earlier();
        site.id = ThreadId(3);
        site.items[1].text =
            "First the plan.\n\nI wrote the release notes for the site, and **more notes** after.".to_owned();
        app.proxy().send(DaemonMessage::Opened { thread: site }).unwrap();
        let opened = settled(&app);

        assert_eq!(asked, ["the", "the notes"]);
        assert!(
            in_order(&shown, &["Threads", "Write the notes", "In messages", "Deploy the site", snippet]),
            "{shown}"
        );
        assert!(!shown.contains("Fix the flaky test"), "a late answer replaced the last:\n{shown}");
        assert_eq!(besides_leaving(&sent.borrow()).last(), Some(&ClientMessage::Open { thread: ThreadId(3) }));
        assert!(rows(&opened).iter().any(|row| row == "Find notes 1/2"), "{opened}");
    }

    #[test]
    fn ctrl_f_steps_through_each_match_in_the_conversation_round_from_the_last_scrolling_to_it() {
        let (app, _) = showing(100, 24, earlier());
        let reply: String = (0..40)
            .map(|line| match line % 10 {
                3 => format!("Line {line} names the **NOTES** file.\n\n"),
                _ => format!("Line {line} is filler.\n\n"),
            })
            .collect();
        for message in [
            waiting(2, "Where are the notes?"),
            event(ThreadEvent::TurnStarted { message: ItemId(2), at: None }),
            started(3, ItemKind::AssistantText, &reply),
            event(ThreadEvent::ItemCompleted { item: ItemId(3), at: None }),
            event(ThreadEvent::TurnCompleted { at: None }),
        ] {
            app.proxy().send(message).unwrap();
        }
        settled(&app);
        let active = app.app().theme().warning;
        let stepped = || {
            let frame = settled(&app);
            let capture = app.render();
            let marked = (0..capture.height)
                .find(|&row| (0..capture.width).any(|x| capture.cell(x, row).is_some_and(|cell| cell.bg == active)));
            let row = marked.map(|row| capture.row(row).split_whitespace().collect::<Vec<_>>().join(" "));
            let count = rows(&frame).into_iter().find(|row| row.starts_with("Find "));
            (row, count)
        };

        app.press("ctrl+f");
        app.type_text("notes");
        app.advance(find::PAUSE);
        let mut steps = vec![stepped()];
        for _ in 0..5 {
            app.press("enter");
            steps.push(stepped());
        }

        let expected = [
            ("Line 33 names the NOTES file.", "5/5"),
            ("Where are the notes?", "1/5"),
            ("Line 3 names the NOTES file.", "2/5"),
            ("Line 13 names the NOTES file.", "3/5"),
            ("Line 23 names the NOTES file.", "4/5"),
            ("Line 33 names the NOTES file.", "5/5"),
        ];
        for ((row, count), (line, at)) in steps.iter().zip(expected) {
            assert!(row.as_ref().is_some_and(|row| row.contains(line)), "{line} is not the match marked: {steps:?}");
            assert_eq!(count.as_deref(), Some(format!("Find notes {at}").as_str()), "{steps:?}");
        }
    }

    #[test]
    fn a_turn_that_ends_unseen_shows_done_until_its_thread_shows_and_one_marked_unread_stays_so() {
        let (app, sent) = listing(80, 24, vec![summary(1, PROJECT, "Earlier question", ThreadState::Idle)]);
        let seen = |turn| ClientMessage::Seen { thread: THREAD, turn };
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
        assert_eq!(marked, [ClientMessage::MarkUnread { thread: THREAD }], "the mark did not stay");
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
            DaemonMessage::List { agents, choosing, accounts: Vec::new(), remembered, projects, threads: Vec::new() }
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
            app.proxy().send(list(None, 0)).unwrap();
            for (machine, folder, active) in [lists[first], lists[1 - first]] {
                app.proxy().send(FromMachine { machine, said: list(Some(folder), active) }).unwrap();
                settled(&app);
            }
            app.type_text("Hello");
            app.press("enter");
            settled(&app);

            let started = sent.borrow().iter().find_map(|(machine, message)| match message {
                ClientMessage::Start { folder, .. } => Some((*machine, folder.clone())),
                _ => None,
            });
            let (machine, folder, _) = lists[usize::from(last.is_some())];
            assert_eq!(started, Some((machine, folder.to_owned())), "last used: {last:?}");
        }
    }

    #[test]
    fn two_machines_threads_show_together_each_acted_on_at_its_own_machine_and_one_down_leaves_the_other() {
        let (app, machines, sent) =
            among(100, 24, StartPage::Thread(Box::new(earlier())), &["mini"], |_| Machine::HERE);
        let mini = machines.named("mini").unwrap();
        let list = |projects, threads| {
            let (agents, choosing, remembered) = (vec!["test".to_owned()], Vec::new(), Default::default());
            DaemonMessage::List { agents, choosing, accounts: Vec::new(), remembered, projects, threads }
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
        app.proxy().send(FromMachine { machine: mini, said: DaemonMessage::Opened { thread: far_thread } }).unwrap();
        let far_page = settled(&app);
        app.proxy().send(FromMachine { machine: mini, said: dropped() }).unwrap();
        app.press("alt+l");
        let one_down = settled(&app);
        choose(&app, "Fix the flaky test");
        app.press("enter");

        assert_eq!(rows(&both)[0], "Projects 2 asking", "{both}");
        assert!(rows(&both).iter().any(|row| row.contains("Earlier question") && !row.contains("mini")), "{both}");
        assert!(rows(&both).iter().any(|row| row.contains("Port the app") && row.ends_with("test mini")), "{both}");
        assert_eq!(opening, Some((mini, ClientMessage::Open { thread: THREAD })));
        assert!(rows(&far_page)[0].ends_with("on mini · idle"), "{far_page}");
        assert_eq!(rows(&one_down)[0], "Projects mini reconnecting · 1 asking", "{one_down}");
        assert_eq!(sent.borrow().last(), Some(&(Machine::HERE, ClientMessage::Open { thread: ThreadId(2) })));
    }

    #[test]
    fn a_child_has_no_row_while_its_parent_is_held_archived_or_not_and_one_once_it_is_not() {
        const APP: &str = "/Users/someone/app";
        let machines = &["studio", "mini"];
        let (app, machines, _) = among(100, 24, StartPage::Thread(Box::new(earlier())), machines, |_| Machine::HERE);
        let (studio, mini) = (machines.named("studio").unwrap(), machines.named("mini").unwrap());
        let list = |threads: Vec<ThreadSummary>| {
            let (agents, choosing, remembered) = (vec!["test".to_owned()], Vec::new(), Default::default());
            let projects = projects_of(&threads);
            DaemonMessage::List { agents, choosing, accounts: Vec::new(), remembered, projects, threads }
        };
        let on_mini = |thread| vec![RemoteChild { machine: "mini".to_owned(), thread: ThreadId(thread) }];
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
        let unlisted = DaemonMessage::Unlisted { thread: ThreadId(2) };
        app.proxy().send(FromMachine { machine: studio, said: unlisted }).unwrap();
        let unlisted = settled(&app);

        assert!(listed.contains("Plan the release") && !listed.contains("Port the app"), "{listed}");
        assert!(!listed.contains("Review the port") && !listed.contains("Check the old plan"), "{listed}");
        assert!(unlisted.contains("Port the app"), "{unlisted}");
    }

    #[test]
    fn a_child_on_another_machine_that_asks_is_told_of_on_its_parents_page() {
        let (app, machines, _) = among(100, 24, StartPage::Thread(Box::new(earlier())), &["mini"], |_| Machine::HERE);
        let mini = machines.named("mini").unwrap();
        let list = |threads: Vec<ThreadSummary>| {
            let (agents, choosing, remembered) = (vec!["test".to_owned()], Vec::new(), Default::default());
            let projects = projects_of(&threads);
            DaemonMessage::List { agents, choosing, accounts: Vec::new(), remembered, projects, threads }
        };
        let on_mini = vec![RemoteChild { machine: "mini".to_owned(), thread: ThreadId(1) }];
        let parent = summary(THREAD.0, PROJECT, "Earlier question", ThreadState::Working);
        app.proxy().send(list(vec![ThreadSummary { remote_children: on_mini, ..parent }])).unwrap();
        let far = vec![summary(1, "/Users/someone/app", "Port the app", ThreadState::Asking)];
        app.proxy().send(FromMachine { machine: mini, said: list(far) }).unwrap();
        let shown = settled(&app);

        assert_eq!(above_box(&shown), "another thread is asking · alt+l", "{shown}");
    }

    #[test]
    fn what_is_done_in_the_one_no_project_group_goes_to_the_machine_of_the_thread_or_of_the_page_shown() {
        const SCRATCH: &str = "/home/someone/.lithium/scratch";
        let alone = Thread { folder: format!("{SCRATCH}/sort"), project: project_of(SCRATCH), ..earlier() };
        let (app, machines, sent) =
            among(100, 24, StartPage::Thread(Box::new(alone.clone())), &["mini"], |_| Machine::HERE);
        let mini = machines.named("mini").unwrap();
        let list = |title: &str| {
            let (agents, choosing, remembered) = (vec!["test".to_owned()], Vec::new(), Default::default());
            let threads = vec![summary(1, SCRATCH, title, ThreadState::Idle)];
            let projects = vec![Project { title: "No project".to_owned(), ..project(SCRATCH) }];
            DaemonMessage::List { agents, choosing, accounts: Vec::new(), remembered, projects, threads }
        };
        let scratch = || DaemonMessage::Scratch { folder: Some(SCRATCH.to_owned()) };
        app.proxy().send(list("Sort the photos")).unwrap();
        app.proxy().send(scratch()).unwrap();
        app.proxy().send(FromMachine { machine: mini, said: list("Read the paper") }).unwrap();
        app.proxy().send(FromMachine { machine: mini, said: scratch() }).unwrap();
        app.press("alt+l");
        let grouped = settled(&app);
        choose(&app, "Read the paper");
        app.press("g");
        let retitled = sent.borrow().last().cloned();
        choose(&app, "No project");
        app.press("d");
        app.advance(ARM_AFTER);
        app.press("ctrl+y");
        let removed = sent.borrow().last().cloned();
        choose(&app, "Read the paper");
        app.press("enter");
        app.proxy().send(FromMachine { machine: mini, said: DaemonMessage::Opened { thread: alone } }).unwrap();
        settled(&app);
        app.press("alt+l");
        choose(&app, "No project");
        app.press("r");
        app.type_text(" of mine");
        app.press("enter");

        let named = rows(&grouped).into_iter().filter(|row| row.contains("No project")).count();
        assert_eq!(named, 1, "{grouped}");
        assert!(grouped.contains("Sort the photos") && grouped.contains("Read the paper"), "{grouped}");
        assert_eq!(retitled, Some((mini, ClientMessage::RegenerateTitle { thread: THREAD })));
        let project = project_of(SCRATCH);
        assert_eq!(removed, Some((Machine::HERE, ClientMessage::RemoveProject { project })));
        let renamed = ClientMessage::RenameProject { project, title: "No project of mine".to_owned() };
        assert_eq!(sent.borrow().last(), Some(&(mini, renamed)));
    }

    #[test]
    fn the_projects_of_one_repository_on_two_machines_show_as_one_group_and_one_without_a_remote_stays_apart() {
        let (app, machines, _) = among(100, 24, StartPage::Thread(Box::new(earlier())), &["mini"], |_| Machine::HERE);
        let mini = machines.named("mini").unwrap();
        let list = |threads: Vec<ThreadSummary>| {
            let (agents, choosing, remembered) = (vec!["test".to_owned()], Vec::new(), Default::default());
            let projects = projects_of(&threads);
            DaemonMessage::List { agents, choosing, accounts: Vec::new(), remembered, projects, threads }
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
            let said = DaemonLine::answer(request, DaemonMessage::Repositories { projects });
            app.proxy().send(FromMachine { machine, said }).unwrap();
        }
        let grouped = settled(&app);

        let rows = rows(&grouped);
        let titled = |title: &str| rows.iter().filter(|row| row.starts_with(title)).count();
        assert_eq!((titled("lithium"), titled("notes")), (1, 2), "{grouped}");
        let lithium = rows.iter().position(|row| row.starts_with("lithium")).unwrap();
        let under: Vec<&String> = rows[lithium + 1..].iter().take_while(|row| !row.starts_with("notes")).collect();
        assert!(under.iter().any(|row| row.contains("Fix the list") && !row.ends_with("mini")), "{grouped}");
        assert!(under.iter().any(|row| row.contains("Port the app") && row.ends_with("mini")), "{grouped}");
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
                DaemonMessage::List {
                    choosing: agents.clone(),
                    agents,
                    accounts: Vec::new(),
                    remembered,
                    projects,
                    threads,
                }
            };
            app.proxy()
                .send(FromMachine { machine: Machine::HERE, said: list("test", "/home/someone/lithium") })
                .unwrap();
            app.proxy().send(FromMachine { machine: mini, said: list("other", "/Users/someone/lithium") }).unwrap();
            let new_threads = DaemonMessage::NewThreads { mode: RuntimeMode::AutoAcceptEdits, agent: None };
            app.proxy().send(FromMachine { machine: mini, said: new_threads }).unwrap();
            settled(&app);
            for (machine, request) in repositories_asked() {
                let home = if machine == mini { "/Users/someone" } else { "/home/someone" };
                let project = project_of(&format!("{home}/lithium"));
                let projects =
                    vec![ProjectRepository { project, repository: Some("github.com/someone/lithium".to_owned()) }];
                let said = DaemonLine::answer(request, DaemonMessage::Repositories { projects });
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
                app.proxy().send(DaemonMessage::Models { agent: "test".to_owned(), models }).unwrap();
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
            app.proxy().send(FromMachine { machine: mini, said: DaemonMessage::Opened { thread } }).unwrap();
            settled(&app);

            assert!(boxed(&moved).contains("Port it"), "{moved}");
            let started = sent.borrow().iter().find_map(|(machine, message)| match message {
                ClientMessage::Start { folder, .. } => Some((*machine, folder.clone())),
                _ => None,
            });
            assert_eq!(started, Some((mini, "/Users/someone/lithium".to_owned())));
            let modes: Vec<_> = sent
                .borrow()
                .iter()
                .filter_map(|(machine, message)| match message {
                    ClientMessage::Send { selection, .. } => {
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
            DaemonMessage::List {
                choosing: agents.clone(),
                agents,
                accounts: Vec::new(),
                remembered,
                projects,
                threads,
            }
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
        app.proxy().send(FromMachine { machine: mini, said: DaemonMessage::Opened { thread } }).unwrap();
        settled(&app);

        let sent = sent.borrow();
        let started = sent.iter().find_map(|(machine, message)| match message {
            ClientMessage::Start { folder, .. } => Some((*machine, folder.as_str())),
            _ => None,
        });
        assert_eq!(started, Some((mini, "/Users/someone/notes")));
        let said = sent.iter().find_map(|(machine, message)| match message {
            ClientMessage::Send { text, .. } => Some((*machine, text.as_str())),
            _ => None,
        });
        assert_eq!(said, Some((mini, "Write it down")));
    }

    #[test]
    fn the_issues_of_one_machine_neither_show_nor_act_on_another_machines_thread_of_the_same_number() {
        use lithium_protocol::{Binding, IssueRow, LinearAnswer, LinearAsk, LinearStatus, TeamIssues};
        let (app, machines, sent) =
            among(100, 24, StartPage::Thread(Box::new(earlier())), &["mini"], |_| Machine::HERE);
        let mini = machines.named("mini").unwrap();
        let list = |projects, threads| {
            let (agents, choosing, remembered) = (vec!["test".to_owned()], Vec::new(), Default::default());
            DaemonMessage::List { agents, choosing, accounts: Vec::new(), remembered, projects, threads }
        };
        app.proxy().send(list(projects_of(&threads()), threads())).unwrap();
        let far = vec![summary(1, "/Users/someone/app", "Port the app", ThreadState::Idle)];
        app.proxy().send(FromMachine { machine: mini, said: list(projects_of(&far), far) }).unwrap();
        let answer = |answer| {
            let Some((_, ClientMessage::Linear { .. })) = sent.borrow().last().cloned() else { panic!() };
            let request = request_of(|asked| matches!(asked, ClientMessage::Linear { .. }));
            app.proxy().send(DaemonLine::answer(request, DaemonMessage::Linear { answer })).unwrap();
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
        app.proxy().send(FromMachine { machine: mini, said: DaemonMessage::Opened { thread: far_thread } }).unwrap();
        settled(&app);
        app.press("alt+i");
        let there = settled(&app);
        let asked = sent.borrow().len();
        app.press("x");
        app.press("l");
        settled(&app);

        assert!(here.contains("ada") && here.contains("ENG-7"), "{here}");
        assert!(!there.contains("ada") && !there.contains("ENG-7"), "{there}");
        let status = matches!(&sent.borrow()[asked - 1], (on, ClientMessage::Linear { ask: LinearAsk::Status, .. }) if *on == mini);
        assert!(status, "{:?}", sent.borrow().last());
        let acted = |(_, message): &(Machine, ClientMessage)| matches!(message, ClientMessage::Linear { .. });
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
        let list = DaemonMessage::List {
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
        let asked =
            sent.borrow().iter().any(|(on, message)| *on == mini && matches!(message, ClientMessage::Start { .. }));
        app.proxy()
            .send(DaemonMessage::Machines { members: Vec::new(), dialed_at: Vec::new(), codes: Vec::new() })
            .unwrap();
        let gone = settled(&app);
        // Back in the box, or kept aside for alt+r to put back.
        let back = match boxed(&gone).contains("Write it down") {
            true => gone,
            false => {
                app.press("alt+r");
                settled(&app)
            }
        };

        assert!(asked && !boxed(&starting).contains("Write it down"), "{starting}");
        assert!(boxed(&back).contains("Write it down"), "the first message was lost:\n{back}");
    }

    #[test]
    fn a_machine_removed_leaves_each_other_machine_acted_on_at_its_own_daemon() {
        let (app, machines, sent) =
            among(100, 24, StartPage::Thread(Box::new(earlier())), &["A", "B"], |_| Machine::HERE);
        let (a, b) = (machines.named("A").unwrap(), machines.named("B").unwrap());
        let list = |folder: &str, title: &str| {
            let (agents, choosing, remembered) = (vec!["test".to_owned()], Vec::new(), Default::default());
            let threads = vec![summary(1, folder, title, ThreadState::Idle)];
            let projects = projects_of(&threads);
            DaemonMessage::List { agents, choosing, accounts: Vec::new(), remembered, projects, threads }
        };
        app.proxy().send(FromMachine { machine: a, said: list("/Users/a/app", "Port the app") }).unwrap();
        app.proxy().send(FromMachine { machine: b, said: list("/Users/b/web", "Fix the site") }).unwrap();
        let reached = |address: &str| {
            let addresses = vec![address.parse().unwrap()];
            let b = Member {
                name: "B".to_owned(),
                addresses,
                listens_nowhere: false,
                off: false,
                agent_link: true,
                connected: true,
                last_connected: None,
            };
            DaemonMessage::Machines { members: vec![b], dialed_at: Vec::new(), codes: Vec::new() }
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
        choose(&app, "Fix the site");
        app.press("enter");
        let far = Thread { folder: "/Users/b/web".to_owned(), project: project_of("/Users/b/web"), ..earlier() };
        app.proxy().send(FromMachine { machine: b, said: DaemonMessage::Opened { thread: far } }).unwrap();
        settled(&app);
        app.type_text("Hello");
        app.press("enter");
        let (on, last) = sent.borrow().last().cloned().unwrap();
        app.proxy().send(reached("192.0.2.9:7300")).unwrap();
        app.press("alt+l");
        let moved = settled(&app);

        assert!(!left.contains("Port the app") && left.contains("Fix the site"), "{left}");
        assert_eq!(retitled, Some((b, ClientMessage::RegenerateTitle { thread: THREAD })));
        let project = project_of("/Users/b/web");
        assert_eq!(renamed, Some((b, ClientMessage::RenameProject { project, title: "web two".to_owned() })));
        assert_eq!((on, unnamed(&[last])), (b, vec![message(THREAD, "Hello")]));
        assert!(moved.contains("Fix the site"), "{moved}");
    }

    #[test]
    fn a_click_on_a_key_named_in_a_keys_line_presses_that_key() {
        let (app, _) = listing(80, 24, threads());
        let click = |named: &str, cell: usize| {
            let frame = settled(&app);
            let (row, line) = frame.lines().enumerate().find(|(_, line)| line.contains(named)).unwrap();
            let column = line[..line.find(named).unwrap()].chars().count() + cell;
            app.click(column as u16, row as u16);
            settled(&app)
        };

        app.press("ctrl+f");
        let found = click("esc close", "esc close".len() - 1);
        app.press("alt+l");
        let keys = click("alt+/ keys", 0);

        assert!(!found.contains("Find in thread"), "{found}");
        assert!(keys.contains("Search keys"), "{keys}");
    }

    /// A reply is acted on by the agent and cannot be taken back.
    #[test]
    fn a_choice_replies_only_to_a_click_made_once_it_acts_and_let_go_on_it() {
        let (app, sent) = questioned_unarmed(80, 30, vec![library()]);
        sent.borrow_mut().clear();
        let frame = settled(&app);
        let row = frame.lines().position(|line| line.contains("Luxon")).unwrap() as u16;

        app.mouse(MouseEventKind::Down(MouseButton::Left), 70, row);
        app.advance(ARM_AFTER);
        settled(&app);
        app.mouse(MouseEventKind::Up(MouseButton::Left), 70, row);
        let early = unnamed(&sent.borrow());
        app.mouse(MouseEventKind::Down(MouseButton::Left), 70, row);
        app.mouse(MouseEventKind::Up(MouseButton::Left), 70, row - 8);
        let dragged = unnamed(&sent.borrow());
        app.click(70, row);

        assert_eq!(early, Vec::new(), "a press made before the choices act replied");
        assert_eq!(dragged, Vec::new(), "a press let go elsewhere replied");
        let reply = Reply::Chose(vec![1]);
        assert_eq!(
            unnamed(&sent.borrow()),
            vec![ClientMessage::Reply { thread: THREAD, item: ItemId(3), question: 0, reply }]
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
        assert!(!after.contains("Search commands") && after.contains("Luxon"), "{after}");
    }

    /// The words after a side chat command are the side chat's question, which a request open on the page would
    /// otherwise send the agent as the reason it is denied.
    #[test]
    fn a_side_chat_command_starts_a_side_chat_while_a_request_takes_words() {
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
        app.advance(ARM_AFTER);

        app.type_text("/side Which file is it?");
        app.press("enter");

        let sent = sent.borrow();
        assert!(sent.iter().any(|message| matches!(message, ClientMessage::SideChat { thread: THREAD, .. })));
        assert!(!sent.iter().any(|message| matches!(message, ClientMessage::Answer { .. })), "{sent:?}");
    }

    /// A side chat beside the thread shown, with the keys, whose first message waits.
    fn side_chat_with_a_message() -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
        let (app, sent) = screen_of_height(30);
        app.type_text("Which file is it?");
        app.press("ctrl+alt+a");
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
        app.proxy().send(DaemonMessage::Opened { thread: side_chat }).unwrap();
        settled(&app);
        let first = sent.borrow().iter().find_map(|message| match message {
            ClientMessage::Send { thread: ThreadId(2), send_id, .. } => Some(*send_id),
            _ => None,
        });
        let waits = ThreadEvent::MessageWaiting {
            item: ItemId(1),
            text: "Which file is it?".to_owned(),
            send_id: Some(first.expect("the side chat is sent its first message")),
            selection: None,
            attachments: Vec::new(),
            held: false,
            unattended: false,
        };
        app.proxy().send(DaemonMessage::Event { thread: ThreadId(2), event: waits }).unwrap();
        (app, sent)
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
        let deleted = sent.borrow().iter().any(|message| matches!(message, ClientMessage::Delete { .. }));
        assert!(!deleted, "{:?}", sent.borrow());
    }

    /// A pane whose thread was left would go on showing a conversation that no longer changes.
    #[test]
    fn a_side_chat_is_followed_while_its_pane_shows_and_left_once_the_pane_closes() {
        let (app, sent) = side_chat_with_a_message();
        let left = || sent.borrow().contains(&ClientMessage::Leave { thread: ThreadId(2) });
        let (kind, text) = (ItemKind::AssistantText, "It is main.rs.".to_owned());
        for event in [
            ThreadEvent::TurnStarted { message: ItemId(1), at: None },
            ThreadEvent::ItemStarted { item: ItemId(2), kind, text, at: None },
        ] {
            app.proxy().send(DaemonMessage::Event { thread: ThreadId(2), event }).unwrap();
        }
        let beside = settled(&app);
        let left_beside = left();
        app.press("escape");
        settled(&app);

        assert!(beside.contains("It is main.rs.") && !left_beside, "{:?}\n{beside}", sent.borrow());
        assert!(left(), "{:?}", sent.borrow());
    }

    /// A side chat deleted is gone for good, so a key pressed as its question comes, or any but ctrl+y, deletes nothing.
    #[test]
    fn a_side_chat_is_deleted_only_once_its_question_is_answered_with_ctrl_y() {
        let (app, sent) = side_chat_with_a_message();
        let deleted = || sent.borrow().iter().any(|message| matches!(message, ClientMessage::Delete { .. }));

        app.press("ctrl+alt+d");
        let asked = settled(&app);
        app.press("ctrl+y");
        app.advance(ARM_AFTER);
        app.press("x");
        let kept = settled(&app);
        let unasked = deleted();
        app.press("ctrl+alt+d");
        app.advance(ARM_AFTER);
        app.press("ctrl+y");
        let closed = settled(&app);

        assert!(asked.contains("Delete this side chat?"), "{asked}");
        assert!(!unasked && kept.contains(SIDE_CHAT_PLACEHOLDER), "{:?}\n{kept}", sent.borrow());
        let delete = ClientMessage::Delete { thread: ThreadId(2), remove_worktree: false };
        assert!(sent.borrow().contains(&delete), "{:?}", sent.borrow());
        assert!(!closed.contains(SIDE_CHAT_PLACEHOLDER), "{closed}");
    }
}
