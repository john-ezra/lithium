//! The screen: a thread, and beside it its companions, which show what has changed in the thread's folder, which ctrl+o
//! opens, or the thread's terminal, which ctrl+] opens, split as [`crate::panes`] says; or a view that takes their place or
//! shows over them, as the list of the daemon's threads does, which ctrl+t shows, and the chooser of the model the
//! thread runs on, which alt+m shows, and of its permission mode, which alt+a shows, the agents of the thread, which
//! ctrl+a shows: the thread it was delegated from and the tasks it delegated, and the Git actions of the thread's
//! folder, which ctrl+g shows. Ctrl+k shows the search of the daemon's threads over any of them but the terminal, and
//! ctrl+f opens find on the thread shown, a line above its message box.
//!
//! The screen follows the threads under the one shown, the tasks it delegated that have yet to end and theirs, so
//! that what they ask the user asks on its page too.
//!
//! A thread shows as a bar, a row under it of its limits, its conversation, and a message box, whose footer names what
//! a message sent now runs on and holds the button that sends it, and, where the terminal is wide enough, its details
//! in a column on the page's right, which say what the row says in its place. A thread yet to start shows, under its
//! box, the strip of where it is to run: on which machine, in which workspace, from which branch, with which
//! permissions. The screen decides which shows, and keeps what the connection follows: a thread opened once
//! stays followed, so going back to it shows it at once, as it stands, and each new connection the link brings after
//! one drops is asked again for every thread followed.

use crate::accounts::{self, Accounts};
use crate::actions::{self, Actions};
use crate::agents::{self, Agent, Agents, Lineage};
use crate::attach::{self, Pasted};
use crate::branches::{self, BranchPicker};
use crate::catch_up::same;
use crate::changes::{Asked, Changes};
use crate::chooser::{self, Chooser, Choosing, Chose, Part};
use crate::click::{Click, Clicked, Clicks, Pointed};
use crate::composer::{self, Label};
use crate::conversation::{self, Conversation, Delegated, Editing, Key, Scrolled};
use crate::details::{self, Details};
use crate::dialog::{self, Layer};
use crate::drafts::Drafts;
use crate::find::{self, FindLine};
use crate::fit::{columns, cut_end, folder_as_shown, one_line, shown_reason, wrapped, wrapped_within};
use crate::frame::{self, Area, Column, Columns, Room};
use crate::group::NO_PROJECT;
use crate::interface::Interface;
use crate::issues::{self, Issues};
use crate::keys::{self, Command, Hint, Keys, Place, Pressed};
use crate::keys_line::{self, KeysLine};
use crate::launcher::{Launched, Launcher};
use crate::limits::{self, Form, Said};
use crate::link::{Answered, Disconnected, On, Reach, Reconnected};
use crate::list::{Chosen, Here, List, branch_shown, organizing, running_badge, standing_word, state_word};
use crate::machine::{self, At, Changed, Children, Machine, Machines, ProjectAt, ThreadAt};
use crate::machines_page::{self, MachinesPage};
use crate::menu::{self, Keyed, Menu};
use crate::notify::{Notifications, Watched};
use crate::page;
use crate::panes::{Axis, Companion, Pane, Panes, Toward};
use crate::recall::{self, Direction};
use crate::rewind::{self, Rewind};
use crate::schedules::{self, Schedules};
use crate::search::{self, Search};
use crate::settings::{self, Act, Apart, Section, Settings};
use crate::terminal::{BarKeys, TerminalFocused, TerminalPage, Typed};
use crate::theme::{self, BAR, BLOCK_SIDES, LEFT, Look, RIGHT, Switched, Themed};
use crate::worktree::Choice;
use crate::writer::{WriterPage, Wrote};
use lithium_protocol::machines::{MachinesRequest, Member, UnusedCode};
use lithium_protocol::{
    Account, Answer, BranchList, ClientMessage, ContentHash, DaemonMessage, DefaultModel, Defaults, GitStanding, Head,
    ItemId, ItemKind, ModelList, NewWorktree, OptionValue, Organize, Project, ProjectId, PullRequestLink, Remembered,
    Reply, RuntimeMode, ScheduleAct, ScheduledTask, Selection, SendId, Task, TaskStatus, Thread, ThreadEvent, ThreadId,
    ThreadState, Upload,
};
use opentui::input::{Event, KeyEvent, KeyEventKind, MouseButton, MouseEvent, MouseEventKind};
use opentui::native::{ClipboardOutcome, EditorQuery, WrapMode};
use opentui::prelude::*;
use opentui::style::Span;
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::collections::{HashMap, HashSet, VecDeque};
use std::io;
use std::net::SocketAddr;
use std::rc::{Rc, Weak};
use std::time::Duration;

/// What the screen shows first.
pub enum Start {
    /// A thread the daemon has, which the connection follows.
    Thread(Box<Thread>),
    /// A thread to start in `folder` once its first message is sent, on `agent` if it is named, and else on the agent
    /// a new thread there starts on.
    New { agent: Option<String>, folder: String },
    /// A new thread where T3 Code's home starts its draft, on `agent` if it is named: in the first project the group
    /// lists, once one is known, and else without a project, as [`Screen::find_home`] finds it.
    Home { agent: Option<String> },
}

/// Fills `app` with the screen, showing `start`, of the daemon of the machine `on`, among `machines`, and folders in
/// `home`, the home directory, from a `~`, telling how old what it shows is by `now`, which says the time in seconds
/// since the Unix epoch, telling the user by `notifications` of each thread that comes to want them, drawn in the
/// colors `look` follows, and showing the columns that `interface` has showing. The screen then follows the
/// [`DaemonMessage`]s, the [`Disconnected`], and the [`Reconnected`] the app receives, bare from this machine's daemon and inside [`On`] from another's, and hands to
/// `send` each message the user submits, each interrupt, each answer to a request, and each thread the user opens,
/// starts, or deletes, with the machine whose daemon it is for: the machine of its thread, or of its row. It follows
/// the threads that come to it by [`DaemonMessage::Opened`], and the lists that come by [`DaemonMessage::List`], and
/// asks for neither but on a new connection, which it asks for both again. While the link to a machine is down it
/// sends that machine nothing and keeps nothing to send it later: what is typed stays in the box. As this machine's
/// daemon lists the machines it reaches anew, by [`DaemonMessage::Machines`], the screen has `reach` link to each
/// newly reached and end the link to each no longer reached, and the machines page asks `reach` what it asks of them.
#[allow(clippy::too_many_arguments)]
pub fn build(
    app: &App,
    on: Machine,
    start: Start,
    home: Option<String>,
    machines: Machines,
    kept: Drafts,
    notifications: Notifications,
    mut look: Look,
    keys: Keys,
    interface: Interface,
    now: impl Fn() -> u64 + 'static,
    send: impl FnMut(Machine, ClientMessage) -> bool + 'static,
    reach: Box<dyn Reach>,
) {
    app.set_theme(look.theme(app));
    look.follow(app);
    let (width, height) = app.size();
    // The page's, its lane's, each companion's, the list's, and the details'.
    let (room, lane) = (Room::new(width, height), Room::new(width, height));
    let rooms = Rooms { changes: Room::new(0, height), terminal: Room::new(0, height), launcher: Room::new(0, height) };
    let (threads, beside) = (Room::new(width, height), Room::new(0, height));
    // Each is cut to fit, so that the bar is a row.
    let title = Text::new(app, "").wrap(WrapMode::None);
    let status = Text::new(app, "").wrap(WrapMode::None);
    let margins = |row: View| row.padding_edge(Edge::Left, LEFT).padding_edge(Edge::Right, RIGHT);
    let bar = margins(View::new(app).row().justify(Justify::SpaceBetween)).child(&title).child(&status);
    // Quieter than the bar above it, but for a window near its limit, at the row's end.
    let limits = Text::new(app, "").wrap(WrapMode::None);
    let session = margins(View::new(app).row().justify(Justify::End)).child(&limits);
    session.visible(false);
    // Broken into the rows given it before it is shown.
    let refusal = Text::new(app, "").wrap(WrapMode::None);
    let refusal_row = margins(View::new(app)).child(&refusal).visible(false);
    // Alt+Enter is the queue and background sends' alone, and does nothing where neither works, rather than
    // OpenTUI's default of submitting.
    let message = Textarea::new(app)
        .bind("enter", EditorAction::Submit)
        .bind("shift+enter", EditorAction::Newline)
        .unbind("alt+enter");
    // Above the text, the files attached to the message, cut to fit, so that it is a row.
    let tray = Text::new(app, "").wrap(WrapMode::None).visible(false);
    // In place of the text, on the page of a subagent's child, as T3 Code's bar in place of its composer: what the
    // subagent runs on and where it stands, cut to fit, and at the row's end, that it runs on its own.
    let subagent_lead = Text::new(app, "").wrap(WrapMode::None);
    let runs_alone = Text::new(app, RUNS_ALONE).wrap(WrapMode::None);
    let subagent_bar =
        View::new(app).row().justify(Justify::SpaceBetween).child(&subagent_lead).child(&runs_alone).visible(false);
    // Over a new thread's message box, as T3 Code's draft hero over its composer: what the page asks, in the middle,
    // and the key to start another way, under it, then a row's space.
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
    // Under the text, as T3 Code's composer footer: what a message sent now runs on, and the button that sends it, set
    // a row apart from the text, as opencode's prompt sets its own.
    let footer = composer::Row::new(app, &clicks);
    footer.view.padding_edge(Edge::Top, page::FOOTER_ROWS - 1);
    // Raised from the page, with the line of the user's own words down its left side, and nothing under it.
    let message_box =
        theme::block(app).padding_y(1).child(&tray).child(&message).child(&subagent_bar).child(&footer.view);
    let composer = View::new(app).padding_edge(Edge::Left, BAR).padding_edge(Edge::Right, RIGHT).child(&message_box);
    // Under a new thread's box, as T3 Code's context strip, its words in line with the box's own, and a row apart
    // from it, as opencode's hints are from its prompt.
    let strip = composer::Row::new(app, &clicks);
    let within = LEFT - BAR - 1;
    strip
        .view
        .padding_edge(Edge::Top, STRIP_ROWS - 1)
        .padding_edge(Edge::Left, LEFT)
        .padding_edge(Edge::Right, RIGHT + within)
        .visible(false);
    // Its row begins and ends a column outside the page's words, for the space that leads the keys and the one that
    // ends them.
    let cue = Text::new(app, "").wrap(WrapMode::None);
    let cue_row = View::new(app)
        .padding_edge(Edge::Left, LEFT - 1)
        .padding_edge(Edge::Right, RIGHT - 1)
        .child(&cue)
        .visible(false);
    // The rows under a new thread's message box, which stands in the middle of the page.
    let below = View::new(app).visible(false);
    let others = Text::new(app, "").wrap(WrapMode::None);
    let others_row = margins(View::new(app)).child(&others).visible(false);
    let choice = Choice::new(app, &lane, &message);
    let find = FindLine::new(app, &lane);
    let menu = Menu::new(app, &lane, &clicks);
    let body = View::new(app).column();
    // What shows under the conversation, or around a new thread's message box, in the page's lane.
    let foot = View::new(app)
        .column()
        .child(&others_row)
        .child(&cue_row)
        .child(&choice.view)
        .child(&composer)
        .child(&strip.view)
        .child(&below)
        // A popup over what is above it, out of the foot's flow.
        .child(&menu.view);
    // The bar and what is under it span the page, as T3 Code's header does, and so does the conversation, as
    // opencode's session transcript does.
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
    let keys = Rc::new(RefCell::new(keys));
    let list = List::new(app, &threads, home.clone(), machines.clone(), keys.clone(), &clicks, {
        let now = now.clone();
        move || now()
    });
    let named = || KeysLine::new(&keys, &clicks);
    let changes = Changes::new(app, &rooms.changes, named(), &clicks);
    let terminal = TerminalPage::new(app, &rooms.terminal, &clicks);
    let launcher = Launcher::new(app, &rooms.launcher, &clicks);
    // Every other view shows over the page as a dialog, in the dialogs' own room.
    let popup = Layer::new(app, &clicks, dialog::VIEW);
    let dialog = popup.room();
    let chooser = Chooser::new(app, dialog, named(), &clicks);
    let branch_picker = BranchPicker::new(app, dialog, named(), &clicks);
    let agents = Agents::new(app, dialog, named(), &clicks);
    let actions = Actions::new(app, dialog, named(), &clicks);
    let accounts = Accounts::new(app, dialog, named(), &clicks, {
        let now = now.clone();
        Box::new(move || now())
    });
    let rewind = Rewind::new(app, dialog, named(), &clicks);
    let search = Search::new(app, dialog, named(), &clicks, home.clone());
    let issues = Issues::new(app, dialog, named(), &clicks);
    let schedules = Schedules::new(app, dialog, named(), &clicks);
    let writer = WriterPage::new(app, dialog, named(), &clicks);
    let machines_page = MachinesPage::new(app, dialog, named(), &clicks);
    let settings_view = Settings::new(app, dialog, named(), &clicks);
    let page_keys = named();
    page_keys.clicked_in(&cue);
    let aside_keys = named();
    aside_keys.clicked_in(&aside);
    let details = Details::new(app, &beside);
    // Under the panes, the lines between them, and each companion where the panes split the middle; over them, why a
    // split was refused.
    let rules = Text::new(app, "").wrap(WrapMode::None).absolute().position(Edge::Left, 0).position(Edge::Top, 0);
    let refused_text = Text::new(app, "").wrap(WrapMode::None);
    let refused = View::new(app).absolute().height(1).z_index(1).child(&refused_text).visible(false);
    let main = View::new(app).row().grow(1.0).child(&rules).child(&page);
    for companion in [&changes.view, &terminal.view, &launcher.view] {
        main.add(&companion.absolute());
    }
    main.add(&refused);
    for view in [&chooser.view, &branch_picker.view, &agents.view, &actions.view, &rewind.view, &search.view] {
        popup.add(view);
    }
    for view in [&issues.view, &accounts.view, &schedules.view, &writer.view, &machines_page.view, &settings_view.view]
    {
        popup.add(view);
    }
    app.root().add(&View::new(app).row().grow(1.0).child(&list.view).child(&main).child(&details.view));
    app.root().add(&popup.view);
    // What the list asks shows over everything, as it asks only while it has the keyboard.
    app.root().add(&list.popup.view);
    let mut following = HashSet::new();
    let homing = matches!(start, Start::Home { .. });
    let shown = match start {
        Start::Thread(thread) => {
            following.insert(At::new(on, thread.id));
            Shown::Thread(Conversation::new(
                app,
                &room,
                *thread,
                true,
                Children::new(on, machines.clone()),
                &clicks,
                now.clone(),
            ))
        }
        Start::New { agent, folder } => Shown::New(New::named(agent, folder)),
        Start::Home { agent } => Shown::New(New::named(agent, String::new())),
    };
    match &shown {
        Shown::Thread(conversation) => {
            let conversation = conversation.borrow();
            body.add(&conversation.view);
            if let Some(started_by) = conversation.thread().started_by {
                message.set_text(kept.read(started_by));
            }
        }
        Shown::New(_) => {
            body.add(&hero);
        }
    }
    let screen = Rc::new(RefCell::new(Screen {
        shown,
        homing,
        over: None,
        under: None,
        followed: HashMap::new(),
        following,
        submitted: HashMap::new(),
        opening: HashMap::new(),
        wanted: None,
        recalled: None,
        drafts: HashMap::new(),
        kept_drafts: kept,
        chosen: HashMap::new(),
        notes: Vec::new(),
        kept: Vec::new(),
        offered: HashMap::new(),
        defaults_of: None,
        list,
        panes: Panes::default(),
        laid: frame::Laid::default(),
        changes,
        terminal,
        launcher,
        rooms,
        rules,
        refused,
        refused_text,
        chooser,
        branch_picker,
        agents,
        actions,
        rewind,
        rewinding: HashMap::new(),
        issues,
        search,
        searched_from: None,
        keys_from: None,
        find_after: None,
        accounts,
        schedules,
        schedules_on: Machine::HERE,
        accounts_on: Machine::HERE,
        issues_on: Machine::HERE,
        schedules_of: HashMap::new(),
        writer,
        writer_on: Machine::HERE,
        machines_page,
        settings_view,
        settings_from_list: false,
        home,
        machines,
        on,
        disconnected: HashMap::new(),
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
        now,
        composer,
        message_box,
        footer,
        strip,
        heads: HashMap::new(),
        head_asked: None,
        branches: HashMap::new(),
        branches_asked: HashSet::new(),
        switching: None,
        cue,
        cue_row,
        hero,
        asks,
        aside,
        aside_keys,
        below,
        subagent_bar,
        subagent_lead,
        runs_alone,
        message: message.clone(),
        attached: Vec::new(),
        tray,
        others,
        others_row,
        choice,
        find,
        find_typed: 0,
        find_ran: 0,
        menu,
        menu_rows: Cell::new(0),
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
        clicks: clicks.clone(),
        pressed: None,
        notifications,
        keys,
        named: page_keys,
        send: Box::new(send),
        reach,
    }));
    // The page the screen starts on is the first that back can go to.
    screen.borrow_mut().moved_to_page();
    screen.borrow_mut().reveal(app);
    // What the session row and the details say of the limits ages as time passes.
    app.set_interval(AGES_EVERY, {
        let screen = Rc::downgrade(&screen);
        move |cx| {
            if let Some(screen) = screen.upgrade() {
                let mut screen = screen.borrow_mut();
                // When each task runs next is said by how far off it is, which ages too.
                if screen.over == Some(Over::Schedules) {
                    screen.draw_over(cx.app());
                } else {
                    screen.age(cx.app());
                }
            }
        }
    });

    // The machines page says how long each code has left and each machine has been connected, as T3 Code counts them,
    // and the agents of the thread shown how long each has run.
    app.set_interval(COUNTS_EVERY, {
        let screen = Rc::downgrade(&screen);
        move |cx| {
            if let Some(screen) = screen.upgrade() {
                let mut screen = screen.borrow_mut();
                if screen.over == Some(Over::Machines) {
                    screen.draw_over(cx.app());
                }
                screen.count_running(cx.app());
            }
        }
    });

    // A change to the keybindings file binds its keys at once, and the keys lines name them.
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

    // The branch a new thread's folder is on is read again while its page shows, as T3 Code's server watches the
    // folder's HEAD while a draft shows it, so that a checkout made elsewhere shows before the thread starts there.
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
        move |cx, message: &DaemonMessage| screen.borrow_mut().heard(cx.app(), Machine::HERE, message)
    });
    app.on_message({
        let screen = screen.clone();
        move |cx, On { machine, said }: &On<DaemonMessage>| screen.borrow_mut().heard(cx.app(), *machine, said)
    });
    app.on_terminal_focus({
        let screen = screen.clone();
        move |_, focused| {
            let mut screen = screen.borrow_mut();
            screen.focused = focused;
            screen.visit();
        }
    });
    app.on_message({
        let screen = screen.clone();
        move |_, typed: &Typed| {
            let mut screen = screen.borrow_mut();
            // What is typed while the link is down, or once the terminal no longer shows or runs, goes nowhere.
            if screen.reachable() && screen.terminal.takes(typed) {
                let on = screen.on;
                (screen.send)(on, typed.into());
            }
        }
    });
    app.on_message({
        let screen = screen.clone();
        move |cx, TerminalFocused: &TerminalFocused| screen.borrow_mut().terminal_focused(cx.app())
    });
    app.on_message({
        let screen = screen.clone();
        move |cx, disconnected: &Disconnected| {
            screen.borrow_mut().disconnect(cx.app(), Machine::HERE, disconnected.clone())
        }
    });
    app.on_message({
        let screen = screen.clone();
        move |cx, On { machine, said }: &On<Disconnected>| {
            screen.borrow_mut().disconnect(cx.app(), *machine, said.clone())
        }
    });
    app.on_message({
        let screen = screen.clone();
        move |cx, Scrolled: &Scrolled| screen.borrow().refresh(cx.app())
    });
    app.on_message({
        let screen = screen.clone();
        move |cx, Reconnected: &Reconnected| screen.borrow_mut().reconnect(cx.app(), Machine::HERE)
    });
    app.on_message({
        let screen = screen.clone();
        move |cx, On { machine, .. }: &On<Reconnected>| screen.borrow_mut().reconnect(cx.app(), *machine)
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
        move |cx, answered: &Answered| screen.borrow_mut().machines_answered(cx.app(), answered.clone())
    });
    app.on_resize({
        let screen = screen.clone();
        move |cx, _, _| screen.borrow_mut().redraw(cx.app())
    });
    // A terminal that says its colors changed is asked for them again, and the screen follows what it answers, as it
    // follows each switch of Omarchy's theme.
    app.on_color_scheme(|cx| cx.app().refresh_palette());
    app.on_palette({
        let screen = screen.clone();
        move |cx, _| screen.borrow_mut().retheme(cx.app())
    });
    app.on_message({
        let screen = screen.clone();
        move |cx, Switched: &Switched| screen.borrow_mut().retheme(cx.app())
    });
    // Reached by every paste, after the widget with focus, if one has it; while the terminal opens, none has.
    app.on_paste({
        let screen = screen.clone();
        move |cx, text| {
            let mut screen = screen.borrow_mut();
            if screen.keys_in() == Some(Companion::Terminal) {
                screen.terminal.paste(text);
            }
            match screen.over {
                Some(Over::Accounts) => screen.accounts.paste(cx.app(), text),
                Some(Over::Machines) => {
                    screen.machines_page.paste(text);
                    screen.draw_over(cx.app());
                }
                _ => {}
            }
            if matches!(screen.over, Some(Over::Issues)) {
                screen.issues.paste(text);
                screen.draw_over(cx.app());
            }
        }
    });
    app.on_key_capture({
        let screen = screen.clone();
        move |cx, key| {
            if screen.borrow_mut().key(cx.app(), key) {
                cx.stop_propagation();
            }
        }
    });
    // Reached by each mouse event once the widgets under the pointer have had it, unless one took it for itself, as
    // the terminal and a conversation that scrolls do.
    app.on_mouse({
        let (screen, drawing) = (screen.clone(), Rc::new(Cell::new(false)));
        move |cx, event| {
            let then = screen.borrow_mut().mouse(cx.app(), event);
            match then {
                // Pressed once the mouse event is done with, as a key that comes from the terminal is.
                Some(Then::Press(key)) => cx.app().defer(move |cx| cx.app().dispatch(Event::Key(key))),
                // Drawn once, with the next frame, however many turns of the wheel come before it.
                Some(Then::Draw) if !drawing.replace(true) => {
                    let (screen, drawing) = (screen.clone(), drawing.clone());
                    cx.app().animate(move |cx, _| {
                        drawing.set(false);
                        screen.borrow_mut().draw(cx.app());
                        false
                    });
                }
                Some(Then::Draw) | None => {}
            }
        }
    });
    // Before the message box takes the paste as text: one that names files, or is long, attaches them instead.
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
    // A change the screen makes itself, as it opens either, finds the screen in use, and waits for nothing.
    screen.borrow().search.on_typed(after_pause(
        &screen,
        search::PAUSE,
        |screen| screen.search.typed(),
        Screen::search_due,
    ));
    screen.borrow().find.on_typed(after_pause(&screen, find::PAUSE, Screen::find_changed, Screen::find_due));
    screen.borrow().branch_picker.on_typed({
        let screen = Rc::downgrade(&screen);
        move |cx| {
            if let Some(screen) = screen.upgrade()
                && let Ok(mut screen) = screen.try_borrow_mut()
            {
                screen.branch_picker.typed();
                screen.draw_over(cx.app());
            }
        }
    });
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
    message.on_submit(move |cx, text| screen.borrow_mut().send_typed(cx.app(), text, Sending::Steering));
    message.focus();
}

/// What has typing in the screen's search or find number its change by `typed`, and, once typing has paused for
/// `pause` after it, has `due` act on that change, which it does only if it is the last.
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

/// What is left to do once a mouse event the screen acted on is done with.
enum Then {
    /// Press the key.
    Press(KeyEvent),
    /// Draw what shows where the wheel has left its rows.
    Draw,
}

/// What the clipboard gave when ctrl+v read it for an image.
struct Clipped(ClipboardOutcome);

/// That [`REWIND_WITHIN`] has passed since the rewind of a thread to before a message was asked here.
struct RewindLate(ThreadAt, ItemId);

/// The thread the screen shows.
enum Shown {
    /// A thread the daemon has, and its conversation.
    Thread(Rc<RefCell<Conversation>>),
    /// A thread yet to start.
    New(New),
}

/// A view that takes the place of the panes, or shows over them, while it shows, which then has every key the app does
/// not act on itself, and which gives the panes back as they were, with what was typed for the thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Over {
    /// The daemon's threads.
    List,
    /// What the thread shown is to run on.
    Chooser,
    /// The branches the thread shown, yet to start, can start on.
    Branches,
    /// The thread the thread shown was delegated from, and the tasks it delegated.
    Agents,
    /// The Git actions of the folder of the thread shown.
    Actions,
    /// T3 Code's question to rewind the thread shown to before one of its messages.
    Rewind,
    /// The Linear issues of the teams the projects are bound to.
    Issues,
    /// The search of the daemon's threads.
    Search,
    /// Every key, which shows in the search's view.
    Keys,
    /// The user's accounts with the providers.
    Accounts,
    /// The daemon's scheduled tasks.
    Schedules,
    /// Who writes the text Lithium has written for the user.
    Writer,
    /// The machines this one reaches and those it allows.
    Machines,
    /// Settings' sections, or the choices of one, which reach every view above that is a setting.
    Settings,
}

impl Over {
    /// Whether it shows as a dialog over the panes, which stay where they were behind it, rather than in their place.
    fn pops_up(self) -> bool {
        self != Self::List
    }

    /// Whether it is about the thread shown, and so goes when the thread does.
    fn is_about_the_thread(self) -> bool {
        match self {
            Self::List
            | Self::Search
            | Self::Keys
            | Self::Issues
            | Self::Accounts
            | Self::Schedules
            | Self::Writer
            | Self::Machines
            | Self::Settings => false,
            Self::Chooser | Self::Branches | Self::Agents | Self::Actions | Self::Rewind => true,
        }
    }
}

/// A thread yet to start in `folder`, which its first message starts.
struct New {
    folder: String,
    /// The agent the user named for it, on the command line or by choosing one of its models, which goes before
    /// every default.
    named: Option<String>,
    /// The agent of the page it was asked for from, and what that page's thread runs on if it runs on the same agent,
    /// which come after the project's own default, as T3 Code carries them.
    carried: Option<Box<(String, Option<Selection>)>>,
    stage: Stage,
    /// The model, and its options, that the user chose for it, which go with it, and which its first message carries.
    choice: Option<Box<Selection>>,
    /// The mode the user chose for it, if they have, which goes with it wherever it moves, as T3 Code's draft holds
    /// a runtime mode apart from its model; until then it starts in the mode of its machine's new threads.
    mode: Option<RuntimeMode>,
    /// Whether it plans, if the user chose, held apart from its mode as T3 Code holds a draft's interaction mode.
    plan: Option<bool>,
    /// The branch the user chose for a new worktree of it to start from, as T3 Code's draft holds its branch.
    base: Option<String>,
}

impl New {
    /// The thread yet to start in `folder`, on `agent` if it is named, its first message being typed, with nothing
    /// chosen for it.
    fn named(agent: Option<String>, folder: String) -> Self {
        let stage = Stage::Typing;
        Self { folder, named: agent, carried: None, stage, choice: None, mode: None, plan: None, base: None }
    }

    /// The thread yet to start in `folder`, asked for from a page on `agent`, whose thread runs on `selection`.
    fn carried(agent: Option<String>, selection: Option<Selection>, folder: String) -> Self {
        Self { carried: agent.map(|agent| Box::new((agent, selection))), ..Self::named(None, folder) }
    }
}

/// How far a new thread has come.
enum Stage {
    /// Its first message is being typed.
    Typing,
    /// The daemon is starting it, or is to be asked again once the link is back. The thread shows until the daemon
    /// answers.
    Starting(Box<Starting>),
}

/// A new thread's start, as it was sent, and its first message, which the thread is sent once started.
struct Starting {
    start: SendId,
    /// The agent it starts on, if the daemon has said which agents there are, and else its first.
    agent: Option<String>,
    /// What its first message runs on, if its agent takes the user's choice.
    selection: Option<Box<Selection>>,
    worktree: Option<NewWorktree>,
    first: String,
    /// The files attached to the first message.
    files: Vec<Upload>,
    first_id: SendId,
    /// Whether another new thread shows once it has started, as T3 Code's start in background has it.
    then_new: bool,
    /// Whether it starts without a project, and so in a folder the daemon names by its first message.
    alone: bool,
}

impl Starting {
    /// The start of a new thread on `agent`, running on `selection`, `worktree` as asked, whose first message is
    /// `first`, with `files` attached, each named anew, or why the system gave nothing to name them by.
    fn new(
        (agent, selection): (Option<String>, Option<Selection>),
        worktree: Option<NewWorktree>,
        first: &str,
        files: Vec<Upload>,
    ) -> io::Result<Self> {
        let (start, first_id) = (SendId::new()?, SendId::new()?);
        let selection = selection.map(Box::new);
        let first = first.to_owned();
        Ok(Self { start, agent, selection, worktree, first, files, first_id, then_new: false, alone: false })
    }

    /// The start, for the new thread in `folder`, as it is sent each time.
    fn message(&self, folder: &str) -> ClientMessage {
        let (agent, folder, worktree) = (self.agent.clone(), folder.to_owned(), self.worktree.clone());
        let first = self.alone.then(|| self.first.clone());
        ClientMessage::Start { agent, folder, worktree, first, send_id: self.start }
    }
}

/// A message handed to the link for a thread, named as it was sent, which the daemon has yet to show it took. It is
/// sent again by the same name to each new connection until the daemon shows it took it, which drops a repeat.
struct Submitted {
    send_id: SendId,
    text: String,
    /// The files attached to it, which go with it each time it is sent.
    files: Vec<Upload>,
    /// What it was sent to run on, as the choice in force then.
    selection: Option<Selection>,
    /// The turn it was sent into, which it joins if that turn still runs, and else waits for its own.
    steer: Option<ItemId>,
    /// Whether the connection now up took it, and else it is to be sent again to the next.
    handed: bool,
}

impl Submitted {
    /// The message, for the thread `thread`, as it is sent each time.
    fn message(&self, thread: ThreadId) -> ClientMessage {
        let (text, send_id, selection, steer) = (self.text.clone(), self.send_id, self.selection.clone(), self.steer);
        ClientMessage::Send { thread, text, send_id, selection, steer, attachments: self.files.clone() }
    }
}

/// Where the thread shown stands for the keys of its waiting messages.
#[derive(Clone, Copy, Default)]
struct Queue {
    /// A turn runs, which a message can be sent into.
    turn: bool,
    /// A message of the user's waits.
    waits: bool,
    /// The box edits a waiting message.
    editing: bool,
    /// A message waits held, which enter on an empty box resumes.
    held: bool,
}

/// How the user ends the edit of a waiting message.
#[derive(Clone, Copy)]
enum Edited {
    /// The message takes what the box holds.
    Saved,
    /// The message stays as it was.
    Cancelled,
    /// The message goes, never to be sent.
    Removed,
    /// The message takes what the box holds and joins the turn that runs.
    SentNow,
}

/// What was typed for a page that no longer holds it and was not sent, which the screen keeps until the user puts it
/// in a box, and `whose` page it was, in words for the user.
struct Kept {
    text: String,
    /// The files attached to it.
    files: Vec<Upload>,
    whose: String,
}

/// What was typed in the message box of a thread followed and not shown, and not sent, and what its page says of it.
#[derive(Default)]
struct Draft {
    /// What the box held before an edit of a waiting message, if one goes with it.
    text: String,
    /// The files attached to it.
    files: Vec<Upload>,
    notes: Vec<String>,
    /// The edit of a waiting message that the box held as its page went, which comes back with the page, as T3 Code
    /// keeps an edit across going to another thread.
    edit: Option<Edit>,
}

/// An edit of a waiting message, kept while its thread does not show.
struct Edit {
    message: ItemId,
    /// The message's text as the edit began.
    original: String,
    typed: String,
}

/// What a daemon offers to run threads on, as it said in listing its threads.
#[derive(Default)]
struct Offered {
    /// The daemon's agents, the first of which a new thread starts on where nothing else says which.
    agent_names: Vec<String>,
    /// The agents that take the user's choice of what they run on.
    choosing: Vec<String>,
    /// What the daemon remembers of the user's choices on each agent, which a new thread starts on.
    remembered: BTreeMap<String, Remembered>,
    /// The agent the user last sent a message on, which a new thread starts on where nothing before it says.
    last_agent: Option<String>,
    /// The permission mode a new thread starts in where its project names none.
    default_mode: RuntimeMode,
    /// The user's accounts with the providers, each the agent of its id.
    accounts: Vec<Account>,
    /// Who writes the text Lithium has written for the user, and the agents that can, once the daemon has said.
    writer: Option<(lithium_protocol::Writer, Vec<String>)>,
    /// The daemon's scratch folder, where it offers threads without a project, which are known by starting in it.
    scratch: Option<String>,
    /// The models each agent lists, as the daemon last said, for the options of the model a thread runs on that the
    /// session row names, or nothing for an agent whose models are asked for and not yet answered.
    models: BTreeMap<String, Option<ModelList>>,
}

impl Offered {
    /// The name of the account a thread names as its agent `agent`, or `agent` itself for one that is no account.
    fn name_of<'a>(&'a self, agent: &'a str) -> &'a str {
        self.accounts.iter().find(|account| account.id == agent).map_or(agent, |account| account.name.as_str())
    }

    /// The agents the model picker offers the models of, for what is on `own`, if anything is: those of the user's
    /// accounts that take the user's choice, as T3 Code's picker offers its provider instances, and `own`, so that the
    /// built-in test agent is offered only where it was asked for.
    fn offered_to_choose(&self, own: Option<&str>) -> Vec<String> {
        let offered =
            |agent: &&String| Some(agent.as_str()) == own || self.accounts.iter().any(|account| account.id == **agent);
        self.choosing.iter().filter(offered).cloned().collect()
    }

    /// Each account's name by its id, which is the name of its agent.
    fn names(&self) -> BTreeMap<String, String> {
        self.accounts.iter().map(|account| (account.id.clone(), account.name.clone())).collect()
    }
}

/// What the screen has asked a daemon to open, which it answers in the order asked.
enum Opening {
    /// A thread it has, chosen in the list.
    Thread(ThreadId),
    /// The new thread shown, which the daemon is starting.
    Start,
    /// A thread followed before the link dropped, opened again on the new connection to catch up with it.
    Again(ThreadId),
    /// A thread the user deleted, which the daemon answers by [`DaemonMessage::Deleted`].
    Delete(ThreadId),
    /// The folder the user added as a project, as sent, which the daemon answers by [`DaemonMessage::Project`].
    AddProject(String),
    /// The project of the threads without a project, asked for to show a new thread in it, which the daemon answers
    /// by [`DaemonMessage::Project`].
    NoProject,
    /// A project the user renamed, which the daemon answers by [`DaemonMessage::Project`].
    RenameProject,
    /// A project whose defaults for new threads the user set, which the daemon answers by [`DaemonMessage::Project`].
    SetDefaults,
    /// A project the user removed, which the daemon answers by [`DaemonMessage::ProjectRemoved`].
    RemoveProject(ProjectId),
    /// A thread the user organized, as `change` asked, which the daemon answers by [`DaemonMessage::Organized`].
    Organize(ThreadId, Organize),
    /// A thread without a project the user turned into a project, by its title as it was then, which the daemon
    /// answers by [`DaemonMessage::Project`].
    ProjectFromThread(String),
    /// A change to the accounts, which the daemon answers by [`DaemonMessage::AccountChanged`].
    ChangeAccount,
}

/// Why the daemon will not answer what it was asked on a connection that ended.
const DROPPED: &str = "the link to the daemon dropped before it answered";

/// Why the daemon no longer has a thread it deleted, as the page and what is kept of the thread say.
const DELETED: &str = "this conversation was deleted";

/// Where the thread shown stands, in the bar, while a rewind asked here has yet to be answered, in T3 Code's words.
const REWINDING: &str = "rewinding conversation";

/// How long a rewind asked here is waited on before its thread takes messages again, as long as T3 Code waits.
const REWIND_WITHIN: Duration = Duration::from_secs(120);

/// What the page says of a rewind it gave up waiting on, in T3 Code's words.
const REWIND_LATE: &str = "Timed out waiting for the thread to rewind.";

/// What the page says once the link will not come back, of what it put back in the box that the daemon had yet to
/// show it took: a message, or a new thread's start.
const GAVE_UP: &str = "The link to the daemon dropped for good before the daemon showed it took what is back in the box. \
                       The daemon may or may not have it, so look before sending it again.";

/// What a new thread's page asks over its message box, before the title of its project, in T3 Code's words.
const BUILD_IN: &str = "What should we build in ";

/// The rows over a new thread's message box that say what the page asks: what it asks, the key to start another
/// way, and a row's space.
const HERO_ROWS: u16 = 3;

/// The rows of the strip under a new thread's message box: an empty one between it and the box, and its own.
const STRIP_ROWS: u16 = 2;

/// The rows above and below a new thread's message box, of the `rows` its conversation would have, so that the box
/// stands in the middle of them, as T3 Code's draft hero has its composer, with room above it for what the page asks:
/// none below where there is no room for that.
fn around_box(rows: u16) -> (u16, u16) {
    let above = if rows < HERO_ROWS { rows } else { (rows / 2).max(HERO_ROWS) };
    (above, rows - above)
}

/// The thread shown, the others followed, the list, and the widgets that show them.
struct Screen {
    shown: Shown,
    /// Whether the page is a new thread the screen showed with no project to start it in, which goes where T3 Code's
    /// home starts its draft as soon as that is known, as [`Screen::find_home`] says, until another page shows.
    homing: bool,
    /// What shows in the place of the panes or over them as a dialog, if anything does, which has the keyboard.
    over: Option<Over>,
    /// What a dialog was opened over, which stays in sight under it: the list. None while no dialog shows, or one
    /// shows over the panes.
    under: Option<Over>,
    /// Every other thread the screen follows, as its daemon last told it.
    followed: HashMap<ThreadAt, Thread>,
    /// The threads the connections follow, the shown thread or those in `followed`, which their daemons have opened on
    /// them. Nothing about a thread is sent until its connection follows it, as a daemon that came back on other
    /// state may have another conversation under the same number.
    following: HashSet<ThreadAt>,
    /// The messages handed to the link for each thread that its daemon has yet to show it took, in the order sent,
    /// each settled by the thread's holding its name. It is the one place that knows of them until then.
    submitted: HashMap<ThreadAt, Vec<Submitted>>,
    /// What each machine's daemon has yet to answer, in the order asked.
    opening: HashMap<Machine, VecDeque<Opening>>,
    /// The thread chosen in the list that the user waits there to see, until it shows or the user leaves the list.
    wanted: Option<ThreadAt>,
    /// The prompt Up or Down last put in the box, of the thread it was put there for.
    recalled: Option<(ThreadAt, recall::Position)>,
    /// What was typed in the message box of each thread followed and not shown, and not sent.
    drafts: HashMap<ThreadAt, Draft>,
    /// What was typed for each thread and not sent, as this machine keeps it across restarts.
    kept_drafts: Drafts,
    /// What the user chose in the chooser for each thread to run on, which each message sent from the thread's page
    /// carries until the daemon takes one that carried it. A message sent with none runs on what the thread holds.
    chosen: HashMap<ThreadAt, Selection>,
    /// What the page shown says, under the bar, of what is in its box: what was put in it, or why nothing was sent.
    /// They stay until a message is sent from it.
    notes: Vec<String>,
    /// What was typed for pages that no longer hold it, oldest first, which no page can drop: a thread's the daemon
    /// no longer has, or a new thread's left before it started. Every page says so until ctrl+r puts it in its box.
    kept: Vec<Kept>,
    /// What each machine's daemon offers to run threads on, as it last said.
    offered: HashMap<Machine, Offered>,
    /// The project whose defaults for new threads the chooser shows, while it shows them.
    defaults_of: Option<ProjectAt>,
    list: List,
    /// The panes, as they are split, and which has the keys while nothing over them does.
    panes: Panes,
    /// Where the panes were last laid out in the middle.
    laid: frame::Laid,
    changes: Changes,
    terminal: TerminalPage,
    launcher: Launcher,
    rooms: Rooms,
    /// The lines between the panes.
    rules: Text,
    /// Over the top of the pane that has the keys, why it was not split, until the next key or click.
    refused: View,
    refused_text: Text,
    chooser: Chooser,
    /// The branches a thread yet to start can start on, or its new worktree from.
    branch_picker: BranchPicker,
    agents: Agents,
    actions: Actions,
    rewind: Rewind,
    /// Each rewind asked of a daemon and not yet answered, by its thread and the message it rewinds to before, with
    /// that message's prompt, which goes back to the thread's box once the thread is rewound, as T3 Code tracks a
    /// rewind by its thread, and the timer that gives up on it after [`REWIND_WITHIN`].
    rewinding: HashMap<(ThreadAt, ItemId), (String, TimerId)>,
    issues: Issues,
    /// The machine whose Linear connection and issues the issues view holds: the page's when it last showed.
    issues_on: Machine,
    search: Search,
    /// The view the search shows over, which stays as it was, in sight under it or unseen in the panel it took, for
    /// escape to give back, and what had the keyboard in it.
    searched_from: Option<(Over, Option<AnyWidget>)>,
    /// Where the keys view was opened, while it shows.
    keys_from: Option<KeysFrom>,
    /// What find is to look for in a thread chosen in the search once it shows, from the message that matched.
    find_after: Option<(ThreadAt, String, ItemId)>,
    accounts: Accounts,
    /// The machine whose accounts the accounts view shows: the page's when it last showed.
    accounts_on: Machine,
    schedules: Schedules,
    /// The machine whose scheduled tasks the view holds.
    schedules_on: Machine,
    /// The machines whose scheduled tasks the screen follows, which it does once the view has first shown there, each
    /// with the tasks and the time zone its daemon last told, once it has.
    schedules_of: HashMap<Machine, Option<(Vec<ScheduledTask>, String)>>,
    writer: WriterPage,
    /// The machine whose writer the writer view shows.
    writer_on: Machine,
    machines_page: MachinesPage,
    settings_view: Settings,
    /// Whether Settings was opened from the list, which closing it gives back, rather than from the page.
    settings_from_list: bool,
    /// The home directory, which folders show from as `~`.
    home: Option<String>,
    machines: Machines,
    /// The machine of the page shown, whose daemon has its thread or will start it, as T3 Code's composer names the
    /// environment a thread runs on.
    on: Machine,
    /// Why the link to each machine's daemon is down, while it is.
    disconnected: HashMap<Machine, Disconnected>,
    /// What the screen's colors are drawn from.
    look: Look,
    /// Along the top, where the thread stands.
    bar: View,
    title: Text,
    status: Text,
    /// Under the bar, the session row: how full the thread's context is, and the user's limits on the account it runs
    /// under, as the daemon last heard of them.
    session: View,
    limits: Text,
    /// What the session row was last given to say.
    session_said: RefCell<SessionSaid>,
    /// Whether the page, as last laid out, has room for the session row, whether it says anything or not.
    session_room: Cell<bool>,
    /// On the page's right, where the terminal is wide enough, the details of the thread shown.
    details: Details,
    /// Whether the details, as last drawn, say all that the session row would, which is then not drawn.
    detailed: Cell<bool>,
    /// The time, in seconds since the Unix epoch.
    now: Rc<dyn Fn() -> u64>,
    composer: View,
    message_box: View,
    /// Under the text in the message box, what a message sent now runs on, and the button that sends it.
    footer: composer::Row,
    /// Under a new thread's message box, where it is to run.
    strip: composer::Row,
    /// Where each folder a new thread was shown in stands in Git, by its machine, as its daemon last said.
    heads: HashMap<(Machine, String), GitStanding>,
    /// The folder a daemon was last asked where it stands in Git, by its machine, until it answers.
    head_asked: Option<(Machine, String)>,
    /// The branches of the repository of each folder a new thread was shown in, by its machine, as its daemon last
    /// listed them, and the folders it has yet to answer for.
    branches: HashMap<(Machine, String), BranchList>,
    branches_asked: HashSet<(Machine, String)>,
    /// The folder a daemon is moving to another branch for the new thread shown, by its machine, and the branch the
    /// strip names meanwhile, as T3 Code's names the branch it checks out until it has.
    switching: Option<(Machine, String, String)>,
    /// Above the message box, while the page is in the middle of something that has keys of its own, such as find or
    /// an edit, the row that names them, and the row that holds it.
    cue: Text,
    cue_row: View,
    /// Over a new thread's message box, the view that says what the page asks, and the key to start another way.
    hero: View,
    asks: Text,
    aside: Text,
    /// What names the key the aside does, which a click on it presses.
    aside_keys: KeysLine,
    /// The rows under a new thread's message box, which bring the box up to the middle of the page.
    below: View,
    message: Textarea,
    /// The files attached to the message in the box shown, in the order attached.
    attached: Vec<Upload>,
    /// Above the text in the message box, what `attached` holds.
    tray: Text,
    /// In the message box of a subagent's child, which takes no message, in its text's place: what the subagent runs
    /// on and where it stands, the lead, and that it runs on its own.
    subagent_bar: View,
    subagent_lead: Text,
    runs_alone: Text,
    /// Above the message box, while other threads ask the user's permission: how many, and the key to see them, and
    /// the row that holds it.
    others: Text,
    others_row: View,
    /// Above the message box of a new thread, whether it is to start in a new worktree.
    choice: Choice,
    /// Above the message box of a thread, the line find is typed in, while it is open.
    find: FindLine,
    /// Counts each change typed in the find line, and the last that find has looked for.
    find_typed: u64,
    find_ran: u64,
    /// Above the message box, the menu of what the word being typed may be: a command, a skill, or a file.
    menu: Menu,
    /// The rows the menu was given as the page was last laid out.
    menu_rows: Cell<u16>,
    /// Where the conversation of a thread the daemon has shows.
    body: View,
    /// Everything that shows the thread, its pane, which the list takes the place of, or shows beside.
    page: View,
    /// What shows beside the threads column: the panes, or the view in their place.
    main: View,
    /// What shows over the whole screen, the page behind it: the views that are dialogs.
    popup: Layer,
    /// The room of the page, the thread's pane.
    room: Room,
    /// The room of the page's lane, which the message box and what shows with it keep to.
    lane: Room,
    /// What shows under the conversation, in the page's lane.
    foot: View,
    /// The list's room: the threads column, or else the whole terminal.
    threads: Room,
    /// The details' room: the details column, of no columns where it does not show.
    beside: Room,
    /// How the terminal's columns were last shared out.
    columns: Columns,
    /// Which columns the user has showing, which hiding or showing one keeps.
    interface: Interface,
    /// Under the bar, what the page says of the daemon: why the link to it is down, or that it does not yet follow
    /// the thread shown; and the page's notes of what is in its box.
    refusal: Text,
    refusal_row: View,
    /// The last turn of the thread shown to end as the user had it on screen, once one has.
    visited: Option<ItemId>,
    /// The threads shown, in the order they were, which back and forward step through, as T3 Code's step through
    /// its history; where among them the page is; and where back or forward goes, until it shows.
    history: Vec<ThreadAt>,
    history_at: usize,
    stepping: Option<usize>,
    /// Whether the terminal has the user's focus, as it says, which it is taken to until it says otherwise.
    focused: bool,
    /// What each widget says the mouse does on it.
    clicks: Clicks,
    /// What a click does where the left button went down, if anything, and the cell it went down in, while the
    /// button is down.
    pressed: Option<(Option<Click>, (u16, u16))>,
    notifications: Notifications,
    /// The keys that run the commands, as the table binds them, and the keybindings file over it.
    keys: Rc<RefCell<Keys>>,
    /// The keys that work on the page now, which the keys view lists whole, and the row above the message box that
    /// names those of what the page is in the middle of.
    named: KeysLine,
    send: Box<dyn FnMut(Machine, ClientMessage) -> bool>,
    reach: Box<dyn Reach>,
}

/// What the interface says it did to `column` where nothing on screen shows it: that the user now has it showing, if
/// `shows`, or hidden.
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

/// What the page says of a first message sent to start a new thread in a new worktree before the branch it starts
/// from is known, as the branches it would start from by default have yet to be listed.
const BRANCHES_LOADING: &str = "The branches are still loading; send once the new worktree's base branch shows.";

/// What the page says of a first message sent while the folder of its new thread moves to `branch`.
fn still_switching(branch: &str) -> String {
    format!("The folder is still switching to {branch}; send once it has.")
}

/// Whether `command` is of the page's commands whose keys act before find's and the menu's, and are the message box's
/// at no time, which take their keys even where they do nothing then.
fn page_first(command: Command) -> bool {
    use Command::*;
    matches!(
        command,
        Threads
            | NewLocal
            | ThreadsColumn
            | DetailsColumn
            | Settings
            | Kept
            | Changes
            | Terminal
            | NextPane
            | PreviousPane
            | SplitRight
            | SplitDown
            | ClosePane
            | ZoomPane
            | ResizePane(_)
            | Rewind
            | Model
            | Effort
            | Mode
            | Host
            | CycleHost
            | Branch
            | Find
            | Git
            | Worktree
            | Issues
            | Agents
            | Back
            | Forward
            | Jump(_)
    )
}

/// The commands of the panes, which work in every pane, the terminal too.
const PANE_COMMANDS: [Command; 10] = [
    Command::NextPane,
    Command::PreviousPane,
    Command::SplitRight,
    Command::SplitDown,
    Command::ClosePane,
    Command::ZoomPane,
    Command::ResizePane(Toward::Left),
    Command::ResizePane(Toward::Right),
    Command::ResizePane(Toward::Up),
    Command::ResizePane(Toward::Down),
];

/// The cells a key moves an edge of a pane by, as tmux's resize-pane keys with alt do.
const RESIZE_STEP: u16 = 5;

/// Whether `command` is of the page's commands whose keys act once find and an edit of a waiting message have had
/// theirs, and pass on to the conversation and the message box where they do nothing then.
fn page_then(command: Command) -> bool {
    use Command::*;
    matches!(command, Image | Queue | SendNow | EditQueued | Stop | Steps | SendAndNew | SendInBackground)
}

/// How what is typed in the message box is sent.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Sending {
    /// Into the turn that runs, if one does, as enter sends it.
    Steering,
    /// After the turn that runs, as the queue key sends it.
    Queued,
    /// As enter sends it, and then a new thread in its project shows in its place, as T3 Code's send and start new
    /// thread does, and its start in background, which is what this is of a new thread's first message.
    ThenNew,
}

/// The command whose key shows `over`, and gives the page back there, as escape does, if one does; for the chooser,
/// what `chooser` shows.
fn shown_by(over: Over, chooser: &Chooser) -> Option<Command> {
    match over {
        Over::Chooser if chooser.shows_modes_only() => Some(Command::Mode),
        Over::Chooser if chooser.shows_run_context() => Some(Command::Host),
        Over::Chooser => Some(Command::Model),
        Over::Branches => Some(Command::Branch),
        Over::Agents => Some(Command::Agents),
        Over::Actions => Some(Command::Git),
        Over::Rewind => Some(Command::Rewind),
        Over::Issues => Some(Command::Issues),
        Over::Search => Some(Command::Palette),
        Over::Keys => Some(Command::Keys),
        Over::Settings => Some(Command::Settings),
        // The list's own key that gives the page back is among its commands.
        Over::List | Over::Accounts | Over::Schedules | Over::Writer | Over::Machines => None,
    }
}

/// The room of each companion, which its view draws in.
struct Rooms {
    changes: Room,
    terminal: Room,
    launcher: Room,
}

/// The keys of the view the keys view was opened over that are its own and no command, as they stood then.
struct KeysFrom {
    /// The heading they are listed under.
    heading: &'static str,
    /// The keys, as its keys line named them, whether the line had room for them or not.
    own: Vec<Hint>,
}

/// The headings the keys view lists every command under, by where it works.
const PLACES: [(Place, &str); 4] = [
    (Place::Anywhere, "Anywhere but the terminal"),
    (Place::Page, "On a thread's page"),
    (Place::PageOrList, "On the page and in the list"),
    (Place::List, "In the projects list"),
];

/// `text` with its first letter a capital, as the commands' titles have theirs.
fn capitalized(text: &str) -> String {
    let mut letters = text.chars();
    letters.next().map_or_else(String::new, |first| first.to_uppercase().chain(letters).collect())
}

/// The most lines of the message box's text that show at once.
const MESSAGE_LINES: u16 = 8;

/// What the message box says to type while it is empty.
const PLACEHOLDER: &str = "Message the agent";

/// What the message box of a subagent's child says in place of taking a message, as T3 Code's says.
const RUNS_ALONE: &str = "Runs on its own";

/// What the message box says to type while it is empty and a request asks that enter denies with the words typed.
const WORDS_PLACEHOLDER: &str = "Send feedback to deny this request";

/// The least of a project's title the bar shows, cut, rather than none of it.
const PROJECT_LEAST: usize = 12;

/// The least of the title the bar shows, cut, rather than none of it, and beside a project, rather than no project.
const TITLE_LEAST: usize = 2;

/// Where the subagent whose child `thread` is stands, as its bar says, in the words its task's card uses: running
/// while its child's turn runs, and once it ends, how, as that turn ended, as T3 Code's bar takes it from the child's
/// last turn.
fn ran(thread: &Thread) -> &'static str {
    let stopped = thread.items.last().is_some_and(|last| last.kind == ItemKind::Interruption);
    match thread.state() {
        ThreadState::Working | ThreadState::Asking | ThreadState::Waiting => "running",
        ThreadState::Failed => conversation::outcome(TaskStatus::Failed),
        ThreadState::Idle if stopped => conversation::outcome(TaskStatus::Cancelled),
        ThreadState::Idle => conversation::outcome(TaskStatus::Completed),
    }
}

/// The thread's `title`, and after it the title of its `project`, its `branch`, and its `agent`, each led by what
/// parts it from the one before, for a bar with `room` columns for them, as many as fit in that order of importance: the agent gives way first; then the project is cut, down to the
/// least of it, before the branch gives way, whole; then the project is cut again; and on a bar too narrow for the
/// least of it, with the separator and some of the title beside it, the title is all there is, if there is room for
/// the least of it.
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

/// What the bar says of a pull request its thread shows: its number, how it stands, once it has been read, and that
/// the thread watches it.
fn pull_request_named(link: &PullRequestLink, theme: &Theme) -> String {
    let stands = link.standing().map_or(String::new(), |standing| format!(" {}", standing_word(standing, theme).0));
    let watched = if link.watching().is_some() { ", watched" } else { "" };
    format!("PR #{}{stands}{watched}", link.number)
}

/// `title` and `project` for `room` columns, with what parts them between: whole if they fit, and else the project takes up to half, whole if it
/// fits there and else cut, and the title the rest, cut too; or nothing if that leaves too little of the project to
/// tell it by, or no room beside it for the separator and the least of the title.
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

/// What the session row says: how full the context is and the limits.
type SessionSaid = Vec<Span<'static>>;

/// How often the session row says again how long ago the limits were heard, and how long until they reset.
const AGES_EVERY: Duration = Duration::from_secs(30);

/// How often the machines page, while it shows, says again the times it counts.
const COUNTS_EVERY: Duration = Duration::from_secs(1);

/// How often the keybindings file is looked at for a change, which T3 Code's server watches for.
const KEYS_EVERY: Duration = Duration::from_secs(1);

/// How often the folder of a new thread shown is asked where it stands in Git, which T3 Code's server watches for.
const HEADS_EVERY: Duration = Duration::from_secs(2);

/// The columns a model's name or a mode is cut to, so that the beginning of a long one, as a cloud provider's model
/// identifier is, shows where the footer has room for it.
const SETTING_MOST: usize = 24;

/// What the session row says, in `room` columns, of the context and the limits: as much as fits of what `said` says of
/// them, in one order at every width, so that a narrower row never shows what a wider one did not: first those `said`
/// has give way, and then those it keeps, one by one.
fn session<'a>(app: &App, said: &'a Said, room: usize) -> Option<&'a Form> {
    said.fuller.iter().chain(&said.kept).find(|form| form.columns(app) <= room)
}

/// What a message sent now from the page would run on, as the footer and the details say it: the model, its options,
/// how hard it reasons first, and the permission mode, with Plan where it is on.
struct RunsOn {
    model: String,
    options: Vec<String>,
    mode: String,
}

impl RunsOn {
    /// The model and its options, as the details say them.
    fn model_and_options(&self) -> String {
        let parts = [&self.model].into_iter().chain(&self.options).filter(|part| !part.is_empty());
        parts.map(String::as_str).collect::<Vec<_>>().join(" · ")
    }
}

/// What the send button stands for, as T3 Code's primary action does.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Primary {
    /// Stops the turn that runs, while the box has nothing to send.
    Stop,
    /// Saves the edit of a waiting message.
    Save,
    /// Releases the messages held, while the box has nothing to send.
    Resume,
    Send,
    /// Nothing to send, dimmed.
    Idle,
}

/// The button's mark for `primary`, as T3 Code's icons are drawn.
fn primary_mark(primary: Primary) -> &'static str {
    match primary {
        Primary::Stop => "■",
        Primary::Save => "✓",
        Primary::Resume => "▶",
        Primary::Send | Primary::Idle => "↑",
    }
}

/// What parts a label of the strip from the one before it.
const STRIP_LEAD: &str = " │ ";

/// The word for the link to the daemon while it is down, which the bar and the list show in place of where the thread
/// or the list stands.
fn down_word(disconnected: &Disconnected) -> &'static str {
    if disconnected.retrying { "reconnecting" } else { "disconnected" }
}

/// What the page says, under its bar, of the link to the daemon while it is down.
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
    /// Follows what the daemon of `machine` said, `message`.
    fn heard(&mut self, app: &App, machine: Machine, message: &DaemonMessage) {
        // Told by a link ended as its machine was forgotten, before it ended.
        if !self.machines.has(machine) {
            return;
        }
        // A message waiting is the one change of a thread's copy, besides a copy replacing it, that settles what
        // was handed to the daemon.
        if let DaemonMessage::Event { thread, event: ThreadEvent::MessageWaiting { send_id: Some(taken), .. } } =
            message
        {
            self.settle(At::new(machine, *thread), |send_id| send_id == *taken);
        }
        match message {
            DaemonMessage::Snapshot { thread } => self.install(app, machine, thread.clone()),
            DaemonMessage::Event { thread, event }
                if let Some(conversation) = self.conversation_of(At::new(machine, *thread)) =>
            {
                conversation.borrow_mut().apply(app, event);
                if let ThreadEvent::Rewound { message } = event {
                    self.rewound(app, At::new(machine, *thread), *message, None);
                }
                self.follow_edit(app);
                // Words sent as a reply, or with a denial, leave the box only once the thread has taken them, so
                // an answer refused loses nothing typed.
                if let ThreadEvent::Replied { reply: Reply::Wrote(words), .. }
                | ThreadEvent::Answered { answer: Answer::DenyWith(words), .. } = event
                    && self.message.text() == *words
                {
                    self.empty_box();
                }
                self.refresh(app);
                if let ThreadEvent::IssueLinked { .. } | ThreadEvent::IssueUnlinked { .. } = event
                    && self.over == Some(Over::Issues)
                {
                    self.draw_over(app);
                }
            }
            DaemonMessage::Event { thread, event } => {
                if let Some(followed) = self.followed.get_mut(&At::new(machine, *thread)) {
                    followed.apply(event);
                }
                if let ThreadEvent::Rewound { message } = event {
                    self.rewound(app, At::new(machine, *thread), *message, None);
                }
            }
            DaemonMessage::Opened { thread } => self.opened(app, machine, thread.clone()),
            DaemonMessage::Refused { reason } => {
                if let Some(asked) = self.opening(machine).pop_front() {
                    self.refused(app, machine, asked, reason);
                }
            }
            DaemonMessage::List { agents, choosing, accounts, remembered, projects, threads } => {
                let offered = self.offered.entry(machine).or_default();
                offered.agent_names.clone_from(agents);
                offered.choosing.clone_from(choosing);
                offered.remembered.clone_from(remembered);
                self.ask_shown_models();
                // What was asked on a connection that ended is not answered on this one.
                self.branches_asked.retain(|(asked, _)| *asked != machine);
                if self.switching.as_ref().is_some_and(|(switching, ..)| *switching == machine) {
                    self.switching = None;
                }
                // Asked again on each connection, as a thread's own folder is read again as it is opened.
                if machine == self.on {
                    self.ask_head();
                }
                self.accounts_listed(app, machine, accounts);
                let shown = self.shown_id();
                self.list.replace(machine, projects.clone(), threads.clone(), shown);
                (self.send)(machine, self.list.ask_repositories(machine));
                self.list_changed(app);
            }
            DaemonMessage::Scratch { folder } => {
                self.offered.entry(machine).or_default().scratch.clone_from(folder);
                self.list.scratch(machine, folder.clone());
                self.list_changed(app);
            }
            DaemonMessage::ProjectListed { project } => {
                self.list.update_project(machine, project.clone());
                (self.send)(machine, self.list.ask_repositories(machine));
                self.list_changed(app);
            }
            DaemonMessage::ProjectUnlisted { project } => {
                self.project_gone(app, At::new(machine, *project));
                self.list.remove_project(At::new(machine, *project));
                self.list_changed(app);
            }
            DaemonMessage::Project { project } => self.project_answered(app, machine, project.clone()),
            DaemonMessage::ProjectRemoved { project } => {
                self.project_gone(app, At::new(machine, *project));
                match self.opening(machine).pop_front() {
                    Some(Opening::RemoveProject(asked)) if asked == *project => {
                        self.list.removed(At::new(machine, asked));
                    }
                    Some(Opening::RemoveProject(asked)) => self.list.not_removed(At::new(machine, asked)),
                    _ => {}
                }
                self.list_changed(app);
            }
            DaemonMessage::Organized { thread } => {
                if let Some(Opening::Organize(asked, change)) = self.opening(machine).pop_front()
                    && asked == *thread
                {
                    self.list.organized(app, At::new(machine, asked), &change);
                }
                self.list_changed(app);
            }
            DaemonMessage::Accounts { agents, choosing, accounts } => {
                let offered = self.offered.entry(machine).or_default();
                offered.agent_names.clone_from(agents);
                offered.choosing.clone_from(choosing);
                self.ask_shown_models();
                self.accounts_listed(app, machine, accounts);
                self.refresh(app);
            }
            DaemonMessage::Retitled { retitled, .. } => {
                self.list.retitled(app, retitled);
                self.list_changed(app);
            }
            DaemonMessage::Writer { writer, writers } => {
                self.offered.entry(machine).or_default().writer = Some((writer.clone(), writers.clone()));
                if machine == self.writer_on {
                    self.writer.told(writer.clone(), writers.clone());
                    if self.over == Some(Over::Writer) {
                        self.writer.draw(app);
                    }
                }
            }
            DaemonMessage::AccountChanged { .. } => {
                if matches!(self.opening(machine).front(), Some(Opening::ChangeAccount)) {
                    self.opening(machine).pop_front();
                }
            }
            DaemonMessage::Remembered { agent, remembered } => {
                let offered = self.offered.entry(machine).or_default();
                offered.remembered.insert(agent.clone(), remembered.clone());
                offered.last_agent = Some(agent.clone());
                self.refresh(app);
            }
            DaemonMessage::NewThreads { mode, agent } => {
                let offered = self.offered.entry(machine).or_default();
                (offered.default_mode, offered.last_agent) = (*mode, agent.clone());
                self.refresh(app);
            }
            DaemonMessage::Listed { thread } => {
                self.list.update(machine, thread.clone());
                self.list_changed(app);
            }
            DaemonMessage::Diff { request, diff, .. } => self.answered(app, *request, Ok(diff)),
            DaemonMessage::NoDiff { request, reason, .. } => self.answered(app, *request, Err(reason)),
            DaemonMessage::GitStatus { request, status, .. } => self.git_said(app, |actions| {
                actions.status_read(*request, Ok(status));
                false
            }),
            DaemonMessage::NoGitStatus { request, reason, .. } => self.git_said(app, |actions| {
                actions.status_read(*request, Err(reason));
                false
            }),
            DaemonMessage::GitProgress { request, step, .. } => self.git_said(app, |actions| {
                actions.progressed(*request, step);
                false
            }),
            DaemonMessage::GitActed { request, done, .. } => {
                self.git_said(app, |actions| actions.ended(*request, Ok(done)));
            }
            DaemonMessage::GitFailed { request, title, reason, .. } => {
                self.git_said(app, |actions| actions.ended(*request, Err((title, reason))));
            }
            DaemonMessage::Content { sha256, text } => self.took_content(app, *sha256, Ok(text)),
            DaemonMessage::NoContent { sha256, reason } => self.took_content(app, *sha256, Err(reason)),
            DaemonMessage::Unlisted { thread } => {
                self.list.remove(At::new(machine, *thread));
                self.list_changed(app);
            }
            DaemonMessage::Deleted { thread, not_removed } => {
                match self.opening(machine).pop_front() {
                    Some(Opening::Delete(asked)) if asked == *thread => {
                        if let Some(started_by) =
                            self.list.deleted(app, At::new(machine, asked), not_removed.as_deref())
                        {
                            self.kept_drafts.forget(started_by);
                        }
                    }
                    Some(Opening::Delete(asked)) => self.list.not_deleted(At::new(machine, asked)),
                    _ => {}
                }
                self.list_changed(app);
            }
            DaemonMessage::Worktree { thread, removable } => {
                self.list.offered(At::new(machine, *thread), removable.clone());
                self.list_changed(app);
            }
            DaemonMessage::Gone { thread } => self.gone(app, At::new(machine, *thread)),
            DaemonMessage::NotRewound { thread, message, reason } => {
                self.rewound(app, At::new(machine, *thread), *message, Some(reason));
            }
            DaemonMessage::NotStopped { thread, task, reason } => {
                self.not_stopped(app, At::new(machine, *thread), *task, reason)
            }
            DaemonMessage::NotKept { thread, send_id, reason } => {
                self.not_kept(app, At::new(machine, *thread), *send_id, reason);
            }
            DaemonMessage::NotChanged { thread, text, reason, .. } => {
                self.not_changed(app, At::new(machine, *thread), text.as_deref(), reason);
            }
            DaemonMessage::Terminal { thread, following, event }
                if machine == self.on && self.terminal.thread() == Some(*thread) =>
            {
                self.terminal.take(app, *following, event);
                // What the daemon sends first is what the terminal has the keys by, once it has them.
                if self.keys_in() == Some(Companion::Terminal) {
                    self.terminal.focus();
                }
                self.draw_companions(app);
            }
            DaemonMessage::Terminal { .. } => {}
            DaemonMessage::Models { agent, models } => {
                self.offered.entry(machine).or_default().models.insert(agent.clone(), Some(models.clone()));
                self.refresh(app);
                if machine == self.chooser_on() && self.over == Some(Over::Chooser) {
                    self.chooser.listed(app, agent, models.clone());
                }
                if machine == self.writer_on && self.over == Some(Over::Writer) {
                    self.writer.listed(agent, models.clone());
                    self.writer.draw(app);
                }
            }
            DaemonMessage::Commands { agent, folder, commands } if machine == self.on => {
                self.menu.listed(agent, folder, commands.clone());
                self.refresh(app);
            }
            DaemonMessage::Commands { .. } => {}
            DaemonMessage::Head { folder, standing } => {
                let at = (machine, folder.clone());
                if self.head_asked.as_ref() == Some(&at) {
                    self.head_asked = None;
                }
                // Listed once the strip names a branch, as T3 Code lists them as its selector shows.
                let shown = machine == self.on && self.shown_folder().as_ref() == Some(folder);
                if shown && matches!(standing, GitStanding::At(_)) && !self.branches.contains_key(&at) {
                    self.ask_branches();
                }
                if self.heads.insert(at, standing.clone()).as_ref() != Some(standing) {
                    self.refresh(app);
                }
            }
            DaemonMessage::Branches { folder, listed } => {
                let at = (machine, folder.clone());
                self.branches_asked.remove(&at);
                self.notes.retain(|note| note != BRANCHES_LOADING);
                self.branches.insert(at, listed.clone());
                if machine == self.on && self.shown_folder().as_ref() == Some(folder) {
                    self.refresh(app);
                    if self.over == Some(Over::Branches) {
                        self.draw_over(app);
                    }
                }
            }
            DaemonMessage::Switched { folder, refused, .. } => {
                let at = (machine, folder.clone());
                if self.switching.as_ref().is_some_and(|(machine, folder, _)| (*machine, folder) == (at.0, &at.1))
                    && let Some((_, _, branch)) = self.switching.take()
                {
                    self.notes.retain(|note| *note != still_switching(&branch));
                }
                if machine == self.on && self.shown_folder().as_ref() == Some(folder) {
                    // Which branch is the folder's own has changed, and so may what a new worktree starts from.
                    self.ask_branches();
                    if let Some(refused) = refused {
                        self.note(shown_reason(app, refused));
                    }
                    self.refresh(app);
                }
            }
            DaemonMessage::Browsed { request, listed } => {
                if self.list.browsed(machine, *request, listed.clone()) {
                    self.list_changed(app);
                }
            }
            DaemonMessage::Files { request, entries, .. } => {
                self.menu.found(*request, entries.clone());
                self.refresh(app);
            }
            DaemonMessage::Linear { request, answer } => self.linear_said(app, *request, answer),
            DaemonMessage::Found { request, threads, messages } => {
                if self.search.found(*request, threads, messages) && self.over == Some(Over::Search) {
                    self.draw_over(app);
                }
            }
            DaemonMessage::Schedules { tasks, time_zone } => {
                self.schedules_of.insert(machine, Some((tasks.clone(), time_zone.clone())));
                if machine == self.schedules_on {
                    self.schedules.listed(tasks.clone(), time_zone);
                    if self.over == Some(Over::Schedules) {
                        self.draw_over(app);
                    }
                }
            }
            DaemonMessage::ScheduleActed { request, refused } => {
                self.schedules.acted(*request, refused.as_deref());
                if self.over == Some(Over::Schedules) {
                    self.draw_over(app);
                }
            }
            DaemonMessage::Reachability { by, listening } if machine == Machine::HERE => {
                self.machines_page.reached(*by, listening.clone());
                self.redraw(app);
            }
            // Of another machine's daemon, which this one has no say in.
            DaemonMessage::Reachability { .. } => {}
            DaemonMessage::Repositories { request, projects } => {
                self.list.repositories(machine, *request, projects.clone());
                self.list_changed(app);
            }
            DaemonMessage::Machines { members, dialed_at, codes } if machine == Machine::HERE => {
                self.machines_listed(app, members, dialed_at, codes);
            }
            // Of the pairings of another machine's daemon, which this one has no say in.
            DaemonMessage::Machines { .. } => {}
        }
        if !matches!(message, DaemonMessage::Terminal { .. } | DaemonMessage::Diff { .. }) {
            self.follow_delegated(app);
        }
        // What Settings' choices show may be any of what a daemon tells.
        if self.over == Some(Over::Settings) {
            self.draw_over(app);
        }
        self.visit();
    }

    /// Acts on `key` before the message box sees it, and says whether it did: in the view that shows in the place of
    /// the panes or over them, if one does, and else in the pane that has the keys: in the companion, or the page's
    /// commands, as the table of [`keys`] binds them, backspace in an empty box, which takes the last file attached
    /// away, the keys of an edit of a waiting message, a new thread's worktree choice, and the conversation's keys.
    fn key(&mut self, app: &App, key: &KeyEvent) -> bool {
        if key.kind == KeyEventKind::Release {
            return false;
        }
        self.refused.visible(false);
        // The app's own key that ends it.
        if key.matches("ctrl+c") {
            self.kept_drafts.flush();
        }
        // As T3 Code opens its command palette from anywhere but the terminal.
        if let Pressed::Runs(_) = self.command_key(app, key, |command| keys::entry_of(command).place == Place::Anywhere)
        {
            return true;
        }
        if let Some(over) = self.over {
            // Tab moves the keyboard to the next widget on screen, which under a dialog may be one it dims, as under
            // what the list asks.
            let asks = over.pops_up() || (over == Over::List && self.list.asks_the_user());
            let leaves = asks && (key.matches("tab") || key.matches("shift+tab"));
            return self.over_key(app, over, key) || leaves;
        }
        if let Some(companion) = self.keys_in() {
            return self.companion_key(app, companion, key);
        }
        let menu = (!self.find.is_open()).then(|| self.menu.key(key, &self.message.text(), self.menu_rows.get() > 0));
        if let Some(keyed) = menu.flatten() {
            if let Keyed::Chose { text, cursor, chooser } = keyed {
                self.message.set_text(&text);
                if let Ok(cell) = self.message.buffer().byte_index_to_cell_offset(cursor) {
                    self.message.set_cursor_offset(cell);
                }
                if chooser {
                    self.show_models(app, false);
                }
            }
            self.follow_box(app, false);
            return true;
        }
        // A key of these that runs nothing now is still not the message box's.
        if self.command_key(app, key, page_first) != Pressed::Unbound {
            return true;
        }
        if self.find.is_open() {
            return self.find_key(app, key);
        }
        // As a file attached is the box's first part, backspace at the start of an empty box takes the last away.
        if self.unattaches() && key.matches("backspace") {
            self.attached.pop();
            self.refresh(app);
            return true;
        }
        if self.edit_key(app, key) {
            return true;
        }
        // Choosing among the steps has every key until it ends, but the one that ends it.
        let choosing = matches!(&self.shown, Shown::Thread(conversation) if conversation.borrow().chooses_steps());
        let commands: fn(Command) -> bool = if choosing { |command| command == Command::Steps } else { page_then };
        if let Pressed::Runs(_) = self.command_key(app, key, commands) {
            return true;
        }
        if let Some(parent) = self.subagent_parent().filter(|_| !choosing)
            && key.matches("enter")
        {
            self.open(app, parent);
            return true;
        }
        let conversation = match &self.shown {
            Shown::Thread(conversation) => conversation,
            Shown::New(New { stage: Stage::Starting(_), .. }) => return false,
            Shown::New(_) if self.choice.is_on() && key.matches("tab") => {
                self.choice.switch(&self.message);
                self.refresh(app);
                return true;
            }
            Shown::New(_) => return false,
        };
        // As T3 Code refuses words for a request while files are attached to them, which stay in the box.
        let words = key.matches("enter") && !self.message.text().trim().is_empty();
        if words && !self.attached.is_empty() && conversation.borrow().takes_words() {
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
        // A subagent's child takes no message, to recall one into.
        let recalls = did == Key::Passed && self.subagent_parent().is_none();
        let recalled = recalls && direction.is_some_and(|direction| self.recall(direction));
        self.refresh(app);
        match did {
            Key::Passed => recalled,
            Key::Taken => true,
            Key::Sends(messages) => {
                for message in messages {
                    (self.send)(self.on, message);
                }
                true
            }
            Key::Opens(thread) => {
                self.open(app, thread);
                true
            }
        }
    }

    /// Acts on what the mouse did, and says what is left to do for it, if anything is. A click is the left button
    /// pressed and let go on the same thing with no text selected between, so that selecting text to copy it stays
    /// what it was, and it does what the widget under it says a click does. A click on a key that a keys line names
    /// presses the key, and one on a row does what the key that chooses does with the mark there. The left button
    /// pressed in a pane gives it the keys, and a click on a pane takes the keyboard back from the threads beside it,
    /// as the key that hides them does, so that a click in the message box finds it with the keyboard, and a click on
    /// the threads gives it to them, where the key that shows them would, so that their keys work after it. The wheel
    /// moves the rows of the view the pointer is over; over a conversation or the message box it is theirs already.
    fn mouse(&mut self, app: &App, event: &MouseEvent) -> Option<Then> {
        let on = self.clicks.under(event);
        match event.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                self.refused.visible(false);
                self.pressed = Some((on, (event.x, event.y)));
                if let Some(pane) = self.pane_at(event) {
                    self.keys_to(app, pane);
                }
                return None;
            }
            MouseEventKind::Up(MouseButton::Left) => {}
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                return self.clicks.turned(event).then_some(Then::Draw);
            }
            _ => return None,
        }
        let (pressed, at) = self.pressed.take()?;
        // Pressed again where it just was, the button selects the word there, which nobody dragged over: on a thing
        // a click acts on, that is a second click, and the word is let go.
        let again = on.is_some() && at == (event.x, event.y);
        if pressed != on || !(again || app.selected_text().is_none()) {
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
        if beside && self.over == Some(Over::List) && !self.list.asks_the_user() && self.works(app, Command::Threads) {
            self.run(app, Command::Threads);
        } else if event.x < self.columns.threads && self.over.is_none() && self.works(app, Command::Threads) {
            // The mark stays on the row clicked, and goes elsewhere where the key that shows them puts it.
            match listed {
                Some(_) => self.cover(app, Over::List),
                None => self.show_list(app),
            }
        }
        // A row of the threads does what enter does there, as T3 Code's sidebar opens a thread whatever has the
        // focus.
        if let Some(pointed) = listed {
            if let Pointed::Press(key) = pointed {
                self.list_key(app, &key);
            }
            return None;
        }
        match on {
            Some(Click::Key(key)) => Some(Then::Press(key)),
            Some(Click::Row(row)) => Some(match self.point(app, row)? {
                Pointed::Press(key) => Then::Press(key),
                Pointed::Marked => Then::Draw,
            }),
            // It may have given a text box the keyboard, which a view's keys line then says.
            None => Some(Then::Draw),
        }
    }

    /// Puts the mark on `row` in the view that drew it, as a click on it does, and says what the click then comes to,
    /// as the view says, if anything is left of it. Every view that shows rows but the threads, which [`Self::mouse`]
    /// takes, has the keyboard, so the key that chooses there reaches it.
    fn point(&mut self, app: &App, row: Clicked) -> Option<Pointed> {
        match self.over {
            None => match self.keys_in() {
                None => self.point_page(app, row),
                Some(Companion::Changes) => self.changes.point(row),
                Some(Companion::Terminal | Companion::Launcher) => None,
            },
            Some(Over::List) => None,
            Some(Over::Chooser) => self.chooser.point(app, row),
            Some(Over::Branches) => self.branch_picker.point(row),
            Some(Over::Agents) => self.agents.point(row),
            Some(Over::Actions) => self.actions.point(app, row),
            Some(Over::Rewind) => self.rewind.point(row),
            Some(Over::Issues) => self.issues.point(row),
            Some(Over::Search | Over::Keys) => self.search.point(row),
            Some(Over::Accounts) => self.accounts.point(row),
            Some(Over::Schedules) => self.schedules.point(app, row),
            Some(Over::Writer) => self.writer.point(row),
            Some(Over::Machines) => self.machines_page.point(row),
            Some(Over::Settings) => self.settings_view.point(row),
        }
    }

    /// Puts the mark on `row` on the page, as [`Self::point`] does: in the menu above the message box, or among the
    /// rows of the question that asks.
    fn point_page(&mut self, app: &App, row: Clicked) -> Option<Pointed> {
        if let Some(pointed) = self.menu.point(row) {
            return Some(pointed);
        }
        let Shown::Thread(conversation) = &self.shown else { return None };
        let did = conversation.borrow_mut().point(app, row)?;
        match did {
            Key::Sends(messages) => {
                for message in messages {
                    (self.send)(self.on, message);
                }
            }
            Key::Opens(thread) => self.open(app, thread),
            Key::Passed | Key::Taken => {}
        }
        Some(Pointed::Marked)
    }

    /// Acts on `key` in the view `over`, which shows in the place of the panes or over them, and says whether it did, as
    /// each view does every key but the app's own, ctrl+c. The key of the command that shows a view is handed to it as
    /// such, for it to give the panes back by, as it does by escape; and in the list, the keys that hide and show a
    /// column do, whatever the list asks.
    fn over_key(&mut self, app: &App, over: Over, key: &KeyEvent) -> bool {
        let shown_by = shown_by(over, &self.chooser);
        let others: &[Command] = match over {
            Over::List => &[Command::ThreadsColumn, Command::DetailsColumn, Command::Settings],
            _ => &[],
        };
        let commands: Vec<Command> = shown_by.into_iter().chain(others.iter().copied()).collect();
        let pressed = self.pressed(key, |command| match over {
            // A key bound to one of the list's own commands after these is the list's.
            Over::List => Some(self.works(app, command)),
            _ => commands.contains(&command).then_some(true),
        });
        let back = matches!(pressed, Pressed::Runs(command) if Some(command) == shown_by);
        if let Pressed::Runs(command) = pressed
            && !back
            && commands.contains(&command)
        {
            self.run(app, command);
            return true;
        }
        match over {
            // The app's own keys, such as ctrl+c, still reach it.
            Over::List => self.list_key(app, key) && !key.matches("ctrl+c"),
            Over::Chooser => self.chooser_key(app, key, back) && !key.matches("ctrl+c"),
            Over::Branches => self.branches_key(app, key, back) && !key.matches("ctrl+c"),
            Over::Agents => self.agents_key(app, key, back) && !key.matches("ctrl+c"),
            Over::Actions => self.actions_key(app, key, back) && !key.matches("ctrl+c"),
            Over::Rewind => self.rewind_key(app, key, back) && !key.matches("ctrl+c"),
            Over::Issues => self.issues_key(app, key, back) && !key.matches("ctrl+c"),
            Over::Search | Over::Keys => self.search_key(app, key, back) && !key.matches("ctrl+c"),
            Over::Accounts => self.accounts_key(app, key, back) && !key.matches("ctrl+c"),
            Over::Schedules => self.schedules_key(app, key) && !key.matches("ctrl+c"),
            Over::Writer => self.writer_key(app, key) && !key.matches("ctrl+c"),
            Over::Machines => self.machines_key(app, key) && !key.matches("ctrl+c"),
            Over::Settings => self.settings_key(app, key, back) && !key.matches("ctrl+c"),
        }
    }

    /// Acts on `key` in the companion, which has the keys, and says whether it did, as it does every key but the app's
    /// own, ctrl+c, and in the terminal those its shell takes: all but the keys of the panes, and the key of the
    /// command that opened it, which closes it, as escape does what has changed and the new pane; in what has changed
    /// and the new pane, the keys of the list and of what they open too; and in the terminal, the key that closes its
    /// shell, which asks whether to, and the question then has every key.
    fn companion_key(&mut self, app: &App, companion: Companion, key: &KeyEvent) -> bool {
        if companion == Companion::Terminal
            && let Some(closes) = self.terminal.answer(key)
        {
            let thread = self.terminal.thread().filter(|_| closes);
            // The daemon ends it, and tells every client of the thread once it has; the pane goes at once, as T3
            // Code's drawer does.
            match thread.is_some_and(|thread| (self.send)(self.on, ClientMessage::CloseTerminal { thread })) {
                true => self.close_companion(app, Companion::Terminal),
                false => self.draw_terminal(app),
            }
            return true;
        }
        let opened_by = match companion {
            Companion::Changes => Some(Command::Changes),
            Companion::Terminal => Some(Command::Terminal),
            Companion::Launcher => None,
        };
        let others: &[Command] = match companion {
            Companion::Changes => &[Command::Threads, Command::Terminal],
            Companion::Terminal => &[Command::TerminalClose],
            Companion::Launcher => &[Command::Threads, Command::Changes, Command::Terminal],
        };
        let commands: Vec<Command> = opened_by.into_iter().chain(PANE_COMMANDS).chain(others.iter().copied()).collect();
        // The key that opened it closes it whether the daemon can be reached or not.
        let works =
            |command| commands.contains(&command).then(|| Some(command) == opened_by || self.works(app, command));
        let pressed = self.pressed(key, works);
        let back = opened_by.is_some_and(|opened_by| pressed == Pressed::Runs(opened_by));
        match pressed {
            // The terminal's escape is its shell's.
            Pressed::Runs(_) if back && companion == Companion::Terminal => {
                self.close_companion(app, Companion::Terminal);
                return true;
            }
            Pressed::Runs(command) if !back => {
                self.run(app, command);
                return true;
            }
            _ => {}
        }
        match companion {
            Companion::Changes => self.changes_key(app, key, back) && !key.matches("ctrl+c"),
            Companion::Terminal => self.terminal.key(key),
            Companion::Launcher => {
                let launched = self.launcher.key(key);
                self.launch(app, launched);
                !key.matches("ctrl+c")
            }
        }
    }

    /// What `key` does among `commands` where the page's keys act now, as [`Keys::pressed`] says, `works` saying of
    /// each of them whether it works now.
    fn pressed(&self, key: &KeyEvent, works: impl Fn(Command) -> Option<bool>) -> Pressed {
        let context = self.context();
        self.keys.borrow().pressed(key, self.place(), works, |name| context.holds(name))
    }

    /// Runs the command among `commands` that `key` runs now, if it runs one, and says what the key does.
    fn command_key(&mut self, app: &App, key: &KeyEvent, commands: impl Fn(Command) -> bool) -> Pressed {
        let pressed = self.pressed(key, |command| commands(command).then(|| self.works(app, command)));
        if let Pressed::Runs(command) = pressed {
            self.run(app, command);
        }
        pressed
    }

    /// Where the keys of the screen act now, for the table: the list where it shows, and else the page.
    fn place(&self) -> Place {
        if self.over == Some(Over::List) { Place::List } else { Place::Page }
    }

    /// What the names a keybinding's `when` may test hold now, as T3 Code's context has them.
    fn context(&self) -> keys::Context {
        let thread = match &self.shown {
            Shown::Thread(conversation) => Some(conversation.borrow()),
            Shown::New(_) => None,
        };
        let terminal_open = thread.as_ref().is_some_and(|conversation| conversation.thread().terminal);
        let turn = thread.as_ref().is_some_and(|conversation| conversation.thread().running_turn.is_some());
        let editing = thread.as_ref().is_some_and(|conversation| conversation.editing().is_some());
        let composer = self.over.is_none() && self.keys_in().is_none() && self.message.is_focused();
        keys::Context {
            terminal_focus: self.keys_in() == Some(Companion::Terminal),
            terminal_open,
            composer,
            turn,
            draft: matches!(self.shown, Shown::New(_)),
            empty: composer && self.message.text().is_empty() && self.attached.is_empty() && !editing,
        }
    }

    /// Whether `command`, of those the page or the screen's views run, does anything now.
    fn works(&self, app: &App, command: Command) -> bool {
        let reachable = self.reachable();
        let thread = match &self.shown {
            Shown::Thread(conversation) => Some(conversation.borrow()),
            Shown::New(_) => None,
        };
        let views = reachable && thread.is_some();
        let editing = thread.as_ref().is_some_and(|conversation| conversation.editing().is_some());
        let choosing = self.to_start();
        // A subagent's child takes no message, and runs only as its provider has it.
        let subagent = thread.is_some() && self.subagent_parent().is_some();
        if self.lists(command) {
            let (folder, agent, project) = self.here();
            return self.list.works(app, command, &self.list_here(&folder, agent.as_deref(), project));
        }
        let in_terminal = self.keys_in() == Some(Companion::Terminal);
        match command {
            Command::Palette => !in_terminal && self.over != Some(Over::Search),
            Command::Keys => !in_terminal && self.over != Some(Over::Keys),
            Command::Threads | Command::AddProject | Command::Settings => !self.starting(),
            Command::NewLocal => thread.is_some(),
            Command::NewWithoutProject => self.starts_alone().is_some(),
            Command::ThreadsColumn | Command::DetailsColumn => true,
            Command::Kept => !self.kept.is_empty(),
            Command::Changes => views && !self.alone(),
            Command::Terminal => views,
            Command::TerminalClose => in_terminal,
            Command::NextPane | Command::PreviousPane | Command::ZoomPane => {
                self.over.is_none() && !self.panes.companions().is_empty()
            }
            Command::SplitRight | Command::SplitDown => self.over.is_none() && views,
            // In the terminal its key closes the shell, and the thread's pane is never closed.
            Command::ClosePane => self.keys_in().is_some_and(|companion| companion != Companion::Terminal),
            // Only where the panes show side by side, zoomed or not.
            Command::ResizePane(_) => {
                let fits = frame::fits(self.panes.tree(), self.columns.middle, app.size().1);
                self.over.is_none() && !self.panes.companions().is_empty() && fits
            }
            Command::Rewind => self.rewinds(),
            Command::Agents => thread.is_some(),
            Command::Model | Command::Effort | Command::Mode => {
                let chooses = self.selection().is_some() && self.shown_agent().is_some();
                reachable && !self.starting() && chooses && !subagent
            }
            Command::Find => thread.is_some(),
            Command::Git => thread.is_some() && !self.alone(),
            Command::Worktree => choosing && self.offers_workspace(),
            // As T3 Code offers to change only an unsent draft's machine, and only where it has more than one.
            Command::Host | Command::CycleHost => choosing && self.run_on().len() > 1,
            Command::Branch => reachable && choosing && self.picks_branch(),
            Command::Issues => reachable,
            Command::Image => self.attaching(),
            Command::Stop => {
                let stops = thread.is_some_and(|conversation| conversation.stopping().is_some());
                !editing && stops && !subagent
            }
            Command::Queue => reachable && thread.is_some() && !editing && !subagent,
            Command::SendNow | Command::EditQueued => reachable && thread.is_some() && !subagent,
            Command::Steps => {
                thread.is_some_and(|conversation| conversation.has_steps() || conversation.chooses_steps())
            }
            Command::SendInBackground => reachable && choosing && self.typed_any(),
            Command::SendAndNew => reachable && thread.is_some() && !editing && self.typed_any(),
            Command::Back => !self.starting() && self.step_to(true).is_some(),
            Command::Forward => !self.starting() && self.step_to(false).is_some(),
            Command::Jump(row) => !self.starting() && self.list.nth_thread(row, self.shown_id()).is_some(),
            // The list's own, which [`List::works`] says of.
            _ => false,
        }
    }

    /// Whether the list is the one to say of `command` and to run it: while it has the keyboard, every command but
    /// those that work anywhere, those that hide and show a column, and Settings, which are the screen's wherever its
    /// keys act.
    fn lists(&self, command: Command) -> bool {
        let own = matches!(command, Command::ThreadsColumn | Command::DetailsColumn | Command::Settings);
        self.place() == Place::List && keys::entry_of(command).place != Place::Anywhere && !own
    }

    /// The machine a thread without a project would start on now, if one can be started: as T3 Code chooses among
    /// those that offer them, this machine first, then the machine of the page shown, and then the only one that does.
    fn starts_alone(&self) -> Option<Machine> {
        if self.starting() || self.keys_in() == Some(Companion::Terminal) {
            return None;
        }
        let offers = |machine: &Machine| {
            self.up(*machine) && self.offered(*machine).is_some_and(|offered| offered.scratch.is_some())
        };
        let offering: Vec<Machine> = self.machines.all().filter(offers).collect();
        let first = [Machine::HERE, self.on].into_iter().find(|machine| offering.contains(machine));
        first.or(if let [only] = offering[..] { Some(only) } else { None })
    }

    /// Whether the page shown is of a thread without a project, started or not, which is one whose project has its
    /// daemon's scratch folder, as T3 Code knows its own.
    fn alone(&self) -> bool {
        let Some(scratch) = self.offered(self.on).and_then(|offered| offered.scratch.as_deref()) else { return false };
        match &self.shown {
            Shown::Thread(conversation) => {
                let project = self.list.on(self.on).project(conversation.borrow().thread().project);
                project.is_some_and(|project| project.folder == scratch)
            }
            Shown::New(new) => new.folder == scratch,
        }
    }

    /// Runs `command`, which works now, as its key does where the page's keys act.
    fn run(&mut self, app: &App, command: Command) {
        if self.lists(command) {
            let (folder, agent, project) = self.here();
            let here = self.list_here(&folder, agent.as_deref(), project);
            let chosen = self.list.run(app, command, &here);
            return self.list_chose(app, chosen);
        }
        match command {
            Command::Palette => self.show_search(app, Over::Search),
            Command::Keys => self.show_search(app, Over::Keys),
            Command::Threads => self.show_list(app),
            Command::ThreadsColumn => self.toggle_column(app, Column::Threads),
            Command::DetailsColumn => self.toggle_column(app, Column::Details),
            Command::Settings => self.open_settings(app, None),
            // The list's own, which the palette runs from a page: the list shows, and runs it.
            Command::AddProject => {
                self.show_list(app);
                self.run(app, command);
            }
            Command::NewLocal => self.new_in_project(app),
            Command::NewWithoutProject => {
                if let Some(machine) = self.starts_alone()
                    && (self.send)(machine, ClientMessage::NoProject)
                {
                    self.opening(machine).push_back(Opening::NoProject);
                }
            }
            Command::Kept => self.take_kept(app),
            // As T3 Code's toggles close the panel that shows what they open, wherever the keys are.
            Command::Changes if self.panes.shows(Companion::Changes) => self.close_companion(app, Companion::Changes),
            Command::Terminal if self.panes.shows(Companion::Terminal) => {
                self.close_companion(app, Companion::Terminal);
            }
            Command::Changes => {
                if let Some(thread) = self.shown_id().filter(|_| self.reachable()) {
                    self.read_changes(app, thread);
                    self.open_companion(app, Companion::Changes);
                }
            }
            Command::Terminal => self.show_terminal(app),
            Command::NextPane | Command::PreviousPane => {
                if self.panes.step(command == Command::PreviousPane) {
                    self.reveal(app);
                }
            }
            Command::SplitRight => self.split(app, Axis::Across),
            Command::SplitDown => self.split(app, Axis::Down),
            Command::ClosePane => {
                if let Some(companion) = self.keys_in() {
                    self.close_companion(app, companion);
                }
            }
            Command::ZoomPane => {
                self.panes.zoom();
                self.reveal(app);
            }
            Command::ResizePane(toward) => {
                let (_, height) = app.size();
                if self.panes.resize(toward, RESIZE_STEP, self.columns.middle, height) {
                    self.reveal(app);
                }
            }
            // As T3 Code asks before it closes one. One that no longer runs has nothing to close but its pane.
            Command::TerminalClose if !self.terminal.may_run() => self.close_companion(app, Companion::Terminal),
            Command::TerminalClose => {
                if self.reachable() {
                    self.terminal.ask_to_close(app);
                    self.draw_terminal(app);
                }
            }
            Command::Rewind => self.cover(app, Over::Rewind),
            Command::Agents => self.cover(app, Over::Agents),
            Command::Model => self.show_models(app, false),
            Command::Effort => self.show_models(app, true),
            Command::Mode => self.show_modes(app),
            Command::Find => self.open_find(app, None, None),
            Command::Git => self.show_actions(app),
            Command::Worktree => {
                self.choice.toggle(&self.message);
                self.refresh(app);
            }
            Command::Host => self.show_run_context(app),
            Command::Branch => self.show_branch_picker(app),
            // As T3 Code's cycles through the machines in the order its menu lists them.
            Command::CycleHost => {
                let machines = self.run_on();
                let at = machines.iter().position(|(machine, _)| *machine == self.on).unwrap_or_default();
                if let Some((machine, folder)) = machines.into_iter().cycle().nth(at + 1) {
                    self.move_new(app, machine, folder);
                }
            }
            Command::Issues => self.show_issues(app, Issues::show),
            Command::Image => {
                app.read_clipboard_as(&attach::CLIPBOARD_IMAGES, |cx, outcome| {
                    // Back to the screen, which the read began inside of.
                    let _ = cx.app().proxy().send(Clipped(outcome));
                });
            }
            Command::Stop => {
                let Shown::Thread(conversation) = &self.shown else { return };
                let stopping = conversation.borrow().stopping();
                if let Some(stopping) = stopping {
                    (self.send)(self.on, stopping);
                }
                self.refresh(app);
            }
            Command::Steps => {
                let Shown::Thread(conversation) = &self.shown else { return };
                conversation.borrow_mut().choose_steps(app);
                self.refresh(app);
            }
            Command::EditQueued => {
                let Shown::Thread(conversation) = &self.shown else { return };
                let text = conversation.borrow_mut().edit_next(app, self.message.text());
                if let Some(text) = text {
                    self.message.set_text(text);
                    self.refresh(app);
                }
            }
            Command::SendNow => self.send_now(app),
            Command::Queue => {
                let text = self.message.text();
                self.send_typed(app, &text, Sending::Queued);
            }
            Command::SendAndNew | Command::SendInBackground => {
                let text = self.message.text();
                self.send_typed(app, &text, Sending::ThenNew);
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

    /// Whether the message box holds something to send: words, or a file attached.
    fn typed_any(&self) -> bool {
        !self.message.text().trim().is_empty() || !self.attached.is_empty()
    }

    /// Where in the history back, or else forward, goes, if anywhere: from a new thread's page, which the history does
    /// not hold, back goes to the thread it came from.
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

    /// Takes it that the page shown has changed, for back and forward, as a browser's history takes a page: a thread's
    /// goes after the one it came from, in place of those the user had gone back from, but where back or forward
    /// brought it; a new thread's goes nowhere, but leaves nothing to go forward to.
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

    /// Whether backspace now takes away the last file attached: one is, and the box it types in is empty.
    fn unattaches(&self) -> bool {
        !self.attached.is_empty() && self.attaching() && self.message.text().is_empty()
    }

    /// Whether files may be attached in the message box: it has the keyboard, and edits no waiting message, whose
    /// files stay as they were sent.
    fn attaching(&self) -> bool {
        self.message.is_focused() && self.editing().is_none()
    }

    /// Attaches the image the clipboard gave, as `outcome`, to the message in the box shown, or says why not.
    fn clipped(&mut self, app: &App, outcome: ClipboardOutcome) {
        match attach::clipboard_image(outcome, &self.attached) {
            Ok(image) => self.attached.push(image),
            Err(why) => self.note(why),
        }
        self.refresh(app);
    }

    /// Takes `text`, pasted into the message box, as [`attach::pasted`] says, and says whether it attached it, or
    /// what it named, in place of typing it in.
    fn paste(&mut self, app: &App, text: &str) -> bool {
        if self.editing().is_some() {
            return false;
        }
        match attach::pasted(text, &self.attached, self.home.as_deref()) {
            Pasted::Text => return false,
            Pasted::Files(files) => self.attached.extend(files),
            Pasted::Long(file) => self.attached.push(file),
            Pasted::Refused(why) => self.note(why),
        }
        self.refresh(app);
        true
    }

    /// Puts in the box the prompt `direction` steps to among those the user sent in the thread shown, as T3 Code's
    /// composer does, and says whether it did; if not, the key moves the cursor. It steps only while no question asks,
    /// since the box may be replying to it, and only from an empty box or one that holds the prompt last recalled
    /// here, with the cursor on its first row going back or its last going forward. The cursor ends at the prompt's
    /// end.
    fn recall(&mut self, direction: Direction) -> bool {
        let Shown::Thread(conversation) = &self.shown else { return false };
        let conversation = conversation.borrow();
        let thread = conversation.thread();
        let id = At::new(self.on, thread.id);
        let position = self.recalled.as_ref().filter(|(recalled, _)| *recalled == id).map(|(_, position)| position);
        let current = self.message.text();
        if conversation.questions_ask() || (position.is_none() && !current.is_empty()) || !self.at_edge(direction) {
            return false;
        }
        let Some(step) = recall::step(direction, &recall::entries(thread), position, &current) else { return false };
        drop(conversation);
        self.recalled = step.position.map(|position| (id, position));
        self.message.set_text(step.prompt);
        self.follow_menu(false);
        true
    }

    /// Whether the message box's cursor is on its first row, going back, or its last, going forward, as the box wraps
    /// its text, with nothing selected; an empty box is on both.
    fn at_edge(&self, direction: Direction) -> bool {
        let text = self.message.text();
        if text.is_empty() {
            return true;
        }
        let view = self.message.view();
        let offset = |query| view.position(query).ok().map(|position| position.offset);
        let row = self.message.cursor().0;
        let on_edge = match direction {
            Direction::Back => row == 0 && offset(EditorQuery::VisualLineStart) == Some(0),
            Direction::Forward => {
                let last = u32::try_from(text.split('\n').count() - 1).unwrap_or(u32::MAX);
                row == last && offset(EditorQuery::VisualLineEnd) == offset(EditorQuery::EndOfLine)
            }
        };
        on_edge && view.selection().ok().flatten().is_none_or(|(start, end)| start == end)
    }

    /// Has the menu follow the message box as it stands, as [`Self::follow_menu`] does, then shows the page as it is
    /// now.
    fn follow_box(&mut self, app: &App, edited: bool) {
        self.follow_menu(edited);
        self.refresh(app);
    }

    /// Has the menu follow the message box as it stands, `edited` or with only its cursor moved, and asks the daemon
    /// what the menu that shows needs.
    fn follow_menu(&mut self, edited: bool) {
        let context = self.menu_context();
        let (text, cell) = (self.message.text(), self.message.cursor_offset());
        let cursor = self.message.buffer().cell_offset_to_byte_index(cell).unwrap_or(text.len());
        let asks = match context {
            Some(context) => self.menu.follow(&text, cursor, edited, context),
            None => self.menu.follow("", 0, edited, menu::Context::default()),
        };
        for ask in asks {
            if !(self.send)(self.on, ask) {
                self.menu.unasked();
            }
        }
    }

    /// What the menus may offer on the page shown, or `None` where they offer nothing, as on a new thread whose first
    /// message has been sent, or while the daemon cannot be asked.
    fn menu_context(&self) -> Option<menu::Context> {
        if !self.reachable() || self.starting() {
            return None;
        }
        let chooses = self.selection().is_some();
        Some(match &self.shown {
            Shown::Thread(conversation) => {
                let conversation = conversation.borrow();
                let thread = conversation.thread();
                // As T3 Code's, while no turn works, whatever its tasks do.
                let at_rest = thread.running_turn.is_none() && thread.state() != ThreadState::Working;
                let compacts = at_rest && !thread.items.is_empty();
                menu::Context { agent: Some(thread.agent.clone()), folder: thread.folder.clone(), chooses, compacts }
            }
            Shown::New(new) => {
                let agent = self.new_agent(self.on, new);
                menu::Context { agent, folder: new.folder.clone(), chooses, compacts: false }
            }
        })
    }

    /// Shows where the thread stands in the bar, and in the terminal's while it shows, or the link while it is down,
    /// what the page says of the daemon, the notice of other threads that ask, and above the message box the keys of what
    /// the page is in the middle of; takes the keys that work now but for those that answer a request, which the panel
    /// names, for the keys view; and shares the page's rows among them.
    fn refresh(&self, app: &App) {
        let theme = app.theme();
        self.dress(app);
        if let Shown::Thread(conversation) = &self.shown {
            let typed = self.message.text();
            let conversation_now = conversation.borrow();
            if let Some(started_by) = conversation_now.thread().started_by {
                // What the box held before an edit of a waiting message is the draft, rather than the edit.
                let draft = conversation_now.editing().map_or(typed.as_str(), |editing| editing.draft.as_str());
                self.kept_drafts.keep(app, started_by, draft);
            }
            drop(conversation_now);
            conversation.borrow_mut().set_typed(app, typed);
        }
        let width = usize::from(self.room.width());
        let (title, project, branch, agent, state, (running, stops), (scrolls, away), queue) = match &self.shown {
            Shown::Thread(conversation) => {
                let conversation = conversation.borrow();
                let thread = conversation.thread();
                let state = if self.rewinding_shown() { REWINDING } else { state_word(thread.state(), &theme).0 };
                let state = state.to_owned();
                let project = self.list.on(self.on).project(thread.project);
                let (project, agent) = (project.map(|project| project.title.clone()), thread.agent.clone());
                let (title, branch) = (self.titled(thread), branch_shown(app, thread.head.as_ref(), thread.worktree));
                // Beside the branch, as T3 Code shows a thread's issues and its pull requests among its details.
                let badge = issues::badge(&thread.issues);
                let pulls = thread.shown_pull_requests().iter().map(|link| pull_request_named(link, &theme));
                let branch = [branch, one_line(app, &badge)].into_iter().chain(pulls);
                let branch = branch.filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ");
                let stops = (conversation.interrupts(), conversation.stops());
                let scrolled = (conversation.scrolls(), conversation.away_from_end());
                let queue = Queue {
                    turn: thread.running_turn.is_some(),
                    waits: !conversation.users_waiting().is_empty(),
                    editing: conversation.editing().is_some(),
                    held: thread.holds_queue(),
                };
                (title, project, branch, agent, state, stops, scrolled, queue)
            }
            Shown::New(new) => {
                let state = if matches!(new.stage, Stage::Starting(_)) { "starting" } else { "idle" }.to_owned();
                let project = self.list.project_in(self.on, &new.folder).map(|project| project.title.clone());
                let agent = self.new_agent(self.on, new).unwrap_or_default();
                let nothing = (false, false);
                (String::new(), project, String::new(), agent, state, nothing, nothing, Queue::default())
            }
        };
        let alone = self.alone();
        // As T3 Code's header names the project of a thread without one, whatever the user has titled it.
        let project = if alone { Some(NO_PROJECT.to_owned()) } else { project };
        let terminal = matches!(&self.shown, Shown::Thread(conversation) if conversation.borrow().thread().terminal);
        let commands = match &self.shown {
            Shown::Thread(conversation) => conversation.borrow().thread().commands_running(),
            Shown::New(_) => 0,
        };
        let (steps, among_steps) = match &self.shown {
            Shown::Thread(conversation) => {
                let conversation = conversation.borrow();
                (conversation.has_steps(), conversation.chooses_steps().then(|| conversation.enter_does()))
            }
            Shown::New(_) => (false, None),
        };
        // In the color the list gives where the thread stands, and a link that is down in a warning's.
        let status_color = match (&self.shown, self.disconnected.contains_key(&self.on)) {
            (_, true) => theme.warning,
            (Shown::Thread(conversation), false) if !self.rewinding_shown() => {
                state_word(conversation.borrow().thread().state(), &theme).1
            }
            _ => theme.muted,
        };
        // The commands the agent left running count after its state, as the list's row counts them.
        let status = match self.disconnected.get(&self.on) {
            Some(disconnected) => down_word(disconnected).to_owned(),
            None => {
                let running = Some(running_badge(0, commands, false)).filter(|running| !running.is_empty());
                let terminal = terminal.then(|| "terminal open".to_owned());
                [Some(state), running, terminal].into_iter().flatten().collect::<Vec<_>>().join(" · ")
            }
        };
        // As T3 Code's composer names the machine a thread runs on, wherever there is more than one.
        let status = match self.machines.several() {
            true => format!("on {} · {status}", one_line(app, self.machines.name(self.on))),
            false => status,
        };
        let margins = usize::from(LEFT + RIGHT);
        let status = cut_end(app, &status, width.saturating_sub(margins));
        let agent = self.offered(self.on).map_or(agent.as_str(), |offered| offered.name_of(&agent));
        let (title, agent) = (one_line(app, &title), one_line(app, agent));
        let title = if title.is_empty() { "new thread" } else { &title };
        // As T3 Code's header names a thread's project by its title, and its folder nowhere.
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
        // The views of a thread the daemon has, which it is asked for, and those of them that are of its repository.
        let views = reachable && self.shown_id().is_some();
        let git = views && !alone;
        let Queue { turn, waits, editing, held } = queue;
        // As T3 Code's page of a subagent's child has a bar in place of its composer, which opens the parent.
        let subagent = self.subagent_parent().is_some();
        let queue = reachable && !editing && !subagent;
        // As T3 Code's composer takes no message while a rewind runs.
        let sends = reachable && !naming && !self.rewinding_shown() && !subagent && !self.unplaced();
        // As T3 Code's send button turns to Resume thread while the queue is held and the composer has nothing to send.
        let resumes = held && self.message.text().trim().is_empty() && self.attached.is_empty();
        // As T3 Code's primary action: Stop while a turn can be stopped and there is nothing to send, else what enter
        // does in the box.
        let sendable = self.typed_any();
        let primary = match () {
            () if queue && (stops || running) && !sendable && !editing => Primary::Stop,
            () if sends && editing => Primary::Save,
            () if sends && resumes => Primary::Resume,
            () if sends && sendable && !self.starting() => Primary::Send,
            () => Primary::Idle,
        };
        let bindings = self.keys.borrow();
        let works = |command| self.works(app, command);
        let named = |command: Command, word: &'static str| bindings.hint(command, word, works);
        let key = |command: Command| named(command, keys::entry_of(command).hint);
        // The keys of what the page is in the middle of, which the row above the message box names, as T3 Code says
        // above its composer that a queued message is being edited and offers to cancel it.
        let cue = [
            (sends && editing).then(|| Hint::own("enter", "save")),
            (reachable && editing).then(|| Hint::own("esc", "cancel")),
            subagent.then(|| Hint::own("enter", "open parent")),
            naming.then(|| Hint::own("tab", "message")),
            (worktree && !naming).then(|| Hint::own("tab", "branch")),
        ];
        let quit = Hint::own("ctrl+c", "quit");
        let hints = [
            (queue && stops).then(|| key(Command::Stop)).flatten(),
            (queue && running && !stops).then(|| named(Command::Stop, "interrupt")).flatten(),
            key(Command::Threads),
            (!self.kept.is_empty()).then(|| key(Command::Kept)).flatten(),
            (sends && !editing).then(|| Hint::own("enter", if resumes { "resume" } else { "send" })),
            (reachable && editing).then(|| Hint::own("ctrl+x", "remove")),
            (queue && turn).then(|| key(Command::Queue)).flatten(),
            (reachable && turn && (editing || waits)).then(|| key(Command::SendNow)).flatten(),
            (queue && waits).then(|| key(Command::EditQueued)).flatten(),
            away.then(|| Hint::own("ctrl+end", "latest")),
            self.unattaches().then(|| Hint::own("backspace", "unattach")),
            git.then(|| key(Command::Changes)).flatten(),
            self.rewinds().then(|| key(Command::Rewind)).flatten(),
            (views && self.has_agents()).then(|| key(Command::Agents)).flatten(),
            works(Command::Model).then(|| key(Command::Model)).flatten(),
            works(Command::Mode).then(|| key(Command::Mode)).flatten(),
            works(Command::Host).then(|| key(Command::Host)).flatten(),
            works(Command::Worktree)
                .then(|| named(Command::Worktree, if worktree { "no worktree" } else { "worktree" }))
                .flatten(),
            works(Command::Branch).then(|| key(Command::Branch)).flatten(),
            (choosing && !alone && works(Command::NewWithoutProject))
                .then(|| key(Command::NewWithoutProject))
                .flatten(),
            Some(quit.clone()),
            self.shown_id().is_some().then(|| key(Command::NewLocal)).flatten(),
            views.then(|| key(Command::Terminal)).flatten(),
            works(Command::NextPane).then(|| key(Command::NextPane)).flatten(),
            (steps && !editing).then(|| key(Command::Steps)).flatten(),
            git.then(|| key(Command::Git)).flatten(),
            reachable.then(|| key(Command::Issues)).flatten(),
            (!naming && !editing).then(|| key(Command::Image)).flatten(),
            (!naming && !subagent).then(|| Hint::own("shift+enter", "new line")),
            scrolls.then(|| Hint::own("pgup pgdn", "scroll")),
            self.shown_id().is_some().then(|| key(Command::Find)).flatten(),
            self.up(self.on).then(|| key(Command::Palette)).flatten(),
            key(Command::Settings),
            (sends && choosing).then(|| key(Command::SendInBackground)).flatten(),
            (sends && queue && views).then(|| key(Command::SendAndNew)).flatten(),
        ];
        // As T3 Code's draft hero offers, under what it asks, to start without a project.
        let aside =
            (choosing && !alone).then(|| named(Command::NewWithoutProject, "start without a project")).flatten();
        let threads_key = bindings.key_of(Command::Threads, works);
        drop(bindings);
        let menu = (self.menu.is_open() && self.menu_rows.get() > 0).then_some(&self.menu);
        let untaken = |hint: &Hint| menu.is_none_or(|menu| !menu.takes(&hint.key));
        let finding = self.find.is_open() && self.shown_id().is_some();
        // Every key that works now, for the keys view, and those of them the row above the message box names.
        let (hints, cue): (Vec<Hint>, Vec<Hint>) = match (among_steps, finding) {
            (Some(enter), _) => {
                let cue = vec![Hint::own("↑↓", "step"), Hint::own("enter", enter), Hint::own("esc", "back")];
                (cue.iter().cloned().chain([quit]).collect(), cue)
            }
            (None, true) => {
                let scroll = scrolls.then(|| Hint::own("pgup pgdn", "scroll"));
                let cue =
                    vec![Hint::own("enter", "next"), Hint::own("shift+enter", "previous"), Hint::own("esc", "close")];
                (cue.iter().cloned().chain(scroll).chain([quit]).collect(), cue)
            }
            (None, false) => {
                let cue: Vec<Hint> = cue.into_iter().flatten().filter(untaken).collect();
                let menu = menu.map_or(&[][..], Menu::hints).iter().cloned();
                (menu.chain(cue.iter().cloned()).chain(hints.into_iter().flatten().filter(untaken)).collect(), cue)
            }
        };
        if let Shown::Thread(conversation) = &self.shown {
            self.find.show_count(app, conversation.borrow().found());
        }
        // The page's keys are named only while it has the keyboard, as they act only then.
        let (hints, cue, aside) = match self.over.is_none() && self.keys_in().is_none() {
            true => (hints, cue, aside),
            false => (Vec::new(), Vec::new(), None),
        };
        // What shows in the lane is cut to the lane.
        let width = usize::from(self.lane.width());
        let room = width.saturating_sub(margins);
        self.asks.set_text(self.asks(app, room));
        self.aside.set_text(self.aside_keys.beside(app, &Vec::from_iter(aside), room));
        // The box's sides, which the strip's words keep to as well.
        self.say_composer(app, primary, usize::from(self.lane.width().saturating_sub(BLOCK_SIDES)));
        if let Shown::Thread(conversation) = &self.shown
            && subagent
        {
            let conversation = conversation.borrow();
            let thread = conversation.thread();
            let model = thread.selection.as_ref().and_then(|selection| selection.model.as_ref());
            let lead =
                format!("{} · {}", one_line(app, model.map_or("default model", |model| &model.name)), ran(thread));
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
        // Under a dialog, the key reaches no page.
        let threads_key = threads_key.filter(|_| !self.over.is_some_and(Over::pops_up));
        let threads_key = threads_key.map(|key| format!(" · {key}")).unwrap_or_default();
        let says = match others {
            0 => Vec::new(),
            1 => vec![format!("another thread is asking{threads_key}"), "another thread is asking".to_owned()],
            others => {
                vec![format!("{others} other threads are asking{threads_key}"), format!("{others} others are asking")]
            }
        };
        let said = says.into_iter().find(|said| columns(app, said) <= width.saturating_sub(margins));
        let notice = said.is_some();
        self.others.set_text(said.unwrap_or_default());
        self.lay_out(app, about.as_deref(), notice, cued, session);
        if self.panes.shows(Companion::Terminal) {
            self.draw_terminal(app);
        }
    }

    /// Has the session row say what the thread shown runs on and its limits, in a terminal `width` columns wide, and
    /// says whether it has anything to say.
    fn say_session(&self, app: &App, width: usize) -> bool {
        let said = self.session_says(app, width);
        let says = !said.is_empty();
        self.limits.visible(says).set_text(said.clone());
        *self.session_said.borrow_mut() = said;
        says
    }

    /// Has the details say what they say of the page shown, if they show, and says whether they then say all that
    /// the session row would: the page leaves the row out there, and draws it where the column does not show, or is
    /// too short for all of it, so that the limits are in view either way.
    fn say_details(&self, app: &App) -> bool {
        if self.columns.details == 0 {
            return false;
        }
        let conversation = match &self.shown {
            Shown::Thread(conversation) => Some(conversation.borrow()),
            Shown::New(_) => None,
        };
        let said = details::Said {
            thread: conversation.as_ref().map(|conversation| conversation.thread()),
            runs_on: self.runs_on(app).map(|runs_on| (runs_on.model_and_options(), runs_on.mode)),
            agents: self.agents_of().map(|(_, agents)| agents).unwrap_or_default(),
            accounts: self.offered(self.on).map_or(&[], |offered| offered.accounts.as_slice()),
            now: (self.now)(),
        };
        self.details.draw(app, &said)
    }

    /// What the session row would say now of the thread shown, in a terminal `width` columns wide: nothing of a thread
    /// yet to start.
    fn session_says(&self, app: &App, width: usize) -> SessionSaid {
        let Shown::Thread(conversation) = &self.shown else { return Vec::new() };
        let conversation = conversation.borrow();
        let thread = conversation.thread();
        let theme = app.theme();
        let said = limits::said(&thread.limits, (self.now)(), &theme);
        let said = limits::with_context(said, thread.context, &theme);
        // The row's margins.
        session(app, &said, width.saturating_sub(usize::from(LEFT + RIGHT)))
            .map(|form| form.0.clone())
            .unwrap_or_default()
    }

    /// The model, with its options, and the mode that the page shown says its thread runs on, which the footer, the
    /// strip, and the details all say from here, so that they cannot differ: nothing for a new thread whose agent takes
    /// no choice, or is yet to be named.
    fn runs_on(&self, app: &App) -> Option<RunsOn> {
        let shown = |part: Option<&str>| part.map(|part| cut_end(app, &one_line(app, part), SETTING_MOST));
        let listed = self.shown_agent().and_then(|agent| self.offered(self.on)?.models.get(&agent)?.as_ref());
        // The model the agent runs on where none is chosen, as it lists them.
        let default = || match listed? {
            ModelList::Listed { models, default, .. } => {
                models.iter().find(|model| Some(&model.id) == default.as_ref()).map(|model| model.name.as_str())
            }
            ModelList::Unavailable { .. } => None,
        };
        // A thread whose agent takes the user's choice shows what a message sent now would run on, with the model the
        // program says it runs on where none is chosen, or else the one its agent lists as its default.
        let chosen = |Selection { model, mode, plan, options }: Selection, reported: Option<&str>| {
            let mode = chooser::mode_name(mode);
            let mode = if plan { format!("{mode} · {}", chooser::PLAN) } else { mode.to_owned() };
            let id = model.as_ref().map(|model| model.id.as_str()).or(reported);
            let name = model.as_ref().map(|model| model.name.as_str()).or(reported);
            let model = shown(name).or_else(|| shown(default())).unwrap_or_default();
            // As T3 Code names the options beside the model: how hard it reasons always, as chosen or else as it is
            // unchosen, and each other only where chosen otherwise than it would be unchosen, which is all that can be
            // said until the model's options are listed.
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
            RunsOn { model, options: options.filter(|option| !option.is_empty()).collect(), mode }
        };
        match &self.shown {
            Shown::Thread(conversation) => {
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
                        let (model, mode) = (shown(model).unwrap_or_default(), shown(mode).unwrap_or_default());
                        RunsOn { model, options: Vec::new(), mode }
                    }
                })
            }
            Shown::New(_) => Some(chosen(self.selection()?, None)),
        }
    }

    /// Has the footer of the message box say what a message sent now runs on, as T3 Code's composer footer does, and its
    /// button stand for `primary`; and the strip under a new thread's box say where the thread is to run, as T3 Code's
    /// context strip does: each in `room` columns, each label a click on which presses the key that chooses it.
    fn say_composer(&self, app: &App, primary: Primary, room: usize) {
        let runs_on = self.runs_on(app);
        let bindings = self.keys.borrow();
        let works = |command| self.works(app, command);
        let key = |command| bindings.key_of(command, works).and_then(|key| keys::key_named(&key));
        let label = |text: &str, color, lead, key, gives_way| {
            (!text.is_empty()).then(|| Label { text: one_line(app, text), color, lead, key, gives_way })
        };
        let theme = app.theme();
        let new = match &self.shown {
            Shown::New(new) => Some(new),
            Shown::Thread(_) => None,
        };
        let mut left = Vec::new();
        if let Some(RunsOn { model, options, mode }) = &runs_on {
            left.extend(label(model, theme.foreground, "", key(Command::Model), 0));
            // A click on how hard it reasons opens the picker there, where a key does, and else on the model.
            let effort = key(Command::Effort).or_else(|| key(Command::Model));
            left.extend(label(&options.join(" · "), theme.muted, " · ", effort, 2));
            // A new thread's permissions are in its strip, as T3 Code has them.
            if new.is_none() {
                left.extend(label(mode, theme.muted, " · ", key(Command::Mode), 3));
            }
        }
        let pressed = match primary {
            Primary::Stop => key(Command::Stop),
            Primary::Idle => None,
            Primary::Save | Primary::Resume | Primary::Send => keys::key_named("enter"),
        };
        let color = match primary {
            Primary::Stop => theme.error,
            Primary::Idle => theme.muted,
            Primary::Save | Primary::Resume | Primary::Send => theme.accent,
        };
        let button = Label { text: primary_mark(primary).to_owned(), color, lead: "", key: pressed, gives_way: 0 };
        self.footer.show(app, left, vec![button], room);
        let Some(new) = new.filter(|new| !new.folder.is_empty()) else { return };
        // As T3 Code shows the machine wherever there is a choice of it, or it is another than this one.
        let host = key(Command::Host);
        let shows_machine = self.on != Machine::HERE || self.run_on().len() > 1;
        let (mut left, mut right) = (Vec::new(), Vec::new());
        if shows_machine {
            left.extend(label(self.machines.name(self.on), theme.muted, "", host, 0));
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
        if let Some(RunsOn { mode, .. }) = &runs_on {
            right.extend(label(mode, theme.muted, STRIP_LEAD, key(Command::Mode), 1));
        }
        self.strip.show(app, left, right, room);
    }

    /// Where the folder of the new thread `new` stands in Git, as the daemon of the page last said, once it has.
    fn head_of(&self, new: &New) -> Option<&GitStanding> {
        self.heads.get(&(self.on, new.folder.clone()))
    }

    /// The folder the new thread shown is to start in, if it has one.
    fn shown_folder(&self) -> Option<String> {
        let Shown::New(new) = &self.shown else { return None };
        (!new.folder.is_empty()).then(|| new.folder.clone())
    }

    /// The branches of the repository of the folder of the new thread `new`, as the daemon of the page last listed
    /// them, once it has.
    fn branches_of(&self, new: &New) -> Option<&BranchList> {
        self.branches.get(&(self.on, new.folder.clone()))
    }

    /// Asks the daemon of the page for the branches of the repository of the folder of the new thread shown, as T3
    /// Code's branch picker lists them while the strip shows and again as it opens, unless they are asked for already,
    /// the thread has no project, or the link is down.
    fn ask_branches(&mut self) {
        let Some(folder) = self.shown_folder().filter(|_| !self.alone() && self.up(self.on)) else { return };
        let at = (self.on, folder);
        if !self.branches_asked.contains(&at) && (self.send)(self.on, ClientMessage::Branches { folder: at.1.clone() })
        {
            self.branches_asked.insert(at);
        }
    }

    /// The branch a new worktree of the new thread `new` starts from, as T3 Code's draft holds it: the one the user
    /// chose, or else the repository's default branch, or else the folder's own, as the daemon lists them; or, until it
    /// has, none, for the commit the folder is at.
    fn base_of(&self, new: &New) -> Option<String> {
        if let Some(base) = &new.base {
            return Some(base.clone());
        }
        let Some(BranchList::Listed { branches }) = self.branches_of(new) else { return None };
        let found =
            branches.iter().find(|branch| branch.default).or_else(|| branches.iter().find(|branch| branch.current));
        found.map(|branch| branch.name.clone())
    }

    /// The branch the daemon of the page is moving the folder of the new thread `new` to, if it is.
    fn switching_of(&self, new: &New) -> Option<&str> {
        let (machine, folder, branch) = self.switching.as_ref()?;
        (*machine == self.on && *folder == new.folder).then_some(branch.as_str())
    }

    /// What the strip says of the branch of the new thread `new`, in a repository, as T3 Code's branch selector names
    /// it: the branch a new worktree starts from, or else the branch the folder is on, or is being moved to.
    fn strip_branch(&self, app: &App, new: &New) -> Option<String> {
        let Some(GitStanding::At(head)) = self.head_of(new) else { return None };
        if self.choice.is_on() {
            let from = self.base_of(new).unwrap_or_else(|| branch_shown(app, Some(head), false));
            return Some(format!("From {from}"));
        }
        Some(self.switching_of(new).map_or_else(|| branch_shown(app, Some(head), false), str::to_owned))
    }

    /// Why the first message of the new thread shown cannot start it now, in words for the user, if it cannot: while
    /// its folder is moving to another branch, as T3 Code's draft takes a branch only once Git has checked it out, the
    /// thread would start in the checkout as it was, and have it change under it; and in a new worktree of a
    /// repository, or of a folder Git has yet to say is one, until the branch it starts from is known, as T3 Code
    /// refuses to send in New worktree mode without a base branch, since it would start from the commit the folder is
    /// at. A folder Git says is in no repository, or cannot say of, is the daemon's to refuse.
    fn start_waits(&self, app: &App) -> Option<String> {
        let Shown::New(new) = &self.shown else { return None };
        if let Some(branch) = self.switching_of(new) {
            return Some(still_switching(branch));
        }
        let unknown = matches!(self.head_of(new), None | Some(GitStanding::At(_)));
        if self.choice.wanted().is_none() || !unknown || self.base_of(new).is_some() {
            return None;
        }
        Some(match self.branches_of(new) {
            None => BRANCHES_LOADING.to_owned(),
            Some(BranchList::Listed { .. }) => "Select a base branch before sending in New worktree mode.".to_owned(),
            // As T3 Code's picker lists them again as it opens, and its draft can start in the current checkout.
            Some(BranchList::Unsaid { reason }) => {
                let keys = self.keys.borrow();
                let works = |command| self.works(app, command);
                let again = keys.key_of(Command::Branch, works).map(|key| format!(" {key} lists them again."));
                let here = keys.key_of(Command::Worktree, works).map(|key| format!(" {key} starts in the checkout."));
                let ways = again.into_iter().chain(here).collect::<String>();
                format!("No base branch for the new worktree: {}.{ways}", shown_reason(app, reason))
            }
        })
    }

    /// Whether the new thread shown may choose its branch, as T3 Code's branch selector offers it: where it may choose
    /// its workspace, in a repository, while no move of its folder to another branch is under way.
    fn picks_branch(&self) -> bool {
        let Shown::New(new) = &self.shown else { return false };
        let in_repository = matches!(self.head_of(new), Some(GitStanding::At(_)));
        self.offers_workspace() && in_repository && self.switching_of(new).is_none()
    }

    /// Shows the branch picker over the new thread shown, with the cursor on the branch the strip names, and asks its
    /// daemon for the branches anew, as T3 Code's picker lists them again as it opens.
    fn show_branch_picker(&mut self, app: &App) {
        let Shown::New(new) = &self.shown else { return };
        let base = self.choice.is_on();
        let chosen = match (base, self.head_of(new)) {
            (true, _) => self.base_of(new),
            (false, Some(GitStanding::At(Head::Branch(branch)))) => Some(branch.clone()),
            (false, _) => None,
        };
        self.cover(app, Over::Branches);
        self.branch_picker.show(base, chosen);
        self.ask_branches();
        self.draw_over(app);
    }

    /// Acts on `key` while the branch picker shows, and says whether it did: a key it does not take is what is typed.
    /// A branch chosen for a new worktree is the one it starts from; one chosen in the folder's own checkout, or one
    /// to make there, the daemon is asked to move the folder to, as T3 Code's picker checks one out.
    fn branches_key(&mut self, app: &App, key: &KeyEvent, back: bool) -> bool {
        let folder = self.shown_folder().map(|folder| (self.on, folder));
        let listed = folder.and_then(|folder| self.branches.get(&folder));
        let Some(chose) = self.branch_picker.key(key, listed, back) else { return false };
        match chose {
            None => self.draw_over(app),
            Some(branches::Chose::Back) => self.reveal(app),
            Some(branches::Chose::Branch(branch)) if self.branch_picker.chooses_base() => {
                if let Shown::New(new) = &mut self.shown {
                    new.base = Some(branch.name);
                }
                self.reveal(app);
            }
            Some(branches::Chose::Branch(branch)) => {
                let shown = branch.local_name().to_owned();
                self.switch_folder(app, branch.name, shown, false);
            }
            Some(branches::Chose::Create(name)) => self.switch_folder(app, name.clone(), name, true),
        }
        true
    }

    /// Asks the daemon of the page to move the folder of the new thread shown to `branch`, or to make it there, with
    /// `create`, the strip naming it as `shown` until the daemon has answered, as T3 Code's names the branch it checks
    /// out.
    fn switch_folder(&mut self, app: &App, branch: String, shown: String, create: bool) {
        self.reveal(app);
        let Some(folder) = self.shown_folder() else { return };
        if (self.send)(self.on, ClientMessage::Switch { folder: folder.clone(), branch, create }) {
            self.switching = Some((self.on, folder, shown));
        }
        self.refresh(app);
    }

    /// Whether the new thread shown may choose its workspace, as T3 Code offers it: in a project, which a thread
    /// without one is not, whose folder is in a Git repository, or may be while its daemon has yet to say, or cannot.
    /// A new worktree chosen stays offered, to be taken back, where its daemon says since that there is none, and
    /// goes with the first message, for the daemon to refuse, rather than start the thread in the folder unasked.
    fn offers_workspace(&self) -> bool {
        let Shown::New(new) = &self.shown else { return false };
        let outside = self.head_of(new) == Some(&GitStanding::Outside);
        !new.folder.is_empty() && !self.alone() && (!outside || self.choice.is_on())
    }

    /// Asks the daemon of the page where the folder of the new thread shown stands in Git, for its strip, as T3 Code's
    /// server reports the branch of a draft's folder, unless it is a thread without a project, or the link is down.
    fn ask_head(&mut self) {
        let Shown::New(new) = &self.shown else { return };
        if new.folder.is_empty() || self.alone() || !self.up(self.on) {
            return;
        }
        let folder = new.folder.clone();
        if (self.send)(self.on, ClientMessage::Head { folder: folder.clone() }) {
            self.head_asked = Some((self.on, folder));
        }
    }

    /// Asks again where the folder of the new thread shown stands in Git, while its page shows and the last ask has
    /// been answered.
    fn look_at_head(&mut self) {
        if self.head_asked.is_none() && self.page_shows() {
            self.ask_head();
        }
    }

    /// The machines the new thread shown can start on, each with the folder it would start in there, as T3 Code's
    /// `useLogicalProjectEnvironments` lists them: for a thread without a project, each machine whose daemon offers
    /// threads without one, while it can be reached, and else each machine with a project in the group of the
    /// thread's, in its first such project; the page's own machine among them, in the thread's own folder; this machine
    /// first, then the others by name.
    fn run_on(&self) -> Vec<(Machine, String)> {
        let Shown::New(new) = &self.shown else { return Vec::new() };
        if new.folder.is_empty() {
            return Vec::new();
        }
        let mut machines: Vec<(Machine, String)> = match self.alone() {
            true => {
                let scratch = |machine| Some((machine, self.offered(machine)?.scratch.clone()?));
                self.machines.all().filter(|machine| self.up(*machine)).filter_map(scratch).collect()
            }
            false => self.list.group_folders(self.on, &new.folder),
        };
        machines.retain(|(machine, _)| *machine != self.on);
        machines.push((self.on, new.folder.clone()));
        let name = |machine: Machine| self.machines.name(machine).to_lowercase();
        machines.sort_by_key(|(machine, _)| (*machine != Machine::HERE, name(*machine)));
        machines
    }

    /// Shows, over the page, where the new thread shown is to run: the machines it can start on, and its workspace
    /// where it may choose one, as T3 Code's run context menu does.
    fn show_run_context(&mut self, app: &App) {
        let machines = self.run_on().into_iter().map(|(machine, _)| (machine, self.machines.name(machine).to_owned()));
        let (machines, on) = (machines.collect(), self.on);
        let worktree = self.offers_workspace().then(|| self.choice.is_on());
        self.defaults_of = None;
        self.cover_with_chooser(app, Choosing::RunOn { machines, on, worktree });
    }

    /// Moves the new thread shown, yet to start, to `machine`, to start in `folder` there, as T3 Code retargets a
    /// draft to another machine: what is typed and attached stays, and so do the worktree asked for and the mode
    /// chosen; the agent named for it, with the model chosen on it, and the agent of the page it was asked for from go
    /// with it where that machine's daemon runs them, and else it starts on the model a new thread there would.
    fn move_new(&mut self, app: &App, machine: Machine, folder: String) {
        if machine == self.on || !self.to_start() {
            return;
        }
        let runs = |agent: &String| self.offered(machine).is_some_and(|offered| offered.agent_names.contains(agent));
        let Shown::New(new) = &self.shown else { return };
        let named = new.named.clone().filter(runs);
        let choice = new.choice.clone().filter(|_| named.is_some());
        let carried = new.carried.clone().filter(|carried| runs(&carried.0));
        if let Shown::New(new) = &mut self.shown {
            (new.folder, new.named, new.choice, new.carried, new.base) = (folder, named, choice, carried, None);
        }
        // Chosen, the machine no longer follows where T3 Code's home would start a draft.
        self.homing = false;
        // A command a daemon offers in a folder is its own.
        self.menu.forget();
        self.on = machine;
        self.ask_shown_models();
        self.ask_head();
        self.redraw(app);
    }

    /// Says again how long each task of the thread shown that runs has run, as time passes, wherever it is said: on
    /// its card, in the details, and in the agents' view. A thread with none running is left as it is.
    fn count_running(&mut self, app: &App) {
        let Shown::Thread(conversation) = &self.shown else { return };
        let conversation = conversation.clone();
        let conversation = conversation.borrow();
        if conversation.thread().tasks.iter().all(|task| task.ended.is_some() || task.started.is_none()) {
            return;
        }
        conversation.tick(app);
        drop(conversation);
        if self.over == Some(Over::Agents) {
            self.draw_over(app);
        } else if self.page_shows() && self.say_details(app) != self.detailed.get() {
            self.refresh(app);
        }
    }

    /// Has the details and the session row say again what they say of the limits, as time has aged it, if the page
    /// shows: the details, if they show, and the row, if they leave it to be drawn, the page has room for it, and
    /// what it would say has changed. The rest of the page is left as it is, unless the row comes to say something
    /// where it said nothing, or the other way round, which changes the rows the page shares out. While a view covers
    /// the page, both are said again as the page shows again.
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

    /// What the page says of the daemon, under the bar: why the link to it is down, and else that it does not yet
    /// follow the thread shown; and the page's notes of what is in its box.
    fn about_daemon(&self, app: &App) -> Option<String> {
        let link = match self.disconnected.get(&self.on) {
            Some(disconnected) => Some(down_said(app, disconnected)),
            None if !self.reachable() => Some("Catching up with the daemon; nothing is sent until then.".to_owned()),
            None => None,
        };
        let kept = self.kept.first().map(|Kept { whose, .. }| {
            let more = match self.kept.len() - 1 {
                0 => String::new(),
                1 => " 1 more is kept after it.".to_owned(),
                more => format!(" {more} more are kept after it."),
            };
            let puts = match self.keys.borrow().key_of(Command::Kept, |command| self.works(app, command)) {
                Some(key) => format!(" {key} puts it in the box."),
                None => String::new(),
            };
            format!("Kept: what you had typed for {whose}.{puts}{more}")
        });
        let about: Vec<String> = link.into_iter().chain(self.notes.iter().cloned()).chain(kept).collect();
        (!about.is_empty()).then(|| about.join("\n"))
    }

    /// Whether the daemon can be asked about the thread shown: the link is up, and the connection follows the thread
    /// if the daemon has it.
    fn reachable(&self) -> bool {
        !self.disconnected.contains_key(&self.on) && self.shown_id().is_none_or(|id| self.following.contains(&id))
    }

    /// Whether the link to the daemon of `machine` is up.
    fn up(&self, machine: Machine) -> bool {
        !self.disconnected.contains_key(&machine)
    }

    /// What the daemon of `machine` has yet to answer, in the order asked.
    fn opening(&mut self, machine: Machine) -> &mut VecDeque<Opening> {
        self.opening.entry(machine).or_default()
    }

    /// Whether the daemon of `machine` has yet to answer the open of its thread `id`.
    fn opening_thread(&self, machine: Machine, id: ThreadId) -> bool {
        let asked = |opening: &Opening| matches!(opening, Opening::Thread(asked) if *asked == id);
        self.opening.get(&machine).is_some_and(|opening| opening.iter().any(asked))
    }

    /// Gives each part of the page the rows [`page::share`] decides it gets of what there is to show: the bar, the
    /// `session` row if it has anything to say, the thread's conversation and its request, the new thread's worktree choice, what is said `about` the daemon, the
    /// notice if there is to be one, the `cue` row if it names any key, and the message box. A part given none is not
    /// drawn.
    fn lay_out(&self, app: &App, about: Option<&str>, notice: bool, cue: bool, session: bool) {
        let (width, height) = self.room.size();
        // The refusal's margins.
        let room = usize::from(width).saturating_sub(usize::from(LEFT + RIGHT));
        let refusal = about.map(|about| (about, wrapped(app, about, room)));
        let conversation = match &self.shown {
            Shown::Thread(conversation) => Some(conversation),
            Shown::New(_) => None,
        };
        let inside = self.lane.width().saturating_sub(BLOCK_SIDES);
        // Cut to one line of the box, so that an empty box, which is measured by it, wants one.
        let words = conversation.is_some_and(|conversation| conversation.borrow().takes_words());
        let placeholder = if words { WORDS_PLACEHOLDER } else { PLACEHOLDER };
        self.message.placeholder(cut_end(app, placeholder, usize::from(inside)));
        let typed = self.message.view().measure(u32::from(inside), u32::from(MESSAGE_LINES));
        // A subagent's child takes no message, and its box holds its one row of the bar in the text's place.
        let subagent = self.subagent_parent().is_some();
        let tray = u16::from(!subagent && !self.attached.is_empty() && self.editing().is_none());
        let rows = |count: usize| u16::try_from(count).unwrap_or(u16::MAX);
        // The menu covers what asks, which then neither shows nor answers, as its keys must be seen to act. It does not
        // show while find has the keyboard, as it then takes no key.
        let menu = if self.find.is_open() { 0 } else { self.menu.wants() };
        let wants = page::Wants {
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
            message: match subagent {
                true => 1,
                false => {
                    typed.map_or(1, |(typed, _)| u16::try_from(typed).unwrap_or(MESSAGE_LINES)).clamp(1, MESSAGE_LINES)
                        + tray
                }
            },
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
        // As T3 Code's draft shows its strip under the box, for a new thread with a folder to start in.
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
        // The menu floats on the message box, over what is above it but the bar.
        let composer = if given.message > 0 { given.message + page::BOX_ROWS + given.footer } else { 0 };
        let over = height.saturating_sub(given.bar + composer + strip + below);
        let menu = if composer > 0 && over > menu::AROUND { menu.min(over - menu::AROUND) } else { 0 };
        self.menu_rows.set(menu);
        self.menu.lay_out(app, menu, composer + strip + below);
        // The text keeps the box's one row when it has no more, and the files attached show above it in the next.
        let tray = if given.message > 1 { tray } else { 0 };
        let labels: Vec<String> = self.attached.iter().map(attach::upload_label).collect();
        let labels: Vec<String> = labels.iter().map(|label| format!("[{label}]")).collect();
        self.tray.set_text(cut_end(app, &labels.join(" "), usize::from(inside))).visible(tray > 0);
        // As T3 Code's home shows no composer until it knows where its draft starts, a new thread with no folder yet
        // takes no message.
        self.message.height(given.message - tray).visible(!subagent && !unplaced);
        self.subagent_bar.visible(subagent);
        self.footer.view.height(given.footer).visible(given.footer > 0);
        self.message_box.height(given.message + page::BOX_ROWS + given.footer);
        self.composer.visible(given.message > 0 && !unplaced);
        // A widget hidden loses the keyboard, which the message box has whenever the page has it but while the branch
        // of a worktree is typed, or find is open, or the page is a subagent's child, which takes no message.
        let naming = self.choice.has_keyboard();
        let takes = !naming && !self.find.is_open() && !subagent && !unplaced;
        let keys = self.over.is_none() && self.keys_in().is_none();
        if given.message > 0 && keys && !self.message.is_focused() && takes {
            self.message.focus();
        }
    }

    /// The thread shown, if it is one its daemon has.
    fn shown_id(&self) -> Option<ThreadAt> {
        match &self.shown {
            Shown::Thread(conversation) => Some(At::new(self.on, conversation.borrow().thread().id)),
            Shown::New(_) => None,
        }
    }

    /// The conversation of the thread `id`, if it is the thread shown.
    fn conversation_of(&self, id: ThreadAt) -> Option<Rc<RefCell<Conversation>>> {
        match &self.shown {
            Shown::Thread(conversation) if self.shown_id() == Some(id) => Some(conversation.clone()),
            _ => None,
        }
    }

    /// Whether the new thread shown has yet to be sent its first message, and has a folder to start in.
    fn to_start(&self) -> bool {
        matches!(&self.shown, Shown::New(New { folder, stage: Stage::Typing, .. }) if !folder.is_empty())
    }

    /// Whether the page is a new thread with no folder yet to start in, which takes no message.
    fn unplaced(&self) -> bool {
        matches!(&self.shown, Shown::New(new) if new.folder.is_empty())
    }

    /// What the new thread shown asks over its message box, in T3 Code's words, in `room` columns: what to build in its
    /// project, by its title where that fits, or what to work on without one; or, with no folder yet, nothing while a
    /// machine has yet to list its projects, and else that a project is to be added.
    fn asks(&self, app: &App, room: usize) -> Vec<Span<'static>> {
        let Shown::New(new) = &self.shown else { return Vec::new() };
        let project = self.list.project_in(self.on, &new.folder).map(|project| one_line(app, &project.title));
        let asks = match project {
            _ if self.alone() => "What should we work on?",
            _ if new.folder.is_empty() && self.homing && self.unlisted() => "",
            _ if new.folder.is_empty() => "Add a project to start",
            Some(project) if columns(app, &format!("{BUILD_IN}{project}?")) <= room => {
                return vec![BUILD_IN.into(), project.bold(), "?".into()];
            }
            _ => "What should we build?",
        };
        vec![cut_end(app, asks, room).into()]
    }

    /// Whether the new thread shown has been sent its first message, and the daemon has yet to start it.
    fn starting(&self) -> bool {
        matches!(self.shown, Shown::New(New { stage: Stage::Starting(_), .. }))
    }

    /// Shows `thread`, which the daemon of `machine` has, in place of the thread shown.
    fn show_thread(&mut self, app: &App, machine: Machine, thread: Thread) {
        // A conversation of its own, so that a request of the thread before cannot pass for one of this thread's, nor
        // its answer keys act here before this thread's own moment.
        let reachable = self.following.contains(&At::new(machine, thread.id));
        let children = Children::new(machine, self.machines.clone());
        let conversation =
            Conversation::new(app, &self.room, thread, reachable, children, &self.clicks, self.now.clone());
        self.show_page(app, machine, Shown::Thread(conversation));
    }

    /// Shows `shown`, of `machine`, in place of the thread shown, which stays followed with what was typed for it and
    /// what its page says of that, or which is forgotten if it had yet to start.
    fn show_page(&mut self, app: &App, machine: Machine, shown: Shown) {
        self.homing = false;
        let edited = match &self.shown {
            Shown::Thread(conversation) => conversation.borrow_mut().end_edit(app),
            Shown::New(_) => None,
        };
        let (text, edit) = match edited {
            Some(Editing { message, original, draft }) => {
                (draft, Some(Edit { message, original, typed: self.message.text() }))
            }
            None => (self.message.text(), None),
        };
        let files = std::mem::take(&mut self.attached);
        let typed = Draft { text, files, notes: std::mem::take(&mut self.notes), edit };
        self.body.clear();
        let draft = match &shown {
            Shown::Thread(conversation) => {
                let conversation = conversation.borrow();
                self.body.add(&conversation.view);
                let thread = conversation.thread();
                let kept = |started_by| Draft { text: self.kept_drafts.read(started_by), ..Draft::default() };
                self.drafts.remove(&At::new(machine, thread.id)).or_else(|| thread.started_by.map(kept))
            }
            Shown::New(_) => {
                self.choice.reset();
                self.body.add(&self.hero);
                None
            }
        };
        let left_on = self.on;
        match self.replace_shown(app, machine, shown) {
            Shown::Thread(left) => {
                let left = left.borrow().thread().clone();
                if let Some(started_by) = left.started_by {
                    self.kept_drafts.keep_now(started_by, &typed.text);
                }
                let id = At::new(left_on, left.id);
                let Draft { text, files, notes, edit } = &typed;
                if !text.is_empty() || !files.is_empty() || !notes.is_empty() || edit.is_some() {
                    self.drafts.insert(id, typed);
                }
                self.followed.insert(id, left);
            }
            // A new thread's page goes with nothing to keep it, so the screen keeps what was typed on it.
            Shown::New(new) if !typed.text.is_empty() || !typed.files.is_empty() => {
                let (agent, folder) = (self.new_agent(left_on, &new), new.folder);
                let place = self.place_of(app, left_on, &folder, agent.as_deref());
                let whose = format!("a new thread in {place}, which was not started");
                self.kept.push(Kept { text: typed.text, files: typed.files, whose });
            }
            Shown::New(_) => {}
        }
        let Draft { text, files, notes, edit } = draft.unwrap_or_default();
        self.notes = notes;
        let text = match edit {
            Some(edit) => self.edit_again(app, edit, text),
            None => text,
        };
        self.message.set_text(text);
        self.attached = files;
        self.follow_menu(false);
        self.ask_head();
        self.reveal(app);
        self.follow_delegated(app);
        self.find_waiting(app);
    }

    /// Shows the list in place of the thread, choosing the first thread that asks the user's permission, if another
    /// does, and else the thread shown.
    fn show_list(&mut self, app: &App) {
        let (folder, agent, project) = self.here();
        self.list.choose(&self.list_here(&folder, agent.as_deref(), project));
        self.cover(app, Over::List);
    }

    /// Shares the terminal's columns out as [`frame::share`] decides, among the threads, which show beside the panes
    /// wherever they are behind them, the panes beside them, and the details, each column only if the user has it
    /// showing, and gives each its room. The list is the threads column where that has columns, and else the whole
    /// screen while it has the keyboard. The panes share the middle as [`frame::lay_out`] decides, a companion that
    /// shows alone under the thread's bar and session row, which [`Self::lay_out`] gives it the rest of the rows under.
    /// A companion that does not show keeps its room's rows, and no columns. A dialog leaves what it shows over as it
    /// was, and is fitted to the whole terminal.
    fn frame(&mut self, app: &App) {
        let (width, height) = app.size();
        let listing = self.beneath() == Some(Over::List);
        let (columns, rows) = frame::least(self.panes.tree());
        let together = !self.panes.companions().is_empty() && !self.panes.zoomed() && rows <= height;
        let wants = frame::Wants {
            threads: self.interface.shows(Column::Threads),
            details: self.interface.shows(Column::Details),
            listing,
            panes: together.then_some(columns),
        };
        self.columns = frame::share(width, wants);
        self.laid = frame::lay_out(&self.panes, self.columns.middle, height);
        let beside = self.columns.threads > 0;
        let thread = self.laid.area(Pane::Thread).unwrap_or_default();
        self.room.set(thread.width, height);
        self.fit_lane();
        // Over the companion that covers it, the page holds its bar and its session row, as its lay-out gives them.
        let page_height = if self.thread_covered() { Length::from(thread.height) } else { Length::Auto };
        self.page.grow(0.0).width(thread.width).height(page_height);
        for companion in [Companion::Changes, Companion::Terminal, Companion::Launcher] {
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
        self.popup.view.visible(self.over.is_some_and(Over::pops_up));
        self.list.popup.fit(app, width, height);
    }

    /// The view of `companion`, and its room.
    fn companion_view(&self, companion: Companion) -> (&View, &Room) {
        match companion {
            Companion::Changes => (&self.changes.view, &self.rooms.changes),
            Companion::Terminal => (&self.terminal.view, &self.rooms.terminal),
            Companion::Launcher => (&self.launcher.view, &self.rooms.launcher),
        }
    }

    /// Gives the page's lane its columns, as [`frame::lane`] decides for the thread shown.
    fn fit_lane(&self) {
        let (page, height) = self.room.size();
        let (before, lane) = frame::lane(page, matches!(self.shown, Shown::New(_)));
        self.lane.set(lane, height);
        for view in [&self.find.view, &self.foot, &self.hero] {
            view.margin_edge(Edge::Left, before).width(lane);
        }
    }

    /// What shows under a dialog, or else what has the keyboard: the page, as none, or the view in its place, or the
    /// list.
    fn beneath(&self) -> Option<Over> {
        match self.over {
            Some(over) if over.pops_up() => self.under,
            over => over,
        }
    }

    /// Hides `column` if the user has it showing, and shows it if not, which is kept, and shares the terminal's
    /// columns out again. Where that changes nothing on screen, as on a terminal too narrow for the column, what has
    /// the keyboard says what was done.
    fn toggle_column(&mut self, app: &App, column: Column) {
        let columns = |shared: Columns| match column {
            Column::Threads => shared.threads,
            Column::Details => shared.details,
        };
        let (were, shows) = (columns(self.columns), self.interface.toggle(column));
        self.frame(app);
        let said = (columns(self.columns) == were).then(|| column_said(column, shows));
        // What was said of the column before holds no longer.
        self.notes.retain(|note| *note != column_said(column, !shows));
        match (self.over, said) {
            (Some(Over::List), Some(said)) => self.list.say(said),
            (Some(Over::List), None) => self.list.unsay(),
            (_, Some(said)) => self.note(said),
            (_, None) => {}
        }
        self.draw(app);
    }

    /// Whether the page is on screen: with nothing in its place, under a dialog or not, or beside the list.
    fn page_shows(&self) -> bool {
        match self.beneath() {
            None => true,
            Some(Over::List) => self.columns.threads > 0,
            Some(_) => false,
        }
    }

    /// Draws the threads as they stand, if they show: beside the page, or in its place.
    fn draw_threads(&mut self, app: &App) {
        if self.columns.threads == 0 && self.beneath() != Some(Over::List) {
            return;
        }
        let (folder, agent, project) = self.here();
        let here = self.list_here(&folder, agent.as_deref(), project);
        self.list.draw(app, &here);
    }

    /// Shows `over` in the place of the panes or over them, in the place of the view that shows. The list takes the
    /// keyboard, and the place of the panes only where the threads have no column beside them.
    fn cover(&mut self, app: &App, over: Over) {
        if let Shown::Thread(conversation) = &self.shown {
            conversation.borrow_mut().set_showing(app, false);
        }
        match self.over.replace(over) {
            // A dialog shows over what it was opened from, the list without the keyboard.
            Some(shown) if over.pops_up() && !shown.pops_up() => {
                if shown == Over::List {
                    self.list.hide();
                }
                self.under = Some(shown);
            }
            Some(shown) => self.hide(shown),
            None => {}
        }
        if !over.pops_up()
            && let Some(under) = self.under.take().filter(|under| *under != over)
        {
            self.hide(under);
        }
        app.blur();
        if over == Over::List {
            let (folder, agent, project) = self.here();
            let here = self.list_here(&folder, agent.as_deref(), project);
            self.list.show(&here);
        }
        self.frame(app);
        self.draw_threads(app);
        // The page beside the threads or behind a dialog no longer names its keys.
        if over == Over::List || over.pops_up() {
            self.refresh(app);
        }
        // The companion beside the threads or behind a dialog no longer has the keys.
        self.draw_companions(app);
        match over {
            Over::List => {}
            // The picker is shown, and given the keyboard, once it covers the page.
            Over::Chooser | Over::Branches => {}
            Over::Agents => {
                let (title, agents) = self.agents_of().unwrap_or_default();
                self.agents.show(app, &title, agents);
            }
            Over::Actions | Over::Issues => self.draw_over(app),
            Over::Rewind => {
                if let Shown::Thread(conversation) = &self.shown {
                    self.rewind.show(app, conversation.borrow().thread());
                }
            }
            // The palette and the keys view are shown, and given the keyboard, once they cover the page.
            Over::Search | Over::Keys => {}
            Over::Accounts => {
                self.accounts_on = self.on;
                let accounts = self.offered(self.on).map(|offered| offered.accounts.clone()).unwrap_or_default();
                let machine = self.machine_named(app, self.on);
                self.accounts.show(app, accounts, machine);
            }
            Over::Schedules => {
                self.schedules_here();
                self.schedules.show();
                self.draw_over(app);
            }
            Over::Machines => {
                self.machines_page.show();
                self.draw_over(app);
            }
            Over::Writer => {
                self.writer_on = self.on;
                let offered = self.offered(self.on);
                let told = offered.and_then(|offered| offered.writer.clone());
                let accounts = offered.map(|offered| offered.accounts.clone()).unwrap_or_default();
                if let Some((writer, _)) = &told
                    && self.up(self.on)
                {
                    (self.send)(self.on, ClientMessage::Models { agent: writer.agent.clone() });
                }
                let machine = self.machine_named(app, self.on);
                self.writer.show(app, told, accounts, machine);
            }
            Over::Settings => {
                self.settings_view.show();
                self.draw_over(app);
            }
        }
    }

    /// Shows Settings over the page or the list, whichever has the keyboard, on its sections, and opens `at` if given.
    fn open_settings(&mut self, app: &App, at: Option<Section>) {
        self.settings_from_list = self.over == Some(Over::List);
        self.settings_view.open(at.unwrap_or(Section::General));
        self.cover(app, Over::Settings);
        if let Some(section) = at {
            let chosen = self.settings_view.enter(section);
            self.settings_chose(app, chosen);
        }
    }

    /// Shows Settings again as they were left, over what they were opened from, from one of the views apart they
    /// reach.
    fn back_to_settings(&mut self, app: &App) {
        // The archive shows in the list, which goes with it when Settings were opened over the page.
        if self.over == Some(Over::List) && !self.settings_from_list {
            self.reveal(app);
        }
        self.cover(app, Over::Settings);
    }

    /// Shows Settings at Projects, on the project `id`, with what its new threads start on, as T3 Code's project menu
    /// opens its project settings.
    fn project_settings(&mut self, app: &App, id: ProjectAt) {
        self.open_settings(app, Some(Section::Projects));
        self.settings_view.choose(Act::Project(id));
        self.settings_act(app, Act::Project(id));
    }

    /// Acts on `key` while Settings show, and says whether it did, as they do every key.
    fn settings_key(&mut self, app: &App, key: &KeyEvent, back: bool) -> bool {
        let chosen = self.settings_view.key(key, back);
        self.settings_chose(app, chosen);
        true
    }

    /// Does what the user chose in Settings, if anything.
    fn settings_chose(&mut self, app: &App, chosen: Option<settings::Chosen>) {
        match chosen {
            Some(settings::Chosen::Close) if self.settings_from_list => self.show_list(app),
            Some(settings::Chosen::Close) => self.reveal(app),
            Some(settings::Chosen::Show(apart)) => self.show_apart(app, apart),
            Some(settings::Chosen::Act(act)) => self.settings_act(app, act),
            None => self.draw_over(app),
        }
    }

    /// Shows the view apart that a section of Settings shows in, in Settings' place, from which escape comes back.
    fn show_apart(&mut self, app: &App, apart: Apart) {
        match apart {
            Apart::Keys => self.show_search(app, Over::Keys),
            Apart::Schedules => self.cover(app, Over::Schedules),
            Apart::Linear => self.show_issues(app, Issues::show_key),
            Apart::Machines => {
                let asked = self.machines_page.open();
                self.cover(app, Over::Machines);
                self.machines_chose(app, asked);
            }
            Apart::Archived => {
                self.show_list(app);
                self.list.show_archived();
                self.list_changed(app);
            }
        }
    }

    /// Does what a choice in Settings does: takes the colors the interface follows, the way of telling the user of
    /// threads that want them, or the mode new threads start in, sent to the daemon of the page shown, or shows the view of the choice in Settings' place.
    fn settings_act(&mut self, app: &App, act: Act) {
        match act {
            Act::Notify(mode) => {
                if let Some(refused) = self.notifications.choose(app, mode) {
                    self.settings_view.tell(refused);
                }
            }
            Act::Mode(mode) => {
                let on = self.on;
                if self.up(on) && (self.send)(on, ClientMessage::SetDefaultMode { mode }) {
                    self.offered.entry(on).or_default().default_mode = mode;
                } else {
                    self.settings_view.tell("Not changed, as the daemon could not be reached.");
                }
            }
            Act::Theme(choice) => {
                self.look.choose(app, choice);
                self.retheme(app);
            }
            Act::Accounts => self.cover(app, Over::Accounts),
            Act::Writer => self.cover(app, Over::Writer),
            Act::Project(project) => self.show_defaults(app, project),
        }
        self.draw_over(app);
    }

    /// The name of `machine`, for a view that acts on it alone to say so, where the interface links to more than one.
    fn machine_named(&self, app: &App, machine: Machine) -> Option<String> {
        self.machines.several().then(|| one_line(app, self.machines.name(machine)))
    }

    /// What Settings' choices show: what the interface and the daemon of the page shown hold now, and every project.
    fn settings_held(&self, app: &App) -> settings::Held {
        let offered = self.offered(self.on);
        let projects = self.machines.all().flat_map(|machine| {
            let on = self.machine_named(app, machine).map(|name| format!(" on {name}"));
            let projects = self.list.on(machine).projects().into_iter();
            projects.map(move |project| {
                let name = format!("{}{}", one_line(app, &project.title), on.as_deref().unwrap_or_default());
                (At::new(machine, project.id), name, project.defaults)
            })
        });
        settings::Held {
            machine: self.machine_named(app, self.on),
            theme: self.look.choice(),
            themes: self.look.offered(),
            notify: self.notifications.mode(),
            accounts: offered.map(|offered| offered.accounts.clone()).unwrap_or_default(),
            writer: offered.and_then(|offered| offered.writer.as_ref()).map(|(writer, _)| writer.clone()),
            mode: offered.map(|offered| offered.default_mode).unwrap_or_default(),
            projects: projects.collect(),
        }
    }

    /// Shows the issues view, as `show` shows it, of the page's machine, giving the daemon what it asks.
    fn show_issues(&mut self, app: &App, show: fn(&mut Issues) -> issues::Asked) {
        // As the scheduled tasks view does, so that nothing of another machine's shows or is acted on here.
        if std::mem::replace(&mut self.issues_on, self.on) != self.on {
            self.issues.forget();
        }
        let asked = show(&mut self.issues);
        self.cover(app, Over::Issues);
        self.issues_asked(app, Some(asked));
    }

    /// Acts on `key` while the machines page is shown, and says whether it did, as it does every key: what it asks
    /// goes to this machine's daemon, and escape goes back to Settings.
    fn machines_key(&mut self, app: &App, key: &KeyEvent) -> bool {
        let chosen = self.machines_page.key(key);
        self.machines_chose(app, chosen);
        true
    }

    /// Acts on what the user chose on the machines page, if anything.
    fn machines_chose(&mut self, app: &App, chosen: Option<machines_page::Chosen>) {
        match chosen {
            Some(machines_page::Chosen::Back) => self.back_to_settings(app),
            Some(machines_page::Chosen::Ask(asks)) => {
                self.machines_ask(asks);
                self.draw_over(app);
            }
            None => self.draw_over(app),
        }
    }

    /// Asks this machine's daemon each of `asks`, numbered, for the machines page.
    fn machines_ask(&mut self, asks: Vec<(u64, MachinesRequest)>) {
        for (request, asked) in asks {
            self.reach.ask(request, asked);
        }
    }

    /// Hands the machines page what this machine's daemon answered it.
    fn machines_answered(&mut self, app: &App, answered: Answered) {
        self.machines_page.answered(app, answered);
        if self.over == Some(Over::Machines) {
            self.draw_over(app);
        }
    }

    /// Takes the other members of the group, `members`, where the group dials this machine, `dialed_at`, and its codes
    /// yet to be used, `codes`, as the daemon lists them now: each member newly added, switched on, or dialable is
    /// linked to as one whose link has dropped is, and each removed, switched off, or no longer dialable is let go of.
    /// A machine whose daemon refused this one's link is linked to again, as the change may be its learning that this
    /// one is a member.
    fn machines_listed(&mut self, app: &App, members: &[Member], dialed_at: &[SocketAddr], codes: &[UnusedCode]) {
        let mut machines = self.machines.clone();
        let Changed { came, went } = machines.pair_with(machine::linked_to(members));
        for (machine, _) in went {
            self.forget_machine(app, machine, &machines);
        }
        self.machines = machines;
        self.list.set_machines(self.machines.clone());
        if let Shown::Thread(conversation) = &self.shown {
            conversation.borrow_mut().set_children(app, self.children());
        }
        let refused = self.machines.all().filter(|machine| {
            *machine != Machine::HERE && self.disconnected.get(machine).is_some_and(|down| !down.retrying)
        });
        let refused: Vec<_> = refused.map(|machine| (machine, self.machines.name(machine).to_owned())).collect();
        for (machine, name) in came.into_iter().chain(refused) {
            self.reach.link(machine, &name);
        }
        if let Some(machines_page::Chosen::Ask(asks)) =
            self.machines_page.listed(members.to_vec(), dialed_at.to_vec(), codes.to_vec())
        {
            self.machines_ask(asks);
        }
        self.redraw(app);
    }

    /// Lets go of everything the screen holds of `machine`, which this one no longer reaches, ending its link first,
    /// as T3 Code forgets the pairing and the cached threads of an environment removed. What was typed for it, sent or
    /// not, that its daemon never showed it took is kept, as it is of a thread a daemon no longer has. A page of it
    /// gives way to T3 Code's home among the machines left, `after`, and the machines page or the list, if either
    /// showed over it, shows again.
    fn forget_machine(&mut self, app: &App, machine: Machine, after: &Machines) {
        self.reach.unlink(machine);
        let why = format!("this machine no longer reaches {}", one_line(app, self.machines.name(machine)));
        self.disconnect(app, machine, Disconnected { reason: why.clone(), retrying: false });
        let mut held: Vec<ThreadAt> = self.followed.keys().copied().filter(|id| id.machine == machine).collect();
        held.sort_by_key(|id| id.id.0);
        held.extend(self.shown_id().filter(|id| id.machine == machine));
        for id in held {
            self.let_go(app, id, why.clone());
        }
        self.list.forget(app, machine, after.clone(), self.shown_id());
        if self.on == machine {
            let over = self.over;
            let (named, carried) = match &self.shown {
                Shown::New(new) => (new.named.clone(), new.carried.clone()),
                Shown::Thread(_) => (None, None),
            };
            self.show_home(app, None, named, carried);
            self.find_home(app);
            match over {
                Some(Over::Machines) => self.cover(app, Over::Machines),
                Some(Over::List) => self.show_list(app),
                _ => {}
            }
        }
        self.disconnected.remove(&machine);
        self.offered.remove(&machine);
        self.opening.remove(&machine);
        self.schedules_of.remove(&machine);
        self.wanted.take_if(|id| id.machine == machine);
        self.recalled.take_if(|(id, _)| id.machine == machine);
        self.find_after.take_if(|(id, ..)| id.machine == machine);
        self.rewinding.retain(|(id, _), (_, timer)| {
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

    /// Acts on `key` while the writer is shown, and says whether it did, as it does every key: a choice goes to the
    /// daemon at once, asking which models a provider newly chosen offers, and escape goes back to Settings.
    fn writer_key(&mut self, app: &App, key: &KeyEvent) -> bool {
        let (agent, on) = (self.writer.agent(), self.writer_on);
        match self.writer.key(app, key) {
            Some(Wrote::Chose(writer)) if self.up(on) => {
                if agent.as_ref() != Some(&writer.agent) {
                    (self.send)(on, ClientMessage::Models { agent: writer.agent.clone() });
                }
                (self.send)(on, ClientMessage::SetWriter { writer });
            }
            Some(Wrote::Chose(_)) => {}
            Some(Wrote::Back) => self.back_to_settings(app),
            None => {}
        }
        true
    }

    /// What the thread shown runs on and its agent, if the chooser can show for it: if its agent takes the user's
    /// choice of what it runs on, the thread is not starting, and the daemon can be asked.
    fn choosing(&self) -> Option<(Selection, String)> {
        let chooses = self.reachable() && !self.starting();
        Some((self.selection().filter(|_| chooses)?, self.shown_agent()?))
    }

    /// Shows the model picker over the page, if the chooser can show: the models of the thread's agent, or, for a
    /// thread that has not started, of every agent that takes the choice, as T3 Code offers every provider until a
    /// thread starts; with its cursor on how hard the model reasons if `effort`.
    fn show_models(&mut self, app: &App, effort: bool) {
        let Some((selection, agent)) = self.choosing() else { return };
        let (agents, reported) = match &self.shown {
            Shown::Thread(conversation) => {
                let reported = conversation.borrow().thread().settings.model.as_deref().map(str::to_owned);
                (vec![agent.clone()], reported)
            }
            Shown::New(_) => {
                let offered = self.offered(self.on).map(|offered| offered.offered_to_choose(Some(&agent)));
                (offered.unwrap_or_default(), None)
            }
        };
        self.defaults_of = None;
        self.cover_with_chooser(app, Choosing::Model { agents, agent, selection, reported, effort });
    }

    /// Shows the permission modes and Plan over the page, if the chooser can show.
    fn show_modes(&mut self, app: &App) {
        let Some((selection, agent)) = self.choosing() else { return };
        self.defaults_of = None;
        self.cover_with_chooser(app, Choosing::Mode { agent, selection });
    }

    /// Shows the chooser in Settings' place, on what the new threads of the project `id` start on, if its daemon can
    /// be told.
    fn show_defaults(&mut self, app: &App, id: ProjectAt) {
        let Some(project) = self.list.on(id.machine).project(id.id).filter(|_| self.up(id.machine)) else { return };
        let defaults = project.defaults.clone();
        let title = self.list.project_named(app, id).map(|(title, on)| format!("{title}{on}")).unwrap_or_default();
        let offered = self.offered(id.machine);
        let own = defaults.model.as_ref().map(|model| model.agent.as_str());
        let agents = offered.map(|offered| offered.offered_to_choose(own)).unwrap_or_default();
        let mode = offered.map(|offered| offered.default_mode).unwrap_or_default();
        self.defaults_of = Some(id);
        self.cover_with_chooser(app, Choosing::Defaults { title, agents, defaults, mode });
    }

    /// The machine whose daemon the chooser chooses on: the one of the project whose defaults it shows, or else the
    /// page's.
    fn chooser_on(&self) -> Machine {
        self.defaults_of.map_or(self.on, |project| project.machine)
    }

    /// Shows the chooser on `choosing`, asking the daemon of its machine which models each agent it offers lists.
    fn cover_with_chooser(&mut self, app: &App, choosing: Choosing) {
        let on = self.chooser_on();
        self.cover(app, Over::Chooser);
        let offered = self.offered(on);
        let remembered = offered.map(|offered| offered.remembered.clone()).unwrap_or_default();
        let names = offered.map(Offered::names).unwrap_or_default();
        self.chooser.show(app, choosing, remembered, names);
        for agent in self.chooser.agents().to_vec() {
            (self.send)(on, ClientMessage::Models { agent });
        }
    }

    /// Shows the Git actions of the folder of the thread shown over the page, asking the daemon where the folder
    /// stands, if a thread the daemon has shows and the daemon can be asked.
    fn show_actions(&mut self, app: &App) {
        if let Some(thread) = self.shown_id().filter(|_| self.reachable()) {
            let request = self.actions.show(thread);
            if !(self.send)(thread.machine, ClientMessage::GitStatus { thread: thread.id, request }) {
                self.actions.unanswered(DROPPED);
            }
            self.cover(app, Over::Actions);
        }
    }

    /// The agent of the thread shown, once the daemon has said which a new thread starts on.
    fn shown_agent(&self) -> Option<String> {
        match &self.shown {
            Shown::Thread(conversation) => Some(conversation.borrow().thread().agent.clone()),
            Shown::New(new) => self.new_agent(self.on, new),
        }
    }

    /// Acts on `key` while the chooser is shown, and says whether it did, as it does every key.
    fn chooser_key(&mut self, app: &App, key: &KeyEvent, back: bool) -> bool {
        match self.chooser.key(app, key, back) {
            Some(Chose::Took { agent, selection, part }) => {
                self.take_choice(agent, selection, part);
                self.reveal(app);
            }
            Some(Chose::Picked { agent, selection }) => {
                self.take_choice(agent, selection, Part::Model);
                self.refresh(app);
            }
            Some(Chose::Machine(machine)) => {
                self.reveal(app);
                if let Some((machine, folder)) = self.run_on().into_iter().find(|(listed, _)| *listed == machine) {
                    self.move_new(app, machine, folder);
                }
            }
            Some(Chose::Worktree(worktree)) => {
                self.reveal(app);
                if self.choice.is_on() != worktree && self.works(app, Command::Worktree) {
                    self.run(app, Command::Worktree);
                }
            }
            Some(Chose::Back) if self.defaults_of.take().is_some() => self.back_to_settings(app),
            Some(Chose::Back) => self.reveal(app),
            Some(Chose::Defaults(defaults)) => {
                let project = self.defaults_of.expect("the chooser sets defaults only of the project it shows");
                if (self.send)(project.machine, ClientMessage::SetProjectDefaults { project: project.id, defaults }) {
                    self.opening(project.machine).push_back(Opening::SetDefaults);
                }
            }
            None => {}
        }
        true
    }

    /// Holds `selection`, on `agent`, as what the thread shown runs on from its next message: of a thread yet to
    /// start, only the `part` of it the user chose.
    fn take_choice(&mut self, agent: String, selection: Selection, part: Part) {
        match (&mut self.shown, part) {
            (Shown::Thread(conversation), _) => {
                let thread = conversation.borrow().thread().id;
                self.chosen.insert(At::new(self.on, thread), selection);
            }
            (Shown::New(new), Part::Mode) => new.mode = Some(selection.mode),
            (Shown::New(new), Part::Plan) => new.plan = Some(selection.plan),
            (Shown::New(new), Part::Model) => (new.named, new.choice) = (Some(agent), Some(Box::new(selection))),
        }
    }

    /// What a message sent now from the page shown would run on, if the thread's agent takes the user's choice: what
    /// the user chose here, or else what the last message waiting was sent to run on, or else what the thread holds,
    /// as the daemon hands each its turn in order; or, for a new thread, what it starts on.
    fn selection(&self) -> Option<Selection> {
        match &self.shown {
            Shown::Thread(conversation) => {
                let conversation = conversation.borrow();
                let thread = conversation.thread();
                let waiting = thread.waiting.iter().rev().find_map(|waiting| waiting.selection.as_ref());
                let held = thread.selection.as_ref()?;
                Some(self.chosen.get(&At::new(self.on, thread.id)).or(waiting).unwrap_or(held).clone())
            }
            Shown::New(new) => {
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

    /// What the daemon of `machine` offers to run threads on, once it has said.
    fn offered(&self, machine: Machine) -> Option<&Offered> {
        self.offered.get(&machine)
    }

    /// Asks the daemon of the page shown, once, for the models of the page's agent if it takes the user's choice, so
    /// that the session row can name the options of the model it runs on as they are listed. Only the agent shown is
    /// asked, as the chooser asks only when it opens, since a provider may start its program to list them.
    fn ask_shown_models(&mut self) {
        let Some(agent) = self.shown_agent() else { return };
        let Some(offered) = self.offered.get_mut(&self.on) else { return };
        if !offered.choosing.contains(&agent) || offered.models.contains_key(&agent) {
            return;
        }
        if (self.send)(self.on, ClientMessage::Models { agent: agent.clone() }) {
            offered.models.insert(agent, None);
        }
    }

    /// The agent the new thread `new`, on `machine`, starts on, once its daemon has said which agents there are, in
    /// T3 Code's order: the one the user named for it; the agent of its project's own default model; the agent of the
    /// page it was asked for from; the agent last used; and the daemon's first.
    fn new_agent(&self, machine: Machine, new: &New) -> Option<String> {
        let offered = self.offered(machine);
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

    /// What a new thread on `machine` on `agent` in `folder` starts on with nothing chosen for it, if the agent takes
    /// the user's choice, in T3 Code's order: the model and options of its project's own default, if it is on the
    /// agent; what the thread it was asked from runs on, as `carried`; and what the daemon remembers of the user's
    /// choices on the agent. It starts in its project's own mode, or else the mode for new threads, and keeps Plan as
    /// it is carried.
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
        let remembered = || offered.remembered.get(agent).map(Remembered::selection);
        let started = own.or_else(|| carried.cloned()).or_else(remembered).unwrap_or_default();
        let plan = carried.is_some_and(|carried| carried.plan);
        Some(Selection { mode: mode.unwrap_or(offered.default_mode), plan, ..started })
    }

    /// What the project of `folder` on `machine` says its new threads start on, if the list has it.
    fn project_defaults(&self, machine: Machine, folder: &str) -> Defaults {
        self.list.project_in(machine, folder).map(|project| project.defaults.clone()).unwrap_or_default()
    }

    /// Takes `accounts` as what the daemon of `machine` now has, handing them to the accounts view if it shows that
    /// machine's.
    fn accounts_listed(&mut self, app: &App, machine: Machine, accounts: &[Account]) {
        self.offered.entry(machine).or_default().accounts = accounts.to_vec();
        if machine == self.accounts_on {
            self.accounts.listed(app, accounts.to_vec());
        }
        if machine == self.writer_on {
            self.writer.accounts(accounts.to_vec());
            if self.over == Some(Over::Writer) {
                self.writer.draw(app);
            }
        }
    }

    /// Acts on `key` while the accounts show, and says whether it did, as it does every key: a change chosen goes to
    /// the daemon, if it can be told, and escape goes back to Settings.
    fn accounts_key(&mut self, app: &App, key: &KeyEvent, back: bool) -> bool {
        match self.accounts.key(app, key, back) {
            Some(accounts::Chosen::Change(change)) => {
                let on = self.accounts_on;
                if self.up(on) && (self.send)(on, ClientMessage::ChangeAccount { change }) {
                    self.opening(on).push_back(Opening::ChangeAccount);
                } else {
                    self.accounts.tell(app, DROPPED);
                    self.accounts.draw(app);
                }
            }
            Some(accounts::Chosen::Back) => self.back_to_settings(app),
            None => {}
        }
        true
    }

    /// Acts on `key` while the agents of the thread shown show, and says whether it did, as it does every key: enter
    /// opens the thread chosen, x stops it, if it runs and the daemon can be told, and escape goes back.
    /// Whether ctrl+e may show T3 Code's question to rewind the thread shown: the daemon can be asked, no turn runs, as
    /// T3 Code offers it only then, and the thread has a message of the user's that opened a turn.
    fn rewinds(&self) -> bool {
        let Shown::Thread(conversation) = &self.shown else { return false };
        let conversation = conversation.borrow();
        let thread = conversation.thread();
        let idle = thread.running_turn.is_none() && thread.waiting.is_empty();
        // As T3 Code rewinds no subagent's child, whose conversation is its provider's.
        let own = self.subagent_parent().is_none();
        self.reachable() && idle && own && !Rewind::messages(thread).is_empty() && !self.rewinding_shown()
    }

    /// Whether a rewind asked here of the thread shown has yet to be answered, while which T3 Code's composer takes no
    /// message and starts no other rewind.
    fn rewinding_shown(&self) -> bool {
        self.shown_id().is_some_and(|shown| self.rewinding.keys().any(|(thread, _)| *thread == shown))
    }

    /// Acts on `key` while the question to rewind the thread shown shows, and says whether it did, as it does every
    /// key: a rewind chosen is asked of the daemon, and the thread shows again.
    fn rewind_key(&mut self, app: &App, key: &KeyEvent, back: bool) -> bool {
        match self.rewind.key(app, key, back) {
            Some(rewind::Chosen::Rewind { thread, message, files, prompt }) => {
                if self.reachable() && (self.send)(self.on, ClientMessage::Rewind { thread, message, files }) {
                    let id = At::new(self.on, thread);
                    let late = app.set_timeout(REWIND_WITHIN, move |cx| {
                        let _ = cx.app().proxy().send(RewindLate(id, message));
                    });
                    self.rewinding.insert((id, message), (prompt, late));
                }
                self.reveal(app);
            }
            Some(rewind::Chosen::Back) => self.reveal(app),
            None => {}
        }
        true
    }

    /// Says why the subagent of the task `task` of the thread `id` was not stopped, `reason`, as the daemon says: in
    /// the agents' view, if it shows that thread's, and else on the thread's page.
    fn not_stopped(&mut self, app: &App, id: ThreadAt, task: u32, reason: &str) {
        if self.over == Some(Over::Agents) && self.shown_id() == Some(id) {
            self.agents.not_stopped(task, reason);
            self.draw_over(app);
        } else {
            self.tell(id, &agents::not_stopped(reason));
        }
    }

    /// Takes it that the thread `id` was rewound to before `message`, as the daemon says, or not, for `refused`: the
    /// prompt of a rewind asked here goes back to the thread's box below what it holds, as T3 Code puts it back, or
    /// the page says why not.
    fn rewound(&mut self, app: &App, id: ThreadAt, message: ItemId, refused: Option<&str>) {
        let Some((prompt, late)) = self.rewinding.remove(&(id, message)) else { return };
        app.cancel_timer(late);
        match refused {
            Some(reason) => self.tell(id, &format!("Not rewound: {}", shown_reason(app, reason))),
            None => {
                let held = self.box_text(Some(id));
                let text = if held.is_empty() { prompt } else { format!("{held}\n\n{prompt}") };
                match self.shown_id() == Some(id) {
                    true => {
                        self.message.set_text(text);
                        self.follow_menu(false);
                    }
                    false => self.drafts.entry(id).or_default().text = text,
                }
            }
        }
        self.refresh(app);
    }

    /// Gives up waiting on the rewind of the thread `id` to before `message`, if it is still waited on, as T3 Code
    /// gives up on one: the thread takes messages again, and the page says why.
    fn rewind_late(&mut self, app: &App, id: ThreadAt, message: ItemId) {
        if self.rewinding.remove(&(id, message)).is_some() {
            self.tell(id, REWIND_LATE);
            self.refresh(app);
        }
    }

    /// Gives the scheduled tasks view the tasks of the page's machine, as Linear's view acts there, asking its daemon to
    /// tell them the first time: it tells of each change from then on.
    fn schedules_here(&mut self) {
        let on = self.on;
        if !self.schedules_of.contains_key(&on) && self.reachable() && (self.send)(on, ClientMessage::Schedules) {
            self.schedules_of.insert(on, None);
        }
        if self.schedules_on != on {
            self.schedules_on = on;
            match self.schedules_of.get(&on).cloned().flatten() {
                Some((tasks, zone)) => self.schedules.listed(tasks, &zone),
                None => self.schedules.forget(),
            }
        }
    }

    /// Acts on `key` while the scheduled tasks show, and says whether the view took it: a key it does not take goes on
    /// to the field of a new task being typed in. Each act the view asks for is sent to the daemon.
    fn schedules_key(&mut self, app: &App, key: &KeyEvent) -> bool {
        if self.schedules.passes(key) {
            return false;
        }
        let on = self.schedules_on;
        let (projects, here) = (self.list.on(on).projects(), self.here().2.map(|project| project.id));
        let now = (self.now)().saturating_mul(1_000);
        match self.schedules.key(app, key, &projects, here, now, self.reachable()) {
            Some(schedules::Chosen::Back) => {
                self.back_to_settings(app);
                return true;
            }
            Some(schedules::Chosen::Act(act)) => {
                let request = self.schedules.request(Schedules::not_done(&act));
                let adding = matches!(act, ScheduleAct::Add { .. });
                if !(self.send)(on, ClientMessage::Schedule { request, act }) {
                    self.schedules.unsent(request);
                } else if adding {
                    self.schedules.adding_as(request);
                }
            }
            None => {}
        }
        self.draw_over(app);
        true
    }

    fn agents_key(&mut self, app: &App, key: &KeyEvent, back: bool) -> bool {
        match self.agents.key(key, back) {
            Some(agents::Chosen::Open(thread)) => self.open(app, thread),
            Some(agents::Chosen::Stop(thread)) if self.up(thread.machine) => {
                (self.send)(thread.machine, ClientMessage::Stop { thread: thread.id });
                self.draw_over(app);
            }
            Some(agents::Chosen::StopSubagent(task)) => {
                let sent = self.shown_id().is_some_and(|thread| {
                    self.up(thread.machine)
                        && (self.send)(thread.machine, ClientMessage::StopSubagent { thread: thread.id, task })
                });
                if !sent {
                    self.agents.not_stopped(task, "The daemon cannot be reached.");
                }
                self.draw_over(app);
            }
            Some(agents::Chosen::Back) => self.reveal(app),
            _ => self.draw_over(app),
        }
        true
    }

    /// Acts on `key` while the Git actions of the thread's folder show, and says whether the view took it: a key it
    /// does not take goes on to the commit message being typed. Each action the view asks for is sent to the daemon.
    fn actions_key(&mut self, app: &App, key: &KeyEvent, back: bool) -> bool {
        let (took, asked) = self.actions.key(app, key, self.reachable(), back);
        match asked {
            Some(actions::Asked::Back) => {
                self.reveal(app);
                return true;
            }
            Some(actions::Asked::Act { request, act }) => {
                if let Some(thread) = self.actions.thread()
                    && !(self.send)(thread.machine, ClientMessage::GitAct { thread: thread.id, request, act })
                {
                    self.actions.unanswered(DROPPED);
                }
            }
            None => {}
        }
        self.draw_over(app);
        took
    }

    /// A new thread in `folder`, asked for from the page shown, which is on `agent`: as T3 Code carries the model, its
    /// options, and Plan of the thread shown into a new thread on the same agent.
    fn new_from_here(&self, machine: Machine, agent: Option<String>, folder: String) -> New {
        // Another machine's daemon may not run the agent, and a new thread there then falls back as any does.
        let offered = |agent: &String| self.offered(machine).is_some_and(|offered| offered.agent_names.contains(agent));
        let agent = agent.filter(|agent| machine == self.on || offered(agent));
        let carried = self.selection().filter(|_| agent.is_some() && agent == self.shown_agent());
        New::carried(agent, carried, folder)
    }

    /// Acts on `key` while the issues show, as the view takes every key but the app's own.
    fn issues_key(&mut self, app: &App, key: &KeyEvent, back: bool) -> bool {
        let (thread, linked, project) = self.issues_here();
        let project = project.as_ref().map(|(id, title)| (*id, title.as_str()));
        let asked = self.issues.key(key, &issues::Here { thread, linked: &linked, project }, self.reachable(), back);
        self.issues_asked(app, asked);
        true
    }

    /// Does what the issues asked, and draws them if they still show.
    fn issues_asked(&mut self, app: &App, asked: Option<issues::Asked>) {
        match asked {
            Some(issues::Asked::Back) if self.issues.shows_key() => return self.back_to_settings(app),
            Some(issues::Asked::Back) => return self.reveal(app),
            Some(issues::Asked::Ask { request, ask }) => {
                if !(self.send)(self.issues_on, ClientMessage::Linear { request, ask }) {
                    self.issues.unanswered(DROPPED);
                }
            }
            Some(issues::Asked::Start { project, text }) => {
                let on = self.issues_on;
                if let Some(folder) = self.list.on(on).project(project).map(|project| project.folder.clone()) {
                    let (_, agent, _) = self.here();
                    let new = self.new_from_here(on, agent, folder);
                    self.show_page(app, on, Shown::New(new));
                    self.message.set_text(&text);
                    return self.follow_box(app, false);
                }
            }
            None => {}
        }
        if self.over == Some(Over::Issues) {
            self.draw_over(app);
        }
    }

    /// Takes what the daemon answered to the issues' request numbered `request`.
    fn linear_said(&mut self, app: &App, request: u64, answer: &lithium_protocol::LinearAnswer) {
        let asked = self.issues.answered(request, answer);
        self.issues_asked(app, asked);
    }

    /// The thread shown, if the daemon has it, with the issues linked to it, and the project of the page, by its id
    /// and title, for the issues.
    fn issues_here(&self) -> (Option<ThreadId>, Vec<lithium_protocol::IssueLink>, Option<(ProjectId, String)>) {
        let (folder, _, project) = self.here();
        let project = project.map(|project| project.id);
        let project = project.or_else(|| self.list.project_in(self.on, &folder).map(|project| project.id));
        let project = project.and_then(|id| self.list.on(self.on).project(id));
        let project = project.map(|project| (project.id, project.title.clone()));
        let linked = match &self.shown {
            Shown::Thread(conversation) => conversation.borrow().thread().issues.clone(),
            Shown::New(_) => Vec::new(),
        };
        (self.shown_id().map(|shown| shown.id), linked, project)
    }

    /// Hands the Git actions what the daemon said, by `taking`, which says whether an action ended, after which the
    /// folder is read again, and draws them if they show.
    fn git_said(&mut self, app: &App, taking: impl FnOnce(&mut Actions) -> bool) {
        if taking(&mut self.actions)
            && self.reachable()
            && let Some(thread) = self.actions.thread()
        {
            let request = self.actions.reading();
            if !(self.send)(thread.machine, ClientMessage::GitStatus { thread: thread.id, request }) {
                self.actions.unanswered(DROPPED);
            }
        }
        if self.over == Some(Over::Actions) {
            self.draw_over(app);
        }
    }

    /// The title of the thread shown, and its agents, for the agents' view and the details, as T3 Code's lineage lists
    /// them: the thread it was delegated from, while the daemon has it, and then its children, each the child of the
    /// tasks it delegated or of its agent's subagents, one row however many tasks it ran, standing as the latest of
    /// them, newest first.
    fn agents_of(&self) -> Option<(String, Lineage)> {
        let Shown::Thread(conversation) = &self.shown else { return None };
        let conversation = conversation.borrow();
        let thread = conversation.thread();
        let parent = thread.delegated_from.as_ref().and_then(|from| {
            let summary = self.list.summary(At::new(self.on, from.thread))?;
            let (title, runs_on) = (summary.title.clone(), summary.agent.clone());
            let (thread, task, ran) = (Some(At::new(self.on, from.thread)), None, None);
            let (state, stops, subagent) = ("parent", false, false);
            Some(Agent { thread, task, state, stops, subagent, title, runs_on, ran })
        });
        // A child stands as its latest task, in the place of its first.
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
            let model = task.selection.as_ref().and_then(|selection| selection.model.as_ref());
            let mut runs_on = format!("{} · {}", task.agent, model.map_or("default", |model| model.name.as_str()));
            if let Some(machine) = &task.machine {
                runs_on = format!("{runs_on} · on {machine}");
            }
            let (stops, subagent, title) = (runs, task.is_native(), task.title.clone());
            Agent { thread: at, task: Some(task.id), state, stops, subagent, title, runs_on, ran: task.ran_for(now) }
        });
        Some((thread.title().into_owned(), Lineage::new(parent.into_iter().collect(), children.collect())))
    }

    /// Where the children of the tasks of a thread of the machine of the page shown are.
    fn children(&self) -> Children {
        Children::new(self.on, self.machines.clone())
    }

    /// The thread the thread shown is the child of a subagent of, which its provider runs and which takes no message,
    /// if it is one.
    fn subagent_parent(&self) -> Option<ThreadAt> {
        let Shown::Thread(conversation) = &self.shown else { return None };
        let from = conversation.borrow().thread().delegated_from.clone()?;
        from.native.then(|| At::new(self.on, from.thread))
    }

    /// Whether the thread shown was delegated from another, or has delegated a task, so that its agents' view has
    /// something to show.
    fn has_agents(&self) -> bool {
        let Shown::Thread(conversation) = &self.shown else { return false };
        let conversation = conversation.borrow();
        let thread = conversation.thread();
        thread.delegated_from.is_some() || !thread.tasks.is_empty()
    }

    /// The title `thread` shows by in its bar: its own, and for a child thread, after it, the thread it was delegated
    /// from, while the daemon has it.
    fn titled(&self, thread: &Thread) -> String {
        let parent = thread.delegated_from.as_ref().and_then(|from| self.list.summary(At::new(self.on, from.thread)));
        match parent {
            Some(parent) if !parent.title.is_empty() => format!("{} · for {}", thread.title(), parent.title),
            _ => thread.title().into_owned(),
        }
    }

    /// Follows each thread under the one shown, the child of each task it delegated that has yet to end, and theirs,
    /// asking the daemon to open each the connection does not follow yet; and has the thread's page ask what each
    /// asks, in the order of the tasks, the nearest first.
    fn follow_delegated(&mut self, app: &App) {
        let Shown::Thread(conversation) = &self.shown else { return };
        let conversation = conversation.clone();
        let unended = |thread: &Thread| -> Vec<ThreadId> {
            // A child on another machine asks there, where its machine's threads show.
            let here = |task: &&Task| task.ended.is_none() && task.machine.is_none();
            thread.tasks.iter().filter(here).map(|task| task.child).collect()
        };
        let mut under: VecDeque<ThreadId> = unended(conversation.borrow().thread()).into();
        let (mut delegated, mut unopened) = (Vec::new(), Vec::new());
        while let Some(id) = under.pop_front() {
            match self.followed.get(&At::new(self.on, id)) {
                Some(child) => {
                    if let Some(item) = conversation::asking(child) {
                        let title = child.title().into_owned();
                        delegated.push(Delegated { thread: id, title, item: item.clone() });
                    }
                    under.extend(unended(child));
                }
                None if !self.following.contains(&At::new(self.on, id)) => unopened.push(id),
                None => {}
            }
        }
        let on = self.on;
        for id in unopened {
            if !self.opening_thread(on, id) && self.up(on) && (self.send)(on, ClientMessage::Open { thread: id }) {
                self.opening(on).push_back(Opening::Thread(id));
            }
        }
        if conversation.borrow_mut().set_delegated(app, delegated) {
            self.refresh(app);
        }
        if self.over == Some(Over::Agents) {
            self.draw_over(app);
        }
    }

    /// Opens the terminal of the thread shown beside it, asking the daemon for it at the room it has there, if the
    /// thread is one the daemon has and the daemon can be asked.
    fn show_terminal(&mut self, app: &App) {
        if let Some(thread) = self.shown_id().filter(|_| self.reachable()) {
            self.open_companion(app, Companion::Terminal);
            let open = self.terminal.open(thread.id);
            (self.send)(thread.machine, open);
            self.draw_companions(app);
        }
    }

    /// Opens `companion` in the new pane, if one offers what to show, and else beside the pane that has the keys, and
    /// gives it the keys.
    fn open_companion(&mut self, app: &App, companion: Companion) {
        self.panes.open(companion);
        self.reveal(app);
    }

    /// Closes the pane of `companion`, if it is open, and gives its room, and the keys if it had them, to the pane
    /// beside it.
    fn close_companion(&mut self, app: &App, companion: Companion) {
        if self.panes.close(companion) {
            self.release_companion(companion);
        }
        self.reveal(app);
    }

    /// Lets go of `companion`, which is no longer open. A terminal goes on in the daemon, which is told the interface
    /// no longer follows it.
    fn release_companion(&mut self, companion: Companion) {
        if companion == Companion::Terminal
            && let Some(leave) = self.terminal.leave().filter(|_| self.up(self.on))
        {
            (self.send)(self.on, leave);
        }
    }

    /// Splits the pane that has the keys along `axis`, as [`Panes::split`] does, a new pane after it that offers what
    /// to show, if there is something to offer and room for it; else says, over the pane, why not.
    fn split(&mut self, app: &App, axis: Axis) {
        let (width, height) = app.size();
        let (columns, rows) = frame::least(&self.panes.split_of(axis, Companion::Launcher));
        let wants = frame::Wants {
            threads: self.interface.shows(Column::Threads),
            details: self.interface.shows(Column::Details),
            listing: false,
            panes: Some(columns),
        };
        let middle = frame::share(width, wants).middle;
        let refused = match () {
            () if self.panes.shows(Companion::Launcher) => "Choose what the new pane shows first.".to_owned(),
            () if self.offers(app).is_empty() => "The changes and the terminal show already.".to_owned(),
            () if columns > middle => {
                format!("No room to split this pane: each pane keeps {} columns.", frame::COMPANION_LEAST)
            }
            () if rows > height => {
                format!("No room to split this pane: each pane keeps {} rows.", frame::COMPANION_ROWS)
            }
            () => {
                self.panes.split(axis, Companion::Launcher);
                return self.reveal(app);
            }
        };
        let Some(Area { x, y, width, .. }) = self.laid.area(self.panes.keys()) else { return };
        let theme = app.theme();
        let said = cut_end(app, &format!(" {refused}"), usize::from(width));
        self.refused_text.fg(theme.error).set_text(said);
        self.refused.position(Edge::Left, x).position(Edge::Top, y).width(width).bg(theme.surface).visible(true);
    }

    /// What a new pane offers to show: what is not open and can show now, in the order it offers them.
    fn offers(&self, app: &App) -> Vec<Companion> {
        let offered = [(Companion::Changes, Command::Changes), (Companion::Terminal, Command::Terminal)].into_iter();
        let offers = offered.filter(|(companion, command)| !self.panes.shows(*companion) && self.works(app, *command));
        offers.map(|(companion, _)| companion).collect()
    }

    /// Shows what was chosen in the new pane in its place, as the key that opens it does.
    fn launch(&mut self, app: &App, launched: Option<Launched>) {
        match launched {
            Some(Launched::Back) => self.close_companion(app, Companion::Launcher),
            Some(Launched::Chose(Companion::Changes)) => self.run(app, Command::Changes),
            Some(Launched::Chose(Companion::Terminal)) => self.run(app, Command::Terminal),
            Some(Launched::Chose(Companion::Launcher)) | None => self.draw_companions(app),
        }
    }

    /// The companion that has the keys, if one does and nothing over the panes has them.
    fn keys_in(&self) -> Option<Companion> {
        match self.panes.keys() {
            Pane::Companion(companion) if self.over.is_none() => Some(companion),
            _ => None,
        }
    }

    /// Gives `pane` the keys, if it is open, and the keyboard with them where nothing over the panes has it.
    fn keys_to(&mut self, app: &App, pane: Pane) {
        if self.panes.give(pane) && self.over.is_none() {
            self.reveal(app);
        }
    }

    /// The pane the mouse event `event` is in, if it is in one that shows with no dialog over it.
    fn pane_at(&self, event: &MouseEvent) -> Option<Pane> {
        let listed_over = self.beneath() == Some(Over::List) && self.columns.threads == 0;
        if self.over.is_some_and(Over::pops_up) || listed_over {
            return None;
        }
        let (x, y) = (f64::from(event.x), f64::from(event.y));
        self.laid.panes.iter().map(|(pane, _)| *pane).find(|pane| match pane {
            Pane::Thread => self.page.rect().contains(x, y),
            Pane::Companion(companion) => self.companion_view(*companion).0.rect().contains(x, y),
        })
    }

    /// Whether a companion covers the thread's pane, which then shows no more than its bar and its session row over
    /// it: the companion has the keys, and shows alone.
    fn thread_covered(&self) -> bool {
        self.laid.alone && matches!(self.panes.keys(), Pane::Companion(_))
    }

    /// The terminal has taken the keyboard, as a click on it gives it: the terminal's pane takes the keys with it.
    fn terminal_focused(&mut self, app: &App) {
        if self.panes.shows(Companion::Terminal) && self.terminal.has_focus() {
            self.keys_to(app, Pane::Companion(Companion::Terminal));
        }
    }

    /// Puts `shown`, of `machine`, on the page in place of what was there, which it gives back. A view over the page
    /// that is about the thread goes, since the thread it is about is no longer the one shown, as do the companions,
    /// and the page shows in their place.
    fn replace_shown(&mut self, app: &App, machine: Machine, shown: Shown) -> Shown {
        // Hidden first, so that what it tells the daemon as it goes reaches the daemon of its own thread.
        let about = self.over.filter(|over| over.is_about_the_thread());
        if let Some(over) = about {
            self.over = None;
            self.hide(over);
        }
        let companions = self.panes.close_all();
        for companion in &companions {
            self.release_companion(*companion);
        }
        // What a dialog that went showed over goes with it.
        if let Some(under) = self.under.filter(|under| self.over.is_none() || under.is_about_the_thread()) {
            self.under = None;
            self.hide(under);
        }
        let was = std::mem::replace(&mut self.shown, shown);
        self.fit_lane();
        // A command a daemon offers in a folder is its own, though another's has a folder of the same path.
        if machine != self.on {
            self.menu.forget();
        }
        self.on = machine;
        self.ask_shown_models();
        // Find is the thread's it was opened on.
        self.find.close();
        self.visited = None;
        self.moved_to_page();
        if about.is_some() || (!companions.is_empty() && self.over.is_none()) {
            self.reveal(app);
        } else {
            // Under the list, or a dialog that stays, the companions that went leave their room to the thread's pane.
            if !companions.is_empty() {
                self.frame(app);
            }
            // The threads mark the thread now shown as the one open.
            self.draw_threads(app);
        }
        was
    }

    /// Hides `over`, which no longer shows.
    fn hide(&mut self, over: Over) {
        match over {
            Over::List => self.list.hide(),
            Over::Chooser => self.chooser.hide(),
            Over::Branches => self.branch_picker.hide(),
            Over::Agents => self.agents.hide(),
            Over::Actions => self.actions.hide(),
            Over::Rewind => self.rewind.hide(),
            Over::Issues => self.issues.hide(),
            Over::Schedules => self.schedules.hide(),
            Over::Search | Over::Keys => {
                self.search.hide();
                self.keys_from = None;
                // A dialog the search showed in place of goes with it, where escape did not give it back; what shows
                // under it stays for what comes next.
                if let Some((from, _)) = self.searched_from.take()
                    && Some(from) != self.under
                {
                    self.hide(from);
                }
            }
            Over::Accounts => self.accounts.hide(),
            Over::Writer => self.writer.hide(),
            Over::Machines => self.machines_page.hide(),
            Over::Settings => self.settings_view.hide(),
        }
    }

    /// Draws the views in the place of the panes and over them, as they stand: what a dialog shows over, then what has
    /// the keyboard.
    fn draw_over(&mut self, app: &App) {
        for view in [self.under, self.over].into_iter().flatten() {
            self.draw_view(app, view);
        }
    }

    /// Draws each companion open, as it stands.
    fn draw_companions(&mut self, app: &App) {
        for companion in self.panes.companions() {
            let lit = self.keys_in() == Some(companion);
            match companion {
                Companion::Changes => {
                    let down = self.disconnected.get(&self.on).map(down_word);
                    let bindings = self.keys.borrow();
                    let works = |command| self.works(app, command);
                    let hint = |command| bindings.hint(command, keys::entry_of(command).hint, works);
                    let others = [Command::Threads, Command::Terminal, Command::NextPane].map(hint);
                    drop(bindings);
                    self.changes.draw(app, down, self.reachable(), lit, others);
                }
                Companion::Terminal => {
                    // Only while the daemon can be told, so that a new room it was not told is asked for once it can
                    // be.
                    if self.reachable()
                        && let Some(resize) = self.terminal.resized()
                    {
                        (self.send)(self.on, resize);
                    }
                    self.draw_terminal(app);
                }
                Companion::Launcher => {
                    let offers = self.offers(app);
                    self.launcher.draw(app, offers, lit);
                }
            }
        }
    }

    /// Draws `view`, in the place of the panes or over them, as it stands.
    fn draw_view(&mut self, app: &App, view: Over) {
        let down = self.disconnected.get(&self.on).map(down_word);
        match view {
            Over::List => self.draw_threads(app),
            Over::Chooser => self.chooser.draw(app),
            Over::Branches => {
                let listed = self.shown_folder().and_then(|folder| self.branches.get(&(self.on, folder)));
                self.branch_picker.draw(app, listed);
            }
            Over::Rewind => self.rewind.draw(app),
            Over::Accounts => self.accounts.draw(app),
            Over::Writer => self.writer.draw(app),
            Over::Machines => {
                let (machines, disconnected) = (&self.machines, &self.disconnected);
                let down = |name: &str| machines.named(name).and_then(|machine| disconnected.get(&machine));
                self.machines_page.draw(app, (self.now)(), down);
            }
            Over::Agents => {
                let (title, agents) = self.agents_of().unwrap_or_default();
                self.agents.draw(app, &title, agents);
            }
            Over::Search => self.search.draw(app, &self.list.on(self.on), down),
            Over::Keys => {
                // Listed anew, so that a key the keybindings file has just rebound is named as it is bound now.
                self.search.list_keys(self.keys_listed());
                self.search.draw(app, &self.list.on(self.on), down);
            }
            Over::Actions => {
                if let Shown::Thread(conversation) = &self.shown {
                    let conversation = conversation.borrow();
                    let thread = conversation.thread();
                    let folder = one_line(app, &folder_as_shown(&thread.folder, self.home.as_deref()));
                    let reachable = self.reachable();
                    self.actions.draw(app, &thread.title(), &folder, down, reachable);
                }
            }
            Over::Issues => {
                let (thread, linked, project) = self.issues_here();
                let project = project.as_ref().map(|(id, title)| (*id, title.as_str()));
                let (reachable, machine) = (self.reachable(), self.machine_named(app, self.issues_on));
                let here = issues::Here { thread, linked: &linked, project };
                self.issues.draw(app, &here, machine.as_deref(), down, reachable);
            }
            Over::Schedules => {
                let projects = self.list.on(self.schedules_on).projects();
                let machine = self.machine_named(app, self.schedules_on);
                self.schedules.draw(app, &projects, machine.as_deref(), (self.now)().saturating_mul(1_000), down);
            }
            Over::Settings => {
                let held = self.settings_held(app);
                self.settings_view.draw(app, &held);
            }
        }
    }

    /// Draws the terminal page for the thread shown, whose bar says where the thread stands, as the page's does.
    fn draw_terminal(&self, app: &App) {
        if let Shown::Thread(conversation) = &self.shown {
            let conversation = conversation.borrow();
            let thread = conversation.thread();
            let folder = one_line(app, &folder_as_shown(&thread.folder, self.home.as_deref()));
            let (bindings, works) = (self.keys.borrow(), |command| self.works(app, command));
            // Named as the keys act in the terminal, whether it has the keys or not.
            let works = |command| match command {
                Command::TerminalClose => true,
                command => works(command),
            };
            let keys = BarKeys {
                back: bindings.key_of(Command::Terminal, works),
                close: bindings.key_of(Command::TerminalClose, works),
            };
            let down = self.disconnected.get(&self.on).map(down_word);
            let lit = self.keys_in() == Some(Companion::Terminal);
            self.terminal.draw(app, &folder, thread.state(), down, &keys, lit);
        }
    }

    /// Shows the panes, in the place of the view that shows there if one does, and gives the keyboard to the pane that
    /// has the keys: the thread's, with the conversation on it on screen, or the companion.
    fn reveal(&mut self, app: &App) {
        self.wanted = None;
        if let Some(over) = self.over.take() {
            self.hide(over);
        }
        if let Some(under) = self.under.take() {
            self.hide(under);
        }
        self.frame(app);
        self.draw_threads(app);
        let keys = self.keys_in();
        if let Shown::Thread(conversation) = &self.shown {
            conversation.borrow_mut().set_showing(app, keys.is_none());
        }
        match keys {
            None if self.find.is_open() => self.find.focus(),
            None => self.message.focus(),
            Some(Companion::Changes | Companion::Launcher) => app.blur(),
            Some(Companion::Terminal) => {
                // While it opens it has no widget to have the keyboard, and the screen keeps its keys.
                app.blur();
                self.terminal.focus();
            }
        }
        self.message_box.border_color(self.box_edge(&app.theme()));
        self.draw_companions(app);
        self.refresh(app);
        self.visit();
        self.find_home(app);
    }

    /// Tells the daemon the user has seen how the last turn of the thread shown ended, as T3 Code records a visit, if
    /// the thread is on screen, not covered by the list, in a terminal with the user's focus, and the daemon can be
    /// told; and if the turn ended unseen since the thread last came on screen so, so that a thread marked unread as
    /// it shows stays so until it is shown again or another turn ends.
    fn visit(&mut self) {
        let Shown::Thread(conversation) = &self.shown else { return };
        let covered = self.beneath() == Some(Over::List) && self.columns.threads == 0;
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
            && !(self.send)(self.on, ClientMessage::Seen { thread: id, turn })
        {
            return;
        }
        self.visited = ended;
    }

    /// Where the page shown is, for the list: in `folder`, on `agent`, and in `project`, as [`Screen::here`] has them.
    fn list_here<'a>(&self, folder: &'a str, agent: Option<&'a str>, project: Option<ProjectAt>) -> Here<'a> {
        let alone = self.starts_alone().is_some();
        Here { machine: self.on, thread: self.shown_id(), folder, agent, project, alone }
    }

    /// Where the page shown is: its folder, its agent, and its project, if it is a thread its daemon has.
    fn here(&self) -> (String, Option<String>, Option<ProjectAt>) {
        match &self.shown {
            Shown::Thread(conversation) => {
                let conversation = conversation.borrow();
                let thread = conversation.thread();
                (thread.folder.clone(), Some(thread.agent.clone()), Some(At::new(self.on, thread.project)))
            }
            Shown::New(new) => {
                (new.folder.clone(), new.named.clone().or_else(|| Some(new.carried.as_ref()?.0.clone())), None)
            }
        }
    }

    /// Acts on `key` while the list is shown, and says whether it did, as it does every key but those it passes on
    /// to what it asks the user to type.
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

    /// Does what the user chose in the list, if anything, and draws it as it then stands.
    fn list_chose(&mut self, app: &App, chosen: Option<Chosen>) {
        match chosen {
            Some(Chosen::Open(id)) => self.open(app, id),
            Some(Chosen::New { machine, agent, folder }) => {
                let new = self.new_from_here(machine, agent, folder);
                self.show_page(app, machine, Shown::New(new));
            }
            Some(Chosen::Defaults(project)) => return self.project_settings(app, project),
            Some(Chosen::Back) => self.reveal(app),
            Some(Chosen::LeftArchive) => return self.back_to_settings(app),
            Some(Chosen::Add { machine, folder }) => {
                if (self.send)(machine, ClientMessage::AddProject { folder: folder.clone() }) {
                    self.opening(machine).push_back(Opening::AddProject(folder));
                } else {
                    self.list.tell("Not added, as the daemon could not be reached.".to_owned());
                }
            }
            Some(Chosen::Rename { project, title }) => {
                if (self.send)(project.machine, ClientMessage::RenameProject { project: project.id, title }) {
                    self.opening(project.machine).push_back(Opening::RenameProject);
                } else {
                    self.list.tell("Not renamed, as the daemon could not be reached.".to_owned());
                }
            }
            Some(Chosen::Remove(project)) => {
                if (self.send)(project.machine, ClientMessage::RemoveProject { project: project.id }) {
                    self.opening(project.machine).push_back(Opening::RemoveProject(project.id));
                    self.list.removing(app, project);
                } else {
                    self.list.tell("Not removed, as the daemon could not be reached.".to_owned());
                }
            }
            Some(Chosen::Organize { thread, change }) => {
                if (self.send)(thread.machine, ClientMessage::Organize { thread: thread.id, change: change.clone() }) {
                    self.opening(thread.machine).push_back(Opening::Organize(thread.id, change));
                } else {
                    let (_, done) = organizing(&change);
                    self.list.tell(format!("Not {done}, as the daemon could not be reached."));
                }
            }
            Some(Chosen::TurnIntoProject(thread, title)) => {
                if (self.send)(thread.machine, ClientMessage::ProjectFromThread { thread: thread.id }) {
                    self.opening(thread.machine).push_back(Opening::ProjectFromThread(title));
                } else {
                    self.list.tell("Not turned into a project, as the daemon could not be reached.".to_owned());
                }
            }
            Some(Chosen::Retitle(thread)) => {
                if !(self.send)(thread.machine, ClientMessage::RegenerateTitle { thread: thread.id }) {
                    self.list.tell("Not regenerated, as the daemon could not be reached.".to_owned());
                }
            }
            Some(Chosen::Ask(id)) => {
                if !(self.send)(id.machine, ClientMessage::Worktree { thread: id.id }) {
                    self.list.unasked();
                }
            }
            Some(Chosen::Delete { thread: id, remove_worktree }) => {
                if (self.send)(id.machine, ClientMessage::Delete { thread: id.id, remove_worktree }) {
                    self.opening(id.machine).push_back(Opening::Delete(id.id));
                    self.list.deleting(id, remove_worktree);
                } else {
                    self.list.tell("Not deleted, as the daemon could not be reached.".to_owned());
                }
            }
            Some(Chosen::MarkUnread(id)) if !(self.send)(id.machine, ClientMessage::MarkUnread { thread: id.id }) => {
                self.list.tell("Not marked unread, as the daemon could not be reached.".to_owned());
            }
            Some(Chosen::MarkUnread(_)) | None => {}
        }
        self.list_changed(app);
    }

    /// Acts on `key` while what changed in the thread's folder has the keys, and says whether it did, as it does every
    /// key.
    fn changes_key(&mut self, app: &App, key: &KeyEvent, back: bool) -> bool {
        match self.changes.key(app, key, back) {
            Some(Asked::Back) => self.close_companion(app, Companion::Changes),
            Some(Asked::Read) => {
                if let Some(thread) = self.shown_id().filter(|_| self.reachable()) {
                    self.read_changes(app, thread);
                }
                self.draw_companions(app);
            }
            None => self.draw_companions(app),
        }
        true
    }

    /// Asks the daemon what has changed in the folder of `thread`, which the changes then show being read, or why
    /// they cannot be.
    fn read_changes(&mut self, app: &App, thread: ThreadAt) {
        let turns = match self.conversation_of(thread) {
            Some(conversation) => {
                let conversation = conversation.borrow();
                let thread = conversation.thread();
                thread.turns.iter().copied().filter(|turn| Some(*turn) != thread.running_turn).collect()
            }
            None => Vec::new(),
        };
        let (request, turn) = self.changes.reading(thread, turns);
        if !(self.send)(thread.machine, ClientMessage::Diff { thread: thread.id, request, turn }) {
            self.changes.unanswered(app, DROPPED);
        }
    }

    /// Takes what the daemon `said` of what changed in a thread's folder for the request numbered `request`, which
    /// shows if it answers the latest.
    fn answered(&mut self, app: &App, request: u64, said: Result<&lithium_protocol::Diff, &String>) {
        let open = self.panes.shows(Companion::Changes);
        if self.changes.answered(app, request, said.map_err(String::as_str)) && open {
            self.draw_companions(app);
        }
    }

    /// Takes the whole of the content kept by `sha256`, or why it cannot be read, as the daemon answered, which the
    /// conversation shown asked for if it shows it.
    fn took_content(&mut self, app: &App, sha256: ContentHash, content: Result<&String, &String>) {
        if let Shown::Thread(conversation) = &self.shown {
            let content = content.map(String::as_str).map_err(String::as_str);
            conversation.borrow_mut().took_content(app, sha256, content);
        }
    }

    /// Shows the thread `id`, at once if the screen follows it already, asking the daemon to look where its folder
    /// stands now, as opening it does, else once the daemon has opened it. A thread the connection does not follow
    /// yet is not asked about, as the daemon may no longer have it; opening it again looks for itself.
    fn open(&mut self, app: &App, id: ThreadAt) {
        let on = id.machine;
        if self.shown_id() == Some(id) || self.followed.contains_key(&id) {
            if self.up(on) && self.following.contains(&id) {
                (self.send)(on, ClientMessage::Look { thread: id.id });
            }
            return match self.followed.remove(&id) {
                Some(thread) => self.show_thread(app, on, thread),
                None => self.reveal(app),
            };
        }
        if self.opening_thread(on, id.id) {
            self.wanted = Some(id);
        } else if self.up(on) && (self.send)(on, ClientMessage::Open { thread: id.id }) {
            self.wanted = Some(id);
            self.opening(on).push_back(Opening::Thread(id.id));
        } else {
            self.refuse_open(app, "the daemon cannot be reached");
        }
    }

    /// Follows `thread`, which the daemon opened as the screen asked, and shows it if the user waits for it in the
    /// list. A thread started is the new thread shown, which becomes it, with whatever has been typed since, and is
    /// sent its first message. A thread opened again that is the one the screen held, as [`same`] tells, takes its
    /// place; one that is not is another thread, so the one held is let go and the daemon's is followed as one never
    /// opened. What the daemon has yet to show it took is sent again, in order and by the same names.
    fn opened(&mut self, app: &App, machine: Machine, thread: Thread) {
        let id = At::new(machine, thread.id);
        self.following.insert(id);
        match self.opening(machine).pop_front() {
            Some(Opening::Start) => {
                // The choice was the new thread's, which is now started.
                self.choice.reset();
                let agent = thread.agent.clone();
                let children = Children::new(machine, self.machines.clone());
                let conversation =
                    Conversation::new(app, &self.room, thread, true, children, &self.clicks, self.now.clone());
                self.body.add(&conversation.borrow().view);
                let (Starting { first, files, first_id, selection, then_new, .. }, folder) =
                    match self.replace_shown(app, machine, Shown::Thread(conversation)) {
                        Shown::New(New { stage: Stage::Starting(starting), folder, .. }) => (*starting, folder),
                        _ => unreachable!("a thread starts only from the new thread shown, which shows until it has"),
                    };
                self.reveal(app);
                // What the new thread was to start on, or, where its start named no agent, what a new thread on the
                // agent it started on starts on, is the thread's now, and its first message carries it.
                if let Some(selection) =
                    selection.map(|selection| *selection).or_else(|| self.starts_on(machine, &agent, &folder, None))
                {
                    self.chosen.insert(id, selection);
                }
                let selection = self.chosen.get(&id).cloned();
                let mut first =
                    Submitted { send_id: first_id, text: first, files, selection, steer: None, handed: false };
                first.handed = (self.send)(machine, first.message(id.id));
                self.submitted.entry(id).or_default().push(first);
                if then_new {
                    let new = self.new_from_here(machine, Some(agent), folder);
                    self.show_page(app, machine, Shown::New(new));
                    self.note("Started in background.".to_owned());
                    self.refresh(app);
                }
            }
            Some(Opening::Again(_)) if let Some(held) = self.held(id) => {
                if !same(&held, &thread) {
                    let folder = one_line(app, &folder_as_shown(&thread.folder, self.home.as_deref()));
                    self.let_go(
                        app,
                        id,
                        format!("what it holds as thread {} is another conversation, in {folder}", id.id.0),
                    );
                    self.followed.insert(id, thread);
                    return self.refresh(app);
                }
                self.install(app, machine, thread);
                if let Some(conversation) = self.conversation_of(id) {
                    conversation.borrow_mut().set_reachable(app, true);
                    if let Some(follow) = self.terminal.follow_again(id.id) {
                        (self.send)(machine, follow);
                    }
                }
                // Caught up, so what the thread does not hold it has yet to take: the daemon takes it once, however
                // many times it comes.
                for untaken in self.submitted.get_mut(&id).into_iter().flatten().filter(|sent| !sent.handed) {
                    untaken.handed = (self.send)(machine, untaken.message(id.id));
                }
                self.redraw(app);
            }
            _ if self.wanted == Some(id) => self.show_thread(app, machine, thread),
            _ => drop(self.followed.insert(id, thread)),
        }
    }

    /// Puts `thread`, as the daemon sends it whole, in place of the screen's copy of it, shown or followed, which is
    /// the one way a copy is replaced: what it holds settles what was handed to the daemon for it, and a rewind asked
    /// here that it shows done, whose event came in what the screen fell behind on or while the link was down.
    fn install(&mut self, app: &App, machine: Machine, thread: Thread) {
        let id = At::new(machine, thread.id);
        if self.held(id).is_none() {
            return;
        }
        self.settle(id, |send_id| thread.holds(send_id));
        let rewound: Vec<ItemId> = self
            .rewinding
            .keys()
            .filter(|(at, message)| *at == id && !thread.items.iter().any(|item| item.id == *message))
            .map(|(_, message)| *message)
            .collect();
        match self.conversation_of(id) {
            Some(conversation) => {
                conversation.borrow_mut().show(app, thread);
                self.follow_edit(app);
                self.refresh(app);
            }
            None => drop(self.followed.insert(id, thread)),
        }
        for message in rewound {
            self.rewound(app, id, message, None);
        }
    }

    /// What the screen holds of the thread `id`, shown or followed.
    fn held(&self, id: ThreadAt) -> Option<Thread> {
        match self.conversation_of(id) {
            Some(conversation) => Some(conversation.borrow().thread().clone()),
            None => self.followed.get(&id).cloned(),
        }
    }

    /// Takes `project`, as the daemon answers the addition or the renaming asked first. A project added while the
    /// user waits in the list shows, as T3 Code shows it: its newest thread, if it has one, and else a new thread in
    /// it, on the agent of the page shown. The project of the threads without a project shows a new thread in it, as
    /// T3 Code's does, wherever it was asked for from.
    fn project_answered(&mut self, app: &App, machine: Machine, project: Project) {
        let asked = self.opening(machine).pop_front();
        let (id, folder) = (At::new(machine, project.id), project.folder.clone());
        self.list.update_project(machine, project);
        let (_, agent, _) = self.here();
        match asked {
            Some(Opening::AddProject(_)) if self.over == Some(Over::List) => match self.list.newest_in(id) {
                Some(thread) => self.open(app, thread),
                None => {
                    self.show_page(app, machine, Shown::New(New::carried(agent, None, folder)));
                    self.list.choose_project(id);
                }
            },
            // The new thread being started, which holds its first message, keeps the page.
            Some(Opening::NoProject) if !self.starting() => {
                let new = self.new_from_here(machine, agent, folder);
                self.show_page(app, machine, Shown::New(new));
                self.list.choose_project(id);
            }
            Some(Opening::ProjectFromThread(title)) => self.list.turned(app, &title),
            _ => {}
        }
        self.list_changed(app);
    }

    /// Takes it that the project `id` is gone, before the list forgets it. A new thread shown in it gives way to where
    /// T3 Code goes once the project of the draft shown is removed, its home, as [`Screen::show_home`] shows it. The
    /// list stays, if it shows.
    fn project_gone(&mut self, app: &App, id: ProjectAt) {
        let Shown::New(New { named, carried, folder, .. }) = &self.shown else { return };
        if id.machine != self.on || self.list.project_in(id.machine, folder).is_none_or(|project| project.id != id.id) {
            return;
        }
        let (named, carried) = (named.clone(), carried.clone());
        let listed = self.over == Some(Over::List);
        self.show_home(app, Some(id), named, carried);
        if listed {
            self.show_list(app);
        }
    }

    /// Shows a new thread where T3 Code's home starts its draft, on the agent `named` or `carried` name, as a new
    /// thread carries them: in the project first in the list but `besides`, or else in none yet, which
    /// [`Screen::find_home`] finds once the list holds only what is left.
    fn show_home(
        &mut self,
        app: &App,
        besides: Option<ProjectAt>,
        named: Option<String>,
        carried: Option<Box<(String, Option<Selection>)>>,
    ) {
        let home = self.list.home(besides).map(|(machine, project)| (machine, project.folder.clone()));
        let (machine, folder) = home.clone().unwrap_or((Machine::HERE, String::new()));
        self.show_page(app, machine, Shown::New(New { named, carried, ..New::named(None, folder) }));
        self.homing = home.is_none();
    }

    /// Moves the new thread shown, while it is one with no project the screen showed and nothing is typed in its box,
    /// to where T3 Code's home starts its draft: the project first in the list, as soon as any machine lists one, and
    /// else, once every machine reached has listed none, a thread without a project, on the machine that would start
    /// one. As T3 Code's home waits for every machine before it says there is no project, the page asks nothing until
    /// then. A page without a project moves on to a project listed later, and one in a project stays. Nothing moves
    /// while a view shows in the page's place or over it.
    fn find_home(&mut self, app: &App) {
        let Shown::New(New { named, carried, folder, stage: Stage::Typing, .. }) = &self.shown else { return };
        // As T3 Code starts its draft only while its home still shows, a view over the page holds it until it goes.
        if !self.homing || self.over.is_some() || !self.message.text().is_empty() || !self.attached.is_empty() {
            return;
        }
        let project = self.list.home(None).map(|(machine, project)| (machine, project.folder.clone()));
        let alone = || {
            let machine = self.starts_alone()?;
            Some((machine, self.offered(machine)?.scratch.clone()?))
        };
        let home = match project {
            Some(home) => Some(home),
            None if folder.is_empty() && !self.unlisted() => alone(),
            None => None,
        };
        let Some((machine, folder)) = home.filter(|(machine, home)| (*machine, home) != (self.on, folder)) else {
            return;
        };
        let alone = self.offered(machine).is_some_and(|offered| offered.scratch.as_ref() == Some(&folder));
        let new = New { named: named.clone(), carried: carried.clone(), ..New::named(None, folder) };
        self.show_page(app, machine, Shown::New(new));
        self.homing = alone;
    }

    /// Whether a machine the screen reaches has yet to list its projects on the connection it is on.
    fn unlisted(&self) -> bool {
        self.machines.all().any(|machine| self.up(machine) && !self.list.has_listed(machine))
    }

    /// Says why the daemon would not open or start what the screen `asked` for, where the user waits for it: on the
    /// new thread shown, with its first message back in the box above whatever has been typed since, or in the list.
    /// A thread followed before the link dropped that the daemon will not open again is one it no longer has.
    fn refused(&mut self, app: &App, machine: Machine, asked: Opening, reason: &str) {
        match asked {
            Opening::Start => {
                self.start_refused(app, format!("Cannot start the thread: {}", shown_reason(app, reason)))
            }
            Opening::Thread(id) if self.wanted == Some(At::new(machine, id)) => {
                self.wanted = None;
                self.refuse_open(app, reason);
            }
            Opening::Thread(_) => {}
            Opening::Again(id) => self.let_go(app, At::new(machine, id), shown_reason(app, reason)),
            Opening::Delete(id) => {
                self.list.not_deleted(At::new(machine, id));
                self.list.tell(format!("Cannot delete it: {}", shown_reason(app, reason)));
            }
            Opening::AddProject(folder) => {
                self.list.tell(format!("Cannot add it: {}", shown_reason(app, reason)));
                if self.over == Some(Over::List) {
                    let (here_folder, agent, project) = self.here();
                    let here = self.list_here(&here_folder, agent.as_deref(), project);
                    self.list.add_again(machine, &folder, &here);
                }
            }
            Opening::NoProject => {
                let said = format!("Could not start without a project: {}", shown_reason(app, reason));
                match self.over {
                    Some(Over::List) => self.list.tell(said),
                    Some(Over::Search) => self.search.tell(said),
                    _ => self.note(said),
                }
            }
            Opening::RenameProject => {
                self.list.tell(format!("Cannot rename it: {}", shown_reason(app, reason)));
            }
            Opening::ProjectFromThread(_) => {
                self.list.tell(format!("Could not turn thread into a project: {}", shown_reason(app, reason)));
            }
            Opening::SetDefaults => {
                self.list.tell(format!("Cannot set its defaults: {}", shown_reason(app, reason)));
            }
            Opening::RemoveProject(id) => {
                self.list.not_removed(At::new(machine, id));
                self.list.tell(format!("Cannot remove it: {}", shown_reason(app, reason)));
            }
            Opening::Organize(_, change) => {
                let (verb, _) = organizing(&change);
                self.list.tell(format!("Cannot {verb} it: {}", shown_reason(app, reason)));
            }
            Opening::ChangeAccount if machine == self.accounts_on => {
                self.accounts.tell(app, reason);
                self.draw_over(app);
            }
            Opening::ChangeAccount => {}
        }
        self.list_changed(app);
    }

    /// Takes it that the daemon could not keep the message named `send_id` for the thread `id`, for `reason`: its text
    /// is back in the thread's box, as text to send again as a new message, and the page says why.
    fn not_kept(&mut self, app: &App, id: ThreadAt, send_id: SendId, reason: &str) {
        let Some(submitted) = self.submitted.get_mut(&id) else { return };
        let Some(at) = submitted.iter().position(|submitted| submitted.send_id == send_id) else { return };
        let Submitted { text, files, .. } = submitted.remove(at);
        self.put_in_box(Some(id), vec![text], files);
        self.tell(
            id,
            &format!("Not taken, as the daemon could not keep it: {}. It is in the box.", shown_reason(app, reason)),
        );
        self.refresh(app);
    }

    /// Says that the daemon did not change a waiting message of the thread `id` as asked, as it had left the queue,
    /// for `reason`, and puts the edit refused, `text`, back in the thread's box, so that what was typed is not lost.
    fn not_changed(&mut self, app: &App, id: ThreadAt, text: Option<&str>, reason: &str) {
        let reason = shown_reason(app, reason);
        match text {
            Some(text) => {
                self.put_in_box(Some(id), vec![text.to_owned()], Vec::new());
                self.tell(id, &format!("Not edited: {reason}. The edit is in the box."));
            }
            None => self.tell(id, &format!("Not removed: {reason}.")),
        }
        self.refresh(app);
    }

    /// Lets go of the thread `id`, which has been deleted, as of any thread the daemon no longer has, once the
    /// connection no longer follows it.
    fn gone(&mut self, app: &App, id: ThreadAt) {
        if let Some(started_by) = self.held(id).and_then(|thread| thread.started_by) {
            self.kept_drafts.forget(started_by);
        }
        self.following.remove(&id);
        self.let_go(app, id, DELETED.to_owned());
        self.list_changed(app);
    }

    /// Takes the new thread shown back to being typed, as the daemon has not started it, with its first message back in
    /// the box and `note` saying why.
    fn start_refused(&mut self, app: &App, note: String) {
        let Shown::New(New { stage, .. }) = &mut self.shown else {
            unreachable!("a thread starts only from the new thread shown, which shows until it has")
        };
        let Stage::Starting(starting) = std::mem::replace(stage, Stage::Typing) else {
            unreachable!("a thread is started only once it has a first message")
        };
        let Starting { first, files, .. } = *starting;
        self.put_in_box(None, vec![first], files);
        self.note(note);
        self.refresh(app);
    }

    /// Puts what the daemon has yet to show it took for the thread `id` back in its box, as text to send again as new
    /// messages, once nothing is to send it again, and has the page say so.
    fn give_back(&mut self, app: &App, id: ThreadAt) {
        let (texts, files) = unsent(self.submitted.remove(&id));
        if !texts.is_empty() {
            self.put_in_box(Some(id), texts, files);
            self.tell(id, GAVE_UP);
        }
        self.refresh(app);
    }

    /// Settles what was handed to the daemon for the thread `id` that the thread now shows it `holds`. The daemon has
    /// what was chosen with a message it took, which from then is what the thread runs on.
    fn settle(&mut self, id: ThreadAt, holds: impl Fn(SendId) -> bool) {
        let Some(submitted) = self.submitted.get_mut(&id) else { return };
        let chosen = self.chosen.get(&id);
        let mut carried = false;
        submitted.retain(|submitted| {
            let taken = holds(submitted.send_id);
            carried |= taken && chosen.is_some() && submitted.selection.as_ref() == chosen;
            !taken
        });
        if carried {
            self.chosen.remove(&id);
        }
    }

    /// Sends `text`, typed in the box of the thread `id`, with `files` attached, as a new message, into the turn
    /// `steer` names if it is given, or says why the system gave nothing to name it by.
    fn submit(&mut self, id: ThreadAt, text: &str, files: Vec<Upload>, steer: Option<ItemId>) -> io::Result<()> {
        let send_id = SendId::new()?;
        let selection = self.chosen.get(&id).cloned();
        let submitted = Submitted { send_id, text: text.to_owned(), files, selection, steer, handed: false };
        let handed = (self.send)(id.machine, submitted.message(id.id));
        self.submitted.entry(id).or_default().push(Submitted { handed, ..submitted });
        // The user's message releases what is held, as in T3 Code; the daemon leaves that to the client that knows a
        // person sent it.
        if self.holds_queue() {
            (self.send)(id.machine, ClientMessage::Resume { thread: id.id });
        }
        Ok(())
    }

    /// Whether the thread shown holds messages, which the user may resume.
    fn holds_queue(&self) -> bool {
        matches!(&self.shown, Shown::Thread(conversation) if conversation.borrow().thread().holds_queue())
    }

    /// Sends `text`, typed in the box: as the first message of the new thread shown, or as a message of the thread
    /// shown, which joins the turn that runs if `steer`, as T3 Code sends one by default, and else waits for a turn
    /// of its own; or, while the box edits a waiting message, saves the edit.
    fn send_typed(&mut self, app: &App, text: &str, how: Sending) {
        // A message that cannot reach the daemon stays in the box rather than vanish.
        let empty = text.trim().is_empty() && (self.attached.is_empty() || self.editing().is_some());
        if !self.reachable() || self.starting() || self.rewinding_shown() || self.unplaced() {
            return;
        }
        if empty && self.editing().is_none() && self.holds_queue() {
            return self.resume(app);
        }
        if empty {
            return;
        }
        if self.editing().is_some() {
            return self.end_edit(app, Edited::Saved);
        }
        if let Some(why) = self.start_waits(app) {
            self.note(why);
            return self.refresh(app);
        }
        let worktree = match &self.shown {
            Shown::New(new) => self.choice.wanted().map(|wanted| NewWorktree { base: self.base_of(new), ..wanted }),
            Shown::Thread(_) => None,
        };
        let alone = self.alone();
        let files = self.attached.clone();
        // What a new thread starts on is settled as its first message is sent, and holds however often it is sent.
        let starts = match &self.shown {
            Shown::New(new) => (self.new_agent(self.on, new), self.selection()),
            Shown::Thread(_) => (None, None),
        };
        // What is sent and not taken, the connection having ended, is sent again on the next, as is what the
        // daemon has yet to show it took.
        let sent = match &mut self.shown {
            Shown::New(New { folder, stage, .. }) => {
                Starting::new(starts, worktree, text, files).map(|mut starting| {
                    starting.then_new = how == Sending::ThenNew;
                    starting.alone = alone;
                    if (self.send)(self.on, starting.message(folder)) {
                        self.opening.entry(self.on).or_default().push_back(Opening::Start);
                    }
                    *stage = Stage::Starting(Box::new(starting));
                })
            }
            Shown::Thread(conversation) => {
                let (thread, running) = {
                    let conversation = conversation.borrow();
                    (conversation.thread().id, conversation.thread().running_turn)
                };
                self.submit(At::new(self.on, thread), text, files, running.filter(|_| how != Sending::Queued))
            }
        };
        match sent {
            Ok(()) => {
                self.empty_box();
                self.notes.clear();
                if how == Sending::ThenNew && self.shown_id().is_some() {
                    self.new_in_project(app);
                }
            }
            Err(error) => self.note(format!("Not sent, as the system gave nothing to name it by: {error}.")),
        }
        self.refresh(app);
    }

    /// Shows a new thread in the project of the thread shown, on its agent, as T3 Code's new thread in the active
    /// project does.
    fn new_in_project(&mut self, app: &App) {
        let (folder, agent, project) = self.here();
        let project = project.and_then(|project| self.list.on(project.machine).project(project.id));
        let folder = project.map_or(folder, |project| project.folder.clone());
        let new = self.new_from_here(self.on, agent, folder);
        self.show_page(app, self.on, Shown::New(new));
    }

    /// Releases the messages held in the thread shown, as T3 Code's Resume thread does.
    fn resume(&mut self, app: &App) {
        let Shown::Thread(conversation) = &self.shown else { return };
        let thread = conversation.borrow().thread().id;
        (self.send)(self.on, ClientMessage::Resume { thread });
        self.refresh(app);
    }

    /// The thread shown and the waiting message its box edits, if it edits one.
    fn editing(&self) -> Option<(ThreadId, ItemId)> {
        let Shown::Thread(conversation) = &self.shown else { return None };
        let conversation = conversation.borrow();
        conversation.editing().map(|editing| (conversation.thread().id, editing.message))
    }

    /// Acts on `key` while the box edits one of the user's waiting messages, as T3 Code's buttons for it act, and says
    /// whether it did: enter saves the edit, escape cancels it, and ctrl+x removes the message.
    fn edit_key(&mut self, app: &App, key: &KeyEvent) -> bool {
        let Shown::Thread(conversation) = &self.shown else { return false };
        // Choosing among the steps has every key until it ends.
        if !self.reachable() || conversation.borrow().chooses_steps() || self.editing().is_none() {
            return false;
        }
        if key.matches("enter") {
            // As T3 Code saves an edit of a waiting message before the box's words can answer a request.
            let text = self.message.text();
            self.send_typed(app, &text, Sending::Queued);
        } else if key.matches("escape") {
            self.end_edit(app, Edited::Cancelled);
        } else if key.matches("ctrl+x") {
            self.end_edit(app, Edited::Removed);
        } else {
            return false;
        }
        true
    }

    /// Sends the waiting message the box edits, as saved, or else the one that waited first, into the turn that runs.
    fn send_now(&mut self, app: &App) {
        let Shown::Thread(conversation) = &self.shown else { return };
        if self.editing().is_some() {
            return self.end_edit(app, Edited::SentNow);
        }
        let (thread, first) = {
            let conversation = conversation.borrow();
            (conversation.thread().clone(), conversation.users_waiting().first().copied())
        };
        if let (Some(item), Some(turn)) = (first, thread.running_turn) {
            (self.send)(self.on, ClientMessage::SendNow { thread: thread.id, item, turn });
        }
    }

    /// Ends the edit of a waiting message, as `how` says, and puts back in the box what it held before.
    fn end_edit(&mut self, app: &App, how: Edited) {
        let Shown::Thread(conversation) = &self.shown else { return };
        let (thread, running) = {
            let conversation = conversation.borrow();
            (conversation.thread().id, conversation.thread().running_turn)
        };
        let Some(Editing { message: item, original, draft }) = conversation.borrow_mut().end_edit(app) else { return };
        let text = self.message.text();
        if matches!(how, Edited::Saved | Edited::SentNow) && text != original && !text.trim().is_empty() {
            (self.send)(self.on, ClientMessage::EditWaiting { thread, item, text });
        }
        match how {
            Edited::Removed => drop((self.send)(self.on, ClientMessage::RemoveWaiting { thread, item })),
            Edited::SentNow => {
                if let Some(turn) = running {
                    (self.send)(self.on, ClientMessage::SendNow { thread, item, turn });
                }
            }
            Edited::Saved | Edited::Cancelled => {}
        }
        self.message.set_text(draft);
        self.refresh(app);
    }

    /// Ends the edit in the box of the thread shown if the message edited no longer waits, as when its turn started:
    /// what was typed for it stays in the box, to be sent as a new message, if it was changed and the box held nothing
    /// before, as T3 Code keeps it, and else the box holds again what it held before.
    fn follow_edit(&mut self, app: &App) {
        let Shown::Thread(conversation) = &self.shown else { return };
        let Some(Editing { original, draft, .. }) = conversation.borrow_mut().edit_gone(app) else { return };
        if !draft.is_empty() || self.message.text() == original {
            self.message.set_text(draft);
        }
    }

    /// What the box of the thread shown holds as it comes back with `edit`, an edit of a waiting message that went with
    /// it, over `draft`, what the box held before the edit: the edit, taken up again, if the message still waits; or
    /// else, if the edit changed it, what was typed for it above the draft, as an edit the daemon refused is, which the
    /// page says; or else the draft.
    fn edit_again(&mut self, app: &App, Edit { message, original, typed }: Edit, draft: String) -> String {
        let Shown::Thread(conversation) = &self.shown else { return draft };
        if conversation.borrow().thread().users_waiting(message) {
            conversation.borrow_mut().edit_again(app, Editing { message, original, draft });
            return typed;
        }
        if typed == original || typed.trim().is_empty() {
            return draft;
        }
        self.note("The message being edited no longer waits. The edit is in the box.".to_owned());
        above(vec![typed], &draft)
    }

    /// Empties the box shown, of its text and the files attached.
    fn empty_box(&mut self) {
        self.message.set_text("");
        self.attached.clear();
        self.follow_menu(false);
    }

    /// What the box of the thread `id`, or of the page shown if none, holds.
    fn box_text(&self, id: Option<ThreadAt>) -> String {
        match id {
            Some(id) if self.shown_id() != Some(id) => self.drafts.get(&id).map(|draft| draft.text.clone()),
            _ => Some(self.message.text()),
        }
        .unwrap_or_default()
    }

    /// Has the page of the thread `id` say `note`, once: the page shown, if it is, and else the thread's when it
    /// shows.
    fn tell(&mut self, id: ThreadAt, note: &str) {
        match self.shown_id() == Some(id) {
            true => self.note(note.to_owned()),
            false => {
                let notes = &mut self.drafts.entry(id).or_default().notes;
                if !notes.iter().any(|said| said == note) {
                    notes.push(note.to_owned());
                }
            }
        }
    }

    /// Puts `texts`, with `files` attached, in the box of the thread `id`, or of the page shown if none, above what
    /// else it holds.
    fn put_in_box(&mut self, id: Option<ThreadAt>, texts: Vec<String>, mut files: Vec<Upload>) {
        let text = above(texts, &self.box_text(id));
        let attached = match id {
            Some(id) if self.shown_id() != Some(id) => {
                if let Some(started_by) = self.followed.get(&id).and_then(|thread| thread.started_by) {
                    self.kept_drafts.keep_now(started_by, &text);
                }
                let draft = self.drafts.entry(id).or_default();
                draft.text = text;
                &mut draft.files
            }
            _ => {
                self.message.set_text(text);
                self.follow_menu(false);
                &mut self.attached
            }
        };
        files.append(attached);
        *attached = files;
    }

    /// Puts the first of what the screen keeps in the box shown, which then says whose it was.
    fn take_kept(&mut self, app: &App) {
        if self.kept.is_empty() {
            return;
        }
        let Kept { text, files, whose } = self.kept.remove(0);
        self.put_in_box(None, vec![text], files);
        self.note(format!("In the box: what you had typed for {whose}."));
        self.refresh(app);
    }

    /// `folder`, on `machine`, as the user knows it, and `agent`, if known, as a thread's place is named.
    fn place_of(&self, app: &App, machine: Machine, folder: &str, agent: Option<&str>) -> String {
        let folder = self.folder_on(app, machine, folder);
        match agent {
            Some(agent) => format!("{folder}, on {}", one_line(app, agent)),
            None => folder,
        }
    }

    /// `folder`, as the user knows it, and the machine it is on if that is another than this one.
    fn folder_on(&self, app: &App, machine: Machine, folder: &str) -> String {
        let folder = one_line(app, &folder_as_shown(folder, self.home.as_deref()));
        match self.machines.paired_name(machine) {
            Some(name) => format!("{folder} on {}", one_line(app, name)),
            None => folder,
        }
    }

    /// Has the page shown say `note`, once.
    fn note(&mut self, note: String) {
        if !self.notes.contains(&note) {
            self.notes.push(note);
        }
    }

    /// Lets go of what the screen held of the thread `id`, which the daemon no longer has, for `why`, in words for
    /// the user, and of everything held for it. What was typed for it, sent or not, that the daemon never showed it
    /// took is kept by the screen, saying whose it was, until the user puts it in a box. If it shows, its page becomes
    /// a new thread where it worked.
    fn let_go(&mut self, app: &App, id: ThreadAt, why: String) {
        self.chosen.remove(&id);
        let (mut texts, mut files) = unsent(self.submitted.remove(&id));
        let thread = match self.conversation_of(id) {
            Some(conversation) => {
                let thread = conversation.borrow().thread().clone();
                texts.push(self.message.text());
                files.append(&mut self.attached);
                self.body.clear();
                // A thread without a project worked in a folder of its own, and a new one in its place takes another.
                let scratch = self.offered(id.machine).and_then(|offered| offered.scratch.clone());
                let folder = scratch.filter(|_| self.alone()).unwrap_or_else(|| thread.folder.clone());
                self.replace_shown(app, id.machine, Shown::New(New::named(Some(thread.agent.clone()), folder)));
                self.empty_box();
                self.notes =
                    vec![format!("The daemon no longer has this thread: {why}. Enter starts a new thread here.")];
                thread
            }
            None => {
                let draft = self.drafts.remove(&id).unwrap_or_default();
                texts.push(draft.text);
                files.extend(draft.files);
                let Some(thread) = self.followed.remove(&id) else { return };
                thread
            }
        };
        texts.retain(|text| !text.is_empty());
        if !texts.is_empty() || !files.is_empty() {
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
            self.kept.push(Kept { text: above(texts, ""), files, whose });
        }
        self.refresh(app);
    }

    /// Takes it that the link to the daemon is down, as `disconnected` says. The connection that ended will answer
    /// nothing it was asked: an open the user waits for is refused, and a thread opened again is opened again on the
    /// next connection, which follows nothing until it is asked. What the daemon has yet to show it took, a start
    /// among it, is sent again on that connection, or, if none is to come, goes back in the box it came from. A rewind
    /// asked is still waited on, until its thread, opened again, shows it done, or [`REWIND_WITHIN`] passes.
    fn disconnect(&mut self, app: &App, machine: Machine, disconnected: Disconnected) {
        if !self.machines.has(machine) {
            return;
        }
        let retrying = disconnected.retrying;
        self.list.set_down(machine, Some(down_word(&disconnected)));
        self.disconnected.insert(machine, disconnected);
        self.following.retain(|thread| thread.machine != machine);
        self.list.unlist(machine);
        for (_, submitted) in self.submitted.iter_mut().filter(|(thread, _)| thread.machine == machine) {
            submitted.iter_mut().for_each(|submitted| submitted.handed = false);
        }
        if !retrying {
            let mut unsettled: Vec<ThreadAt> =
                self.submitted.keys().copied().filter(|thread| thread.machine == machine).collect();
            unsettled.sort_by_key(|thread| thread.id.0);
            for thread in unsettled {
                self.give_back(app, thread);
            }
            if self.on == machine && self.starting() {
                self.start_refused(app, GAVE_UP.to_owned());
            }
        }
        for asked in self.opening.remove(&machine).unwrap_or_default() {
            if let Opening::Thread(_)
            | Opening::AddProject(_)
            | Opening::NoProject
            | Opening::RenameProject
            | Opening::ProjectFromThread(_)
            | Opening::SetDefaults = asked
            {
                self.refused(app, machine, asked, DROPPED);
            }
        }
        if self.on == machine {
            self.changes.unanswered(app, DROPPED);
            self.actions.unanswered(DROPPED);
            self.issues.unanswered(DROPPED);
            self.search.unanswered(DROPPED);
            if let Shown::Thread(conversation) = &self.shown {
                conversation.borrow_mut().set_reachable(app, false);
            }
            self.terminal.disconnected();
        }
        if machine == Machine::HERE {
            self.machines_page.daemon_lost();
        }
        // A machine that will not list now holds up no home.
        self.find_home(app);
        self.redraw(app);
    }

    /// Takes it that the link is back, on a new connection that follows nothing, and asks it for the list, and for
    /// every thread the screen follows, the one shown first, each to take the place of what the screen holds of it;
    /// and sends again the start of the new thread shown, if the daemon has yet to answer it. The terminal shown, if
    /// one is, is followed again only once the daemon has said its thread is the one shown.
    fn reconnect(&mut self, app: &App, machine: Machine) {
        if !self.machines.has(machine) {
            return;
        }
        self.disconnected.remove(&machine);
        self.list.set_down(machine, None);
        if self.on == machine {
            self.menu.unasked();
        }
        (self.send)(machine, ClientMessage::List);
        if self.schedules_of.contains_key(&machine) {
            (self.send)(machine, ClientMessage::Schedules);
        }
        let mut others: Vec<ThreadAt> =
            self.followed.keys().copied().filter(|thread| thread.machine == machine).collect();
        others.sort_by_key(|thread| thread.id.0);
        for id in self.shown_id().filter(|shown| shown.machine == machine).into_iter().chain(others) {
            self.opening(machine).push_back(Opening::Again(id.id));
            (self.send)(machine, ClientMessage::Open { thread: id.id });
        }
        if let Shown::New(New { folder, stage: Stage::Starting(starting), .. }) = &self.shown
            && self.on == machine
            && (self.send)(machine, starting.message(folder))
        {
            self.opening(machine).push_back(Opening::Start);
        }
        self.redraw(app);
    }

    /// Shows `which` of the palette and the keys view over the page or the view that shows, which escape goes back
    /// to. A view stays as it is under it, as T3 Code's palette leaves what it covers in place: the page, the list,
    /// the changes, and the terminal in sight, and a dialog, in the panel the two take, unseen. Where the other of the
    /// two shows, it goes first, so that this one shows over what that one covered.
    fn show_search(&mut self, app: &App, which: Over) {
        if matches!(self.over, Some(Over::Search | Over::Keys)) {
            self.leave_search(app);
        }
        // Asked before the view covers it, since what works depends on what has the keyboard.
        let (offered, from) = match which {
            Over::Keys => (Vec::new(), Some(self.keys_here())),
            _ => (self.palette_commands(app), None),
        };
        let settings = self.works(app, Command::Settings);
        let focused = app.focused();
        if let Some(over) = self.over.take() {
            if over.pops_up() {
                self.view_of(over).visible(false);
            } else {
                self.under = Some(over);
            }
            if over == Over::List {
                self.list.covered();
            }
            self.searched_from = Some((over, focused));
        }
        self.cover(app, which);
        match from {
            Some(from) => {
                self.keys_from = Some(from);
                self.search.show_keys(self.keys_listed());
            }
            None => self.search.show(self.shown_id().map(|shown| shown.id), offered, settings),
        }
        self.draw_over(app);
    }

    /// The keys of the view that has the keyboard now that are its own, for the keys view, which lists every command
    /// apart from them.
    fn keys_here(&self) -> KeysFrom {
        // Find's keys take those that answer what the thread asks.
        let finding = self.over.is_none() && self.keys_in().is_none() && self.find.is_open();
        let (heading, hints) = match self.over {
            // The terminal's keys are its shell's.
            None if self.keys_in() == Some(Companion::Terminal) => ("Here", Vec::new()),
            None if self.keys_in() == Some(Companion::Changes) => ("Here, in the changes", self.changes.named.all()),
            None if self.keys_in() == Some(Companion::Launcher) => ("Here, in the new pane", Vec::new()),
            None if finding => ("Here, on the page", self.named.all()),
            None => ("Here, on the page", self.answer_hints().into_iter().chain(self.named.all()).collect()),
            Some(Over::List) => ("Here, in the projects list", self.list.named.all()),
            Some(Over::Chooser) => ("Here, in the chooser", self.chooser.named.all()),
            Some(Over::Branches) => ("Here, among the branches", self.branch_picker.named.all()),
            Some(Over::Agents) => ("Here, among the agents", self.agents.named.all()),
            Some(Over::Actions) => ("Here, in the Git actions", self.actions.named.all()),
            Some(Over::Rewind) => ("Here, in Edit from here", self.rewind.named.all()),
            Some(Over::Issues) => ("Here, in the issues", self.issues.named.all()),
            Some(Over::Accounts) => ("Here, in the accounts", self.accounts.named.all()),
            Some(Over::Schedules) => ("Here, in the scheduled tasks", self.schedules.named.all()),
            Some(Over::Writer) => ("Here, in the writer", self.writer.named.all()),
            Some(Over::Machines) => ("Here, among the machines", self.machines_page.named.all()),
            Some(Over::Settings) => ("Here, in Settings", self.settings_view.named.all()),
            // These give way before this is asked.
            Some(Over::Search | Over::Keys) => ("Here", Vec::new()),
        };
        KeysFrom { heading, own: hints.into_iter().filter(|hint| hint.command.is_none()).collect() }
    }

    /// The keys that answer what the thread on the page asks, as its panel names them.
    fn answer_hints(&self) -> Vec<Hint> {
        match &self.shown {
            Shown::Thread(conversation) => conversation.borrow().answer_hints().to_vec(),
            Shown::New(_) => Vec::new(),
        }
    }

    /// What the keys view lists: first the keys of the view it was opened over that are its own, which change with
    /// the view, and then every command, the same wherever it was opened, under where it works, as T3 Code lists its
    /// keybindings in groups, by every key bound to it now, a row for each as T3 Code has a row for each binding.
    fn keys_listed(&self) -> Vec<search::Section> {
        let Some(from) = &self.keys_from else { return Vec::new() };
        let bindings = self.keys.borrow();
        let listed = |entry: &'static keys::Entry| {
            let row = move |bound: Option<keys::Bound>| {
                let (key, when) = bound.map(|bound| (bound.key, bound.when)).unzip();
                search::Listed {
                    does: entry.title.to_owned(),
                    key,
                    place: when.flatten().map(|when| format!("when {when}")).unwrap_or_default(),
                    words: [entry.hint, entry.name].into_iter().chain(entry.keywords.iter().copied()).collect(),
                }
            };
            // Each key bound to it, whatever else that key runs where something else works now.
            let bounds = bindings.bounds(entry.command, |_| false);
            match bounds.is_empty() {
                true => vec![row(None)],
                false => bounds.into_iter().map(|bound| row(Some(bound))).collect(),
            }
        };
        let own = from.own.iter().map(|hint| search::Listed {
            does: capitalized(hint.does),
            key: Some(hint.key.to_string()),
            place: String::new(),
            words: Vec::new(),
        });
        let mut sections = vec![(from.heading, own.collect())];
        for (place, heading) in PLACES {
            let commands = keys::COMMANDS.iter().filter(|entry| entry.place == place);
            sections.push((heading, commands.flat_map(listed).collect()));
        }
        sections
    }

    /// The view that shows `over`.
    fn view_of(&self, over: Over) -> &View {
        match over {
            Over::List => &self.list.view,
            Over::Chooser => &self.chooser.view,
            Over::Branches => &self.branch_picker.view,
            Over::Agents => &self.agents.view,
            Over::Actions => &self.actions.view,
            Over::Rewind => &self.rewind.view,
            Over::Issues => &self.issues.view,
            Over::Schedules => &self.schedules.view,
            Over::Search | Over::Keys => &self.search.view,
            Over::Accounts => &self.accounts.view,
            Over::Writer => &self.writer.view,
            Over::Machines => &self.machines_page.view,
            Over::Settings => &self.settings_view.view,
        }
    }

    /// The commands the palette offers where it is opened: each it lists that works there, named for what it would do
    /// there now, with the key that runs it there.
    fn palette_commands(&self, app: &App) -> Vec<search::Offered> {
        let place = self.place();
        let works = |command| self.works(app, command);
        let bindings = self.keys.borrow();
        let offered = keys::COMMANDS.iter().filter(|entry| entry.offered(place) && works(entry.command));
        let offered = offered.map(|entry| search::Offered {
            command: entry.command,
            title: self.command_title(app, entry.command),
            key: bindings.key_of(entry.command, works).filter(|_| entry.place.holds(place)),
        });
        offered.collect()
    }

    /// What the palette calls `command` where the screen's keys act now, which names what it would do.
    fn command_title(&self, app: &App, command: Command) -> &'static str {
        match command {
            Command::ThreadsColumn if !self.interface.shows(Column::Threads) => "Show projects column",
            Command::DetailsColumn if !self.interface.shows(Column::Details) => "Show details column",
            _ if self.place() == Place::List => self.list.title(app, command),
            Command::Worktree if self.choice.is_on() => "Start without a worktree",
            command => keys::entry_of(command).title,
        }
    }

    /// Hides the palette or the keys view, giving back what it showed in place of as it was, or else the page.
    fn leave_search(&mut self, app: &App) {
        let Some((over, focused)) = self.searched_from.take() else { return self.reveal(app) };
        self.hide(Over::Search);
        self.over = Some(over);
        if !over.pops_up() {
            self.under = None;
        }
        self.view_of(over).visible(true);
        self.frame(app);
        match over {
            Over::Rewind => self.rewind.shown_again(),
            Over::List => self.list.shown_again(),
            Over::Schedules => self.schedules.shown_again(app),
            _ => {}
        }
        if let Some(focused) = focused {
            app.focus(&focused);
        }
        self.draw_over(app);
        // The page beside the threads has its room beside the details again.
        if self.page_shows() {
            self.refresh(app);
        }
    }

    /// Acts on `key` while the palette or the keys view shows, and says whether it did: a key it does not take is
    /// typed.
    fn search_key(&mut self, app: &App, key: &KeyEvent, back: bool) -> bool {
        let Some(chosen) = self.search.key(key, &self.list.on(self.on), back) else { return false };
        match chosen {
            Some(search::Chosen::Back) => self.leave_search(app),
            // A command runs where the palette was opened: in the list, or else on the page.
            Some(search::Chosen::Run(command)) => {
                self.leave_search(app);
                // One that works anywhere runs over the view the palette covered.
                let anywhere = keys::entry_of(command).place == Place::Anywhere;
                if self.over.is_some_and(|over| over != Over::List) && !anywhere {
                    self.reveal(app);
                }
                if self.works(app, command) {
                    self.run(app, command);
                }
            }
            Some(search::Chosen::Settings(section)) => {
                self.leave_search(app);
                if self.over.is_some_and(|over| over != Over::List) {
                    self.reveal(app);
                }
                if self.works(app, Command::Settings) {
                    self.open_settings(app, Some(section));
                }
            }
            // As ctrl+t does, the new thread being started, which holds its first message, keeps the page.
            Some(search::Chosen::Open(_) | search::Chosen::Find { .. } | search::Chosen::Project(_))
                if self.starting() =>
            {
                self.draw_over(app)
            }
            // As T3 Code opens a project chosen in its palette: at its latest thread that is neither settled nor
            // archived, among its own machine's, and only where it has none at a new thread.
            Some(search::Chosen::Project(project)) => {
                let project = At::new(self.on, project);
                let folder = self.list.on(self.on).project(project.id).map(|project| project.folder.clone());
                match (self.list.newest_open_in(project), folder) {
                    (Some(thread), _) => {
                        self.find_after = None;
                        self.open(app, thread);
                    }
                    (None, Some(folder)) => {
                        let (_, agent, _) = self.here();
                        let new = self.new_from_here(self.on, agent, folder);
                        self.show_page(app, self.on, Shown::New(new));
                    }
                    (None, None) => self.draw_over(app),
                }
            }
            Some(search::Chosen::Open(id)) => {
                self.find_after = None;
                self.open(app, At::new(self.on, id));
            }
            Some(search::Chosen::Find { thread, item, find }) => {
                let thread = At::new(self.on, thread);
                self.find_after = Some((thread, find, item));
                self.open(app, thread);
                self.find_waiting(app);
            }
            None => self.draw_over(app),
        }
        true
    }

    /// Asks the daemon of the page's machine to search for what is typed in the search, for its change numbered
    /// `typed`, if that is the last, and draws the search.
    fn search_due(&mut self, app: &App, typed: u64) {
        if let Some(ask) = self.search.due(typed)
            && !(self.up(self.on) && (self.send)(self.on, ask))
        {
            self.search.unanswered("the daemon cannot be reached");
        }
        if matches!(self.over, Some(Over::Search | Over::Keys)) {
            self.draw_over(app);
        }
    }

    /// Says, where the user waits to open it, why the daemon would not open the thread chosen: in the search, while
    /// it shows, and else in the list.
    fn refuse_open(&mut self, app: &App, reason: &str) {
        self.find_after = None;
        if self.over == Some(Over::Search) {
            self.search.tell(format!("Cannot open it: {}", shown_reason(app, reason)));
            self.draw_over(app);
        } else {
            self.list.refuse(app, reason);
        }
    }

    /// Opens find on the thread shown, if a thread the daemon has shows, holding `query` if one is given, and looks
    /// for what it holds: from the message `from`, if one is given, and else from the top of what shows. Opened
    /// already, it looks again from there.
    fn open_find(&mut self, app: &App, query: Option<&str>, from: Option<ItemId>) {
        let Shown::Thread(conversation) = &self.shown else { return };
        self.find.open(query);
        conversation.borrow_mut().find(app, &self.find.query(), from);
        self.find_ran = self.find_typed;
        self.refresh(app);
    }

    /// Opens find on the thread chosen in the search, once it shows, at the message that matched there.
    fn find_waiting(&mut self, app: &App) {
        if let Some((thread, query, item)) = self.find_after.take() {
            if self.shown_id() == Some(thread) && self.over.is_none() {
                self.open_find(app, Some(&query), Some(item));
            } else if self.wanted == Some(thread) {
                self.find_after = Some((thread, query, item));
            }
        }
    }

    /// Takes it that what is typed in the find line has changed, and says the number of the change.
    fn find_changed(&mut self) -> u64 {
        self.find_typed += 1;
        self.find_typed
    }

    /// Has find look for what is typed in its line, for the change numbered `typed`, if that is the last and find
    /// has yet to look for it.
    fn find_due(&mut self, app: &App, typed: u64) {
        if typed != self.find_typed || self.find_ran == typed || !self.find.is_open() {
            return;
        }
        if let Shown::Thread(conversation) = &self.shown {
            conversation.borrow_mut().find(app, &self.find.query(), None);
        }
        self.find_ran = typed;
        self.refresh(app);
    }

    /// Acts on `key` while find is open, and says whether it did: enter steps to the next match and shift+enter to
    /// the one before, once find has looked for what was typed last; escape closes find; and the conversation's
    /// scrolling keys scroll it. Every other key is typed in the line.
    fn find_key(&mut self, app: &App, key: &KeyEvent) -> bool {
        let Shown::Thread(conversation) = &self.shown else { return false };
        let conversation = conversation.clone();
        let forward = match () {
            () if key.matches("escape") => {
                self.find.close();
                conversation.borrow_mut().end_find();
                self.message.focus();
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
        if self.find_ran == self.find_typed {
            conversation.borrow_mut().find_step(app, forward);
        } else {
            self.find_due(app, self.find_typed);
        }
        self.refresh(app);
        true
    }

    /// Redraws what shows the list: the threads, if they show, the palette, and the thread's word of the others that
    /// ask; and tells the user of each thread that has come to want them.
    fn list_changed(&mut self, app: &App) {
        self.find_home(app);
        self.browse();
        let rows = self.list.row_threads().map(|(id, thread, asks)| {
            (id, thread.title.as_str(), Watched { state: thread.state, asks, unseen: thread.unseen })
        });
        self.notifications.watch(app, self.focused, rows);
        self.draw_threads(app);
        if self.over == Some(Over::Search) {
            self.draw_over(app);
        }
        self.refresh(app);
    }

    /// Asks the daemon of the machine the list asks for a folder of for the folders under what is typed, where the list
    /// has yet to ask for them.
    fn browse(&mut self) {
        let Some((machine, asks)) = self.list.browse() else { return };
        if !(self.up(machine) && (self.send)(machine, asks)) {
            self.list.not_browsed();
        }
    }

    /// Takes it that the user changed what is typed in the list.
    fn list_typed(&mut self, app: &App) {
        self.list.typed_anew();
        self.list_changed(app);
    }

    /// Colors the screen's own widgets in the theme in force, those whose colors stay as they are drawn.
    fn dress(&self, app: &App) {
        let theme = app.theme();
        for quiet in [&self.title, &self.status, &self.tray, &self.runs_alone, &self.aside, &self.cue] {
            quiet.fg(theme.muted);
        }
        for plain in [&self.asks, &self.subagent_lead, &self.limits] {
            plain.fg(theme.foreground);
        }
        self.refusal.fg(theme.error);
        self.others.fg(theme.warning);
        self.message_box.border_color(self.box_edge(&theme)).bg(theme.input_bg);
        self.message.in_theme(&theme);
    }

    /// The message box's edge: lit unless a companion beside it has the keys, whose bar is lit then instead, so that
    /// one pane at a time shows it has them.
    fn box_edge(&self, theme: &Theme) -> Color {
        if matches!(self.panes.keys(), Pane::Companion(_)) { theme.border } else { theme.accent }
    }

    /// Draws everything in the theme [`Look`] gives now, where that is not the one in force: what shows, and the
    /// conversation, the terminal, and each view as it next shows.
    fn retheme(&mut self, app: &App) {
        let theme = self.look.theme(app);
        if theme == app.theme() {
            return;
        }
        app.set_theme(theme);
        if let Shown::Thread(conversation) = &self.shown {
            conversation.borrow_mut().retheme(app);
        }
        self.terminal.retheme(app);
        self.redraw(app);
    }

    /// Shares the terminal's columns out again, and redraws all that shows, as for a terminal of a new size.
    fn redraw(&mut self, app: &App) {
        self.frame(app);
        self.draw(app);
    }

    /// Draws the threads, the panes, and whatever shows in their place or over them, each in the room it has.
    fn draw(&mut self, app: &App) {
        if self.beneath() != Some(Over::List) {
            self.draw_threads(app);
        }
        self.draw_companions(app);
        self.draw_over(app);
        self.refresh(app);
    }
}

/// `texts`, each on lines of its own, above `typed`.
/// The texts of `submitted`, what was sent and not taken, and all the files attached to them, in order.
fn unsent(submitted: Option<Vec<Submitted>>) -> (Vec<String>, Vec<Upload>) {
    let (mut texts, mut files) = (Vec::new(), Vec::new());
    for sent in submitted.into_iter().flatten() {
        texts.push(sent.text);
        files.extend(sent.files);
    }
    (texts, files)
}

fn above(texts: Vec<String>, typed: &str) -> String {
    texts.into_iter().chain([typed.to_owned()]).filter(|text| !text.is_empty()).collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::ARM_AFTER;
    use crate::testing::*;
    use lithium_protocol::Bytes;
    use lithium_protocol::{
        Answer, FileEntry, Head, Heard, ItemId, ItemKind, Limit, Limits, Models, NewWorktree, Place, ProjectRepository,
        Question, RemoteChild, Reply, Setting, Settings, Takes, ThreadEvent, ThreadState, ThreadSummary, Used, Window,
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

    /// A paste of a file's path, as a terminal pastes a file dropped on it, attaches the file, as a paste of 32 KiB of
    /// text attaches the text, and the message sent carries both rather than the paste's text.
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

    /// What was typed for a thread and not sent is in its box when the interface starts again, kept on quitting
    /// though typing had not paused; once sent, it is not.
    #[test]
    fn a_threads_draft_is_in_its_box_after_the_interface_quits_and_starts_again_until_it_is_sent() {
        let directory = TestDirectory::new("drafts");
        let open = || starting_with(80, 20, Start::Thread(Box::new(earlier())), Drafts::in_state(&directory.0));
        let typed = |app: &TestApp| boxed(&settled(app)).contains("Half a thought");
        let (first, _) = open();
        first.type_text("Half a thought");
        first.press("ctrl+c");

        let (again, sent) = open();
        let kept = typed(&again);
        again.press("enter");
        again.press("ctrl+c");

        assert!(kept, "the draft is not in the box:\n{}", settled(&again));
        assert_eq!(unnamed(&sent.borrow()), [message(THREAD, "Half a thought")]);
        assert!(!typed(&open().0), "the draft sent is back in the box");
    }

    /// Up puts the prompts the user sent back in the box, newest first, and Down goes forward again, past the newest
    /// to an empty box, as T3 Code's composer does; but Up never takes the place of what the user is typing.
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
        // The turn the second message opened runs still, so each goes into it.
        assert_eq!(unnamed(&sent.borrow()), texts.map(|text| message_into(THREAD, text, ItemId(2))));
    }

    /// While a menu shows, enter chooses from it rather than sending what is half typed: the file chosen is mentioned
    /// in its place, and only the next enter sends the message, the mention in it.
    #[test]
    fn enter_in_an_open_menu_mentions_the_file_and_sends_nothing() {
        let (app, sent) = screen();
        app.type_text("Read @mai");
        let request = sent.borrow().iter().rev().find_map(|sent| match sent {
            ClientMessage::Files { request, folder, query } if folder == "/home/someone/project" && query == "mai" => {
                Some(*request)
            }
            _ => None,
        });
        let entries = vec![FileEntry { path: "src/main.rs".to_owned(), folder: false }];
        app.proxy().send(DaemonMessage::Files { request: request.unwrap(), entries, truncated: false }).unwrap();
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

    /// The bar names the thread's project by its title, as T3 Code's header does, never its folder, and follows where
    /// Git says the folder stands, as the daemon tells it: a branch, a commit off every branch, a worktree the daemon
    /// made, and nothing at all for a folder in no repository.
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

    /// However narrow the terminal, the bar is one row, and where the thread stands shows at its end, cut there if it
    /// must be, set off from whatever of the title shows.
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
            // The session row, if there is room for it, says only that the limits are not yet known.
            let mut under = frame.lines().skip(1).map(str::trim_start).skip_while(|row| row.starts_with("limits:"));
            let under = under.next().unwrap();
            assert!(under.starts_with("No"), "{width}: the bar took two rows\n{frame}");
        }
    }

    /// While the link is down the page says so under its bar, and why, and that it is reconnecting; nothing is sent,
    /// and what is typed stays in the box. The list says it is reconnecting too.
    #[test]
    fn while_the_link_is_down_the_page_says_why_and_that_it_reconnects_and_a_message_stays_in_the_box() {
        let (app, sent) = asked();
        app.proxy().send(dropped()).unwrap();

        app.type_text("Are you there?");
        for key in ["enter", "escape", "ctrl+y", "ctrl+n"] {
            app.press(key);
        }
        let frame = settled(&app);
        app.press("ctrl+t");
        let list = settled(&app);

        assert!(sent.borrow().is_empty(), "sent {:?} while the link was down", sent.borrow());
        assert!(rows(&frame)[0].ends_with("· test reconnecting"), "{frame}");
        let said = "No link to the daemon: the daemon closed the connection. Reconnecting; until then nothing is sent, \
                    and what you type stays in the box.";
        assert_eq!(under_bar(&frame), said, "{frame}");
        assert!(boxed(&frame).contains("Are you there?"), "the message left the box:\n{frame}");
        assert_eq!(rows(&list)[0], "Projects reconnecting", "{list}");
    }

    /// The keys view names a command by the key that runs it now: one the keybindings file has rebound shows by the
    /// key bound, and not by the table's, which no longer runs it.
    #[test]
    fn the_keys_view_names_a_rebound_command_by_the_key_bound_and_not_the_default() {
        rebind(r#"[{ "key": "alt+d", "command": "diff.toggle" }]"#);
        let (app, _) = screen();
        app.press("alt+k");
        app.type_text("diff");
        app.advance(search::PAUSE);
        let keys = settled(&app);

        assert!(keys.contains("alt+d"), "the key bound is not named:\n{keys}");
        assert!(!keys.contains("ctrl+o"), "the default key is still named:\n{keys}");
    }

    /// Opens the thread numbered `thread`, titled `title`, from the palette, as the daemon answers its request numbered
    /// `request` for the title typed.
    fn palette_open(app: &TestApp, title: &str, thread: u64, request: u64) {
        use lithium_protocol::FoundThread;
        app.press("ctrl+k");
        app.type_text(title);
        app.advance(search::PAUSE);
        let threads = vec![FoundThread { thread: ThreadId(thread), hint: None }];
        app.proxy().send(DaemonMessage::Found { request, threads, messages: Vec::new() }).unwrap();
        settled(app);
        app.press("enter");
    }

    /// `thread` changed by `events`.
    fn changed(mut thread: Thread, events: &[ThreadEvent]) -> Thread {
        for event in events {
            thread.apply(event);
        }
        thread
    }

    /// The thread [`earlier`] once another exchange has happened in it.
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

    /// Beside the page the threads mark the row of the thread the page shows, and the mark follows to a thread opened
    /// from them.
    #[test]
    fn the_threads_beside_the_page_mark_the_thread_it_shows_and_follow_one_opened_from_them() {
        let (app, _) = listing(120, 24, threads());
        let first = settled(&app);
        app.press("ctrl+t");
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

    /// Once the link is back the screen asks the new connection for the list and for each thread it follows, the one
    /// shown first; each, opened again, takes the place of what the screen held of it, so that what happened
    /// meanwhile shows, once, and a turn that ended meanwhile shows as ended; and the thread not shown shows so at
    /// once when it is gone back to.
    #[test]
    fn once_the_link_is_back_each_thread_followed_is_opened_again_and_shows_what_happened_meanwhile_once() {
        let (app, sent) = listing(80, 30, threads());
        app.press("ctrl+t");
        app.press("enter");
        app.proxy().send(DaemonMessage::Opened { thread: notes(4) }).unwrap();
        settled(&app);
        app.press("ctrl+t");
        for key in ["down", "down", "enter"] {
            app.press(key);
        }
        app.proxy().send(dropped()).unwrap();
        settled(&app);
        let sent_down = unnamed(&sent.borrow());
        app.proxy().send(Reconnected).unwrap();
        settled(&app);
        let sent_back = sent.borrow()[sent_down.len()..].to_vec();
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
        app.press("ctrl+t");
        app.press("enter");
        let other = settled(&app);

        // Going back to the thread shown asks the daemon only to look where its folder stands.
        let look = ClientMessage::Look { thread: ThreadId(1) };
        assert_eq!(sent_down, [ClientMessage::Open { thread: ThreadId(4) }, look]);
        let open = |id| ClientMessage::Open { thread: ThreadId(id) };
        assert_eq!(sent_back, [ClientMessage::List, open(1), open(4)]);
        let then = besides_visits(&sent.borrow()[sent_down.len() + sent_back.len()..]);
        assert_eq!(then, [ClientMessage::Look { thread: ThreadId(4) }], "going back to the other asked for it again");
        assert!(in_order(&shown, &["Earlier answer", "Asked meanwhile", "Answered meanwhile"]), "{shown}");
        assert_eq!(shown.matches("Earlier answer").count(), 1, "{shown}");
        assert_eq!(shown.matches("Asked meanwhile").count(), 1, "{shown}");
        assert!(!shown.contains("No link"), "{shown}");
        assert_eq!(rows(&other)[0], "Write the notes · test idle", "{other}");
        assert!(!other.contains("ctrl+y"), "the request that ended meanwhile still asks:\n{other}");
    }

    /// The thread [`earlier`] once its next turn has put `questions` to the user, as the item 3, which `replies`
    /// have been given to, in order.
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

    /// A reply handed to the link that the daemon never took is let go without words, as an answer to a request is:
    /// once caught up the question still asks, the words typed are still in the box, and the keys reply again after
    /// their moment.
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

    /// Questions replied to while the link was down continue the copy held, and once caught up the next question
    /// asks, its mark on its first row, whatever row was marked before, and its keys act after their moment.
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

    /// Until the thread shown is caught up on the new connection, which then follows it, nothing is sent to it, and
    /// the page says why; the keys that answer a request act once it has shown again for a moment.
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

    /// A thread the daemon holds, numbered `id`, in `folder`, whose one message, `text`, has been answered.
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

    /// What the page says under its bar, its rows joined as [`wrapped`] broke them: between words, or after a slash.
    fn under_bar(frame: &str) -> String {
        // A thread's session row, which for the threads here says no more than that their limits are not yet known.
        let session = |row: &&str| row.trim().starts_with("limits:");
        let rows: Vec<&str> =
            frame.lines().skip(1).skip_while(session).take_while(|row| !row.trim().is_empty()).collect();
        let rows: Vec<String> =
            rows.iter().take_while(|row| !row.contains('┃')).map(|row| row.trim().to_owned()).collect();
        rows.join(" ").replace("/ ", "/")
    }

    /// The screen once the link has dropped and come back, and the new connection has listed `threads`, and their
    /// projects, with the project of [`PROJECT`] among them, which stays once its threads are gone.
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

    /// A daemon back on the same socket with another store numbers its own threads as the last did. What it opens
    /// as the thread shown, but made by another start, is another thread: the screen lets its copy go and says
    /// so, sends nothing to the other, and keeps what was typed, which ctrl+r puts in the box of the new thread its
    /// page becomes, where the one let go worked; the other shows, as a thread never opened, once chosen in the list.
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
        app.press("ctrl+r");
        app.press("enter");
        let sent_then = unnamed(&sent.borrow());

        assert_eq!(rows(&let_go)[0], "new thread · project · test idle", "{let_go}");
        let gone = "what it holds as thread 1 is another conversation, in /srv/other";
        let said = format!(
            "The daemon no longer has this thread: {gone}. Enter starts a new thread here. Kept: what you had typed \
             for the thread “Earlier question”, in ~/project, which the daemon no longer has ({gone}). ctrl+r puts it \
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
        app.press("ctrl+t");
        app.press("enter");
        let other = settled(&app);
        app.press("enter");

        assert_eq!(rows(&other)[0], "Another store's question · test idle", "{other}");
        assert!(other.contains("Its answer") && !other.contains("Earlier answer"), "{other}");
        assert!(!boxed(&other).contains("Typed for"), "what was typed for the thread let go went to another:\n{other}");
        let (open, look) = (ClientMessage::Open { thread: THREAD }, ClientMessage::Look { thread: THREAD });
        assert_eq!(
            besides_visits(&sent.borrow()),
            [ClientMessage::List, open, look],
            "choosing the other asks only where it stands"
        );
    }

    /// A thread the daemon says it does not have is forgotten: what was typed for it is kept, it is never asked for
    /// again by itself, and a thread the daemon later gives its number is that thread,
    /// asked for once on each new connection.
    #[test]
    fn a_thread_the_daemon_does_not_have_is_forgotten_and_its_number_is_free_for_a_thread_of_the_daemons() {
        let (app, sent) = screen();
        app.type_text("Typed for the earlier thread");
        back(&app, Vec::new());
        app.proxy().send(DaemonMessage::Refused { reason: "this daemon has no thread 1".to_owned() }).unwrap();
        let forgotten = settled(&app);
        app.proxy().send(listed(summary(1, PROJECT, "Made anew", ThreadState::Idle))).unwrap();
        settled(&app);
        app.press("ctrl+t");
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

    /// A thread the daemon starts with the number of one it no longer has is followed once, as it is the only one.
    #[test]
    fn a_thread_started_with_the_number_of_one_forgotten_is_asked_for_once_on_the_next_connection() {
        let (app, sent) = screen();
        app.type_text("Typed for the earlier thread");
        back(&app, Vec::new());
        app.proxy().send(DaemonMessage::Refused { reason: "this daemon has no thread 1".to_owned() }).unwrap();
        settled(&app);
        app.press("ctrl+r");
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

    /// What was typed for a thread followed and not shown that the daemon no longer has is kept, which the page shown
    /// says, naming whose it was, and goes in its box only by ctrl+r.
    #[test]
    fn what_was_typed_for_a_thread_not_shown_that_the_daemon_no_longer_has_is_kept_and_the_page_shown_says_so() {
        let (app, sent) = listing(80, 30, threads());
        app.press("ctrl+t");
        app.press("enter");
        app.proxy().send(DaemonMessage::Opened { thread: notes(4) }).unwrap();
        settled(&app);
        app.type_text("Typed for the notes");
        app.press("ctrl+t");
        for key in ["down", "down", "enter"] {
            app.press(key);
        }
        app.type_text("Typed here");
        back(&app, threads());
        app.proxy().send(DaemonMessage::Opened { thread: earlier() }).unwrap();
        app.proxy().send(DaemonMessage::Refused { reason: "this daemon has no thread 4".to_owned() }).unwrap();
        let frame = settled(&app);
        app.press("ctrl+r");
        let taken = settled(&app);

        assert_eq!(rows(&frame)[0], "Earlier question · project · test idle", "{frame}");
        let said = "Kept: what you had typed for the thread “Write the notes”, in ~/project, which the daemon no longer \
                    has (this daemon has no thread 4). ctrl+r puts it in the box.";
        assert_eq!(under_bar(&frame), said, "{frame}");
        assert!(!boxed(&frame).contains("Typed for the notes") && boxed(&frame).contains("Typed here"), "{frame}");
        assert!(in_order(&boxed(&taken), &["Typed for the notes", "Typed here"]), "{taken}");
        assert_eq!(sent.borrow().iter().filter(|sent| matches!(sent, ClientMessage::Send { .. })).count(), 0);
    }

    /// A message the user submits that the connection, already ended, does not take waits for the link to come back,
    /// and is sent then, once, by the name it was first sent with; nothing is back in the box.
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

    /// A message written to a connection that dropped before the daemon showed it took it is taken if the thread,
    /// once caught up, holds a message of its name, and else is sent again by that name, which the daemon takes once
    /// however many times it comes. A message of the same text that another client sent does not pass for it.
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

    /// A message the daemon could not keep, which it says it did not take, is back in the box at once, saying so, and
    /// waits on nothing more: it is not sent again once the link is back, nor given back a second time.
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

    /// A new thread's first message, sent once the daemon had started it, that the daemon had not shown it took as
    /// the link dropped, is sent again by its name once the thread, caught up, shows it has yet to take it.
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

    /// The daemon's whole thread, as a client that fell behind is sent it, settles what was handed to the daemon as
    /// every other copy of a thread does: a message it holds by its name was taken, and is no longer waited on, so a
    /// link that then drops for good gives nothing back.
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

    /// A link that will not come back can never show whether the daemon took what it was last handed, so that goes
    /// back in its box at once, saying so.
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

    /// What was typed for a thread the daemon no longer has is kept by the screen, whatever shows as it is let go and
    /// wherever the user goes next, until the user puts it in a box: the list, a thread chosen there, a new thread.
    #[test]
    fn what_was_typed_for_a_thread_let_go_behind_the_list_is_kept_wherever_the_user_goes_next() {
        let kept = "Kept: what you had typed for the thread “Earlier question”, in ~/project, which the daemon no \
                    longer has (this daemon has no thread 1). ctrl+r puts it in the box.";
        for next in ["enter", "n"] {
            let (app, _) = screen();
            app.type_text("Typed for the earlier thread");
            app.press("ctrl+t");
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
            app.press("ctrl+r");
            let taken = settled(&app);

            assert!(under_bar(&elsewhere).contains(kept), "{next}:\n{elsewhere}");
            assert!(boxed(&taken).contains("Typed for the earlier thread"), "{next}:\n{taken}");
            assert!(!taken.contains("Kept:"), "{next}:\n{taken}");
            let said = "In the box: what you had typed for the thread “Earlier question”, in ~/project, which the \
                        daemon no longer has (this daemon has no thread 1).";
            assert!(under_bar(&taken).contains(said), "{next}:\n{taken}");
        }
    }

    /// Each text kept keeps its own word of whose it was, however many are kept, and keeps it in the box it is put in.
    #[test]
    fn each_text_kept_says_whose_it_was_for_as_long_as_it_is_kept_or_in_the_box() {
        let (app, _) = listing(80, 30, threads());
        app.press("ctrl+t");
        app.press("enter");
        app.proxy().send(DaemonMessage::Opened { thread: notes(4) }).unwrap();
        settled(&app);
        app.type_text("Typed for the notes");
        app.press("ctrl+t");
        for key in ["down", "down", "enter"] {
            app.press(key);
        }
        app.type_text("Typed for the earlier thread");
        back(&app, Vec::new());
        app.proxy().send(DaemonMessage::Refused { reason: "this daemon has no thread 1".to_owned() }).unwrap();
        app.proxy().send(DaemonMessage::Refused { reason: "this daemon has no thread 4".to_owned() }).unwrap();
        let both = settled(&app);
        app.press("ctrl+r");
        app.press("ctrl+r");
        let taken = settled(&app);

        let said = rows(&both).join(" ");
        assert!(said.contains("Kept: what you had typed for the thread “Earlier question”"), "{both}");
        assert!(said.contains("1 more is kept after it."), "{both}");
        let said = rows(&taken).join(" ");
        assert!(said.contains("In the box: what you had typed for the thread “Earlier question”"), "{taken}");
        assert!(said.contains("In the box: what you had typed for the thread “Write the notes”"), "{taken}");
        assert!(in_order(&boxed(&taken), &["Typed for the notes", "Typed for the earlier thread"]), "{taken}");
    }

    /// What was typed on a new thread's page, which no thread keeps, is kept by the screen once the user goes
    /// elsewhere, and a thread that had no message yet is named by its folder and agent.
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
        app.press("ctrl+t");
        app.press("enter");
        app.proxy().send(DaemonMessage::Opened { thread: notes(4) }).unwrap();
        let left = settled(&app);

        let said = "Kept: what you had typed for a new thread in ~/project, on test, which was not started. ctrl+r \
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

    /// A reason from the daemon or the system shows as everything else from outside does, its control characters
    /// and escape sequences read as a terminal would leave them, so that it never cuts off or runs into the
    /// interface's own words, and is measured as it shows.
    #[test]
    fn a_reason_from_outside_shows_cleaned_and_never_cuts_off_what_is_said_around_it() {
        let reason = "cut\roff\tby \x1b]0;payload\x07this";
        let (app, _) = screen();
        app.proxy().send(Disconnected { reason: reason.to_owned(), ..dropped() }).unwrap();
        let down = settled(&app);
        let (app, _) = listing(80, 24, threads());
        app.press("ctrl+t");
        app.press("down");
        app.press("enter");
        app.proxy().send(DaemonMessage::Refused { reason: reason.to_owned() }).unwrap();
        let list = settled(&app);

        let said = "No link to the daemon: off by this. Reconnecting; until then nothing is sent, and what you type \
                    stays in the box.";
        assert_eq!(rows(&down)[2..4].join(" "), said, "{down}");
        assert!(list.contains("Cannot open it: off by this"), "{list}");
    }

    /// What the daemon had yet to answer when the link dropped is answered on no connection: a new thread it was
    /// starting goes on starting, and its start is sent again, by the same name, once the link is back, which the
    /// daemon answers with the thread it started, if it did, and the thread is sent its first message.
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

    /// The thread `id` as the daemon opens it, as the thread 4 of [`threads`] is: its turn asks to write the notes, as
    /// the item 2, through its call, the item 1.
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
                takes: Takes::default(),
                at: None,
            },
        ] {
            thread.apply(&event);
        }
        thread
    }

    /// The row directly above the message box, trimmed.
    fn above_box(frame: &str) -> &str {
        let rows: Vec<&str> = frame.lines().collect();
        rows[box_top(frame).unwrap() - 1].trim()
    }

    /// Ctrl+t from a thread chooses, in the list, the first other thread that asks, and enter opens it once the
    /// daemon has. Its answer keys act only once its request has shown for a moment, as on any thread, though the
    /// thread shown before asked as it does, by a request of the same id, for long enough.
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
        app.press("ctrl+t");
        app.press("enter");
        let asked = settled(&app);
        let sent_asking = unnamed(&sent.borrow());
        app.proxy().send(DaemonMessage::Opened { thread: notes(5) }).unwrap();
        let opened = settled(&app);
        app.press("ctrl+y");
        let sent_at_once = sent.borrow().len();
        app.advance(ARM_AFTER);
        app.press("ctrl+y");

        assert_eq!(sent_asking, [ClientMessage::Open { thread: ThreadId(5) }]);
        assert!(lists(&asked), "the list went before the thread was opened:\n{asked}");
        assert_eq!(rows(&opened)[0], "Write the notes · test asking", "{opened}");
        assert!(opened.contains("? Write notes.txt · asking"), "{opened}");
        assert_eq!(sent_at_once, 1, "an answer key acted the moment the thread showed");
        let allow = ClientMessage::Answer { thread: ThreadId(5), item: ItemId(2), answer: Answer::Allow };
        assert_eq!(unnamed(&sent.borrow())[1..], [allow]);
    }

    /// A request's answer keys act only once it has been on screen, unchanged, for a moment: time behind the list does
    /// not count, for a request that came or changed there.
    #[test]
    fn a_request_that_comes_while_the_list_shows_is_not_answered_until_it_has_shown_for_a_moment() {
        let (app, sent) = screen_of_height(30);
        for message in [waiting(2, "Take notes"), event(ThreadEvent::TurnStarted { message: ItemId(2), at: None })] {
            app.proxy().send(message).unwrap();
        }
        settled(&app);
        app.press("ctrl+t");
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

    /// Coming back to a request from the list, whichever way, starts its moment over, though it had shown long
    /// enough before.
    #[test]
    fn coming_back_to_a_request_from_the_list_starts_its_moment_over_whichever_way_it_comes_back() {
        for back in ["escape", "ctrl+t", "enter"] {
            let (app, sent) = asked();
            app.proxy().send(DaemonMessage::ProjectListed { project: project(PROJECT) }).unwrap();
            app.proxy().send(listed(summary(1, PROJECT, "Earlier question", ThreadState::Asking))).unwrap();
            settled(&app);
            // Choosing the thread asks the daemon to look where it stands, which answers nothing.
            let answers = || -> Vec<ClientMessage> {
                sent.borrow().iter().filter(|sent| matches!(sent, ClientMessage::Answer { .. })).cloned().collect()
            };
            app.press("ctrl+t");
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

    /// A thread opened once stays followed: going back to it shows at once what happened while it was away, and
    /// what was typed for each thread waits in its own box. Choosing a thread asks the daemon only to look where its
    /// folder stands now, as opening one does, whether it was away or shown.
    #[test]
    fn going_back_to_a_thread_shows_at_once_what_happened_while_away_and_what_was_typed_for_it() {
        let (app, sent) = listing(80, 24, threads());
        app.type_text("Half a thought");
        app.press("ctrl+t");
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
        app.press("ctrl+t");
        for key in ["down", "down", "enter"] {
            app.press(key);
        }
        let back = settled(&app);
        app.press("ctrl+t");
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

    /// While another thread asks the user's permission, the thread shown says so above its message box, with the key
    /// that shows the list, however quiet it is itself; a request of its own is not another's.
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
        assert_eq!(above_box(&one), "another thread is asking · ctrl+t", "{one}");
        assert_eq!(above_box(&two), "2 other threads are asking · ctrl+t", "{two}");
        assert_eq!(above_box(&narrow), "2 others are asking", "{narrow}");
        assert_eq!(above_box(&none), "", "{none}");
    }

    /// Has the daemon of `app` say that the folder of the new thread shown is in a repository on `main`, its only
    /// branch and its default, which a new worktree of it then starts from.
    fn in_repository(app: &TestApp) {
        let head = GitStanding::At(Head::Branch("main".to_owned()));
        app.proxy().send(DaemonMessage::Head { folder: PROJECT.to_owned(), standing: head }).unwrap();
        let main = lithium_protocol::Branch { name: "main".to_owned(), remote: None, current: true, default: true };
        let listed = BranchList::Listed { branches: vec![main] };
        app.proxy().send(DaemonMessage::Branches { folder: PROJECT.to_owned(), listed }).unwrap();
        settled(app);
    }

    /// A screen that shows a new thread, yet to start, on `agent` in `folder`.
    fn new_thread(agent: Option<&str>, folder: &str) -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
        starting(80, 24, Start::New { agent: agent.map(str::to_owned), folder: folder.to_owned() })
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

    /// The row above the message box, which shows the worktree choice while it is made.
    fn choice(frame: &str) -> String {
        let top = box_top(frame).unwrap_or_else(|| panic!("no box:\n{frame}"));
        frame.lines().nth(top - 1).unwrap().split_whitespace().collect::<Vec<_>>().join(" ")
    }

    /// A new thread shows before it starts, with its folder and agent, and starts with the first message sent to it,
    /// which the daemon is sent once it has started the thread. Until then another message stays in the box.
    #[test]
    fn a_new_thread_starts_with_its_first_message_which_the_daemon_is_sent_once_the_thread_has_started() {
        let (app, sent) = new_thread(Some("test"), PROJECT);
        let new = settled(&app);
        app.type_text("Hello");
        app.press("enter");
        let started_asked = settled(&app);
        app.type_text("And then");
        app.press("enter");
        app.press("ctrl+t");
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

    /// A new thread that names no agent, where nothing else says which, starts on the daemon's first, which it shows
    /// once the daemon has said which that is, and its start names.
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

    /// A new thread the daemon will not start says why, and its first message goes back in the box, above anything
    /// typed since, to send again. So does one whose link drops for good before the daemon answers.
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
        app.press("ctrl+t");
        let gone = settled(&app);
        app.press("escape");
        let back = settled(&app);
        let gone_shows = gone.contains("No projects yet");
        assert!(gone_shows, "the list does not show once the start cannot be answered:\n{gone}");
        assert!(rows(&back).join(" ").contains("may or may not have it"), "{back}");
        assert!(boxed(&back).contains("Hello"), "the first message is lost:\n{back}");
    }

    /// Ctrl+g chooses to start the new thread in a new worktree of its folder's repository, on a branch whose name the
    /// user types, tab or enter going on to the message, which starts the thread there. Until the daemon answers, which
    /// may wait on Git fetching what the worktree needs, the thread shows starting, in the worktree it asked for.
    #[test]
    fn ctrl_g_starts_the_new_thread_in_a_new_worktree_on_the_branch_typed() {
        let (app, sent) = new_thread(Some("test"), PROJECT);
        in_repository(&app);
        let folder_itself = settled(&app);
        app.press("ctrl+g");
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

    /// A branch left empty, or only spaces, is the daemon's to name, and ctrl+g again starts the thread in the folder
    /// itself, with the message box to type in.
    #[test]
    fn a_worktree_branch_left_empty_is_the_daemons_to_name_and_ctrl_g_again_takes_the_worktree_away() {
        let (app, sent) = new_thread(Some("test"), PROJECT);
        in_repository(&app);
        app.press("ctrl+g");
        app.type_text("  ");
        app.press("tab");
        app.type_text("Hello");
        app.press("enter");
        let (folder_itself, sent_without) = new_thread(Some("test"), PROJECT);
        folder_itself.press("ctrl+g");
        folder_itself.type_text("feat/login");
        folder_itself.press("ctrl+g");
        folder_itself.type_text("Hello");
        let typing = settled(&folder_itself);
        folder_itself.press("enter");

        assert_eq!(unnamed(&sent.borrow()), [start_in_worktree(None, Some("main"))]);
        assert!(!typing.contains("worktree on"), "{typing}");
        assert!(boxed(&typing).contains("Hello"), "{typing}");
        assert_eq!(unnamed(&sent_without.borrow()), [start(Some("test"), PROJECT)]);
    }

    /// A new worktree chosen while the daemon has yet to say where the folder stands in Git goes with the first
    /// message whatever it says then, whether Git could not say or the folder is in no repository, for the daemon to
    /// refuse: started in the folder itself, the thread's work would land in the user's own checkout unasked.
    #[test]
    fn a_new_worktree_chosen_before_git_answers_goes_with_the_first_message_whatever_git_says() {
        for standing in [GitStanding::Unsaid, GitStanding::Outside] {
            let (app, sent) = new_thread(Some("test"), PROJECT);
            app.press("ctrl+g");
            app.press("tab");
            app.type_text("Hello");
            app.proxy().send(DaemonMessage::Head { folder: PROJECT.to_owned(), standing: standing.clone() }).unwrap();
            settled(&app);
            app.press("enter");

            assert_eq!(unnamed(&sent.borrow()), [start_in_worktree(None, None)], "{standing:?}");
        }
    }

    /// A start in a worktree the daemon refuses keeps its choice, to send again as it was or to change; a new thread
    /// chosen afterwards starts in its folder itself until ctrl+g says otherwise.
    #[test]
    fn a_start_in_a_worktree_the_daemon_refuses_keeps_its_choice_and_a_new_thread_starts_without_one() {
        let (app, sent) = new_thread(Some("test"), PROJECT);
        in_repository(&app);
        app.press("ctrl+g");
        app.type_text("main");
        app.press("tab");
        app.type_text("Hello");
        app.press("enter");
        let reason = "the repository has a branch named main already".to_owned();
        app.proxy().send(DaemonMessage::Refused { reason }).unwrap();
        let refused = settled(&app);
        app.press("ctrl+t");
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

    /// A thread chosen in the search while a new thread starts in a worktree does not take the new thread's place, as
    /// ctrl+t does not, so the first message and its files reach the thread once the daemon has started it.
    #[test]
    fn a_thread_chosen_in_the_search_while_a_new_thread_starts_leaves_its_first_message_to_reach_it() {
        let (app, sent) = listing(100, 24, vec![summary(1, PROJECT, "Earlier question", ThreadState::Idle)]);
        app.press("ctrl+t");
        app.press("n");
        in_repository(&app);
        app.press("ctrl+g");
        app.type_text("feat/login");
        app.press("tab");
        let pasted = "x".repeat(32 * 1024);
        app.paste(&pasted);
        app.type_text("Hello");
        app.press("enter");
        palette_open(&app, "Earlier question", 1, 1);
        app.proxy().send(DaemonMessage::Opened { thread: Thread::new(ThreadId(9), "test", PROJECT) }).unwrap();
        settled(&app);

        let Some(ClientMessage::Send { thread, text, attachments, .. }) = unnamed(&sent.borrow()).pop() else {
            panic!("the first message was not sent")
        };
        assert_eq!((thread, text.as_str(), attachments.len()), (ThreadId(9), "Hello", 1));
        assert_eq!(attachments[0].bytes, Bytes(pasted.into_bytes()));
    }

    /// A thread started in a worktree that the daemon no longer has once the link is back becomes a new thread where
    /// it worked, which, like any new thread, starts in its folder itself until ctrl+g says otherwise.
    #[test]
    fn a_thread_started_in_a_worktree_and_let_go_becomes_a_new_thread_without_the_worktree_choice() {
        let (app, sent) = new_thread(Some("test"), PROJECT);
        in_repository(&app);
        app.press("ctrl+g");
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

    /// An edit of a waiting message goes with its thread when another thread shows, and is in the box again on coming
    /// back while the message waits, to save; once the message no longer waits, what was typed for it is in the box
    /// above what the box held before the edit, and the page says so.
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
        let requests = std::cell::Cell::new(0);
        let away_and_back = |app: &TestApp, meanwhile: Option<ThreadEvent>| {
            requests.set(requests.get() + 2);
            palette_open(app, "Fix the flaky test", 2, requests.get() - 1);
            app.proxy().send(DaemonMessage::Opened { thread: Thread::new(ThreadId(2), "test", PROJECT) }).unwrap();
            if let Some(meanwhile) = meanwhile {
                app.proxy().send(event(meanwhile)).unwrap();
            }
            settled(app);
            palette_open(app, "Earlier question", 1, requests.get());
            settled(app)
        };
        app.type_text("draft");
        app.press("ctrl+q");
        app.type_text(", changed");
        let back = away_and_back(&app, None);
        app.press("enter");
        let saved = settled(&app);
        app.press("ctrl+q");
        app.type_text(" again");
        let gone = away_and_back(&app, Some(ThreadEvent::Steered { message: ItemId(3), at: None }));

        assert!(in_order(&back, &["Queued", "editing"]) && boxed(&back).contains("Queued, changed"), "{back}");
        assert!(boxed(&saved).contains("draft") && !saved.contains("editing"), "{saved}");
        let edited = ClientMessage::EditWaiting { thread: THREAD, item: ItemId(3), text: "Queued, changed".to_owned() };
        assert!(sent.borrow().contains(&edited), "the edit was not saved");
        assert!(gone.contains("no longer waits") && in_order(&boxed(&gone), &["Queued again", "draft"]), "{gone}");
        assert!(!gone.contains("editing"), "the edit outlived its message:\n{gone}");
    }

    /// A thread chosen in the list shows once the daemon has opened it only if the user still waits for it there: not
    /// if another has been chosen since, nor if the user has gone back and come again.
    #[test]
    fn a_thread_opened_shows_only_if_it_is_still_the_one_the_user_waits_for() {
        let (app, sent) = listing(80, 24, threads());
        app.press("ctrl+t");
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
        app.press("ctrl+t");
        // Past the project of the site, above its thread.
        for key in ["down", "down", "down", "down", "enter"] {
            app.press(key);
        }
        app.press("escape");
        app.press("ctrl+t");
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
        assert_eq!(unnamed(&sent.borrow()), [open(4), open(2), open(3)]);
        assert!(lists(&first), "the thread chosen first showed:\n{first}");
        assert_eq!(rows(&second)[0], "Fix the flaky test · test working", "{second}");
        assert!(lists(&after_going_back), "{after_going_back}");
    }

    /// N in the list shows a new thread in the folder of the thread chosen, on the agent of the thread shown, not the
    /// one chosen; escape goes back to the thread shown before; and keys typed in the list type nothing, but ctrl+c,
    /// which quits there too.
    #[test]
    fn n_in_the_list_shows_a_new_thread_where_the_thread_chosen_works_and_escape_goes_back() {
        let mut threads = threads();
        threads[2].agent = "claude".to_owned();
        let (app, sent) = listing(80, 24, threads);
        app.press("ctrl+t");
        app.type_text("x");
        app.press("escape");
        let back = settled(&app);
        app.press("ctrl+t");
        // Past the project of the site, above its thread.
        for key in ["down", "down", "down", "down", "n"] {
            app.press(key);
        }
        let new = settled(&app);
        app.type_text("Deploy it");
        app.press("enter");
        app.press("ctrl+t");
        app.press("ctrl+c");

        assert_eq!(rows(&back)[0], "Earlier question · project · test idle", "{back}");
        assert!(!boxed(&back).contains("x"), "a key typed in the list reached the message box:\n{back}");
        assert_eq!(rows(&new)[0], "new thread · site · test idle", "{new}");
        assert!(
            boxed(&new).contains("Message the agent"),
            "the key that chose the new thread typed in its box:\n{new}"
        );
        assert_eq!(unnamed(&sent.borrow()), [start(Some("test"), "/srv/site")]);
        assert!(app.is_quitting(), "ctrl+c in the list did not quit");
    }

    /// Once the daemon is gone the list says so, and a thread not opened before cannot be, while one opened before
    /// still shows, as it last stood; and a thread the daemon will not open says why in the list.
    #[test]
    fn a_thread_that_cannot_be_opened_says_why_in_the_list_and_one_opened_before_still_shows() {
        let (app, sent) = listing(80, 24, threads());
        app.press("ctrl+t");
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

    /// A turn the thread's agent starts by itself draws in the page as any turn does, its reason where a message
    /// would be, in the rows the page gives the conversation; and while another thread asks, as one woken in the
    /// background may, the page says so above its message box, beside the woken turn's own request too, on a
    /// terminal as tall as the page needs and on one too short for it.
    #[test]
    fn a_woken_turn_draws_in_its_page_and_the_notice_shows_while_a_thread_woken_elsewhere_asks() {
        let why = "Background command \"Wait\" completed";
        let notice = "another thread is asking · ctrl+t";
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

    /// The screen of a thread whose running turn asks permission for the long command [`LONG`], as the item 4, on a
    /// terminal 30 by `height`, once the request has asked for a moment; another thread asks too if `notice`.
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

    /// Whether a row of the panel ends in an ellipsis, as the request's line does where it is cut.
    fn cut_in_panel(frame: &str) -> bool {
        frame.lines().any(|row| row.trim_start().starts_with('┃') && row.trim_end().ends_with('…'))
    }

    /// On a terminal too short for the keys that answer a request whole, they do nothing and nothing names them;
    /// the request's line is cut to the rows there are. Given their rows again, they act once they have shown for a
    /// moment.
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

    /// A thread on Claude in a long folder on a branch, running on `settings` and with `limits`.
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

    /// A window `minutes` long, of the use of `models` alone if any, heard a minute before [`EPOCH`], resetting
    /// `resets` seconds after it.
    fn heard_of(minutes: u32, models: Option<Models>, used: Option<u8>, resets: Option<u64>) -> Heard {
        let window = Window { minutes: NonZeroU32::new(minutes).unwrap(), models };
        let used = used.map(|used| Used::try_from(used).unwrap());
        Heard { limit: Limit::new(window, used, resets.map(|resets| EPOCH + resets)).unwrap(), heard: EPOCH - 60 }
    }

    fn heard(minutes: u32, used: u8, resets: u64) -> Heard {
        heard_of(minutes, None, Some(used), Some(resets))
    }

    /// Where the program moves its session into another mode by itself, as Claude does on a request allowed for the
    /// session, the message box says the mode the next message would run in, which is the session's; one sent in
    /// another mode opens another session, so the box says that mode once a message waits to run in it.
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

    /// A limit says how old it is once that matters, and when its window resets, as time passes; once a window has
    /// reset, what was heard of it no longer holds, and it says so.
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

    /// The thread shown, deleted from this client or another, is let go as any thread the daemon no longer has: its
    /// page becomes a new thread where it worked and says why, and what was typed for it, and sent to it and not
    /// shown taken, is kept, which ctrl+r puts in the box.
    #[test]
    fn a_thread_deleted_while_it_shows_is_let_go_and_what_was_typed_for_it_is_kept() {
        let (app, sent) = listing(80, 24, threads());
        app.type_text("Sent and not shown");
        app.press("enter");
        app.type_text("Typed for it");
        app.proxy().send(DaemonMessage::Gone { thread: THREAD }).unwrap();
        app.proxy().send(DaemonMessage::Unlisted { thread: THREAD }).unwrap();
        let gone = settled(&app);
        app.press("ctrl+r");
        let taken = settled(&app);
        app.press("enter");

        assert_eq!(rows(&gone)[0], "new thread · project · test idle", "{gone}");
        let said = "The daemon no longer has this thread: this conversation was deleted. Enter starts a new thread \
                    here. Kept: what you had typed for the thread “Earlier question”, in ~/project, which the daemon no \
                    longer has (this conversation was deleted). ctrl+r puts it in the box.";
        assert_eq!(under_bar(&gone), said, "{gone}");
        assert!(!gone.contains("Earlier answer"), "the deleted conversation still shows:\n{gone}");
        assert!(!boxed(&gone).contains("Typed for it"), "{gone}");
        assert!(in_order(&boxed(&taken), &["Sent and not shown", "Typed for it"]), "{taken}");
        let send = message(THREAD, "Sent and not shown");
        assert_eq!(unnamed(&sent.borrow()), [send, start(Some("test"), PROJECT)]);
    }

    /// A thread followed and not shown that is deleted is let go too: what was typed for it is kept, and going back
    /// to it asks the daemon for it, which no longer has it, rather than show the conversation the screen held.
    #[test]
    fn a_thread_followed_and_not_shown_that_is_deleted_is_let_go_and_its_draft_kept() {
        let (app, sent) = listing(80, 24, threads());
        app.type_text("Draft for the earlier thread");
        app.press("ctrl+t");
        app.press("enter");
        app.proxy().send(DaemonMessage::Opened { thread: notes(4) }).unwrap();
        settled(&app);
        app.proxy().send(DaemonMessage::Gone { thread: THREAD }).unwrap();
        let gone = settled(&app);
        app.press("ctrl+t");
        for _ in 0..2 {
            app.press("down");
        }
        app.press("enter");

        let said = "Kept: what you had typed for the thread “Earlier question”, in ~/project, which the daemon no \
                    longer has (this conversation was deleted). ctrl+r puts it in the box.";
        assert!(under_bar(&gone).contains(said), "{gone}");
        assert!(gone.contains("Write the notes"), "the thread shown changed:\n{gone}");
        let open = |id| ClientMessage::Open { thread: ThreadId(id) };
        assert_eq!(unnamed(&sent.borrow()), [open(4), open(1)]);
    }

    /// A deletion confirmed in the list is sent to the daemon, whose answer comes in the order asked, so an open asked
    /// after it is answered as the open it is.
    #[test]
    fn a_deletion_confirmed_is_sent_and_answered_in_the_order_asked() {
        let (app, sent) = listing(80, 24, threads());
        app.press("ctrl+t");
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

    /// After the link comes back, the list holds numbers from the connection that ended until the daemon lists its
    /// threads again, and a daemon back on other state may hold another conversation under one, so nothing is
    /// deleted by them: a deletion asked for then says why it waits, and once the daemon has listed its threads it
    /// deletes the thread it listed.
    #[test]
    fn nothing_is_deleted_by_a_number_from_before_the_link_came_back_until_the_daemon_lists_its_threads() {
        let (app, sent) = listing(80, 24, threads());
        app.press("ctrl+t");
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

    /// A thread that delegated the task "Write the notes" to the thread 5, which asks permission to write notes.txt,
    /// and that child, as the daemon has them, with the list that names both.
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

    /// A child's permission request asks on its parent's page too, led by the child's title, and the answer keys
    /// there answer it in the child; once the child holds an answer, from any page, it asks there no more.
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

    /// The threads ctrl+k finds for what was typed: asked for once typing pauses, and shown only as the daemon
    /// answers the last request, however late an answer to one before comes. Enter on a thread whose message matched
    /// opens it with find looking for the match there.
    #[test]
    fn ctrl_k_shows_what_the_daemon_found_for_the_last_query_and_opens_a_message_match_at_find() {
        use lithium_protocol::{FoundMessage, FoundThread};
        let (app, sent) = listing(100, 24, threads());
        let found = |thread: u64| vec![FoundThread { thread: ThreadId(thread), hint: None }];
        let snippet = "I wrote the release notes for the site.";
        let marks = vec![lithium_protocol::Marked { start: 22, end: 27 }];
        let message = FoundMessage {
            thread: ThreadId(3),
            item: ItemId(1),
            user: false,
            snippet: snippet.to_owned(),
            marks,
            find: "notes".to_owned(),
        };

        let stale = FoundMessage { thread: ThreadId(2), snippet: "the notes, once".to_owned(), ..message.clone() };

        app.press("ctrl+k");
        app.type_text("the");
        app.advance(search::PAUSE);
        app.type_text(" notes");
        app.advance(search::PAUSE);
        let asked: Vec<ClientMessage> =
            unnamed(&sent.borrow()).into_iter().filter(|sent| matches!(sent, ClientMessage::Search { .. })).collect();
        app.proxy().send(DaemonMessage::Found { request: 2, threads: found(4), messages: vec![message] }).unwrap();
        app.proxy().send(DaemonMessage::Found { request: 1, threads: found(2), messages: vec![stale] }).unwrap();
        let shown = settled(&app);
        app.press("down");
        app.press("enter");
        let mut site = earlier();
        site.id = ThreadId(3);
        site.items[1].text =
            "First the plan.\n\nI wrote the release notes for the site, and **more notes** after.".to_owned();
        app.proxy().send(DaemonMessage::Opened { thread: site }).unwrap();
        let opened = settled(&app);

        let search = |query: &str, request| ClientMessage::Search { query: query.to_owned(), request };
        assert_eq!(asked, [search("the", 1), search("the notes", 2)]);
        assert!(
            in_order(&shown, &["Threads", "Write the notes", "In messages", "Deploy the site", snippet]),
            "{shown}"
        );
        assert!(!shown.contains("Fix the flaky test"), "a late answer replaced the last:\n{shown}");
        assert_eq!(unnamed(&sent.borrow()).last(), Some(&ClientMessage::Open { thread: ThreadId(3) }));
        assert!(rows(&opened).iter().any(|row| row == "Find notes 1/2"), "{opened}");
    }

    /// Ctrl+f finds what is typed in the conversation as it reads, in the user's messages and in a reply's prose,
    /// starting at what shows, and enter steps to each match after, round from the last to the first, marking it more
    /// strongly than the rest and scrolling the conversation to it.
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
        // The row the match stepped to is marked on, and the count.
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

    /// A turn that ends while the list covers the thread, a dialog over the list or not, is unseen there, done in
    /// its row, until the thread shows again, when the daemon is told it was seen; and a thread marked unread as it
    /// shows stays so on showing again.
    #[test]
    fn a_turn_that_ends_unseen_shows_done_until_its_thread_shows_and_one_marked_unread_stays_so() {
        let (app, sent) = listing(80, 24, vec![summary(1, PROJECT, "Earlier question", ThreadState::Idle)]);
        let seen = |turn| ClientMessage::Seen { thread: THREAD, turn };
        for message in [waiting(2, "Ping"), event(ThreadEvent::TurnStarted { message: ItemId(2), at: None })] {
            app.proxy().send(message).unwrap();
        }
        app.press("ctrl+t");
        app.press("ctrl+k");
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
        app.press("ctrl+t");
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

    /// Once chosen, the bell rings for each change that brings a thread to want the user, a turn completed or failed
    /// or a request, and a desktop notification names each, but only while the terminal is not focused, and never of
    /// a thread first seen.
    #[test]
    fn the_user_is_told_of_each_thread_that_comes_to_want_them_as_they_chose() {
        let (app, _) = listing(80, 24, threads());
        app.press("ctrl+t");
        let unseen = |summary| lithium_protocol::ThreadSummary { unseen: true, ..summary };
        app.proxy().send(listed(unseen(summary(2, PROJECT, "Fix the flaky test", ThreadState::Idle)))).unwrap();
        settled(&app);
        let while_off = told();
        app.proxy().send(listed(summary(2, PROJECT, "Fix the flaky test", ThreadState::Working))).unwrap();
        in_settings(&app, &["General", "Notifications with sound"]);
        (0..2).for_each(|_| app.press("escape"));
        app.event(opentui::input::Event::Focus(false));
        app.proxy().send(listed(unseen(summary(2, PROJECT, "Fix the flaky test", ThreadState::Idle)))).unwrap();
        app.proxy().send(listed(unseen(summary(9, PROJECT, "Arrived done", ThreadState::Idle)))).unwrap();
        settled(&app);
        let unfocused = told();
        app.event(opentui::input::Event::Focus(true));
        app.proxy().send(listed(summary(2, PROJECT, "Fix the flaky test", ThreadState::Asking))).unwrap();
        settled(&app);

        assert_eq!(while_off, Vec::<String>::new());
        assert_eq!(unfocused, ["bell", "Thread completed: Fix the flaky test"]);
        assert_eq!(told(), ["bell"]);
    }

    /// Moves the list's cursor to the row that holds `title`.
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

    /// Each machine's threads show in the one list, a thread numbered as another machine's thread is named by its
    /// machine, and what is done on a row goes to that row's machine; while one machine is down, the others' threads
    /// still open, and their requests still count.
    #[test]
    fn two_machines_threads_show_together_each_acted_on_at_its_own_machine_and_one_down_leaves_the_other() {
        let (app, machines, sent) = among(100, 24, Start::Thread(Box::new(earlier())), &["mini"], |_| Machine::HERE);
        let mini = machines.named("mini").unwrap();
        let list = |projects, threads| {
            let (agents, choosing, remembered) = (vec!["test".to_owned()], Vec::new(), Default::default());
            DaemonMessage::List { agents, choosing, accounts: Vec::new(), remembered, projects, threads }
        };
        app.proxy().send(list(projects_of(&threads()), threads())).unwrap();
        let far = vec![summary(1, "/Users/someone/app", "Port the app", ThreadState::Asking)];
        app.proxy().send(On { machine: mini, said: list(projects_of(&far), far) }).unwrap();
        app.press("ctrl+t");
        let both = settled(&app);
        choose(&app, "Port the app");
        app.press("enter");
        let opening = sent.borrow().last().cloned();
        let far_thread =
            Thread { folder: "/Users/someone/app".to_owned(), project: project_of("/Users/someone/app"), ..earlier() };
        app.proxy().send(On { machine: mini, said: DaemonMessage::Opened { thread: far_thread } }).unwrap();
        let far_page = settled(&app);
        app.proxy().send(On { machine: mini, said: dropped() }).unwrap();
        app.press("ctrl+t");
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

    /// A thread delegated to on another machine has no row of its own while the thread that delegated it is listed,
    /// whose row stands for it, as T3 Code's sidebar lists no subagent, though neither is on this machine; and it has
    /// one where that thread is not listed, as one archived or deleted is not.
    #[test]
    fn a_child_on_another_machine_has_no_row_while_its_parent_is_listed_and_one_once_it_is_not() {
        const APP: &str = "/Users/someone/app";
        let machines = &["studio", "mini"];
        let (app, machines, _) = among(100, 24, Start::Thread(Box::new(earlier())), machines, |_| Machine::HERE);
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
                place: Place { archived: Some(1), ..Place::default() },
                ..archived
            },
        ];
        let far = vec![
            summary(1, APP, "Port the app", ThreadState::Working),
            summary(2, APP, "Review the port", ThreadState::Idle),
        ];
        app.proxy().send(On { machine: studio, said: list(here) }).unwrap();
        app.proxy().send(On { machine: mini, said: list(far) }).unwrap();
        app.press("ctrl+t");
        let listed = settled(&app);
        let unlisted = DaemonMessage::Unlisted { thread: ThreadId(2) };
        app.proxy().send(On { machine: studio, said: unlisted }).unwrap();
        let unlisted = settled(&app);

        assert!(listed.contains("Plan the release") && !listed.contains("Port the app"), "{listed}");
        assert!(listed.contains("Review the port"), "{listed}");
        assert!(unlisted.contains("Port the app"), "{unlisted}");
    }

    /// A thread delegated to on another machine asks there, not on its parent's page, so while it asks the parent's
    /// page says another thread is asking, as for any thread but those whose requests the page asks itself.
    #[test]
    fn a_child_on_another_machine_that_asks_is_told_of_on_its_parents_page() {
        let (app, machines, _) = among(100, 24, Start::Thread(Box::new(earlier())), &["mini"], |_| Machine::HERE);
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
        app.proxy().send(On { machine: mini, said: list(far) }).unwrap();
        let shown = settled(&app);

        assert_eq!(above_box(&shown), "another thread is asking · ctrl+t", "{shown}");
    }

    /// Every machine's "No project" shows as one group, holding each machine's threads, and what is done in it goes
    /// to one machine: a key on a thread to that thread's machine, though another machine's thread there has its
    /// number, and a key on the group's row to the "No project" of the machine of the page shown, though the other
    /// machine's has its number too.
    #[test]
    fn what_is_done_in_the_one_no_project_group_goes_to_the_machine_of_the_thread_or_of_the_page_shown() {
        const SCRATCH: &str = "/home/someone/.lithium/scratch";
        let alone = Thread { folder: format!("{SCRATCH}/sort"), project: project_of(SCRATCH), ..earlier() };
        let (app, machines, sent) =
            among(100, 24, Start::Thread(Box::new(alone.clone())), &["mini"], |_| Machine::HERE);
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
        app.proxy().send(On { machine: mini, said: list("Read the paper") }).unwrap();
        app.proxy().send(On { machine: mini, said: scratch() }).unwrap();
        app.press("ctrl+t");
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
        app.proxy().send(On { machine: mini, said: DaemonMessage::Opened { thread: alone } }).unwrap();
        settled(&app);
        app.press("ctrl+t");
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

    /// The projects of one repository on two machines show as one group, holding the threads of both, each naming its
    /// machine; a project whose daemon names no repository for it stays a group of its own, though it is titled alike.
    #[test]
    fn the_projects_of_one_repository_on_two_machines_show_as_one_group_and_one_without_a_remote_stays_apart() {
        let (app, machines, _) = among(100, 24, Start::Thread(Box::new(earlier())), &["mini"], |_| Machine::HERE);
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
        app.proxy().send(On { machine: mini, said: list(far) }).unwrap();
        let repository = |folder: &str, repository: Option<&str>| ProjectRepository {
            project: project_of(folder),
            repository: repository.map(str::to_owned),
        };
        app.press("ctrl+t");
        for (machine, request) in repositories_asked() {
            let home = if machine == mini { "/Users/someone" } else { "/home/someone" };
            let projects = vec![
                repository(&format!("{home}/lithium"), Some("github.com/someone/lithium")),
                repository(&format!("{home}/notes"), None),
            ];
            app.proxy().send(On { machine, said: DaemonMessage::Repositories { request, projects } }).unwrap();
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

    /// A new thread moved to another machine before its first message starts on that machine, in its folder of the
    /// project, with what was typed for it, and in the mode chosen for it though that machine has not its agent, or,
    /// with only a model or Plan chosen, in that machine's mode for new threads: the page's own machine and folder
    /// would put the work in the wrong place, and a wider mode than chosen or set there would let the agent act
    /// unasked.
    #[test]
    fn a_new_thread_moved_to_another_machine_starts_there_in_that_machines_folder_and_mode() {
        let cases = [
            ("alt+a", "Supervised", (RuntimeMode::ApprovalRequired, false)),
            ("alt+a", "Propose a plan", (RuntimeMode::AutoAcceptEdits, true)),
            ("alt+m", "first", (RuntimeMode::AutoAcceptEdits, false)),
        ];
        for (opens, named, runs_in) in cases {
            let start = Start::New { agent: None, folder: "/home/someone/lithium".to_owned() };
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
            app.proxy().send(On { machine: Machine::HERE, said: list("test", "/home/someone/lithium") }).unwrap();
            app.proxy().send(On { machine: mini, said: list("other", "/Users/someone/lithium") }).unwrap();
            let new_threads = DaemonMessage::NewThreads { mode: RuntimeMode::AutoAcceptEdits, agent: None };
            app.proxy().send(On { machine: mini, said: new_threads }).unwrap();
            settled(&app);
            for (machine, request) in repositories_asked() {
                let home = if machine == mini { "/Users/someone" } else { "/home/someone" };
                let project = project_of(&format!("{home}/lithium"));
                let projects =
                    vec![ProjectRepository { project, repository: Some("github.com/someone/lithium".to_owned()) }];
                app.proxy().send(On { machine, said: DaemonMessage::Repositories { request, projects } }).unwrap();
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
            app.proxy().send(On { machine: mini, said: DaemonMessage::Opened { thread } }).unwrap();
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

    /// Ctrl+L on a thread of another machine shows nothing of this machine's Linear connection and issues while that
    /// machine's are read, and no key acts on them there: x disconnects nothing, and l links nothing.
    #[test]
    fn the_issues_of_one_machine_neither_show_nor_act_on_another_machines_thread_of_the_same_number() {
        use lithium_protocol::{Binding, IssueRow, LinearAnswer, LinearAsk, LinearStatus, TeamIssues};
        let (app, machines, sent) = among(100, 24, Start::Thread(Box::new(earlier())), &["mini"], |_| Machine::HERE);
        let mini = machines.named("mini").unwrap();
        let list = |projects, threads| {
            let (agents, choosing, remembered) = (vec!["test".to_owned()], Vec::new(), Default::default());
            DaemonMessage::List { agents, choosing, accounts: Vec::new(), remembered, projects, threads }
        };
        app.proxy().send(list(projects_of(&threads()), threads())).unwrap();
        let far = vec![summary(1, "/Users/someone/app", "Port the app", ThreadState::Idle)];
        app.proxy().send(On { machine: mini, said: list(projects_of(&far), far) }).unwrap();
        let answer = |answer| {
            let Some((_, ClientMessage::Linear { request, .. })) = sent.borrow().last().cloned() else { panic!() };
            app.proxy().send(DaemonMessage::Linear { request, answer }).unwrap();
            settled(&app)
        };
        app.press("ctrl+l");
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
        app.press("ctrl+t");
        choose(&app, "Port the app");
        app.press("enter");
        let far_thread =
            Thread { folder: "/Users/someone/app".to_owned(), project: project_of("/Users/someone/app"), ..earlier() };
        app.proxy().send(On { machine: mini, said: DaemonMessage::Opened { thread: far_thread } }).unwrap();
        settled(&app);
        app.press("ctrl+l");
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

    /// With A and B members and a thread of each listed, under the same number, removing A while the interface runs
    /// leaves B the machine it was: A's rows go and B's stay, and a key on B's thread or its project, and a message in
    /// B's thread once open, go to B's daemon. B listed at another address then is still the machine it was.
    #[test]
    fn a_machine_removed_leaves_each_other_machine_acted_on_at_its_own_daemon() {
        let (app, machines, sent) = among(100, 24, Start::Thread(Box::new(earlier())), &["A", "B"], |_| Machine::HERE);
        let (a, b) = (machines.named("A").unwrap(), machines.named("B").unwrap());
        let list = |folder: &str, title: &str| {
            let (agents, choosing, remembered) = (vec!["test".to_owned()], Vec::new(), Default::default());
            let threads = vec![summary(1, folder, title, ThreadState::Idle)];
            let projects = projects_of(&threads);
            DaemonMessage::List { agents, choosing, accounts: Vec::new(), remembered, projects, threads }
        };
        app.proxy().send(On { machine: a, said: list("/Users/a/app", "Port the app") }).unwrap();
        app.proxy().send(On { machine: b, said: list("/Users/b/web", "Fix the site") }).unwrap();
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
        app.press("ctrl+t");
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
        app.proxy().send(On { machine: b, said: DaemonMessage::Opened { thread: far } }).unwrap();
        settled(&app);
        app.type_text("Hello");
        app.press("enter");
        let (on, last) = sent.borrow().last().cloned().unwrap();
        app.proxy().send(reached("192.0.2.9:7300")).unwrap();
        app.press("ctrl+t");
        let moved = settled(&app);

        assert!(!left.contains("Port the app") && left.contains("Fix the site"), "{left}");
        assert_eq!(retitled, Some((b, ClientMessage::RegenerateTitle { thread: THREAD })));
        let project = project_of("/Users/b/web");
        assert_eq!(renamed, Some((b, ClientMessage::RenameProject { project, title: "web two".to_owned() })));
        assert_eq!((on, unnamed(&[last])), (b, vec![message(THREAD, "Hello")]));
        assert!(moved.contains("Fix the site"), "{moved}");
    }

    /// The cells a named key takes are reckoned apart from the text of its line, in the page's row above the message
    /// box and in a line of a view's own, so a line laid out otherwise would leave a click pressing the key beside it.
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
        app.press("ctrl+t");
        let keys = click("alt+k keys", 0);

        assert!(!found.contains("Find in thread"), "{found}");
        assert!(keys.contains("Search keys"), "{keys}");
    }

    /// A reply is acted on by the agent and cannot be taken back, so only a click on a choice replies: a press let
    /// go off the choice does not, though the button let go is told to the widget it went down on wherever the
    /// pointer is by then; and neither does a press made before the choices act, let go once they do.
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

    /// What a dialog dims stays in sight, but a click on it only puts the dialog away: a click on a choice of the
    /// question behind it does not reply, which the agent would act on.
    #[test]
    fn a_click_on_what_a_dialog_dims_puts_the_dialog_away_and_replies_to_nothing() {
        let (app, sent) = questioned(120, 30, vec![library()]);
        let frame = settled(&app);
        let row = frame.lines().position(|line| line.contains("Luxon")).unwrap() as u16;
        sent.borrow_mut().clear();
        app.press("ctrl+k");
        let dialog = settled(&app);
        app.click(110, row);
        let after = settled(&app);

        assert!(dialog.contains("Search commands"), "{dialog}");
        assert_eq!(unnamed(&sent.borrow()), Vec::new(), "a click through the dialog replied");
        assert!(!after.contains("Search commands") && after.contains("Luxon"), "{after}");
    }
}
