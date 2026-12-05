//! A thread is followed while something on screen draws from it, and each new connection is asked again for every
//! thread followed. While the link to a machine is down nothing is sent to it or kept to send later: what is typed
//! stays in the box.

use crate::accounts::{self, Accounts};
use crate::actions::{self, Actions};
use crate::agents::{self, Agent, Agents, Lineage};
use crate::attach::{self, Pasted};
use crate::branches::{self, BranchPicker};
use crate::catch_up::same;
use crate::changes::{Asked, Changes};
use crate::child::ChildPane;
use crate::chooser::{self, Chooser, Choosing, Chose, Part};
use crate::click::{Click, Clicked, Clicks, Pointed};
use crate::comments::{self, Context, Reference};
use crate::composer::{self, Label};
use crate::conversation::{self, Clipboard, Conversation, Delegated, Editing, Key, Scrolled};
use crate::details::{self, Details};
use crate::dialog::{self, Layer};
use crate::drafts::{Drafts, Written};
use crate::find::{self, FindLine};
use crate::fit::{columns, cut_end, folder_as_shown, one_line, shown_reason, wrapped, wrapped_within};
use crate::fork::{self, Fork};
use crate::frame::{self, Area, Column, Columns, Room};
use crate::group::NO_PROJECT;
use crate::interface::{Interface, LastProject};
use crate::issues::{self, Issues};
use crate::keys::{self, Command, Hint, Keys, Place, Pressed};
use crate::keys_line::{self, KeysLine};
use crate::launcher::{Aside, Launched, Launcher, Offer};
use crate::limits::{self, Form, Said};
use crate::link::{Answered, Disconnected, On, Reach, Reconnected};
use crate::links::{self, Target};
use crate::list::{Chosen, Here, List, SPIN_EVERY, Stands, branch_shown, organizing, running_badge, standing_word};
use crate::machine::{self, At, Changed, Children, Machine, Machines, ProjectAt, ThreadAt};
use crate::machines_page::{self, MachinesPage};
use crate::menu::{self, Keyed, Menu};
use crate::models::Catalog;
use crate::notify::{Notifications, Watched};
use crate::opener;
use crate::page;
use crate::panes::{Axis, Beside, Companion, Pane, Panes, Toward};
use crate::projects::{self, ProjectPicker};
use crate::pull_request::{self, PullRequestId, PullRequestPane};
use crate::recall::{self, Direction};
use crate::rewind::{self, Rewind};
use crate::schedules::{self, Schedules};
use crate::search::{self, Search};
use crate::settings::{self, Act, Apart, Section, Settings};
use crate::setup::{Set, SetupPage};
use crate::terminal::{BarKeys, Scroll, TerminalFocused, TerminalPage, Typed};
use crate::theme::{self, BAR, BLOCK_SIDES, LEFT, Look, RIGHT, Switched, Themed};
use crate::viewer::{self, FileId, FilePane};
use crate::visibility;
use crate::worktree::Choice;
use crate::writer::{WriterPage, Wrote};
use lithium_protocol::machines::{MachinesRequest, Member, UnusedCode};
use lithium_protocol::{
    Account, Answer, BranchList, ClientMessage, ContentHash, DaemonMessage, DefaultModel, Defaults, GitStanding, Head,
    ItemId, ItemKind, ModelList, NewWorktree, OptionValue, Organize, Project, ProjectId, PullRequestAct,
    PullRequestActed, PullRequestDetail, PullRequestLink, PullRequestSnapshot, Remembered, Reply, RuntimeMode,
    ScheduleAct, ScheduledTask, Selection, SendId, Task, TaskStatus, TerminalNumber, Thread, ThreadEvent, ThreadId,
    ThreadState, ThreadSummary, Upload,
};
use opentui::input::{Event, KeyEvent, KeyEventKind, Modifiers, MouseButton, MouseEvent, MouseEventKind};
use opentui::native::{ClipboardOutcome, EditorQuery, WrapMode};
use opentui::prelude::*;
use opentui::style::Span;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io;
use std::net::SocketAddr;
use std::ops::Range;
use std::rc::{Rc, Weak};
use std::time::Duration;

pub enum Start {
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
    start: Start,
    home: Option<String>,
    machines: Machines,
    kept: Drafts,
    notifications: Notifications,
    visibility: visibility::Kept,
    mut look: Look,
    keys: Keys,
    interface: Interface,
    now: impl Fn() -> u64 + 'static,
    clipboard: impl Fn(&App, &str) -> bool + 'static,
    send: impl FnMut(Machine, ClientMessage) -> bool + 'static,
    reach: Box<dyn Reach>,
) {
    look.colors(app).apply(app);
    look.follow(app);
    crate::highlight::register();
    let (width, height) = app.size();
    let (room, lane) = (Room::new(width, height), Room::new(width, height));
    let rooms = Rooms { changes: Room::new(0, height), launcher: Room::new(0, height) };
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
    let tray = Text::new(app, "").wrap(WrapMode::None).visible(false);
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
    let message_box =
        theme::block(app).padding_y(1).child(&tray).child(&message).child(&subagent_bar).child(&footer.view);
    let composer = View::new(app).padding_edge(Edge::Left, BAR).padding_edge(Edge::Right, RIGHT).child(&message_box);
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
    let choice = Choice::new(app, &lane, &message);
    let find = FindLine::new(app, &lane);
    let menu = Menu::new(app, &lane, &clicks);
    let body = View::new(app).column();
    let foot = View::new(app)
        .column()
        .child(&others_row)
        .child(&cue_row)
        .child(&choice.view)
        .child(&composer)
        .child(&strip.view)
        .child(&below)
        .child(&menu.view);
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
    let changes = Changes::new(app, &rooms.changes, named(), &clicks);
    let launcher = Launcher::new(app, &rooms.launcher, &clicks);
    let popup = Layer::new(app, &clicks, dialog::VIEW);
    let dialog = popup.room();
    let chooser = Chooser::new(app, dialog, named(), &clicks);
    let branch_picker = BranchPicker::new(app, dialog, named(), &clicks);
    let project_picker = ProjectPicker::new(app, dialog, named(), &clicks);
    let agents = Agents::new(app, dialog, named(), &clicks);
    let actions = Actions::new(app, dialog, named(), &clicks);
    let accounts = Accounts::new(app, dialog, named(), &clicks, {
        let now = now.clone();
        Box::new(move || now())
    });
    let rewind = Rewind::new(app, dialog, named(), &clicks);
    let fork = Fork::new(app, dialog, named(), &clicks);
    let search = Search::new(app, dialog, named(), &clicks, home.clone());
    let issues = Issues::new(app, dialog, named(), &clicks);
    let schedules = Schedules::new(app, dialog, named(), &clicks);
    let writer = WriterPage::new(app, dialog, named(), &clicks);
    let setup_page = SetupPage::new(app, dialog, named(), &clicks);
    let machines_page = MachinesPage::new(app, dialog, named(), &clicks);
    let settings_view = Settings::new(app, dialog, named(), &clicks);
    let page_keys = named();
    page_keys.clicked_in(&cue);
    let aside_keys = named();
    aside_keys.clicked_in(&aside);
    let asks_keys = keys_line::Named::new(&clicks);
    asks_keys.clicked_in(&asks);
    let details = Details::new(app, &beside, &clicks);
    let rules = Text::new(app, "").wrap(WrapMode::None).absolute().position(Edge::Left, 0).position(Edge::Top, 0);
    let refused_text = Text::new(app, "").wrap(WrapMode::None);
    let refused = View::new(app).absolute().height(1).z_index(1).child(&refused_text).visible(false);
    let main = View::new(app).row().grow(1.0).child(&rules).child(&page);
    for companion in [&changes.view, &launcher.view] {
        main.add(&companion.absolute());
    }
    main.add(&refused);
    for view in [
        &chooser.view,
        &branch_picker.view,
        &project_picker.view,
        &agents.view,
        &actions.view,
        &rewind.view,
        &fork.view,
        &search.view,
    ] {
        popup.add(view);
    }
    for view in [
        &issues.view,
        &accounts.view,
        &schedules.view,
        &writer.view,
        &setup_page.view,
        &machines_page.view,
        &settings_view.view,
    ] {
        popup.add(view);
    }
    app.root().add(&View::new(app).row().grow(1.0).child(&list.view).child(&main).child(&details.view));
    app.root().add(&popup.view);
    // Added last, over everything, as they ask only while it has the keyboard.
    app.root().add(&list.popup.view);
    app.root().add(&list.menu.view);
    let mut following = HashSet::new();
    let models = Catalog::default();
    let homing = matches!(start, Start::Home { .. });
    let shown = match start {
        Start::Thread(thread) => {
            following.insert(At::new(on, thread.id));
            Shown::Thread(Conversation::new(
                app,
                &room,
                *thread,
                true,
                Children::new(on, machines.clone(), models.clone()),
                &clicks,
                now.clone(),
                clipboard.clone(),
                visibility.chosen(),
            ))
        }
        Start::New { agent, folder } => Shown::New(New::named(agent, folder)),
        Start::Home { agent } => Shown::New(New::named(agent, String::new())),
    };
    let mut contexts = Vec::new();
    match &shown {
        Shown::Thread(conversation) => {
            let conversation = conversation.borrow();
            body.add(&conversation.view);
            if let Some(started_by) = conversation.thread().started_by {
                let written = kept.read(started_by);
                message.set_text(written.text);
                contexts = written.comments.into_iter().map(Context::Comment).collect();
            }
        }
        Shown::New(_) => {
            body.add(&hero);
        }
    }
    let touched = now();
    let screen = Rc::new_cyclic(|this| {
        RefCell::new(Screen {
            this: this.clone(),
            side_chat_wanted: None,
            shown,
            homing,
            over: None,
            under: None,
            acting: false,
            followed: HashMap::new(),
            following,
            submitted: HashMap::new(),
            opening: HashMap::new(),
            wanted: None,
            onward: None,
            recalled: None,
            drafts: HashMap::new(),
            kept_drafts: kept,
            chosen: HashMap::new(),
            notes: Vec::new(),
            kept: Vec::new(),
            offered: HashMap::new(),
            models,
            defaults_of: None,
            list,
            panes: Panes::default(),
            laid: frame::Laid::default(),
            changes,
            terminals: BTreeMap::new(),
            terminals_followed: Rc::default(),
            launcher,
            child_panes: HashMap::new(),
            pull_request_panes: HashMap::new(),
            pull_request_panes_closed: HashMap::new(),
            pull_requests_asked: 0,
            file_panes: HashMap::new(),
            files_asked: 0,
            rooms,
            rules,
            refused,
            refused_text,
            chooser,
            branch_picker,
            project_picker,
            agents,
            actions,
            rewind,
            rewinding: HashMap::new(),
            fork,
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
            setup_page,
            setup_of: None,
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
            previous_agents: None,
            now,
            clipboard,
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
            asks_keys,
            aside,
            aside_keys,
            below,
            subagent_bar,
            subagent_lead,
            runs_alone,
            message: message.clone(),
            attached: Vec::new(),
            contexts,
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
            touched,
            clicks: clicks.clone(),
            pressed: None,
            notifications,
            visibility,
            keys,
            named: page_keys,
            send: Box::new(send),
            reach,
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
                if screen.over == Some(Over::Schedules) {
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
                if screen.over == Some(Over::Machines) {
                    screen.draw_over(cx.app());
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
        move |cx, message: &DaemonMessage| screen.borrow_mut().said(cx.app(), Machine::HERE, message)
    });
    app.on_message({
        let screen = screen.clone();
        move |cx, On { machine, said }: &On<DaemonMessage>| screen.borrow_mut().said(cx.app(), *machine, said)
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
        move |_, typed: &Typed| {
            let mut screen = screen.borrow_mut();
            if screen.reachable() && screen.terminals.get(&typed.number).is_some_and(|page| page.takes(typed)) {
                let on = screen.on;
                (screen.send)(on, typed.into());
            }
        }
    });
    app.on_message({
        let screen = screen.clone();
        move |cx, TerminalFocused(number): &TerminalFocused| screen.borrow_mut().terminal_focused(cx.app(), *number)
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
        move |cx, Scrolled: &Scrolled| {
            let mut screen = screen.borrow_mut();
            screen.refresh(cx.app());
            screen.draw_companions(cx.app());
        }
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
        move |cx, colored: &viewer::Colored| screen.borrow_mut().file_colored(cx.app(), colored)
    });
    app.on_message({
        let screen = screen.clone();
        move |cx, opener::Failed(why): &opener::Failed| {
            let mut screen = screen.borrow_mut();
            screen.note(why.clone());
            screen.refresh(cx.app());
        }
    });
    app.on_message({
        let screen = screen.clone();
        move |cx, opener::Edited(path): &opener::Edited| screen.borrow_mut().file_edited(cx.app(), path)
    });
    app.on_message({
        let screen = screen.clone();
        move |cx, answered: &Answered| screen.borrow_mut().machines_answered(cx.app(), answered.clone())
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
            match screen.keys_in() {
                Some(Companion::Terminal(number)) => {
                    if let Some(page) = screen.terminals.get_mut(&number) {
                        page.paste(text);
                    }
                }
                Some(Companion::File(id)) => {
                    if let Some(pane) = screen.file_panes.get_mut(&id) {
                        pane.paste(cx.app(), text);
                    }
                    screen.draw_file(cx.app(), id);
                }
                _ => {}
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
    screen.borrow().project_picker.on_typed({
        let screen = Rc::downgrade(&screen);
        move |cx| {
            if let Some(screen) = screen.upgrade()
                && let Ok(mut screen) = screen.try_borrow_mut()
            {
                screen.project_picker.typed();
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

enum Then {
    Press(KeyEvent),
    Draw,
}

struct Clipped(ClipboardOutcome);

/// Sent once [`REWIND_WITHIN`] has passed since a rewind of a thread to before a message was asked.
struct RewindLate(ThreadAt, ItemId);

enum Shown {
    Thread(Rc<RefCell<Conversation>>),
    New(New),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Over {
    List,
    /// The details column has the keys. Nothing shows over the page, and any key but its own is the page's.
    Details,
    Chooser,
    Branches,
    Projects,
    Agents,
    Actions,
    Rewind,
    Fork,
    Issues,
    Search,
    Keys,
    Accounts,
    Schedules,
    Writer,
    Setup,
    Machines,
    Settings,
}

/// As T3 Code's does, the page leaves a thread settled or archived while it shows, for the first open thread of `then`
/// or, when none is, a new thread in its project.
#[derive(PartialEq, Eq)]
enum Onward {
    /// For a thread settled, the threads listed after it as they stood when it was asked, since it then leaves its row.
    /// For a thread archived, none.
    Leaving { from: ThreadAt, then: Vec<ThreadAt> },
    /// The page going on, behind the list, to this thread or, for `None`, a new thread. The list keeps the keys.
    Listed(Option<ThreadAt>),
}

impl Over {
    fn pops_up(self) -> bool {
        !matches!(self, Self::List | Self::Details)
    }

    fn is_about_the_thread(self) -> bool {
        match self {
            Self::List
            | Self::Search
            | Self::Keys
            | Self::Issues
            | Self::Accounts
            | Self::Schedules
            | Self::Writer
            | Self::Setup
            | Self::Machines
            | Self::Settings => false,
            Self::Details
            | Self::Chooser
            | Self::Branches
            | Self::Projects
            | Self::Agents
            | Self::Actions
            | Self::Rewind
            | Self::Fork => true,
        }
    }
}

/// Where the keys go from what has them.
enum Focus {
    List,
    Pane(Pane),
    /// To the panes, across their edge on that side.
    Panes(Toward),
    Details,
}

struct New {
    folder: String,
    /// Outranks every default.
    named: Option<String>,
    /// Ranks below the project's own default.
    carried: Option<Box<(String, Option<Selection>)>>,
    stage: Stage,
    choice: Option<Box<Selection>>,
    /// `None` until the user chooses: the mode of its machine's new threads.
    mode: Option<RuntimeMode>,
    plan: Option<bool>,
    base: Option<String>,
}

impl New {
    fn named(agent: Option<String>, folder: String) -> Self {
        let stage = Stage::Typing;
        Self { folder, named: agent, carried: None, stage, choice: None, mode: None, plan: None, base: None }
    }

    fn carried(agent: Option<String>, selection: Option<Selection>, folder: String) -> Self {
        Self { carried: agent.map(|agent| Box::new((agent, selection))), ..Self::named(None, folder) }
    }
}

enum Stage {
    Typing,
    Starting(Box<Starting>),
}

struct Starting {
    start: SendId,
    /// `None` where the daemon has yet to list its agents, which then starts it on its first.
    agent: Option<String>,
    /// `None` where its agent does not take the user's choice.
    selection: Option<Box<Selection>>,
    worktree: Option<NewWorktree>,
    /// As typed, without its contexts.
    first: String,
    files: Vec<Upload>,
    contexts: Vec<Context>,
    first_id: SendId,
    then_new: bool,
    alone: bool,
}

impl Starting {
    fn new(
        (agent, selection): (Option<String>, Option<Selection>),
        worktree: Option<NewWorktree>,
        first: &str,
        (files, contexts): (Vec<Upload>, Vec<Context>),
    ) -> io::Result<Self> {
        let (start, first_id) = (SendId::new()?, SendId::new()?);
        let selection = selection.map(Box::new);
        let first = first.to_owned();
        let then_new = false;
        Ok(Self { start, agent, selection, worktree, first, files, contexts, first_id, then_new, alone: false })
    }

    fn message(&self, folder: &str) -> ClientMessage {
        let (agent, folder, worktree) = (self.agent.clone(), folder.to_owned(), self.worktree.clone());
        let first = self.alone.then(|| comments::sent(&self.first, &self.contexts));
        ClientMessage::Start { agent, folder, worktree, first, send_id: self.start }
    }
}

/// Sent again under the same `send_id` to each new connection until the daemon shows it took it; the daemon drops a
/// repeat.
struct Submitted {
    send_id: SendId,
    /// As typed, without its contexts.
    text: String,
    files: Vec<Upload>,
    contexts: Vec<Context>,
    selection: Option<Selection>,
    /// Joins this turn if it still runs, and else waits for its own.
    steer: Option<ItemId>,
    handed: bool,
}

impl Submitted {
    fn message(&self, thread: ThreadId) -> ClientMessage {
        let (send_id, selection, steer) = (self.send_id, self.selection.clone(), self.steer);
        let text = comments::sent(&self.text, &self.contexts);
        ClientMessage::Send { thread, text, send_id, selection, steer, attachments: self.files.clone() }
    }
}

#[derive(Clone, Copy, Default)]
struct Queue {
    turn: bool,
    waits: bool,
    editing: bool,
    held: bool,
}

#[derive(Clone, Copy)]
enum Edited {
    Saved,
    Cancelled,
    Removed,
    SentNow,
}

struct Kept {
    text: String,
    files: Vec<Upload>,
    contexts: Vec<Context>,
    whose: String,
}

#[derive(Default)]
struct Draft {
    /// With an `edit`, what the box held before that edit began.
    text: String,
    files: Vec<Upload>,
    contexts: Vec<Context>,
    notes: Vec<String>,
    edit: Option<Edit>,
}

impl Draft {
    fn is_empty(&self) -> bool {
        let Self { text, files, contexts, notes, edit } = self;
        text.is_empty() && files.is_empty() && contexts.is_empty() && notes.is_empty() && edit.is_none()
    }
}

struct Edit {
    message: ItemId,
    original: String,
    typed: String,
}

#[derive(Default)]
struct Offered {
    /// The first is the one a new thread starts on where nothing else says which.
    agent_names: Vec<String>,
    choosing: Vec<String>,
    remembered: BTreeMap<String, Remembered>,
    last_agent: Option<String>,
    default_mode: RuntimeMode,
    accounts: Vec<Account>,
    writer: Option<(lithium_protocol::Writer, Vec<String>)>,
    /// Threads without a project are known by starting in it.
    scratch: Option<String>,
}

impl Offered {
    fn name_of<'a>(&'a self, agent: &'a str) -> &'a str {
        self.accounts.iter().find(|account| account.id == agent).map_or(agent, |account| account.name.as_str())
    }

    /// The accounts of the agent's provider, the agent's own among them.
    fn provider_accounts(&self, agent: &str) -> Vec<&Account> {
        let provider = self.accounts.iter().find(|account| account.id == agent).map(|account| &account.provider);
        self.accounts.iter().filter(|account| Some(&account.provider) == provider).collect()
    }

    /// `own` is included so that the built-in test agent is offered only where it was asked for.
    fn offered_to_choose(&self, own: Option<&str>) -> Vec<String> {
        let offered =
            |agent: &&String| Some(agent.as_str()) == own || self.accounts.iter().any(|account| account.id == **agent);
        self.choosing.iter().filter(offered).cloned().collect()
    }

    fn names(&self) -> BTreeMap<String, String> {
        self.accounts.iter().map(|account| (account.id.clone(), account.name.clone())).collect()
    }
}

enum Opening {
    Thread(ThreadId),
    Start,
    Fork,
    SideChat(Box<SideChatStart>),
    Again(ThreadId),
    Delete(ThreadId),
    AddProject(String),
    NoProject,
    RenameProject,
    SetDefaults,
    SetActions,
    RemoveProject(ProjectId),
    Organize(ThreadId, Organize),
    ProjectFromThread(String),
    ChangeAccount,
}

/// A side chat asked for beside `parent`, with the message it is sent first, as T3 Code sends it before showing the side
/// chat.
struct SideChatStart {
    parent: ThreadId,
    first: Option<Submitted>,
}

/// T3 Code's placeholder for a side chat's composer, whose own words ask anything.
const SIDE_CHAT_PLACEHOLDER: &str = "Ask a side question";

const DROPPED: &str = "the link to the daemon dropped before it answered";
const UNREACHED: &str = "the daemon could not be reached";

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
    shown: Shown,
    homing: bool,
    over: Option<Over>,
    /// Only ever the list. `None` while no dialog shows, or one shows over the panes.
    under: Option<Over>,
    /// The list has the keys only for the actions of the thread shown, and gives them back once it asks nothing more.
    acting: bool,
    followed: HashMap<ThreadAt, Thread>,
    /// Nothing about a thread is sent until its connection follows it, as a daemon that came back on other state may
    /// have another conversation under the same number.
    following: HashSet<ThreadAt>,
    /// In the order sent, each settled once the thread holds its `send_id`. Until then this is the only record of them.
    submitted: HashMap<ThreadAt, Vec<Submitted>>,
    /// A daemon answers in the order asked.
    opening: HashMap<Machine, VecDeque<Opening>>,
    wanted: Option<ThreadAt>,
    onward: Option<Onward>,
    recalled: Option<(ThreadAt, recall::Position)>,
    drafts: HashMap<ThreadAt, Draft>,
    kept_drafts: Drafts,
    /// Carried by each message sent from the thread's page until the daemon takes one that carried it.
    chosen: HashMap<ThreadAt, Selection>,
    notes: Vec<String>,
    /// Oldest first. No page can drop them: they belong to a thread the daemon no longer has, or a new thread left
    /// before it started.
    kept: Vec<Kept>,
    offered: HashMap<Machine, Offered>,
    models: Catalog,
    defaults_of: Option<ProjectAt>,
    list: List,
    panes: Panes,
    laid: frame::Laid,
    changes: Changes,
    /// One for each terminal's pane open.
    terminals: BTreeMap<TerminalNumber, TerminalPage>,
    terminals_followed: Rc<Cell<u64>>,
    launcher: Launcher,
    /// One for each child's pane open.
    child_panes: HashMap<ThreadAt, ChildPane>,
    /// One for each pull request's pane open.
    pull_request_panes: HashMap<PullRequestId, PullRequestPane>,
    /// Those closed, which open again as they were, so that what was being written and the answer to an act outlive
    /// closing them, as T3 Code keeps its forms mounted.
    pull_request_panes_closed: HashMap<PullRequestId, PullRequestPane>,
    pull_requests_asked: u64,
    file_panes: HashMap<FileId, FilePane>,
    files_asked: u64,
    rooms: Rooms,
    rules: Text,
    /// Why the pane that has the keys was not split, until the next key or click.
    refused: View,
    refused_text: Text,
    chooser: Chooser,
    branch_picker: BranchPicker,
    project_picker: ProjectPicker,
    agents: Agents,
    actions: Actions,
    rewind: Rewind,
    /// The prompt of the message rewound to before, which goes back to the box once the thread is rewound, and the
    /// timer that gives up after [`REWIND_WITHIN`].
    rewinding: HashMap<(ThreadAt, ItemId), (String, TimerId)>,
    fork: Fork,
    issues: Issues,
    issues_on: Machine,
    search: Search,
    /// With what had the keyboard in it, for escape to give back.
    searched_from: Option<(Over, Option<AnyWidget>)>,
    keys_from: Option<KeysFrom>,
    find_after: Option<(ThreadAt, String, ItemId)>,
    accounts: Accounts,
    accounts_on: Machine,
    schedules: Schedules,
    schedules_on: Machine,
    /// Followed once the view has first shown there; `None` until its daemon has told the tasks and its time zone.
    schedules_of: HashMap<Machine, Option<(Vec<ScheduledTask>, String)>>,
    writer: WriterPage,
    writer_on: Machine,
    setup_page: SetupPage,
    /// The project whose setup command shows.
    setup_of: Option<ProjectAt>,
    machines_page: MachinesPage,
    settings_view: Settings,
    settings_from_list: bool,
    home: Option<String>,
    machines: Machines,
    on: Machine,
    disconnected: HashMap<Machine, Disconnected>,
    look: Look,
    bar: View,
    title: Text,
    status: Text,
    session: View,
    limits: Text,
    session_said: RefCell<SessionSaid>,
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
    message_box: View,
    footer: composer::Row,
    strip: composer::Row,
    heads: HashMap<(Machine, String), GitStanding>,
    head_asked: Option<(Machine, String)>,
    branches: HashMap<(Machine, String), BranchList>,
    branches_asked: HashSet<(Machine, String)>,
    switching: Option<(Machine, String, String)>,
    cue: Text,
    cue_row: View,
    hero: View,
    asks: Text,
    /// A click on the project the page names chooses another.
    asks_keys: keys_line::Named,
    aside: Text,
    aside_keys: KeysLine,
    below: View,
    message: Textarea,
    attached: Vec<Upload>,
    /// On the thread's changes, for its next message.
    contexts: Vec<Context>,
    tray: Text,
    subagent_bar: View,
    subagent_lead: Text,
    runs_alone: Text,
    others: Text,
    others_row: View,
    choice: Choice,
    find: FindLine,
    /// Numbers each change typed in the find line; `find_ran` is the last that find has looked for.
    find_typed: u64,
    find_ran: u64,
    menu: Menu,
    menu_rows: Cell<u16>,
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
    visibility: visibility::Kept,
    keys: Rc<RefCell<Keys>>,
    named: KeysLine,
    send: Box<dyn FnMut(Machine, ClientMessage) -> bool>,
    reach: Box<dyn Reach>,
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

/// Their keys act before find's and the menu's and never reach the message box, even where the command does nothing
/// then.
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
            | PullRequest
            | Terminal
            | NextPane
            | PreviousPane
            | SplitRight
            | SplitDown
            | ClosePane
            | ZoomPane
            | ResizePane(_)
            | Focus(_)
            | Rewind
            | Fork
            | SideChat
            | Model
            | Effort
            | Mode
            | Project
            | Host
            | CycleHost
            | Branch
            | Find
            | SettleCurrent
            | ThreadActionsCurrent
            | Git
            | Worktree
            | Issues
            | Agents
            | PreviousAgents
            | Back
            | Forward
            | Jump(_)
    )
}

/// They work in every pane, the terminal too.
const PANE_COMMANDS: [Command; 14] = [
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
    Command::Focus(Toward::Left),
    Command::Focus(Toward::Right),
    Command::Focus(Toward::Up),
    Command::Focus(Toward::Down),
];

/// As tmux's resize-pane keys with alt move an edge.
const RESIZE_STEP: u16 = 5;

/// Commands whose keys act only after find and an edit of a waiting message have had them, and otherwise pass on to the
/// conversation and the message box.
fn page_then(command: Command) -> bool {
    use Command::*;
    matches!(command, Image | Queue | SendNow | EditQueued | Stop | Steps | Links | SendAndNew | SendInBackground)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Sending {
    Steering,
    Queued,
    ThenNew,
}

fn shown_by(over: Over, chooser: &Chooser) -> Option<Command> {
    match over {
        Over::Chooser if chooser.shows_modes_only() => Some(Command::Mode),
        Over::Chooser if chooser.shows_run_context() => Some(Command::Host),
        Over::Chooser => Some(Command::Model),
        Over::Branches => Some(Command::Branch),
        Over::Projects => Some(Command::Project),
        Over::Agents => Some(Command::Agents),
        Over::Actions => Some(Command::Git),
        Over::Rewind => Some(Command::Rewind),
        Over::Fork => Some(Command::Fork),
        Over::Issues => Some(Command::Issues),
        Over::Search => Some(Command::Palette),
        Over::Keys => Some(Command::Keys),
        Over::Settings => Some(Command::Settings),
        // The list's own key that gives the page back is among its commands.
        Over::List | Over::Details | Over::Accounts | Over::Schedules | Over::Writer | Over::Setup | Over::Machines => {
            None
        }
    }
}

struct Rooms {
    changes: Room,
    launcher: Room,
}

struct KeysFrom {
    heading: &'static str,
    /// Including those the keys line had no room for.
    own: Vec<Hint>,
}

const PLACES: [(Place, &str); 4] = [
    (Place::Anywhere, "Anywhere but the terminal"),
    (Place::Page, "On a thread's page"),
    (Place::PageOrList, "On the page and in the list"),
    (Place::List, "In the projects list"),
];

fn capitalized(text: &str) -> String {
    let mut letters = text.chars();
    letters.next().map_or_else(String::new, |first| first.to_uppercase().chain(letters).collect())
}

const MESSAGE_LINES: u16 = 8;

const PLACEHOLDER: &str = "Message the agent";

const RUNS_ALONE: &str = "Runs on its own";

const WORDS_PLACEHOLDER: &str = "Send feedback to deny this request";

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

type SessionSaid = Vec<Span<'static>>;

const AGES_EVERY: Duration = Duration::from_secs(30);

const COUNTS_EVERY: Duration = Duration::from_secs(1);

const KEYS_EVERY: Duration = Duration::from_secs(1);

const HEADS_EVERY: Duration = Duration::from_secs(2);

/// How often the panes of pull requests are asked whether they are due to be read again.
const PULL_REQUESTS_EVERY: Duration = Duration::from_secs(5);

/// So the start of a long name, such as a cloud provider's model identifier, still fits the footer.
const SETTING_MOST: usize = 24;

/// Forms are tried in one order at every width, so a narrower row never shows what a wider one did not.
fn session<'a>(app: &App, said: &'a Said, room: usize) -> Option<&'a Form> {
    said.fuller.iter().chain(&said.kept).find(|form| form.columns(app) <= room)
}

struct RunsOn {
    model: String,
    options: Vec<String>,
    mode: String,
}

impl RunsOn {
    fn model_and_options(&self) -> String {
        let parts = [&self.model].into_iter().chain(&self.options).filter(|part| !part.is_empty());
        parts.map(String::as_str).collect::<Vec<_>>().join(" · ")
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Primary {
    Stop,
    Save,
    Resume,
    Send,
    Idle,
}

const IDLE_BUTTON: f32 = 0.64;

fn primary_word(primary: Primary) -> &'static str {
    match primary {
        Primary::Stop => "Stop",
        Primary::Save => "Save",
        Primary::Resume => "Resume",
        Primary::Send | Primary::Idle => "Send",
    }
}

const STRIP_LEAD: &str = " │ ";

fn down_word(disconnected: &Disconnected) -> &'static str {
    if disconnected.retrying { "reconnecting" } else { "disconnected" }
}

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
    fn said(&mut self, app: &App, machine: Machine, message: &DaemonMessage) {
        self.heard(app, machine, message);
        self.ask_models();
    }

    fn heard(&mut self, app: &App, machine: Machine, message: &DaemonMessage) {
        // Sent by a link that ended when its machine was forgotten.
        if !self.machines.has(machine) {
            return;
        }
        // Besides a snapshot replacing the copy, only a waiting message settles what was handed to the daemon.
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
                self.answer_taken(At::new(machine, *thread), event);
                self.refresh(app);
                match event {
                    ThreadEvent::PullRequestSynced { host, repository, number, snapshot } => {
                        self.synced(app, PullRequestId::named(host, repository, *number), snapshot);
                    }
                    ThreadEvent::PullRequestFound { found: Some(found) } if let Some(snapshot) = &found.snapshot => {
                        self.synced(app, PullRequestId::of(found), snapshot);
                    }
                    // Its pane offers to start or stop the watch by how the thread holds it.
                    ThreadEvent::PullRequestWatched { host, repository, number, .. } => {
                        self.draw_pull_request(app, PullRequestId::named(host, repository, *number));
                    }
                    _ => {}
                }
                if let ThreadEvent::IssueLinked { .. } | ThreadEvent::IssueUnlinked { .. } = event
                    && self.over == Some(Over::Issues)
                {
                    self.draw_over(app);
                }
            }
            DaemonMessage::Event { thread, event } => {
                let id = At::new(machine, *thread);
                if let Some(followed) = self.followed.get_mut(&id) {
                    followed.apply(event);
                }
                if let Some(conversation) = self.child(id) {
                    conversation.borrow_mut().apply(app, event);
                    self.answer_taken(id, event);
                    self.follow_typed(app);
                    self.draw_child(app, id);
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
                // What was asked on a connection that ended is not answered on this one.
                self.branches_asked.retain(|(asked, _)| *asked != machine);
                if self.switching.as_ref().is_some_and(|(switching, ..)| *switching == machine) {
                    self.switching = None;
                }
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
                    if matches!(change, Organize::Settle | Organize::Archive) {
                        self.go_on(app, At::new(machine, asked));
                    }
                }
                self.list_changed(app);
            }
            DaemonMessage::Accounts { agents, choosing, accounts } => {
                let offered = self.offered.entry(machine).or_default();
                offered.agent_names.clone_from(agents);
                offered.choosing.clone_from(choosing);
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
            DaemonMessage::File { request, text, .. } => self.file_read(app, *request, Ok(text)),
            DaemonMessage::NoFile { request, reason, .. } => self.file_read(app, *request, Err(reason)),
            DaemonMessage::Diff { request, diff, .. } => self.answered(app, *request, Ok(diff)),
            DaemonMessage::NoDiff { request, reason, .. } => self.answered(app, *request, Err(reason)),
            DaemonMessage::PullRequest { request, pull_request, .. } => {
                self.pull_request_read(app, *request, Ok(pull_request));
            }
            DaemonMessage::NoPullRequest { request, reason, .. } => self.pull_request_read(app, *request, Err(reason)),
            DaemonMessage::PullRequestDiff { request, diff, more, .. } => {
                self.pull_request_changes_read(app, *request, Ok((diff, *more)));
            }
            DaemonMessage::NoPullRequestDiff { request, reason, .. } => {
                self.pull_request_changes_read(app, *request, Err(reason));
            }
            DaemonMessage::PullRequestActed { request, acted, .. } => self.pull_request_acted(app, *request, Ok(acted)),
            DaemonMessage::PullRequestNotActed { request, reason, .. } => {
                self.pull_request_acted(app, *request, Err(reason));
            }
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
                            self.forget(started_by);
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
            DaemonMessage::Terminal { thread, following, event } if machine == self.on => {
                let keys = self.keys_in();
                let mut pages = self.terminals.iter_mut();
                if let Some((&number, page)) = pages.find(|(_, page)| page.follows(*thread, *following)) {
                    page.take(app, event);
                    // The terminal can take the keys only once the daemon has sent it something.
                    if keys == Some(Companion::Terminal(number)) {
                        page.focus();
                    }
                    self.draw_companions(app);
                }
            }
            DaemonMessage::Terminal { .. } => {}
            DaemonMessage::Models { agent, models } => {
                self.models.listed(machine, agent.clone(), models.clone());
                self.refresh(app);
                self.name_models(app);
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
                    // The folder's own branch has changed, and with it what a new worktree may start from.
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
            // Of another machine's daemon's pairings, which this one has no say in.
            DaemonMessage::Machines { .. } => {}
        }
        if !matches!(
            message,
            DaemonMessage::Terminal { .. } | DaemonMessage::Diff { .. } | DaemonMessage::PullRequestDiff { .. }
        ) {
            self.follow_shown(app);
        }
        // Settings' choices may show anything a daemon tells.
        if self.over == Some(Over::Settings) {
            self.draw_over(app);
        }
        self.visit();
    }

    /// Says whether it took the key, which the message box then does not see.
    fn key(&mut self, app: &App, key: &KeyEvent) -> bool {
        if key.kind == KeyEventKind::Release {
            return false;
        }
        self.touch(app);
        self.refused.visible(false);
        if key.matches("ctrl+c") {
            self.kept_drafts.flush();
        }
        if self.over == Some(Over::Details) {
            if self.details_key(app, key) {
                return true;
            }
            self.reveal(app);
        }
        if let Pressed::Runs(_) = self.command_key(app, key, |command| keys::entry_of(command).place == Place::Anywhere)
        {
            return true;
        }
        if let Some(over) = self.over {
            return self.over_key(app, over, key);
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
        // The last chip shown goes, and the contexts show after the files.
        if self.unattaches() && key.matches("backspace") {
            if self.contexts.pop().is_none() {
                self.attached.pop();
            }
            self.refresh(app);
            self.draw_companions(app);
            return true;
        }
        if self.edit_key(app, key) {
            return true;
        }
        // Choosing among the steps or the links takes every key until it ends, but the one that ends it.
        let (steps, links) = match &self.shown {
            Shown::Thread(conversation) => {
                let conversation = conversation.borrow();
                (conversation.chooses_steps(), conversation.chooses_links())
            }
            Shown::New(_) => (false, false),
        };
        let choosing = steps || links;
        let commands: fn(Command) -> bool = match (steps, links) {
            (true, _) => |command| command == Command::Steps,
            (_, true) => |command| command == Command::Links,
            _ => page_then,
        };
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
        // As T3 Code lets a side chat command win over a request that would take the words as its answer.
        let text = self.message.text();
        if key.matches("enter") && self.editing().is_none() && self.side_chats() && side_command(&text).is_some() {
            self.send_typed(app, &text, Sending::Steering);
            return true;
        }
        let words = key.matches("enter") && !text.trim().is_empty();
        if words && self.carries() && conversation.borrow().takes_words() {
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
            did => {
                self.act_on(app, self.on, did);
                true
            }
        }
    }

    /// What a conversation's key or click asks for, of the daemon on `machine`, which holds its thread.
    fn act_on(&mut self, app: &App, machine: Machine, did: Key) {
        match did {
            Key::Passed | Key::Taken => {}
            Key::Sends(messages) => {
                for message in messages {
                    (self.send)(machine, message);
                }
            }
            Key::Opens(thread) => self.open(app, thread),
            Key::OpensBeside(thread) => self.open_beside(app, thread),
            Key::Follows { target, elsewhere } => self.follow(app, target, elsewhere),
        }
    }

    /// A click is the left button pressed and let go on the same thing with no text selected between, so that selecting
    /// text to copy it is not taken for a click. The right button, which selects nothing, clicks a thread's row, and
    /// text, which is the left button's to select.
    fn mouse(&mut self, app: &App, event: &MouseEvent) -> Option<Then> {
        self.touch(app);
        if self.over == Some(Over::Details) && matches!(event.kind, MouseEventKind::Down(_)) {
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
                return self.clicks.turned(event).then_some(Then::Draw);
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
        if beside && self.over == Some(Over::List) && !self.list.asks_the_user() && self.works(app, Command::Threads) {
            self.run(app, Command::Threads);
        } else if event.x < self.columns.threads && self.over.is_none() && self.works(app, Command::Threads) {
            match listed {
                Some(_) => self.cover(app, Over::List),
                None => self.show_list(app),
            }
        }
        if let Some(pointed) = listed {
            if let Pointed::Press(key) = pointed {
                self.list_key(app, &key);
            }
            return None;
        }
        // A row of the details does what its key does elsewhere, whatever has the keys.
        if let Some(Click::Row(row)) = on
            && let Some(press) = self.details.pointed(row)
        {
            self.press(app, press);
            return Some(Then::Draw);
        }
        match on {
            Some(Click::Key(key)) => Some(Then::Press(key)),
            Some(Click::Link(target)) => {
                self.follow(app, target, false);
                Some(Then::Draw)
            }
            Some(Click::Row(row) | Click::Text(row)) => Some(match self.point(app, row)? {
                Pointed::Press(key) => Then::Press(key),
                Pointed::Marked => Then::Draw,
            }),
            // It may have given a text box the keyboard, which a view's keys line then says.
            None => Some(Then::Draw),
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

    fn press(&mut self, app: &App, press: details::Press) {
        match press {
            details::Press::Run(command) => {
                // The threads may have the keys, and a pane's command works only on the page.
                if self.over.is_some() {
                    self.reveal(app);
                }
                if self.works(app, command) {
                    self.run(app, command);
                }
            }
            details::Press::PullRequest(id) => self.open_pull_request(app, id),
            details::Press::PreviousAgents => self.run(app, Command::PreviousAgents),
            details::Press::MoreAgents(group) => {
                self.cover(app, Over::Agents);
                self.agents.show_whole(group);
                self.draw_over(app);
            }
            details::Press::Parent(thread) => self.open(app, thread),
            details::Press::Child(thread) => self.open_beside(app, thread),
        }
    }

    /// Says whether the key is the details' own.
    fn details_key(&mut self, app: &App, key: &KeyEvent) -> bool {
        let Some(marked) = self.details.marked() else { return false };
        // A modifier pressed alone, which some terminals tell of, comes before the key it is held for.
        if matches!(key.code, KeyCode::Other(_)) {
            return true;
        }
        if self.command_key(app, key, |command| matches!(command, Command::Focus(_))) != Pressed::Unbound {
            return true;
        }
        match () {
            () if key.matches("up") => self.details.step(true),
            () if key.matches("down") => self.details.step(false),
            () if key.matches("escape") => self.reveal(app),
            () if key.matches("enter") => {
                // The keys follow what opens, and the previous agents open in the column.
                if marked != details::Press::PreviousAgents {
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
            self.cover(app, Over::List);
        }
        self.run(app, Command::ThreadActions);
    }

    /// Every view with rows but the threads, which [`Self::mouse`] takes, has the keyboard, so the key that chooses
    /// reaches it.
    fn point(&mut self, app: &App, row: Clicked) -> Option<Pointed> {
        match self.over {
            None => match self.keys_in() {
                None => self.point_page(app, row),
                Some(Companion::Changes) => self.changes.point(row),
                Some(Companion::Launcher) => self.launcher.point(row),
                Some(Companion::Child(id)) => {
                    let conversation = self.child(id)?.clone();
                    let did = conversation.borrow_mut().point(app, row)?;
                    self.act_on(app, id.machine, did);
                    self.draw_companions(app);
                    Some(Pointed::Marked)
                }
                Some(Companion::PullRequest(id)) => {
                    let pointed = self.pull_request_panes.get_mut(&id)?.point(row);
                    self.read_more_pull_request_changes(app, id);
                    pointed
                }
                Some(Companion::Terminal(_) | Companion::File(_)) => None,
            },
            Some(Over::List | Over::Details) => None,
            Some(Over::Chooser) => self.chooser.point(app, row),
            Some(Over::Branches) => self.branch_picker.point(row),
            Some(Over::Projects) => self.project_picker.point(row),
            Some(Over::Agents) => self.agents.point(row),
            Some(Over::Actions) => self.actions.point(app, row),
            Some(Over::Rewind) => self.rewind.point(row),
            Some(Over::Fork) => self.fork.point(row),
            Some(Over::Issues) => self.issues.point(row),
            Some(Over::Search | Over::Keys) => self.search.point(row),
            Some(Over::Accounts) => self.accounts.point(row),
            Some(Over::Schedules) => self.schedules.point(app, row),
            Some(Over::Writer) => self.writer.point(row),
            Some(Over::Setup) => self.setup_page.point(app, row),
            Some(Over::Machines) => self.machines_page.point(row),
            Some(Over::Settings) => self.settings_view.point(row),
        }
    }

    fn point_page(&mut self, app: &App, row: Clicked) -> Option<Pointed> {
        if let Some(pointed) = self.menu.point(row) {
            return Some(pointed);
        }
        let Shown::Thread(conversation) = &self.shown else { return None };
        let did = conversation.borrow_mut().point(app, row)?;
        self.act_on(app, self.on, did);
        Some(Pointed::Marked)
    }

    fn over_key(&mut self, app: &App, over: Over, key: &KeyEvent) -> bool {
        let shown_by = shown_by(over, &self.chooser);
        let others: &[Command] = match over {
            Over::List => {
                &[Command::ThreadsColumn, Command::DetailsColumn, Command::Settings, Command::Focus(Toward::Right)]
            }
            _ => &[],
        };
        let commands: Vec<Command> = shown_by.into_iter().chain(others.iter().copied()).collect();
        // A question the list asks takes every key itself.
        let asks = self.list.asks_the_user();
        let pressed = self.pressed(key, |command| match over {
            // A key bound to one of the list's own commands after these is the list's.
            Over::List => Some(self.works(app, command) && !(asks && self.leaves_the_list(command))),
            _ => commands.contains(&command).then_some(true),
        });
        let back = matches!(pressed, Pressed::Runs(command) if Some(command) == shown_by);
        if let Pressed::Runs(command) = pressed
            && !back
            && (commands.contains(&command) || self.leaves_the_list(command))
        {
            self.run(app, command);
            return true;
        }
        match over {
            // The app's own keys, such as ctrl+c, still reach it.
            Over::List => {
                let acting = std::mem::take(&mut self.acting);
                let took = self.list_key(app, key) && !key.matches("ctrl+c");
                if acting && self.over == Some(Over::List) {
                    match self.list.asks_the_user() {
                        true => self.acting = true,
                        false => self.reveal(app),
                    }
                }
                took
            }
            Over::Details => self.details_key(app, key),
            Over::Chooser => self.chooser_key(app, key, back) && !key.matches("ctrl+c"),
            Over::Branches => self.branches_key(app, key, back) && !key.matches("ctrl+c"),
            Over::Projects => self.projects_key(app, key, back) && !key.matches("ctrl+c"),
            Over::Agents => self.agents_key(app, key, back) && !key.matches("ctrl+c"),
            Over::Actions => self.actions_key(app, key, back) && !key.matches("ctrl+c"),
            Over::Rewind => self.rewind_key(app, key, back) && !key.matches("ctrl+c"),
            Over::Fork => self.fork_key(app, key, back) && !key.matches("ctrl+c"),
            Over::Issues => self.issues_key(app, key, back) && !key.matches("ctrl+c"),
            Over::Search | Over::Keys => self.search_key(app, key, back) && !key.matches("ctrl+c"),
            Over::Accounts => self.accounts_key(app, key, back) && !key.matches("ctrl+c"),
            Over::Schedules => self.schedules_key(app, key) && !key.matches("ctrl+c"),
            Over::Writer => self.writer_key(app, key) && !key.matches("ctrl+c"),
            Over::Setup => self.setup_key(app, key) && !key.matches("ctrl+c"),
            Over::Machines => self.machines_key(app, key) && !key.matches("ctrl+c"),
            Over::Settings => self.settings_key(app, key, back) && !key.matches("ctrl+c"),
        }
    }

    fn companion_key(&mut self, app: &App, companion: Companion, key: &KeyEvent) -> bool {
        if let Companion::Terminal(number) = companion
            && let Some(page) = self.terminals.get_mut(&number)
            && let Some(closes) = page.answer(key)
        {
            let close = page.close().filter(|_| closes);
            match close.is_some_and(|close| (self.send)(self.on, close)) {
                true => self.close_one_terminal(app, number),
                false => self.draw_terminal(app, number),
            }
            return true;
        }
        if let Companion::Child(id) = companion
            && let Some(deletes) = self.child_panes.get_mut(&id).and_then(|pane| pane.answer(key))
        {
            match deletes {
                true => self.delete_side_chat(app, id),
                false => self.draw_child(app, id),
            }
            return true;
        }
        let opened_by = match companion {
            Companion::Changes => Some(Command::Changes),
            Companion::Terminal(_) => Some(Command::Terminal),
            Companion::PullRequest(_) => Some(Command::PullRequest),
            Companion::Launcher | Companion::Child(_) | Companion::File(_) => None,
        };
        let others: &[Command] = match companion {
            Companion::Changes => &[Command::Threads, Command::Terminal],
            Companion::PullRequest(_) => &[Command::Threads, Command::Changes, Command::Terminal],
            Companion::Terminal(_) => &[
                Command::TerminalNew,
                Command::TerminalClose,
                Command::TerminalScroll(Scroll::PageUp),
                Command::TerminalScroll(Scroll::PageDown),
                Command::TerminalScroll(Scroll::Top),
                Command::TerminalScroll(Scroll::Bottom),
            ],
            Companion::Launcher => &[Command::Threads, Command::Changes, Command::Terminal],
            Companion::Child(id) if self.is_side_chat_pane(id) => &[
                Command::Threads,
                Command::Changes,
                Command::Terminal,
                Command::Steps,
                Command::AddToChat,
                Command::DeleteSideChat,
                Command::Stop,
            ],
            Companion::Child(_) => &[Command::Threads, Command::Changes, Command::Terminal, Command::Steps],
            Companion::File(_) => &[Command::Threads, Command::Changes, Command::Terminal, Command::Find],
        };
        // As on the page, choosing among the steps takes every key but the one that ends it.
        let choosing = match companion {
            Companion::Child(id) => self.child(id).is_some_and(|conversation| conversation.borrow().chooses_steps()),
            _ => false,
        };
        let commands: Vec<Command> = match choosing {
            true => vec![Command::Steps],
            false => opened_by.into_iter().chain(PANE_COMMANDS).chain(others.iter().copied()).collect(),
        };
        // The key that opened it closes it whether the daemon can be reached or not.
        let works =
            |command| commands.contains(&command).then(|| Some(command) == opened_by || self.works(app, command));
        let pressed = self.pressed(key, works);
        let back = opened_by.is_some_and(|opened_by| pressed == Pressed::Runs(opened_by));
        match pressed {
            // The terminal's escape is its shell's.
            Pressed::Runs(_) if back && matches!(companion, Companion::Terminal(_)) => {
                self.hide_terminals(app);
                return true;
            }
            Pressed::Runs(command) if !back => {
                self.run(app, command);
                return true;
            }
            // A move with nowhere to go is not the pane's key either, which in the terminal would be its shell's.
            Pressed::Idle if self.moves(key) => return true,
            _ => {}
        }
        match companion {
            Companion::Changes => self.changes_key(app, key, back) && !key.matches("ctrl+c"),
            Companion::Terminal(number) => self.terminals.get_mut(&number).is_some_and(|page| page.key(key)),
            Companion::Launcher => {
                let launched = self.launcher.key(key);
                self.launch(app, launched);
                !key.matches("ctrl+c")
            }
            Companion::Child(id) if self.is_side_chat_pane(id) => self.side_chat_key(app, id, key),
            Companion::Child(id) => self.child_key(app, id, key),
            Companion::PullRequest(id) => self.pull_request_key(app, id, key, back),
            Companion::File(id) => self.file_key(app, id, key),
        }
    }

    /// As the page's message box sends, steering a running turn, and the rest are the box's to take.
    fn side_chat_key(&mut self, app: &App, id: ThreadAt, key: &KeyEvent) -> bool {
        let Some(pane) = self.child_panes.get(&id) else { return false };
        let typed = pane.writing.text();
        let conversation = pane.conversation().cloned();
        let did = conversation.as_ref().map(|conversation| conversation.borrow_mut().key(app, key));
        let running = conversation.as_ref().and_then(|conversation| conversation.borrow().thread().running_turn);
        let finding = conversation.as_ref().filter(|shown| shown.borrow().found().is_some());
        let took = match did {
            Some(Key::Passed) | None if key.matches("enter") => {
                self.send_side_chat(app, id, &typed, running);
                true
            }
            Some(Key::Passed) | None if key.matches("escape") => {
                match finding {
                    Some(finding) => finding.borrow_mut().end_find(app),
                    None => self.close_companion(app, Companion::Child(id)),
                }
                true
            }
            Some(Key::Passed) | None => false,
            Some(did) => {
                self.act_on(app, id.machine, did);
                true
            }
        };
        self.draw_companions(app);
        took
    }

    fn send_side_chat(&mut self, app: &App, id: ThreadAt, typed: &str, running: Option<ItemId>) {
        if !self.up(id.machine) || !self.following.contains(&id) {
            return;
        }
        if typed.trim().is_empty() {
            if self.holds_queue(id) {
                self.resume(app, id);
            }
            return;
        }
        match self.submit(id, typed, Vec::new(), Vec::new(), running) {
            Ok(()) => {
                if let Some(pane) = self.child_panes.get(&id) {
                    pane.writing.set_text("");
                }
            }
            Err(error) => self.note(format!("Not sent, as the system gave nothing to name it by: {error}.")),
        }
        self.refresh(app);
    }

    /// It takes no message: Enter opens it as the thread shown, which does.
    fn child_key(&mut self, app: &App, id: ThreadAt, key: &KeyEvent) -> bool {
        let conversation = self.child(id).cloned();
        let did = conversation.as_ref().and_then(|conversation| conversation.borrow_mut().read(app, key));
        match did {
            Some(did) => self.act_on(app, id.machine, did),
            None if key.matches("enter") && conversation.is_some() => self.open(app, id),
            None if key.matches("escape") => self.close_companion(app, Companion::Child(id)),
            None => {}
        }
        self.draw_companions(app);
        !key.matches("ctrl+c")
    }

    fn pressed(&self, key: &KeyEvent, works: impl Fn(Command) -> Option<bool>) -> Pressed {
        let context = self.context();
        self.keys.borrow().pressed(key, self.place(), works, |name| context.holds(name))
    }

    /// Whether the key is bound to a move, wherever the move would go.
    fn moves(&self, key: &KeyEvent) -> bool {
        self.pressed(key, |command| matches!(command, Command::Focus(_)).then_some(false)) == Pressed::Idle
    }

    fn command_key(&mut self, app: &App, key: &KeyEvent, commands: impl Fn(Command) -> bool) -> Pressed {
        let pressed = self.pressed(key, |command| commands(command).then(|| self.works(app, command)));
        if let Pressed::Runs(command) = pressed {
            self.run(app, command);
        }
        pressed
    }

    fn place(&self) -> Place {
        if self.over == Some(Over::List) { Place::List } else { Place::Page }
    }

    fn context(&self) -> keys::Context {
        let thread = match &self.shown {
            Shown::Thread(conversation) => Some(conversation.borrow()),
            Shown::New(_) => None,
        };
        let terminal_open = thread.as_ref().is_some_and(|conversation| !conversation.thread().terminals.is_empty());
        let turn = thread.as_ref().is_some_and(|conversation| conversation.thread().running_turn.is_some());
        let editing = thread.as_ref().is_some_and(|conversation| conversation.editing().is_some());
        let composer = self.over.is_none() && self.keys_in().is_none() && self.message.is_focused();
        keys::Context {
            terminal_focus: matches!(self.keys_in(), Some(Companion::Terminal(_))),
            terminal_open,
            composer,
            turn,
            draft: matches!(self.shown, Shown::New(_)),
            empty: composer && self.message.text().is_empty() && !self.carries() && !editing,
        }
    }

    fn works(&self, app: &App, command: Command) -> bool {
        let reachable = self.reachable();
        let thread = match &self.shown {
            Shown::Thread(conversation) => Some(conversation.borrow()),
            Shown::New(_) => None,
        };
        let views = self.has_views();
        let editing = thread.as_ref().is_some_and(|conversation| conversation.editing().is_some());
        let choosing = self.to_start();
        // A subagent's child takes no message, and runs only as its provider has it.
        let subagent = thread.is_some() && self.subagent_parent().is_some();
        if self.lists(command) {
            let (folder, agent, project) = self.here();
            return self.list.works(app, command, &self.list_here(&folder, agent.as_deref(), project));
        }
        let in_terminal = matches!(self.keys_in(), Some(Companion::Terminal(_)));
        match command {
            Command::Palette => !in_terminal && self.over != Some(Over::Search),
            Command::Keys => !in_terminal && self.over != Some(Over::Keys),
            Command::Threads | Command::AddProject | Command::Settings => !self.starting(),
            Command::NewLocal => thread.is_some(),
            Command::NewWithoutProject => self.starts_alone().is_some(),
            Command::ThreadsColumn | Command::DetailsColumn => true,
            Command::Kept => !self.kept.is_empty(),
            Command::Changes => self.has_changes(),
            Command::PullRequest => views && self.current_pull_request().is_some(),
            Command::Terminal => views,
            Command::TerminalNew => in_terminal && reachable,
            Command::TerminalClose => in_terminal,
            // Where there is no history to scroll through, as while a program fills the screen, the key is its own.
            Command::TerminalScroll(_) => self.terminal_with_keys().is_some_and(TerminalPage::has_history),
            Command::NextPane | Command::PreviousPane | Command::ZoomPane => {
                self.panes_have_the_screen() && !self.panes.companions().is_empty()
            }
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
            Command::Fork => self.forks(),
            Command::SideChat => self.side_chats(),
            Command::AddToChat => self.adds_to_chat().is_some(),
            Command::DeleteSideChat => self.deletes_side_chat().is_some(),
            Command::Agents => thread.is_some(),
            Command::PreviousAgents => {
                let previous = || self.agents_of().is_some_and(|(_, agents)| !agents.previous.is_empty());
                self.columns.details > 0 && previous()
            }
            Command::Model | Command::Effort | Command::Mode => {
                let chooses = self.selection().is_some() && self.shown_agent().is_some();
                reachable && !self.starting() && chooses && !subagent
            }
            Command::Find => thread.is_some(),
            Command::SettleCurrent => self.shown_summary().is_some_and(|thread| thread.place.archived.is_none()),
            Command::ThreadActionsCurrent => {
                !self.starting() && self.shown_id().is_some_and(|thread| self.list.has_row(thread))
            }
            Command::Git => thread.is_some() && !self.alone(),
            Command::Worktree => choosing && self.offers_workspace(),
            Command::Project => matches!(self.shown, Shown::New(New { stage: Stage::Typing, .. })),
            Command::Host | Command::CycleHost => choosing && self.run_on().len() > 1,
            Command::Branch => reachable && choosing && self.picks_branch(),
            Command::Issues => reachable,
            Command::Image => self.attaching(),
            Command::Stop => self.stopping().is_some(),
            Command::Queue => reachable && thread.is_some() && !editing && !subagent,
            Command::SendNow | Command::EditQueued => reachable && thread.is_some() && !subagent,
            Command::Links => matches!(self.shown, Shown::Thread(_)) && self.keys_in().is_none(),
            Command::Steps => self.keyed_conversation().is_some_and(|conversation| {
                let conversation = conversation.borrow();
                conversation.has_steps() || conversation.chooses_steps()
            }),
            Command::SendInBackground => reachable && choosing && self.typed_any(),
            Command::SendAndNew => reachable && thread.is_some() && !editing && self.typed_any(),
            Command::Back => !self.starting() && self.step_to(true).is_some(),
            Command::Forward => !self.starting() && self.step_to(false).is_some(),
            Command::Jump(row) => !self.starting() && self.list.nth_thread(row, self.shown_id()).is_some(),
            // The list's own, which [`List::works`] answers for.
            _ => false,
        }
    }

    /// Whether the thread shown has views to show beside it, whatever has the keys.
    fn has_views(&self) -> bool {
        self.reachable() && matches!(self.shown, Shown::Thread(_))
    }

    fn has_changes(&self) -> bool {
        self.has_views() && !self.alone()
    }

    /// Whether the list answers for the command and runs it: its own commands, while it has the keys.
    fn lists(&self, command: Command) -> bool {
        let own =
            keys::entry_of(command).place == Place::List || matches!(command, Command::Threads | Command::Jump(_));
        self.place() == Place::List && own
    }

    /// Whether a command of the page gives the page the keys back before it runs from the list.
    fn leaves_the_list(&self, command: Command) -> bool {
        let stays =
            matches!(command, Command::ThreadsColumn | Command::DetailsColumn | Command::Settings | Command::Focus(_));
        let either = keys::entry_of(command).place == Place::PageOrList;
        self.over == Some(Over::List) && either && !self.lists(command) && !stays
    }

    fn panes_have_the_screen(&self) -> bool {
        matches!(self.over, None | Some(Over::List))
    }

    /// The pane across that edge of the one that has the keys, and past the panes' own edge the column on that side:
    /// the projects list, which shows for it, and the details, which take the keys only where a row of theirs does
    /// something.
    fn focus_to(&self, toward: Toward) -> Option<Focus> {
        match (self.over, toward) {
            (Some(Over::List), Toward::Right) if !self.list.asks_the_user() => Some(Focus::Panes(Toward::Left)),
            (Some(Over::Details), Toward::Left) => Some(Focus::Panes(Toward::Right)),
            (None, _) => match (self.laid.beside(self.panes.keys(), toward), toward) {
                (Some(pane), _) => Some(Focus::Pane(pane)),
                (None, Toward::Left) if !self.starting() => Some(Focus::List),
                (None, Toward::Right) if self.columns.details > 0 && self.details.takes_keys() => Some(Focus::Details),
                _ => None,
            },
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
        let offering: Vec<Machine> = self.machines.all().filter(offers).collect();
        let first = [Machine::HERE, self.on].into_iter().find(|machine| offering.contains(machine));
        first.or(if let [only] = offering[..] { Some(only) } else { None })
    }

    /// A thread without a project is one whose project is its daemon's scratch folder.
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

    fn run(&mut self, app: &App, command: Command) {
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
            Command::Palette => self.show_search(app, Over::Search),
            Command::Keys => self.show_search(app, Over::Keys),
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
                if let Some(machine) = self.starts_alone()
                    && (self.send)(machine, ClientMessage::NoProject)
                {
                    self.opening(machine).push_back(Opening::NoProject);
                }
            }
            Command::Kept => self.take_kept(app),
            Command::Changes if self.panes.shows(Companion::Changes) => self.close_companion(app, Companion::Changes),
            Command::Terminal if !self.terminals.is_empty() => self.hide_terminals(app),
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
                    self.cover(app, Over::Details);
                }
                None => {}
            },
            Command::TerminalClose => self.close_terminal(app),
            Command::TerminalScroll(scroll) => {
                if let Some(page) = self.terminal_with_keys() {
                    page.scroll(scroll);
                }
            }
            Command::Rewind => self.cover(app, Over::Rewind),
            Command::Fork => self.cover(app, Over::Fork),
            Command::SideChat => {
                let text = self.message.text();
                self.start_side_chat(app, &text);
            }
            Command::AddToChat => self.add_to_chat(app),
            Command::DeleteSideChat => self.ask_to_delete_side_chat(app),
            Command::Agents => self.cover(app, Over::Agents),
            Command::PreviousAgents => {
                self.previous_agents = if self.previous_open() { None } else { self.shown_id() };
                self.draw(app);
            }
            Command::Model => self.show_models(app, false),
            Command::Effort => self.show_models(app, true),
            Command::Mode => self.show_modes(app),
            Command::Find => match self.keys_in() {
                Some(Companion::File(id)) => {
                    if let Some(pane) = self.file_panes.get_mut(&id) {
                        pane.find(app);
                    }
                    self.draw_file(app, id);
                }
                _ => self.open_find(app, None, None),
            },
            Command::SettleCurrent => {
                let chosen = self.shown_id().and_then(|id| self.list.settle(id));
                self.list_chose(app, chosen);
            }
            Command::Git => self.show_actions(app),
            Command::Worktree => {
                self.choice.toggle(&self.message);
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
            Command::Stop => {
                if let Some((machine, stopping)) = self.stopping() {
                    (self.send)(machine, stopping);
                }
                self.refresh(app);
                self.draw_companions(app);
            }
            Command::Links => {
                let Shown::Thread(conversation) = &self.shown else { return };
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
                let Shown::Thread(conversation) = &self.shown else { return };
                let text = conversation.borrow_mut().edit_next(app, self.message.text());
                if let Some(text) = text {
                    self.message.set_text(comments::typed(&text));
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

    fn typed_any(&self) -> bool {
        !self.message.text().trim().is_empty() || self.carries()
    }

    /// Files attached or contexts, which go with the message as its text does.
    fn carries(&self) -> bool {
        !self.attached.is_empty() || !self.contexts.is_empty()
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

    fn unattaches(&self) -> bool {
        self.carries() && self.attaching() && self.message.text().is_empty()
    }

    /// A waiting message's files stay as they were sent, so none attach while editing one.
    fn attaching(&self) -> bool {
        self.message.is_focused() && self.editing().is_none()
    }

    fn clip(app: &App) {
        app.read_clipboard_as(&attach::CLIPBOARD_IMAGES, |cx, outcome| {
            let _ = cx.app().proxy().send(Clipped(outcome));
        });
    }

    fn clipped(&mut self, app: &App, outcome: ClipboardOutcome) {
        match attach::clipboard_image(outcome, &self.attached) {
            Ok(image) => self.attached.push(image),
            Err(why) => self.note(why),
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
        match attach::pasted(text, &self.attached, self.home.as_deref()) {
            Pasted::Text => return false,
            Pasted::Files(files) => self.attached.extend(files),
            Pasted::Long(file) => self.attached.push(file),
            Pasted::Refused(why) => self.note(why),
        }
        self.refresh(app);
        true
    }

    /// Not while a question asks, since the box may be replying to it.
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

    /// Rows as the box wraps its text; an empty box is on both.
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

    fn follow_box(&mut self, app: &App, edited: bool) {
        self.follow_menu(edited);
        self.refresh(app);
    }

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

    fn menu_context(&self) -> Option<menu::Context> {
        if !self.reachable() || self.starting() {
            return None;
        }
        let chooses = self.selection().is_some();
        Some(match &self.shown {
            Shown::Thread(conversation) => {
                let conversation = conversation.borrow();
                let thread = conversation.thread();
                let at_rest = thread.running_turn.is_none() && thread.state() != ThreadState::Working;
                let compacts = at_rest && !thread.items.is_empty();
                let (agent, folder) = (Some(thread.agent.clone()), thread.folder.clone());
                drop(conversation);
                menu::Context { agent, folder, chooses, compacts, side_chats: self.side_chats() }
            }
            Shown::New(new) => {
                let agent = self.new_agent(self.on, new);
                menu::Context { agent, folder: new.folder.clone(), chooses, compacts: false, side_chats: false }
            }
        })
    }

    /// What each box on screen holds is kept as its thread's draft, and is what its conversation answers a request with.
    fn follow_typed(&self, app: &App) {
        let page = match &self.shown {
            Shown::Thread(conversation) => Some((conversation, &self.message, comments::of(&self.contexts))),
            Shown::New(_) => None,
        };
        let panes = self.child_panes.values().filter(|pane| pane.is_side_chat());
        let panes = panes.filter_map(|pane| Some((pane.conversation()?, &pane.writing, Vec::new())));
        for (conversation, typed, comments) in page.into_iter().chain(panes) {
            let typed = typed.text();
            let conversation_now = conversation.borrow();
            if let Some(started_by) = conversation_now.thread().started_by {
                // What the box held before an edit of a waiting message is the draft, rather than the edit.
                let draft = conversation_now.editing().map_or(typed.as_str(), |editing| editing.draft.as_str());
                self.kept_drafts.keep(app, started_by, draft, &comments);
            }
            drop(conversation_now);
            conversation.borrow_mut().set_typed(app, typed);
        }
    }

    fn refresh(&self, app: &App) {
        let theme = app.theme();
        self.dress(app);
        self.follow_typed(app);
        let width = usize::from(self.room.width());
        let (title, project, branch, agent, state, (running, stops), (scrolls, away), queue) = match &self.shown {
            Shown::Thread(conversation) => {
                let conversation = conversation.borrow();
                let thread = conversation.thread();
                let state = match Stands::of(thread) {
                    _ if self.rewinding_shown() => REWINDING,
                    // The count of commands beside it says so in full.
                    Stands::Running => "",
                    stands => stands.word(&theme).0,
                };
                let state = state.to_owned();
                let project = self.list.on(self.on).project(thread.project);
                let (project, agent) = (project.map(|project| project.title.clone()), thread.agent.clone());
                let (title, branch) = (self.titled(thread), branch_shown(app, thread.head.as_ref(), thread.worktree));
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
        let project = if alone { Some(NO_PROJECT.to_owned()) } else { project };
        let terminals = match &self.shown {
            Shown::Thread(conversation) => conversation.borrow().thread().terminals.len(),
            Shown::New(_) => 0,
        };
        let commands = match &self.shown {
            Shown::Thread(conversation) => conversation.borrow().thread().commands_running(),
            Shown::New(_) => 0,
        };
        let (steps, among_steps) = match &self.shown {
            Shown::Thread(conversation) => {
                let conversation = conversation.borrow();
                (conversation.has_steps(), conversation.steps_hints().or_else(|| conversation.links_hints()))
            }
            Shown::New(_) => (false, None),
        };
        let status_color = match (&self.shown, self.disconnected.contains_key(&self.on)) {
            (_, true) => theme.warning,
            (Shown::Thread(conversation), false) if !self.rewinding_shown() => {
                Stands::of(conversation.borrow().thread()).word(&theme).1
            }
            _ => theme.muted,
        };
        let status = match self.disconnected.get(&self.on) {
            Some(disconnected) => down_word(disconnected).to_owned(),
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
            true => format!("on {} · {status}", one_line(app, self.machines.name(self.on))),
            false => status,
        };
        let margins = usize::from(LEFT + RIGHT);
        let status = cut_end(app, &status, width.saturating_sub(margins));
        let agent = self.offered(self.on).map_or(agent.as_str(), |offered| offered.name_of(&agent));
        let (title, agent) = (one_line(app, &title), one_line(app, agent));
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
        let views = reachable && self.shown_id().is_some();
        let git = views && !alone;
        let Queue { turn, waits, editing, held } = queue;
        let subagent = self.subagent_parent().is_some();
        let queue = reachable && !editing && !subagent;
        let sends = reachable && !naming && !self.rewinding_shown() && !subagent && !self.unplaced();
        let resumes = held && self.message.text().trim().is_empty() && !self.carries();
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
            self.forks().then(|| key(Command::Fork)).flatten(),
            self.side_chats().then(|| key(Command::SideChat)).flatten(),
            (views && self.has_agents()).then(|| key(Command::Agents)).flatten(),
            works(Command::Model).then(|| key(Command::Model)).flatten(),
            works(Command::Mode).then(|| key(Command::Mode)).flatten(),
            works(Command::Project).then(|| key(Command::Project)).flatten(),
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
            (views && !editing).then(|| key(Command::Links)).flatten(),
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
        let menu = (self.menu.is_open() && self.menu_rows.get() > 0).then_some(&self.menu);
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
                let menu = menu.map_or(&[][..], Menu::hints).iter().cloned();
                (menu.chain(cue.iter().cloned()).chain(hints.into_iter().flatten().filter(untaken)).collect(), cue)
            }
        };
        if let Shown::Thread(conversation) = &self.shown {
            self.find.show_count(app, conversation.borrow().found());
        }
        let (hints, cue, aside) = match self.over {
            None if self.keys_in().is_none() => (hints, cue, aside),
            Some(Over::Details) => (details::HINTS.to_vec(), details::HINTS.to_vec(), None),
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
        if let Shown::Thread(conversation) = &self.shown
            && subagent
        {
            let conversation = conversation.borrow();
            let thread = conversation.thread();
            let model = thread.selection.as_ref().and_then(|selection| selection.model.as_ref());
            let model = model.map(|model| self.models.name(self.on, &thread.agent, model));
            let lead = format!("{} · {}", one_line(app, model.as_deref().unwrap_or("default model")), ran(thread));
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
            let key = key.filter(|_| !self.over.is_some_and(Over::pops_up));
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
        for &number in self.terminals.keys() {
            self.draw_terminal(app, number);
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
        let conversation = match &self.shown {
            Shown::Thread(conversation) => Some(conversation.borrow()),
            Shown::New(_) => None,
        };
        let said = details::Said {
            thread: conversation.as_ref().map(|conversation| conversation.thread()),
            runs_on: self.runs_on(app).map(|runs_on| (runs_on.model_and_options(), runs_on.mode)),
            agents: self.agents_of().map(|(_, agents)| agents).unwrap_or_default(),
            accounts: self
                .shown_agent()
                .zip(self.offered(self.on))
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
    fn panes_said(&self) -> Vec<details::Opens> {
        let views = self.has_views();
        let rows = [
            (Command::SplitRight, "New pane", self.panes.shows(Companion::Launcher), views),
            (Command::Changes, "Changes", self.panes.shows(Companion::Changes), self.has_changes()),
            (Command::Terminal, "Terminal", !self.terminals.is_empty(), views),
        ];
        let bindings = self.keys.borrow();
        let said = rows.into_iter().filter(|row| row.3).map(|(command, name, open, _)| details::Opens {
            name,
            command,
            key: bindings.key_of(command, |other| other == command),
            open,
        });
        said.collect()
    }

    fn session_says(&self, app: &App, width: usize) -> SessionSaid {
        let Shown::Thread(conversation) = &self.shown else { return Vec::new() };
        let conversation = conversation.borrow();
        let thread = conversation.thread();
        let theme = app.theme();
        let said = limits::said(&thread.limits, (self.now)(), &theme);
        let said = limits::with_context(said, thread.context, &theme);
        session(app, &said, width.saturating_sub(usize::from(LEFT + RIGHT)))
            .map(|form| form.0.clone())
            .unwrap_or_default()
    }

    /// The footer, the strip, and the details all take it from here, so they cannot differ.
    fn runs_on(&self, app: &App) -> Option<RunsOn> {
        let shown = |part: Option<&str>| part.map(|part| cut_end(app, &one_line(app, part), SETTING_MOST));
        let listed = self.shown_agent().and_then(|agent| self.models.list(self.on, &agent));
        let listed = listed.as_deref();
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
                        let (model, mode) = (
                            shown(model.map(|id| name(listed, id))).unwrap_or_default(),
                            shown(mode).unwrap_or_default(),
                        );
                        RunsOn { model, options: Vec::new(), mode }
                    }
                })
            }
            Shown::New(_) => Some(chosen(self.selection()?, None)),
        }
    }

    fn say_composer(&self, app: &App, primary: Primary, room: usize) {
        let runs_on = self.runs_on(app);
        let bindings = self.keys.borrow();
        let works = |command| self.works(app, command);
        let key = |command| bindings.key_of(command, works).and_then(|key| keys::key_named(&key));
        let label = |text: &str, color, lead, key, gives_way| {
            let style = Style::new().fg(color);
            (!text.is_empty()).then(|| Label { text: one_line(app, text), style, lead, key, gives_way })
        };
        let theme = app.theme();
        let new = match &self.shown {
            Shown::New(new) => Some(new),
            Shown::Thread(_) => None,
        };
        let mut left = Vec::new();
        if let Some(RunsOn { model, options, mode }) = &runs_on {
            left.extend(label(model, theme.foreground, "", key(Command::Model), 0));
            let effort = key(Command::Effort).or_else(|| key(Command::Model));
            left.extend(label(&options.join(" · "), theme.muted, " · ", effort, 2));
            if new.is_none() {
                left.extend(label(mode, theme.muted, " · ", key(Command::Mode), 3));
            }
        }
        let pressed = match primary {
            Primary::Stop => key(Command::Stop),
            Primary::Idle => None,
            Primary::Save | Primary::Resume | Primary::Send => keys::key_named("enter"),
        };
        let fill = if primary == Primary::Stop { theme.error } else { theme.accent };
        // The theme keeps the accent and the error color legible on the page, so the page's color is legible on them.
        let ink = theme::painted(&theme).background;
        // A send that cannot go yet is the same button faded into the box, at the opacity T3 Code gives it.
        let shown =
            |color| if primary == Primary::Idle { theme::mixed(theme.input_bg, color, IDLE_BUTTON) } else { color };
        let style = Style::new().fg(shown(ink)).bg(shown(fill));
        let text = format!(" {} ", primary_word(primary));
        let button = Label { text, style, lead: "", key: pressed, gives_way: 0 };
        self.footer.show(app, left, vec![button], room);
        let Some(new) = new.filter(|new| !new.folder.is_empty()) else { return };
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

    fn head_of(&self, new: &New) -> Option<&GitStanding> {
        self.heads.get(&(self.on, new.folder.clone()))
    }

    fn shown_folder(&self) -> Option<String> {
        let Shown::New(new) = &self.shown else { return None };
        (!new.folder.is_empty()).then(|| new.folder.clone())
    }

    fn branches_of(&self, new: &New) -> Option<&BranchList> {
        self.branches.get(&(self.on, new.folder.clone()))
    }

    fn ask_branches(&mut self) {
        let Some(folder) = self.shown_folder().filter(|_| !self.alone() && self.up(self.on)) else { return };
        let at = (self.on, folder);
        if !self.branches_asked.contains(&at) && (self.send)(self.on, ClientMessage::Branches { folder: at.1.clone() })
        {
            self.branches_asked.insert(at);
        }
    }

    /// None, until the daemon has listed the branches, stands for the commit the folder is at.
    fn base_of(&self, new: &New) -> Option<String> {
        if let Some(base) = &new.base {
            return Some(base.clone());
        }
        let Some(BranchList::Listed { branches }) = self.branches_of(new) else { return None };
        let found =
            branches.iter().find(|branch| branch.default).or_else(|| branches.iter().find(|branch| branch.current));
        found.map(|branch| branch.name.clone())
    }

    fn switching_of(&self, new: &New) -> Option<&str> {
        let (machine, folder, branch) = self.switching.as_ref()?;
        (*machine == self.on && *folder == new.folder).then_some(branch.as_str())
    }

    fn strip_branch(&self, app: &App, new: &New) -> Option<String> {
        let Some(GitStanding::At(head)) = self.head_of(new) else { return None };
        if self.choice.is_on() {
            let from = self.base_of(new).unwrap_or_else(|| branch_shown(app, Some(head), false));
            return Some(format!("From {from}"));
        }
        Some(self.switching_of(new).map_or_else(|| branch_shown(app, Some(head), false), str::to_owned))
    }

    /// A thread waits while its folder moves to another branch, which would change under it, and in a new worktree
    /// until its base branch is known, without which it would start from the folder's commit. A folder outside any
    /// repository is the daemon's to refuse.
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

    fn picks_branch(&self) -> bool {
        let Shown::New(new) = &self.shown else { return false };
        let in_repository = matches!(self.head_of(new), Some(GitStanding::At(_)));
        self.offers_workspace() && in_repository && self.switching_of(new).is_none()
    }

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

    /// The strip names the branch as `shown` until the daemon has answered.
    fn switch_folder(&mut self, app: &App, branch: String, shown: String, create: bool) {
        self.reveal(app);
        let Some(folder) = self.shown_folder() else { return };
        if (self.send)(self.on, ClientMessage::Switch { folder: folder.clone(), branch, create }) {
            self.switching = Some((self.on, folder, shown));
        }
        self.refresh(app);
    }

    /// A new worktree already chosen stays offered where the daemon later says there is no repository, and goes with
    /// the first message for the daemon to refuse, rather than start the thread in the folder unasked.
    fn offers_workspace(&self) -> bool {
        let Shown::New(new) = &self.shown else { return false };
        let outside = self.head_of(new) == Some(&GitStanding::Outside);
        !new.folder.is_empty() && !self.alone() && (!outside || self.choice.is_on())
    }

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

    fn look_at_head(&mut self) {
        if self.head_asked.is_none() && self.page_shows() {
            self.ask_head();
        }
    }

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

    fn show_run_context(&mut self, app: &App) {
        let machines = self.run_on().into_iter().map(|(machine, _)| (machine, self.machines.name(machine).to_owned()));
        let (machines, on) = (machines.collect(), self.on);
        let worktree = self.offers_workspace().then(|| self.choice.is_on());
        self.defaults_of = None;
        self.cover_with_chooser(app, Choosing::RunOn { machines, on, worktree });
    }

    /// The project the new thread shown is in, which is none while it has no folder.
    fn new_project(&self) -> Option<ProjectAt> {
        let Shown::New(new) = &self.shown else { return None };
        self.list.project_in(self.on, &new.folder).map(|project| At::new(self.on, project.id))
    }

    /// With no project to choose, the headline adds one, as T3 Code's does.
    fn show_project_picker(&mut self, app: &App) {
        if !projects::any_to_choose(&self.list.pickable(self.on, None)) {
            return self.run(app, Command::AddProject);
        }
        self.cover(app, Over::Projects);
        self.project_picker.show();
        self.draw_over(app);
    }

    fn projects_key(&mut self, app: &App, key: &KeyEvent, back: bool) -> bool {
        let offered = self.list.pickable(self.on, self.new_project());
        let Some(chose) = self.project_picker.key(key, &offered, back) else { return false };
        match chose {
            None => self.draw_over(app),
            Some(projects::Chose::Back) => self.reveal(app),
            Some(projects::Chose::Project(project)) => {
                self.reveal(app);
                if let Some(folder) =
                    self.list.on(project.machine).project(project.id).map(|found| found.folder.clone())
                {
                    self.move_new(app, project.machine, folder);
                }
            }
            Some(projects::Chose::Add) => {
                self.reveal(app);
                self.run(app, Command::AddProject);
            }
        }
        true
    }

    /// What was typed stays in the box, as T3 Code moves a draft.
    fn move_new(&mut self, app: &App, machine: Machine, folder: String) {
        let Shown::New(New { stage: Stage::Typing, folder: from, .. }) = &self.shown else { return };
        if (machine, &folder) == (self.on, from) {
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
        // A place chosen by hand no longer follows the default one.
        self.homing = false;
        // The menu's commands are the old daemon's, offered in its folder.
        self.menu.forget();
        self.on = machine;
        self.ask_models();
        self.ask_head();
        self.redraw(app);
    }

    fn count_running(&mut self, app: &App) {
        for (_, conversation) in self.children_shown() {
            conversation.borrow().tick(app);
        }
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

    fn reachable(&self) -> bool {
        !self.disconnected.contains_key(&self.on) && self.shown_id().is_none_or(|id| self.following.contains(&id))
    }

    fn up(&self, machine: Machine) -> bool {
        !self.disconnected.contains_key(&machine)
    }

    /// Answered in the order asked.
    fn opening(&mut self, machine: Machine) -> &mut VecDeque<Opening> {
        self.opening.entry(machine).or_default()
    }

    fn opening_thread(&self, machine: Machine, id: ThreadId) -> bool {
        let asked = |opening: &Opening| matches!(opening, Opening::Thread(asked) if *asked == id);
        self.opening.get(&machine).is_some_and(|opening| opening.iter().any(asked))
    }

    fn lay_out(&self, app: &App, about: Option<&str>, notice: bool, cue: bool, session: bool) {
        let (width, height) = self.room.size();
        let room = usize::from(width).saturating_sub(usize::from(LEFT + RIGHT));
        let refusal = about.map(|about| (about, wrapped(app, about, room)));
        let conversation = match &self.shown {
            Shown::Thread(conversation) => Some(conversation),
            Shown::New(_) => None,
        };
        let inside = self.lane.width().saturating_sub(BLOCK_SIDES);
        // Cut to one line, since an empty box is measured by its placeholder and should want one row.
        let words = conversation.is_some_and(|conversation| conversation.borrow().takes_words());
        let placeholder = if words { WORDS_PLACEHOLDER } else { PLACEHOLDER };
        self.message.placeholder(cut_end(app, placeholder, usize::from(inside)));
        let typed = self.message.view().measure(u32::from(inside), u32::from(MESSAGE_LINES));
        let subagent = self.subagent_parent().is_some();
        let tray = u16::from(!subagent && self.carries() && self.editing().is_none());
        let rows = |count: usize| u16::try_from(count).unwrap_or(u16::MAX);
        // While the menu shows, what asks neither shows nor answers, since its keys must be seen to act. The menu takes
        // no key while find is open, so it does not show then.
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
        self.menu_rows.set(menu);
        self.menu.lay_out(app, menu, composer + strip + below);
        // The text keeps the box's one row when it has no more, and the files attached show above it in the next.
        let tray = if given.message > 1 { tray } else { 0 };
        let files = self.attached.iter().map(attach::upload_label);
        let contexts = self.contexts.iter().map(Context::chip);
        let labels: Vec<String> = files.chain(contexts).map(|label| format!("[{label}]")).collect();
        self.tray.set_text(cut_end(app, &labels.join(" "), usize::from(inside))).visible(tray > 0);
        self.message.height(given.message - tray).visible(!subagent && !unplaced);
        self.subagent_bar.visible(subagent);
        self.footer.view.height(given.footer).visible(given.footer > 0);
        self.message_box.height(given.message + page::BOX_ROWS + given.footer);
        self.composer.visible(given.message > 0 && !unplaced);
        // A hidden widget loses the keyboard, so the message box is given it again whenever it should have it.
        let naming = self.choice.has_keyboard();
        let takes = !naming && !self.find.is_open() && !subagent && !unplaced;
        let keys = self.over.is_none() && self.keys_in().is_none();
        if given.message > 0 && keys && !self.message.is_focused() && takes {
            self.message.focus();
        }
    }

    fn shown_id(&self) -> Option<ThreadAt> {
        match &self.shown {
            Shown::Thread(conversation) => Some(At::new(self.on, conversation.borrow().thread().id)),
            Shown::New(_) => None,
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
        self.child_panes.get(&id).and_then(ChildPane::conversation)
    }

    /// Those of the children's panes that have their thread.
    fn children_shown(&self) -> impl Iterator<Item = (ThreadAt, &Rc<RefCell<Conversation>>)> {
        self.child_panes.iter().filter_map(|(id, pane)| Some((*id, pane.conversation()?)))
    }

    /// A child's whose pane has the keys, and else the thread shown's.
    fn keyed_conversation(&self) -> Option<Rc<RefCell<Conversation>>> {
        match (self.panes.keys(), &self.shown) {
            (Pane::Companion(Companion::Child(id)), _) => self.child(id).cloned(),
            (_, Shown::Thread(conversation)) => Some(conversation.clone()),
            (_, Shown::New(_)) => None,
        }
    }

    fn conversation_of(&self, id: ThreadAt) -> Option<Rc<RefCell<Conversation>>> {
        match &self.shown {
            Shown::Thread(conversation) if self.shown_id() == Some(id) => Some(conversation.clone()),
            _ => None,
        }
    }

    fn to_start(&self) -> bool {
        matches!(&self.shown, Shown::New(New { folder, stage: Stage::Typing, .. }) if !folder.is_empty())
    }

    fn unplaced(&self) -> bool {
        matches!(&self.shown, Shown::New(new) if new.folder.is_empty())
    }

    /// With the columns that choose another project, which are the project's name or the words asking for one.
    fn asks(&self, app: &App, room: usize) -> (Vec<Span<'static>>, Option<Range<usize>>) {
        let Shown::New(new) = &self.shown else { return (Vec::new(), None) };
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
        matches!(self.shown, Shown::New(New { stage: Stage::Starting(_), .. }))
    }

    fn show_thread(&mut self, app: &App, machine: Machine, thread: Thread) {
        let reachable = self.following.contains(&At::new(machine, thread.id));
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
        self.show_page(app, machine, Shown::Thread(conversation));
    }

    fn show_page(&mut self, app: &App, machine: Machine, shown: Shown) {
        self.homing = false;
        let listed = self.over == Some(Over::List);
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
        let (files, contexts) = (std::mem::take(&mut self.attached), std::mem::take(&mut self.contexts));
        let typed = Draft { text, files, contexts, notes: std::mem::take(&mut self.notes), edit };
        self.body.clear();
        let draft = match &shown {
            Shown::Thread(conversation) => {
                let conversation = conversation.borrow();
                self.body.add(&conversation.view);
                let thread = conversation.thread();
                self.draft_of(At::new(machine, thread.id), thread.started_by)
            }
            Shown::New(_) => {
                self.choice.reset();
                self.body.add(&self.hero);
                None
            }
        };
        let left_on = self.on;
        // Before the page is replaced, so that a pane restored for the thread left shows the copy held and asks the
        // daemon for none.
        if let Shown::Thread(left) = &self.shown {
            let left = left.borrow().thread().clone();
            self.followed.insert(At::new(left_on, left.id), left);
        }
        match self.replace_shown(app, machine, shown) {
            Shown::Thread(left) => {
                let left = left.borrow();
                let left = left.thread();
                if let Some(started_by) = left.started_by {
                    let kept = Written { text: typed.text.clone(), comments: comments::of(&typed.contexts) };
                    self.kept_drafts.keep_now(started_by, kept);
                }
                if !typed.is_empty() {
                    self.drafts.insert(At::new(left_on, left.id), typed);
                }
            }
            // Nothing else keeps a new thread's page, so what was typed on it is kept here.
            Shown::New(new) if !typed.text.is_empty() || !typed.files.is_empty() || !typed.contexts.is_empty() => {
                let (agent, folder) = (self.new_agent(left_on, &new), new.folder);
                let place = self.place_of(app, left_on, &folder, agent.as_deref());
                let whose = format!("a new thread in {place}, which was not started");
                self.kept.push(Kept { text: typed.text, files: typed.files, contexts: typed.contexts, whose });
            }
            Shown::New(_) => {}
        }
        let Draft { text, files, contexts, notes, edit } = draft.unwrap_or_default();
        self.notes = notes;
        let text = match edit {
            Some(edit) => self.edit_again(app, edit, text),
            None => text,
        };
        self.message.set_text(text);
        self.attached = files;
        self.contexts = contexts;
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
        let went_on = self.onward.take_if(|onward| matches!(onward, Onward::Listed(_)));
        if listed && went_on == Some(Onward::Listed(self.shown_id())) {
            self.cover(app, Over::List);
        }
    }

    /// What was typed for a thread whose box is not on screen: kept here since its box went, or else on disk.
    fn draft_of(&mut self, id: ThreadAt, started_by: Option<SendId>) -> Option<Draft> {
        let kept = |started_by| {
            let Written { text, comments } = self.kept_drafts.read(started_by);
            let contexts = comments.into_iter().map(Context::Comment).collect();
            Draft { text, contexts, ..Draft::default() }
        };
        self.drafts.remove(&id).or_else(|| started_by.map(kept))
    }

    /// As the page keeps what its box held for the thread it leaves, so that it comes back with the thread.
    fn keep_draft(&mut self, id: ThreadAt, text: String) {
        if let Some(started_by) = self.held(id).and_then(|thread| thread.started_by) {
            let comments = self.drafts.get(&id).map(|draft| comments::of(&draft.contexts)).unwrap_or_default();
            self.kept_drafts.keep_now(started_by, Written { text: text.clone(), comments });
        }
        let draft = self.drafts.entry(id).or_default();
        draft.text = text;
        if draft.is_empty() {
            self.drafts.remove(&id);
        }
    }

    fn show_list(&mut self, app: &App) {
        let (folder, agent, project) = self.here();
        self.list.choose(&self.list_here(&folder, agent.as_deref(), project));
        self.cover(app, Over::List);
    }

    fn frame(&mut self, app: &App) {
        let (width, height) = app.size();
        let listing = self.beneath() == Some(Over::List);
        self.columns = self.share(app, self.panes.zoomed());
        if self.over == Some(Over::Details) && self.columns.details == 0 {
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
        let children = self.child_panes.keys().map(|id| Companion::Child(*id));
        let pull_requests = self.pull_request_panes.keys().map(|id| Companion::PullRequest(*id));
        let terminals = self.terminals.keys().map(|number| Companion::Terminal(*number));
        let files = self.file_panes.keys().map(|id| Companion::File(*id));
        let views = [Companion::Changes, Companion::Launcher].into_iter();
        let companions: Vec<Companion> =
            views.chain(terminals).chain(children).chain(pull_requests).chain(files).collect();
        for companion in companions {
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
        // Every change to the panes is laid out here, so each is kept as it is made.
        self.keep_panes();
    }

    fn share(&self, app: &App, zoomed: bool) -> frame::Columns {
        let (width, height) = app.size();
        let (columns, rows) = frame::least(self.panes.tree());
        let together = !self.panes.companions().is_empty() && !zoomed && rows <= height;
        let wants = frame::Wants {
            threads: self.interface.shows(Column::Threads),
            details: self.interface.shows(Column::Details),
            listing: self.beneath() == Some(Over::List),
            panes: together.then_some(columns),
        };
        frame::share(width, wants)
    }

    /// What a pane zoomed gives way to, as the panes change.
    fn panes_room(&self, app: &App) -> (u16, u16) {
        (self.share(app, false).middle, app.size().1)
    }

    fn companion_view(&self, companion: Companion) -> (&View, &Room) {
        match companion {
            Companion::Changes => (&self.changes.view, &self.rooms.changes),
            Companion::Terminal(number) => {
                let page = self.terminals.get(&number).expect("a terminal's pane is kept while it is open");
                (&page.view, page.room())
            }
            Companion::Launcher => (&self.launcher.view, &self.rooms.launcher),
            Companion::Child(id) => {
                let pane = self.child_panes.get(&id).expect("a child's pane is kept while it is open");
                (&pane.view, pane.room())
            }
            Companion::PullRequest(id) => {
                let pane = self.pull_request_panes.get(&id).expect("a pull request's pane is kept while it is open");
                (&pane.view, pane.room())
            }
            Companion::File(id) => {
                let pane = self.file_panes.get(&id).expect("a file's pane is kept while it is open");
                (&pane.view, pane.room())
            }
        }
    }

    fn fit_lane(&self) {
        let (page, height) = self.room.size();
        let (before, lane) = frame::lane(page, matches!(self.shown, Shown::New(_)));
        self.lane.set(lane, height);
        for view in [&self.find.view, &self.foot, &self.hero] {
            view.margin_edge(Edge::Left, before).width(lane);
        }
    }

    fn beneath(&self) -> Option<Over> {
        match self.over {
            Some(over) if over.pops_up() => self.under,
            over => over,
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
        match (self.over, said) {
            (Some(Over::List), Some(said)) => self.list.say(said),
            (Some(Over::List), None) => self.list.unsay(),
            (_, Some(said)) => self.note(said),
            (_, None) => {}
        }
        self.draw(app);
    }

    fn page_shows(&self) -> bool {
        match self.beneath() {
            None => true,
            Some(Over::List) => self.columns.threads > 0,
            Some(Over::Details) => true,
            Some(_) => false,
        }
    }

    fn threads_show(&self) -> bool {
        self.columns.threads > 0 || self.beneath() == Some(Over::List)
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
        if let Shown::Thread(conversation) = &self.shown {
            conversation.borrow_mut().set_showing(app, keys == Some(Pane::Thread));
        }
        for (id, pane) in self.child_panes.iter().filter(|(_, pane)| pane.is_side_chat()) {
            if let Some(conversation) = pane.conversation() {
                conversation.borrow_mut().set_showing(app, keys == Some(Pane::Companion(Companion::Child(*id))));
            }
        }
    }

    fn cover(&mut self, app: &App, over: Over) {
        self.acting = false;
        let covered = self.over.replace(over);
        self.tell_showing(app);
        match covered {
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
        self.ask_models();
        self.frame(app);
        self.draw_threads(app);
        self.refresh(app);
        self.draw_companions(app);
        match over {
            Over::List | Over::Details => {}
            // Shown, and given the keyboard, once it covers the page.
            Over::Chooser | Over::Branches | Over::Projects => {}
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
            Over::Fork => {
                if let Shown::Thread(conversation) = &self.shown {
                    self.fork.show(app, conversation.borrow().thread());
                }
            }
            // Shown, and given the keyboard, once they cover the page.
            Over::Search | Over::Keys | Over::Setup => {}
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

    fn open_settings(&mut self, app: &App, at: Option<Section>) {
        self.settings_from_list = self.over == Some(Over::List);
        self.settings_view.open(at.unwrap_or(Section::General));
        self.cover(app, Over::Settings);
        if let Some(section) = at {
            let chosen = self.settings_view.enter(section);
            self.settings_chose(app, chosen);
        }
    }

    fn back_to_settings(&mut self, app: &App) {
        if self.over == Some(Over::List) && !self.settings_from_list {
            self.reveal(app);
        }
        self.cover(app, Over::Settings);
    }

    fn project_settings(&mut self, app: &App, id: ProjectAt) {
        self.open_settings(app, Some(Section::Projects));
        self.settings_view.choose(Act::Project(id));
        self.settings_act(app, Act::Project(id));
    }

    fn settings_key(&mut self, app: &App, key: &KeyEvent, back: bool) -> bool {
        let chosen = self.settings_view.key(key, back);
        self.settings_chose(app, chosen);
        true
    }

    fn settings_chose(&mut self, app: &App, chosen: Option<settings::Chosen>) {
        match chosen {
            Some(settings::Chosen::Close) if self.settings_from_list => self.show_list(app),
            Some(settings::Chosen::Close) => self.reveal(app),
            Some(settings::Chosen::Show(apart)) => self.show_apart(app, apart),
            Some(settings::Chosen::Act(act)) => self.settings_act(app, act),
            None => self.draw_over(app),
        }
    }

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
            Act::Visibility(visibility) => {
                self.visibility.choose(visibility);
                let children = self.children_shown().map(|(_, conversation)| conversation);
                let shown = match &self.shown {
                    Shown::Thread(conversation) => Some(conversation),
                    Shown::New(_) => None,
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
            Act::Accounts => self.cover(app, Over::Accounts),
            Act::Writer => self.cover(app, Over::Writer),
            Act::Project(project) => self.show_defaults(app, project),
            Act::Setup(project) => self.show_setup(app, project),
        }
        self.draw_over(app);
    }

    fn machine_named(&self, app: &App, machine: Machine) -> Option<String> {
        self.machines.several().then(|| one_line(app, self.machines.name(machine)))
    }

    fn settings_held(&self, app: &App) -> settings::Held {
        let offered = self.offered(self.on);
        let projects = self.machines.all().flat_map(|machine| {
            let on = self.machine_named(app, machine).map(|name| format!(" on {name}"));
            let projects = self.list.on(machine).projects().into_iter();
            projects.map(move |project| {
                let name = format!("{}{}", one_line(app, &project.title), on.as_deref().unwrap_or_default());
                (At::new(machine, project.id), name, project)
            })
        });
        settings::Held {
            on: self.on,
            models: self.models.clone(),
            machine: self.machine_named(app, self.on),
            theme: self.look.choice(),
            themes: self.look.offered(),
            notify: self.notifications.mode(),
            visibility: self.visibility.chosen(),
            every_project: self.interface.lists_every_project(),
            accounts: offered.map(|offered| offered.accounts.clone()).unwrap_or_default(),
            writer: offered.and_then(|offered| offered.writer.as_ref()).map(|(writer, _)| writer.clone()),
            mode: offered.map(|offered| offered.default_mode).unwrap_or_default(),
            projects: projects.collect(),
        }
    }

    fn show_issues(&mut self, app: &App, show: fn(&mut Issues) -> issues::Asked) {
        if std::mem::replace(&mut self.issues_on, self.on) != self.on {
            self.issues.forget();
        }
        let asked = show(&mut self.issues);
        self.cover(app, Over::Issues);
        self.issues_asked(app, Some(asked));
    }

    fn machines_key(&mut self, app: &App, key: &KeyEvent) -> bool {
        let chosen = self.machines_page.key(key);
        self.machines_chose(app, chosen);
        true
    }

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

    fn machines_ask(&mut self, asks: Vec<(u64, MachinesRequest)>) {
        for (request, asked) in asks {
            self.reach.ask(request, asked);
        }
    }

    fn machines_answered(&mut self, app: &App, answered: Answered) {
        self.machines_page.answered(app, answered);
        if self.over == Some(Over::Machines) {
            self.draw_over(app);
        }
    }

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
        for (id, conversation) in self.children_shown() {
            conversation.borrow_mut().set_children(app, self.children_on(id.machine));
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
        self.models.forget(machine);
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

    fn show_setup(&mut self, app: &App, id: ProjectAt) {
        let Some(project) = self.list.on(id.machine).project(id.id).filter(|_| self.up(id.machine)).cloned() else {
            self.settings_view.tell("Not opened, as the daemon could not be reached.");
            return;
        };
        let name = self.list.project_named(app, id).map(|(title, on)| format!("{title}{on}")).unwrap_or_default();
        self.setup_of = Some(id);
        self.cover(app, Over::Setup);
        self.setup_page.show(app, &project, &name);
    }

    fn setup_key(&mut self, app: &App, key: &KeyEvent) -> bool {
        if self.setup_page.passes(key) {
            return false;
        }
        match self.setup_page.key(app, key) {
            Some(Set::Back) => self.back_to_settings(app),
            Some(Set::Actions(actions)) => {
                let project = self.setup_of.expect("the setup command shows only of a project");
                if (self.send)(project.machine, ClientMessage::SetProjectActions { project: project.id, actions }) {
                    self.opening(project.machine).push_back(Opening::SetActions);
                    self.back_to_settings(app);
                } else {
                    self.back_to_settings(app);
                    self.settings_view.tell("Not saved, as the daemon could not be reached.");
                }
            }
            None => {}
        }
        true
    }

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

    fn choosing(&self) -> Option<(Selection, String)> {
        let chooses = self.reachable() && !self.starting();
        Some((self.selection().filter(|_| chooses)?, self.shown_agent()?))
    }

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

    fn show_modes(&mut self, app: &App) {
        let Some((selection, agent)) = self.choosing() else { return };
        self.defaults_of = None;
        self.cover_with_chooser(app, Choosing::Mode { agent, selection });
    }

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

    fn chooser_on(&self) -> Machine {
        self.defaults_of.map_or(self.on, |project| project.machine)
    }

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

    fn show_actions(&mut self, app: &App) {
        if let Some(thread) = self.shown_id().filter(|_| self.reachable()) {
            let request = self.actions.show(thread);
            if !(self.send)(thread.machine, ClientMessage::GitStatus { thread: thread.id, request }) {
                self.actions.unanswered(DROPPED);
            }
            self.cover(app, Over::Actions);
        }
    }

    fn shown_agent(&self) -> Option<String> {
        match &self.shown {
            Shown::Thread(conversation) => Some(conversation.borrow().thread().agent.clone()),
            Shown::New(new) => self.new_agent(self.on, new),
        }
    }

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

    /// What the last waiting message was sent to run on comes before what the thread holds, as the daemon hands each
    /// its turn in order.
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

    fn offered(&self, machine: Machine) -> Option<&Offered> {
        self.offered.get(&machine)
    }

    /// Only the agents whose models the screen names are asked, since a provider may start its program to list them.
    fn ask_models(&mut self) {
        let mut named: Vec<(Machine, String)> = self.shown_agent().map(|agent| (self.on, agent)).into_iter().collect();
        let shown = match &self.shown {
            Shown::Thread(conversation) => Some((self.on, conversation)),
            Shown::New(_) => None,
        };
        for (machine, conversation) in
            shown.into_iter().chain(self.children_shown().map(|(id, pane)| (id.machine, pane)))
        {
            let (children, conversation) = (self.children_on(machine), conversation.borrow());
            let chose = |task: &&Task| task.selection.as_ref().is_some_and(|selection| selection.model.is_some());
            let tasks = conversation.thread().tasks.iter().filter(chose);
            named.extend(tasks.filter_map(|task| Some((children.machine_of(task)?, task.agent.clone()))));
        }
        if self.over == Some(Over::Settings) {
            let writer = self.offered(self.on).and_then(|offered| offered.writer.as_ref());
            named.extend(writer.map(|(writer, _)| (self.on, writer.agent.clone())));
            let projects = self.machines.all().flat_map(|machine| {
                let defaults =
                    self.list.on(machine).projects().into_iter().filter_map(|project| project.defaults.model);
                defaults.map(move |model| (machine, model.agent))
            });
            named.extend(projects);
        }
        for (machine, agent) in named {
            let chooses = self.offered(machine).is_some_and(|offered| offered.choosing.contains(&agent));
            if chooses
                && !self.models.asked(machine, &agent)
                && (self.send)(machine, ClientMessage::Models { agent: agent.clone() })
            {
                self.models.ask(machine, agent);
            }
        }
    }

    /// Draws again what names a model, once the list that names it is in.
    fn name_models(&mut self, app: &App) {
        if let Shown::Thread(conversation) = &self.shown {
            conversation.borrow_mut().set_children(app, self.children());
        }
        for (id, conversation) in self.children_shown() {
            conversation.borrow_mut().set_children(app, self.children_on(id.machine));
        }
        self.draw_over(app);
    }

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

    fn project_defaults(&self, machine: Machine, folder: &str) -> Defaults {
        self.list.project_in(machine, folder).map(|project| project.defaults.clone()).unwrap_or_default()
    }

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

    fn rewinds(&self) -> bool {
        let Shown::Thread(conversation) = &self.shown else { return false };
        let conversation = conversation.borrow();
        let thread = conversation.thread();
        let idle = thread.running_turn.is_none() && thread.waiting.is_empty();
        // A subagent's child is not rewound: its conversation is its provider's.
        let own = self.subagent_parent().is_none();
        self.reachable() && idle && own && !Rewind::messages(thread).is_empty() && !self.rewinding_shown()
    }

    fn forks(&self) -> bool {
        let Shown::Thread(conversation) = &self.shown else { return false };
        self.reachable() && !Fork::replies(conversation.borrow().thread()).is_empty()
    }

    /// A thread shown that is neither a side chat nor a subagent's own, whose conversation is its provider's.
    fn side_chats(&self) -> bool {
        let Shown::Thread(conversation) = &self.shown else { return false };
        let conversation = conversation.borrow();
        let thread = conversation.thread();
        let native = thread.delegated_from.as_ref().is_some_and(|from| from.native);
        self.reachable() && !self.starting() && thread.side_chat_of().is_none() && !native
    }

    /// The thread `id` is a side chat beside, as its summary or its copy here says.
    fn side_chat_parent(&self, id: ThreadAt) -> Option<ThreadAt> {
        let listed = self.list.summary(id).filter(|summary| summary.side_chat).and_then(|summary| summary.parent);
        let held = || self.held(id).and_then(|thread| thread.side_chat_of());
        listed.or_else(held).map(|parent| At::new(id.machine, parent))
    }

    /// Yes while neither the list nor a copy of the thread has come, as they have not as the interface starts, so that
    /// a pane remembered then is not lost before it can be told.
    fn may_be_side_chat_of(&self, id: ThreadAt, parent: ThreadAt) -> bool {
        let known = self.list.summary(id).is_some() || self.held(id).is_some();
        !known || self.side_chat_parent(id) == Some(parent)
    }

    fn is_side_chat_pane(&self, id: ThreadAt) -> bool {
        self.child_panes.get(&id).is_some_and(ChildPane::is_side_chat)
    }

    /// The side chat whose pane has the keys, once it has been sent a message, as T3 Code offers "Add to chat" only
    /// then.
    fn adds_to_chat(&self) -> Option<(ThreadAt, String)> {
        let Some(Companion::Child(id)) = self.keys_in() else { return None };
        let thread = self.child(id)?.borrow().thread().clone();
        let parent = thread.side_chat_of().map(|parent| At::new(id.machine, parent));
        let said = thread.items.iter().any(|item| item.kind == ItemKind::UserMessage);
        (said && parent == self.shown_id()).then(|| (id, thread.title().into_owned()))
    }

    /// As T3 Code's "Add to chat": the side chat goes on the thread's message box as a reference to read, after what is
    /// typed, and once only.
    fn add_to_chat(&mut self, app: &App) {
        let Some((id, title)) = self.adds_to_chat() else { return };
        let title = one_line(app, &title);
        let added = |context: &Context| matches!(context, Context::Thread(reference) if reference.thread == id.id);
        if !self.contexts.iter().any(added) {
            self.contexts.push(Context::Thread(Reference { thread: id.id, title }));
        }
        self.keys_to(app, Pane::Thread);
        self.refresh(app);
        self.draw_companions(app);
    }

    /// The side chat whose pane has the keys, where the daemon can be asked to delete it.
    fn deletes_side_chat(&self) -> Option<ThreadAt> {
        let Some(Companion::Child(id)) = self.keys_in() else { return None };
        (self.is_side_chat_pane(id) && self.up(id.machine) && self.following.contains(&id)).then_some(id)
    }

    /// As T3 Code's side chat pane asks before it deletes one. One never used has nothing to lose, and closing its pane
    /// deletes it.
    fn ask_to_delete_side_chat(&mut self, app: &App) {
        let Some(id) = self.deletes_side_chat() else { return };
        if self.unused_side_chat(id) {
            return self.close_companion(app, Companion::Child(id));
        }
        if let Some(pane) = self.child_panes.get_mut(&id) {
            pane.ask_to_delete(app);
        }
        self.draw_child(app, id);
    }

    /// Its pane closes as the daemon is asked, as T3 Code closes it once deleted.
    fn delete_side_chat(&mut self, app: &App, id: ThreadAt) {
        match self.ask_to_delete(id) {
            true => self.close_companion(app, Companion::Child(id)),
            false => {
                self.note("Not deleted, as the daemon could not be reached.".to_owned());
                self.refresh(app);
                self.draw_child(app, id);
            }
        }
    }

    /// Of a side chat, whose deletion the list neither asked for nor tells of.
    fn ask_to_delete(&mut self, id: ThreadAt) -> bool {
        let asked = self.up(id.machine)
            && (self.send)(id.machine, ClientMessage::Delete { thread: id.id, remove_worktree: false });
        if asked {
            self.opening(id.machine).push_back(Opening::Delete(id.id));
        }
        asked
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
        let words = self.editing().is_none() && (!text.trim().is_empty() || self.carries());
        let first = words.then(|| Submitted {
            send_id: first_id,
            text: text.to_owned(),
            files: self.attached.clone(),
            contexts: self.contexts.clone(),
            selection: self.chosen.get(&parent).cloned(),
            steer: None,
            handed: false,
        });
        if !(self.send)(parent.machine, ClientMessage::SideChat { thread: parent.id, send_id }) {
            return self.note("Cannot start a side chat: the daemon cannot be reached.".to_owned());
        }
        let start = SideChatStart { parent: parent.id, first };
        self.opening(parent.machine).push_back(Opening::SideChat(Box::new(start)));
        if self.editing().is_none() {
            self.empty_box();
        }
        self.refresh(app);
    }

    /// The fork shows once the daemon answers, as a thread started here does.
    fn fork_key(&mut self, app: &App, key: &KeyEvent, back: bool) -> bool {
        match self.fork.key(app, key, back) {
            Some(fork::Chosen::Fork { thread, reply }) => {
                let send_id = SendId::new().expect("the system has randomness");
                if self.reachable() && (self.send)(self.on, ClientMessage::Fork { thread, reply, send_id }) {
                    self.opening(self.on).push_back(Opening::Fork);
                }
                self.reveal(app);
            }
            Some(fork::Chosen::Back) => self.reveal(app),
            None => {}
        }
        true
    }

    fn rewinding_shown(&self) -> bool {
        self.shown_id().is_some_and(|shown| self.rewinding.keys().any(|(thread, _)| *thread == shown))
    }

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

    fn not_stopped(&mut self, app: &App, id: ThreadAt, task: u32, reason: &str) {
        if self.over == Some(Over::Agents) && self.shown_id() == Some(id) {
            self.agents.not_stopped(task, reason);
            self.draw_over(app);
        } else {
            self.tell(id, &agents::not_stopped(reason));
        }
    }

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

    fn rewind_late(&mut self, app: &App, id: ThreadAt, message: ItemId) {
        if self.rewinding.remove(&(id, message)).is_some() {
            self.tell(id, REWIND_LATE);
            self.refresh(app);
        }
    }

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
            Some(agents::Chosen::OpenBeside(thread)) => self.open_beside(app, thread),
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

    fn new_from_here(&self, machine: Machine, agent: Option<String>, folder: String) -> New {
        let offered = |agent: &String| self.offered(machine).is_some_and(|offered| offered.agent_names.contains(agent));
        let agent = agent.filter(|agent| machine == self.on || offered(agent));
        let carried = self.selection().filter(|_| agent.is_some() && agent == self.shown_agent());
        New::carried(agent, carried, folder)
    }

    fn issues_key(&mut self, app: &App, key: &KeyEvent, back: bool) -> bool {
        let (thread, linked, project) = self.issues_here();
        let project = project.as_ref().map(|(id, title)| (*id, title.as_str()));
        let asked = self.issues.key(key, &issues::Here { thread, linked: &linked, project }, self.reachable(), back);
        self.issues_asked(app, asked);
        true
    }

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

    fn linear_said(&mut self, app: &App, request: u64, answer: &lithium_protocol::LinearAnswer) {
        let asked = self.issues.answered(request, answer);
        self.issues_asked(app, asked);
    }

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

    fn agents_of(&self) -> Option<(String, Lineage)> {
        let Shown::Thread(conversation) = &self.shown else { return None };
        let conversation = conversation.borrow();
        let thread = conversation.thread();
        let related = |id: ThreadId, state: &'static str| {
            let summary = self.list.summary(At::new(self.on, id))?;
            let (title, runs_on) = (summary.title.clone(), summary.agent.clone());
            let (thread, task, ran, stops, subagent) = (Some(At::new(self.on, id)), None, None, false, false);
            Some(Agent { thread, task, state, stops, subagent, title, runs_on, ran })
        };
        let parent = thread.delegated_from.as_ref().and_then(|from| related(from.thread, "parent"));
        let source = thread.forked_from.as_ref().and_then(|from| related(from.thread, "forked from"));
        // As T3 Code lists a thread's side chats among its relationships, where each opens beside it.
        let side_chats = self.list.side_chats(At::new(self.on, thread.id));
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

    fn children(&self) -> Children {
        self.children_on(self.on)
    }

    fn children_on(&self, machine: Machine) -> Children {
        Children::new(machine, self.machines.clone(), self.models.clone())
    }

    /// What stops the side chat whose pane has the keys, and else the thread shown.
    fn stopping(&self) -> Option<(Machine, ClientMessage)> {
        if let Some(Companion::Child(id)) = self.keys_in()
            && self.is_side_chat_pane(id)
        {
            let turn = self.child(id)?.borrow().thread().running_turn?;
            return Some((id.machine, ClientMessage::Interrupt { thread: id.id, turn }));
        }
        let Shown::Thread(conversation) = &self.shown else { return None };
        let conversation = conversation.borrow();
        // A subagent's child runs only as its provider has it.
        let held = conversation.editing().is_some() || self.subagent_parent().is_some();
        conversation.stopping().filter(|_| !held).map(|stopping| (self.on, stopping))
    }

    fn subagent_parent(&self) -> Option<ThreadAt> {
        let Shown::Thread(conversation) = &self.shown else { return None };
        let from = conversation.borrow().thread().delegated_from.clone()?;
        from.native.then(|| At::new(self.on, from.thread))
    }

    fn has_agents(&self) -> bool {
        let Shown::Thread(conversation) = &self.shown else { return false };
        let conversation = conversation.borrow();
        let thread = conversation.thread();
        let side_chats = || !self.list.side_chats(At::new(self.on, thread.id)).is_empty();
        thread.delegated_from.is_some() || thread.forked_from.is_some() || !thread.tasks.is_empty() || side_chats()
    }

    fn titled(&self, thread: &Thread) -> String {
        self.titled_for(&thread.title(), thread.delegated_from.as_ref().map(|from| from.thread))
    }

    fn titled_for(&self, title: &str, parent: Option<ThreadId>) -> String {
        match parent.and_then(|parent| self.list.summary(At::new(self.on, parent))) {
            Some(parent) if !parent.title.is_empty() => format!("{title} · for {}", parent.title),
            _ => title.to_owned(),
        }
    }

    /// The threads of the unended tasks under the thread shown, as far down as the screen has a copy of each.
    fn delegated(&self) -> Vec<ThreadId> {
        let Shown::Thread(conversation) = &self.shown else { return Vec::new() };
        let unended = |thread: &Thread| -> Vec<ThreadId> {
            // A child on another machine asks on that machine's page.
            let here = |task: &&Task| task.ended.is_none() && task.machine.is_none();
            thread.tasks.iter().filter(here).map(|task| task.child).collect()
        };
        let mut under: VecDeque<ThreadId> = unended(conversation.borrow().thread()).into();
        let mut delegated = Vec::new();
        while let Some(id) = under.pop_front() {
            if let Some(child) = self.followed.get(&At::new(self.on, id)) {
                under.extend(unended(child));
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
        let held_for = |id: &ThreadAt| {
            self.submitted.get(id).is_some_and(|submitted| !submitted.is_empty())
                || self.rewinding.keys().any(|(thread, _)| thread == id)
                || self.drafts.contains_key(id)
        };
        let shown = |id: &ThreadAt| {
            self.child_panes.contains_key(id) || (id.machine == self.on && delegated.contains(&id.id)) || held_for(id)
        };
        let unshown: Vec<ThreadAt> = self.followed.keys().copied().filter(|id| !shown(id)).collect();
        for id in unshown {
            self.followed.remove(&id);
            if self.following.remove(&id) && self.up(id.machine) {
                (self.send)(id.machine, ClientMessage::Leave { thread: id.id });
            }
        }
    }

    /// Follows what the screen draws from, and nothing else.
    fn follow_shown(&mut self, app: &App) {
        let under = self.delegated();
        self.leave_unshown(&under);
        let Shown::Thread(conversation) = &self.shown else { return };
        let conversation = conversation.clone();
        let (mut delegated, mut unopened) = (Vec::new(), Vec::new());
        for id in under {
            match self.followed.get(&At::new(self.on, id)) {
                Some(child) => {
                    if let Some(item) = conversation::asking(child) {
                        let title = child.title().into_owned();
                        delegated.push(Delegated { thread: id, title, item: item.clone() });
                    }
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

    /// As T3 Code's drawer shows every terminal the thread has, or else starts its first.
    fn show_terminals(&mut self, app: &App) {
        let Shown::Thread(conversation) = &self.shown else { return };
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
        let shown: Vec<Companion> = self.terminals.keys().map(|number| Companion::Terminal(*number)).collect();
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
        let running = match &self.shown {
            Shown::Thread(conversation) => conversation.borrow().thread().terminals.clone(),
            Shown::New(_) => Vec::new(),
        };
        let taken: BTreeSet<TerminalNumber> = running.into_iter().chain(self.terminals.keys().copied()).collect();
        taken
            .into_iter()
            .fold(TerminalNumber(1), |next, number| if number == next { TerminalNumber(next.0 + 1) } else { next })
    }

    /// One that has ended closes at once, as T3 Code closes it once its shell exits.
    fn close_terminal(&mut self, app: &App) {
        let Some(Companion::Terminal(number)) = self.keys_in() else { return };
        let reachable = self.reachable();
        let Some(page) = self.terminals.get_mut(&number) else { return };
        if !page.may_run() {
            // Its history goes with it, as the question for one that runs says.
            if let Some(close) = page.close().filter(|_| reachable) {
                (self.send)(self.on, close);
            }
            return self.close_one_terminal(app, number);
        }
        if reachable {
            page.ask_to_close(app);
            self.draw_terminal(app, number);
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
        self.terminals.get(&number)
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
        let Some(thread) = self.shown_id() else { return };
        match companion {
            Companion::Changes => self.read_changes(app, thread),
            Companion::Child(id) => {
                let pane = ChildPane::new(app, KeysLine::new(&self.keys, &self.clicks));
                let this = self.this.clone();
                pane.writing.on_change(move |cx, _| {
                    if let Some(screen) = this.upgrade()
                        && let Ok(screen) = screen.try_borrow()
                    {
                        screen.follow_typed(cx.app());
                        screen.draw_child(cx.app(), id);
                    }
                });
                self.main.add(&pane.view.absolute());
                self.child_panes.insert(id, pane);
                self.open_child(app, id);
            }
            Companion::PullRequest(id) => {
                let pane = self.pull_request_panes_closed.remove(&id).unwrap_or_else(|| {
                    PullRequestPane::new(app, KeysLine::new(&self.keys, &self.clicks), &self.clicks)
                });
                self.main.add(&pane.view.absolute());
                self.pull_request_panes.insert(id, pane);
                self.read_pull_request_again(app, id);
            }
            Companion::Terminal(number) => {
                let page = TerminalPage::new(app, number, &self.terminals_followed, &self.clicks);
                self.main.add(&page.view.absolute());
                self.terminals.insert(number, page);
            }
            Companion::File(id) => {
                let pane = FilePane::new(app, KeysLine::new(&self.keys, &self.clicks), &self.clicks);
                self.main.add(&pane.view.absolute());
                self.file_panes.insert(id, pane);
                self.read_file(app, id);
            }
            Companion::Launcher => {}
        }
    }

    /// As T3 Code opens the one its panel is asked for: beside the thread, or given the keys where it shows.
    fn open_pull_request(&mut self, app: &App, id: PullRequestId) {
        let companion = Companion::PullRequest(id);
        if self.panes.shows(companion) {
            return self.keys_to(app, Pane::Companion(companion));
        }
        self.engage(app, companion);
        if self.pull_request_panes.contains_key(&id) {
            self.open_companion(app, companion);
        }
    }

    fn current_pull_request(&self) -> Option<PullRequestId> {
        let Shown::Thread(conversation) = &self.shown else { return None };
        conversation.borrow().thread().current_pull_request().map(PullRequestId::of)
    }

    fn read_pull_request(&mut self, app: &App, id: PullRequestId) {
        let Some(thread) = self.shown_id().filter(|thread| self.up(thread.machine)) else { return };
        let Some(pane) = self.pull_request_panes.get_mut(&id) else { return };
        self.pull_requests_asked += 1;
        let request = self.pull_requests_asked;
        let ((host, repository), number) = (id.place(), id.number());
        pane.ask(request, (self.now)());
        if !(self.send)(
            thread.machine,
            ClientMessage::PullRequest { thread: thread.id, request, host, repository, number },
        ) {
            pane.unanswered(app, DROPPED);
        }
    }

    fn pull_request_read(&mut self, app: &App, request: u64, said: Result<&PullRequestDetail, &String>) {
        let said = said.map_err(String::as_str);
        let mut panes = self.pull_request_panes.iter_mut();
        let answered = panes.find_map(|(id, pane)| Some((*id, pane.answered(app, request, said)?)));
        if let Some((id, moved)) = answered {
            if moved {
                self.read_pull_request_changes(app, id);
            }
            self.draw_pull_request(app, id);
        }
    }

    fn read_pull_request_changes(&mut self, app: &App, id: PullRequestId) {
        self.ask_pull_request_changes(app, id, None);
    }

    /// Where its changes come a page at a time and the user has come near the last file read.
    fn read_more_pull_request_changes(&mut self, app: &App, id: PullRequestId) {
        let page = self.pull_request_panes.get(&id).and_then(PullRequestPane::wants_more);
        if page.is_some() {
            self.ask_pull_request_changes(app, id, page);
        }
    }

    fn ask_pull_request_changes(&mut self, app: &App, id: PullRequestId, page: Option<u32>) {
        let Some(thread) = self.shown_id() else { return };
        let up = self.up(thread.machine);
        let Some(pane) = self.pull_request_panes.get_mut(&id) else { return };
        self.pull_requests_asked += 1;
        let request = self.pull_requests_asked;
        let ((host, repository), number) = (id.place(), id.number());
        match page {
            Some(_) => pane.ask_more(request),
            None => pane.ask_changes(request),
        }
        if !up {
            pane.changes_unanswered(app, UNREACHED);
        } else if !(self.send)(
            thread.machine,
            ClientMessage::PullRequestDiff { thread: thread.id, request, host, repository, number, page },
        ) {
            pane.changes_unanswered(app, DROPPED);
        }
    }

    fn pull_request_changes_read(
        &mut self,
        app: &App,
        request: u64,
        said: Result<(&lithium_protocol::Diff, Option<u32>), &String>,
    ) {
        let said = said.map_err(String::as_str);
        let mut panes = self.pull_request_panes.iter_mut();
        let answered = panes.find_map(|(id, pane)| pane.changes_answered(app, request, said).then_some(*id));
        if let Some(id) = answered {
            self.read_more_pull_request_changes(app, id);
            self.draw_pull_request(app, id);
        }
    }

    /// The daemon read it apart from the pane, as it keeps linked pull requests current.
    fn synced(&mut self, app: &App, id: PullRequestId, snapshot: &PullRequestSnapshot) {
        if self.pull_request_panes.get(&id).is_some_and(|pane| pane.differs(snapshot)) {
            self.read_pull_request(app, id);
        }
    }

    /// As T3 Code reads by itself only while its window shows and the user has not been away.
    fn read_pull_requests_due(&mut self, app: &App) {
        let now = (self.now)();
        if !self.focused || self.away() {
            return;
        }
        let due: Vec<PullRequestId> =
            self.pull_request_panes.iter().filter(|(_, pane)| pane.due(now)).map(|(id, _)| *id).collect();
        for id in due {
            self.read_pull_request(app, id);
        }
    }

    fn away(&self) -> bool {
        (self.now)().saturating_sub(self.touched) >= pull_request::IDLE_AFTER
    }

    /// As T3 Code, on the user's return what was read a while before is read again.
    fn returned(&mut self, app: &App) {
        let now = (self.now)();
        let stale: Vec<PullRequestId> =
            self.pull_request_panes.iter().filter(|(_, pane)| pane.stale(now)).map(|(id, _)| *id).collect();
        for id in stale {
            self.read_pull_request(app, id);
        }
    }

    fn touch(&mut self, app: &App) {
        let away = self.away();
        self.touched = (self.now)();
        if away {
            self.returned(app);
        }
    }

    fn pull_request_key(&mut self, app: &App, id: PullRequestId, key: &KeyEvent, back: bool) -> bool {
        if back {
            self.close_companion(app, Companion::PullRequest(id));
            return true;
        }
        let watch = self.pull_request_watch(id);
        let Some(pane) = self.pull_request_panes.get_mut(&id) else { return false };
        let (took, asked) = pane.key(app, key, watch);
        match asked {
            Some(pull_request::Asked::Read) => self.read_pull_request_again(app, id),
            Some(pull_request::Asked::Changes) => self.read_pull_request_changes(app, id),
            Some(pull_request::Asked::Close) => {
                self.close_companion(app, Companion::PullRequest(id));
                return true;
            }
            Some(pull_request::Asked::Act(act)) => self.act_on_pull_request(app, id, act),
            None => self.read_more_pull_request_changes(app, id),
        }
        self.draw_pull_request(app, id);
        took
    }

    /// Whether the thread's agent watches it, where the thread can watch it or does, as T3 Code offers its toggle only
    /// to a thread that is not a subagent's, settled, or archived.
    fn pull_request_watch(&self, id: PullRequestId) -> Option<bool> {
        let Shown::Thread(conversation) = &self.shown else { return None };
        let conversation = conversation.borrow();
        let thread = conversation.thread();
        let watching = id.in_thread(thread).is_some_and(|link| link.watching().is_some());
        let starts =
            thread.delegated_from.is_none() && thread.place.settled.is_none() && thread.place.archived.is_none();
        (watching || starts).then_some(watching)
    }

    fn act_on_pull_request(&mut self, app: &App, id: PullRequestId, act: PullRequestAct) {
        let Some(thread) = self.shown_id() else { return };
        let up = self.up(thread.machine);
        let Some(pane) = self.pull_request_panes.get_mut(&id) else { return };
        self.pull_requests_asked += 1;
        let request = self.pull_requests_asked;
        let ((host, repository), number) = (id.place(), id.number());
        pane.acting(request, act.clone());
        let message = ClientMessage::PullRequestAct { thread: thread.id, request, host, repository, number, act };
        if !up || !(self.send)(thread.machine, message) {
            pane.not_acted(app, UNREACHED);
            self.refocus_pull_request(app, id);
        }
    }

    /// A closed pane takes its answer too, and shows it when it opens again.
    fn pull_request_acted(&mut self, app: &App, request: u64, said: Result<&PullRequestActed, &String>) {
        let said = said.map_err(String::as_str);
        let mut panes = self.pull_request_panes.iter_mut().chain(self.pull_request_panes_closed.iter_mut());
        let Some(id) = panes.find_map(|(id, pane)| pane.acted(app, request, said).then_some(*id)) else { return };
        if self.pull_request_panes.contains_key(&id) {
            self.read_pull_request_again(app, id);
            self.refocus_pull_request(app, id);
            self.draw_pull_request(app, id);
        }
    }

    /// As T3 Code's refresh reads its code tab again once it has shown.
    fn read_pull_request_again(&mut self, app: &App, id: PullRequestId) {
        let changes = self.pull_request_panes.get(&id).is_some_and(PullRequestPane::reads_changes);
        self.read_pull_request(app, id);
        if changes {
            self.read_pull_request_changes(app, id);
        }
    }

    /// A box whose post failed takes the keyboard back, where its pane has the keys.
    fn refocus_pull_request(&self, app: &App, id: PullRequestId) {
        if self.keys_in() == Some(Companion::PullRequest(id))
            && let Some(pane) = self.pull_request_panes.get(&id)
        {
            pane.focus(app);
        }
    }

    /// Its bar names it as the details do, and says how it stands as last read.
    fn draw_pull_request(&mut self, app: &App, id: PullRequestId) {
        let theme = app.theme();
        let lit = self.keys_in() == Some(Companion::PullRequest(id));
        let bindings = self.keys.borrow();
        let works = |command| self.works(app, command);
        let key = |command| bindings.hint(command, keys::entry_of(command).hint, works);
        let Some(pane) = self.pull_request_panes.get(&id) else { return };
        let others = [key(Command::Threads), key(Command::NextPane)];
        drop(bindings);
        // Until it is read, what the daemon last synced of it stands in.
        let conversation = match &self.shown {
            Shown::Thread(conversation) => Some(conversation.borrow()),
            Shown::New(_) => None,
        };
        let linked = conversation.as_ref().and_then(|conversation| id.in_thread(conversation.thread()));
        let synced = linked.and_then(|link| link.snapshot.as_ref()).map(|snapshot| snapshot.title.as_str());
        let number = id.number();
        let title = match pane.title().or(synced) {
            Some(title) => format!("#{number} {}", one_line(app, title)),
            None => format!("Pull request #{number}"),
        };
        let standing = pane.standing().or(linked.and_then(PullRequestLink::standing));
        drop(conversation);
        let status = match (self.disconnected.get(&self.on), pane.changes_status(), standing) {
            (Some(disconnected), ..) => down_word(disconnected).to_owned(),
            (None, Some(changes), _) => changes,
            (None, None, Some(standing)) => standing_word(standing, &theme).0.to_owned(),
            (None, None, None) => "reading".to_owned(),
        };
        let now = (self.now)();
        let watch = self.pull_request_watch(id);
        if let Some(pane) = self.pull_request_panes.get_mut(&id) {
            pane.draw(app, pull_request::Around { title: &title, status: &status, lit, others, now, watch });
        }
    }

    /// A link chosen in the thread shown: a file to show beside it or to edit, a pull request to show beside it or to
    /// browse, or another address for the browser, which opens only as the user chooses it, as T3 Code opens one.
    fn follow(&mut self, app: &App, target: Target, elsewhere: bool) {
        let Shown::Thread(conversation) = &self.shown else { return };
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
        if let (Some(pane), Some(line)) = (self.file_panes.get_mut(&id), line) {
            pane.show_line(line);
        }
        if shows {
            self.keys_to(app, Pane::Companion(companion));
            self.draw_file(app, id);
        } else {
            self.open_companion(app, companion);
        }
    }

    fn read_file(&mut self, app: &App, id: FileId) {
        let Some(thread) = self.shown_id() else { return };
        let up = self.up(thread.machine);
        let Some(pane) = self.file_panes.get_mut(&id) else { return };
        self.files_asked += 1;
        let request = self.files_asked;
        pane.ask(request);
        if !up {
            pane.unanswered(app, UNREACHED);
        } else if !(self.send)(thread.machine, ClientMessage::File { thread: thread.id, request, path: id.path() }) {
            pane.unanswered(app, DROPPED);
        }
    }

    /// Each pane showing the file the editor had reads it again, as `r` does.
    fn file_edited(&mut self, app: &App, path: &std::path::Path) {
        let Shown::Thread(conversation) = &self.shown else { return };
        let folder = conversation.borrow().thread().folder.clone();
        let showing = self.file_panes.keys().filter(|id| links::local(&folder, &id.path()) == path);
        for id in showing.copied().collect::<Vec<_>>() {
            self.read_file(app, id);
            self.draw_file(app, id);
        }
    }

    fn file_read(&mut self, app: &App, request: u64, said: Result<&String, &String>) {
        let said = said.map(String::as_str).map_err(String::as_str);
        let mut panes = self.file_panes.iter_mut();
        if let Some(id) = panes.find_map(|(id, pane)| pane.answered(app, request, said, &id.path()).then_some(*id)) {
            self.draw_file(app, id);
        }
    }

    fn file_colored(&mut self, app: &App, colored: &viewer::Colored) {
        let mut panes = self.file_panes.iter_mut();
        if let Some(id) = panes.find_map(|(id, pane)| pane.colored(colored).then_some(*id)) {
            self.draw_file(app, id);
        }
    }

    fn file_key(&mut self, app: &App, id: FileId, key: &KeyEvent) -> bool {
        let Some(pane) = self.file_panes.get_mut(&id) else { return false };
        match pane.key(app, key) {
            Some(viewer::Asked::Close) => {
                self.close_companion(app, Companion::File(id));
                return true;
            }
            Some(viewer::Asked::Read) => self.read_file(app, id),
            Some(viewer::Asked::Edit(line)) => {
                let Shown::Thread(conversation) = &self.shown else { return true };
                let path = links::local(&conversation.borrow().thread().folder, &id.path());
                self.edit(app, path, line);
            }
            None => {}
        }
        self.draw_file(app, id);
        !key.matches("ctrl+c")
    }

    /// Its bar names the file from the thread's folder where it is inside it.
    fn draw_file(&mut self, app: &App, id: FileId) {
        let lit = self.keys_in() == Some(Companion::File(id));
        let bindings = self.keys.borrow();
        let works = |command| self.works(app, command);
        let key = |command| bindings.hint(command, keys::entry_of(command).hint, works);
        let others = [key(Command::Threads), key(Command::Find), key(Command::NextPane)];
        drop(bindings);
        let path = id.path();
        let folder = match &self.shown {
            Shown::Thread(conversation) => format!("{}/", conversation.borrow().thread().folder),
            Shown::New(_) => String::new(),
        };
        let title = path.strip_prefix(&folder).unwrap_or(&path).to_owned();
        let down = self.disconnected.get(&self.on).map(down_word);
        let edits = self.on == Machine::HERE;
        if let Some(pane) = self.file_panes.get_mut(&id) {
            pane.draw(app, &title, down, lit, edits, others);
        }
    }

    fn open_child(&mut self, app: &App, id: ThreadAt) {
        match () {
            () if self.followed.contains_key(&id) => self.show_child(app, id),
            () if self.opening_thread(id.machine, id.id) => {}
            () if self.up(id.machine) && (self.send)(id.machine, ClientMessage::Open { thread: id.id }) => {
                self.opening(id.machine).push_back(Opening::Thread(id.id));
            }
            () => self.unopened(app, id, "the daemon cannot be reached"),
        }
    }

    /// The panes the thread shown had when it last showed, but for what is known to be gone: a child its task no longer
    /// names or the list no longer has, and a terminal whose daemon says its shell has ended, which only the user starts
    /// again.
    fn remembered_panes(&self) -> Panes {
        let Shown::Thread(conversation) = &self.shown else { return Panes::default() };
        let conversation = conversation.borrow();
        let thread = conversation.thread();
        let Some(kept) = thread.started_by.and_then(|started_by| self.interface.panes(started_by)) else {
            return Panes::default();
        };
        let (children, reachable) = (self.children(), self.reachable());
        let here = At::new(self.on, thread.id);
        kept.map(|companion| match companion {
            Companion::Terminal(number) if reachable && !thread.terminals.contains(&number) => None,
            companion => companion.map_child(|beside| {
                let id = match beside {
                    Beside::Task(task) => children.of(thread.tasks.iter().find(|named| named.id == task)?)?,
                    Beside::SideChat { side_chat } => At::new(here.machine, ThreadId(side_chat)),
                };
                let listed = !self.list.has_listed(id.machine) || self.list.summary(id).is_some();
                let beside = matches!(beside, Beside::Task(_)) || self.may_be_side_chat_of(id, here);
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
        let Shown::Thread(conversation) = &self.shown else { return };
        let conversation = conversation.borrow();
        let thread = conversation.thread();
        let Some(started_by) = thread.started_by else { return };
        let (children, here) = (self.children(), At::new(self.on, thread.id));
        let kept = self.panes.map(|companion| {
            companion.map_child(|id| match thread.tasks.iter().find(|task| children.of(task) == Some(id)) {
                Some(task) => Some(Beside::Task(task.id)),
                None => self.may_be_side_chat_of(id, here).then_some(Beside::SideChat { side_chat: id.id.0 }),
            })
        });
        let kept = (!kept.companions().is_empty()).then_some(kept);
        drop(conversation);
        self.interface.keep_panes(started_by, kept.as_ref());
    }

    /// So that a child's pane shows the copy of its thread the screen follows.
    fn hold(&mut self, app: &App, id: ThreadAt, thread: Thread) {
        self.followed.insert(id, thread);
        self.show_child(app, id);
    }

    fn show_child(&mut self, app: &App, id: ThreadAt) {
        let reachable = self.up(id.machine) && self.following.contains(&id);
        let has_keys = self.keys_in() == Some(Companion::Child(id));
        let Some(thread) = self.followed.get(&id) else { return };
        let started_by = thread.started_by;
        let takes =
            thread.side_chat_of().is_some() && self.child_panes.get(&id).is_some_and(|pane| !pane.is_side_chat());
        // As the page's box takes the draft of the thread it shows.
        let draft = takes.then(|| self.draft_of(id, started_by).unwrap_or_default());
        let (Some(pane), Some(thread)) = (self.child_panes.get_mut(&id), self.followed.get(&id)) else { return };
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
                let children = Children::new(id.machine, self.machines.clone(), self.models.clone());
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
        self.draw_child(app, id);
    }

    fn unopened(&mut self, app: &App, id: ThreadAt, reason: &str) {
        if let Some(pane) = self.child_panes.get_mut(&id) {
            pane.say(format!("Cannot open it: {}", shown_reason(app, reason)));
            self.draw_child(app, id);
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
                self.release_companion(companion);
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

    /// As T3 Code deletes a side chat whose tab the user closes before it has run; one with words waiting, sent or typed,
    /// stays.
    fn unused_side_chat(&self, id: ThreadAt) -> bool {
        let unused =
            |thread: &Thread| thread.side_chat_of().is_some() && thread.items.is_empty() && thread.waiting.is_empty();
        self.followed.get(&id).is_some_and(unused)
            && self.submitted.get(&id).is_none_or(Vec::is_empty)
            && self.box_text(Some(id)).trim().is_empty()
    }

    fn release_companion(&mut self, companion: Companion) {
        match companion {
            // It goes on in the daemon, which is told the interface no longer follows it.
            Companion::Terminal(number) => {
                if let Some(mut page) = self.terminals.remove(&number) {
                    if let Some(leave) = page.leave().filter(|_| self.up(self.on)) {
                        (self.send)(self.on, leave);
                    }
                    page.view.detach();
                }
            }
            Companion::Child(id) => {
                if let Some(pane) = self.child_panes.remove(&id) {
                    pane.view.detach();
                    if pane.is_side_chat() {
                        self.keep_draft(id, pane.writing.text());
                    }
                }
            }
            Companion::PullRequest(id) => {
                if let Some(pane) = self.pull_request_panes.remove(&id) {
                    pane.view.detach();
                    self.pull_request_panes_closed.insert(id, pane);
                }
            }
            Companion::File(id) => {
                if let Some(pane) = self.file_panes.remove(&id) {
                    pane.view.detach();
                }
            }
            // As closing it with its own key does.
            Companion::Changes => self.changes.stop_writing(),
            Companion::Launcher => {}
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
        if let Shown::Thread(conversation) = &self.shown {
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
            for (id, summary) in self.list.side_chats(At::new(self.on, thread.id)) {
                let (companion, name) = (Companion::Child(id), one_line(app, &summary.title));
                others.push(Offer { companion, name, aside: Aside::Kind("side chat") });
            }
        }
        views.chain(others).filter(|offer| !self.panes.shows(offer.companion)).collect()
    }

    fn launch(&mut self, app: &App, launched: Option<Launched>) {
        match launched {
            Some(Launched::Back) => self.close_companion(app, Companion::Launcher),
            Some(Launched::Chose(Companion::Changes)) => self.run(app, Command::Changes),
            Some(Launched::Chose(Companion::Terminal(number))) => self.open_terminal(app, number),
            Some(Launched::Chose(Companion::Child(id))) => self.open_beside(app, id),
            Some(Launched::Chose(Companion::PullRequest(id))) => self.open_pull_request(app, id),
            Some(Launched::Chose(Companion::File(id))) => self.open_file(app, id, None),
            Some(Launched::Chose(Companion::Launcher)) | None => self.draw_companions(app),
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

    fn thread_covered(&self) -> bool {
        self.laid.alone && matches!(self.panes.keys(), Pane::Companion(_))
    }

    fn terminal_focused(&mut self, app: &App, number: TerminalNumber) {
        if self.terminals.get(&number).is_some_and(TerminalPage::has_focus) {
            self.keys_to(app, Pane::Companion(Companion::Terminal(number)));
        }
    }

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
        if let Some(under) = self.under.filter(|under| self.over.is_none() || under.is_about_the_thread()) {
            self.under = None;
            self.hide(under);
        }
        let was = std::mem::replace(&mut self.shown, shown);
        self.fit_lane();
        // The menu's commands are one daemon's, though another machine may have a folder of the same path.
        if machine != self.on {
            self.menu.forget();
        }
        self.on = machine;
        self.ask_models();
        self.find.close();
        self.visited = None;
        self.moved_to_page();
        self.restore_panes(app);
        let changed = !companions.is_empty() || !self.panes.companions().is_empty();
        if about.is_some() || (changed && self.over.is_none()) {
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

    fn hide(&mut self, over: Over) {
        match over {
            Over::List => self.list.hide(),
            Over::Details => self.details.unmark(),
            Over::Chooser => self.chooser.hide(),
            Over::Branches => self.branch_picker.hide(),
            Over::Projects => self.project_picker.hide(),
            Over::Agents => self.agents.hide(),
            Over::Actions => self.actions.hide(),
            Over::Rewind => self.rewind.hide(),
            Over::Fork => self.fork.hide(),
            Over::Issues => self.issues.hide(),
            Over::Schedules => self.schedules.hide(),
            Over::Search | Over::Keys => {
                self.search.hide();
                self.keys_from = None;
                if let Some((from, _)) = self.searched_from.take()
                    && Some(from) != self.under
                {
                    self.hide(from);
                }
            }
            Over::Accounts => self.accounts.hide(),
            Over::Writer => self.writer.hide(),
            Over::Setup => self.setup_page.hide(),
            Over::Machines => self.machines_page.hide(),
            Over::Settings => self.settings_view.hide(),
        }
    }

    fn draw_over(&mut self, app: &App) {
        for view in [self.under, self.over].into_iter().flatten() {
            self.draw_view(app, view);
        }
    }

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
                    self.changes.draw(app, down, self.reachable(), lit, others, &comments::of(&self.contexts));
                }
                Companion::Terminal(number) => {
                    // Only while the daemon can be told, so that a terminal it was not told of, or a new room, is
                    // asked for once it can be.
                    if self.reachable()
                        && let Some(shown) = self.shown_id()
                        && let Some(page) = self.terminals.get_mut(&number)
                    {
                        let asked = match page.thread() == Some(shown.id) {
                            true => page.resized(),
                            false => page.open(shown.id),
                        };
                        if let Some(asked) = asked {
                            (self.send)(self.on, asked);
                        }
                    }
                    self.draw_terminal(app, number);
                }
                Companion::Launcher => {
                    let offers = self.offers(app);
                    self.launcher.draw(app, offers, lit);
                }
                Companion::Child(id) => self.draw_child(app, id),
                Companion::PullRequest(id) => self.draw_pull_request(app, id),
                Companion::File(id) => self.draw_file(app, id),
            }
        }
    }

    /// Its bar names the child, whose it is, and the agent it runs on, as the page's bar does.
    fn draw_child(&self, app: &App, id: ThreadAt) {
        let Some(pane) = self.child_panes.get(&id) else { return };
        let theme = app.theme();
        let conversation = pane.conversation().map(|conversation| conversation.borrow());
        let thread = conversation.as_ref().map(|conversation| conversation.thread());
        let (title, agent) = match (thread, self.list.summary(id)) {
            (Some(thread), _) => (self.titled(thread), thread.agent.as_str()),
            (None, Some(summary)) => (self.titled_for(&summary.title, summary.parent), summary.agent.as_str()),
            (None, None) => (String::new(), ""),
        };
        let agent = self.offered(id.machine).map_or(agent, |offered| offered.name_of(agent));
        let named = [one_line(app, &title), one_line(app, agent)].into_iter().filter(|part| !part.is_empty());
        let named = named.collect::<Vec<_>>().join(" · ");
        let status = match (self.disconnected.get(&id.machine), thread) {
            (Some(disconnected), _) => down_word(disconnected),
            (None, Some(thread)) => Stands::of(thread).word(&theme).0,
            (None, None) => "",
        };
        let hints = match conversation.as_ref().and_then(|conversation| conversation.steps_hints()) {
            Some(choosing) => choosing.into_iter().chain([Hint::own("ctrl+c", "quit")]).collect(),
            None => {
                let bindings = self.keys.borrow();
                let works = |command| self.works(app, command);
                let named = |command, word| bindings.hint(command, word, works);
                let key = |command| named(command, keys::entry_of(command).hint);
                let (scrolls, away, steps) = conversation.as_ref().map_or((false, false, false), |conversation| {
                    (conversation.scrolls(), conversation.away_from_end(), conversation.has_steps())
                });
                let side_chat = pane.is_side_chat();
                let running =
                    conversation.as_ref().is_some_and(|conversation| conversation.thread().running_turn.is_some());
                let said = conversation.as_ref().is_some_and(|conversation| {
                    conversation.thread().items.iter().any(|item| item.kind == ItemKind::UserMessage)
                });
                let opens = conversation.is_some() && !side_chat;
                let hints = [
                    opens.then(|| Hint::own("enter", "open thread")),
                    side_chat.then(|| Hint::own("enter", "send")),
                    Some(Hint::own("esc", "close")),
                    (side_chat && running).then(|| named(Command::Stop, "interrupt")).flatten(),
                    (side_chat && said).then(|| key(Command::AddToChat)).flatten(),
                    side_chat.then(|| key(Command::DeleteSideChat)).flatten(),
                    away.then(|| Hint::own("ctrl+end", "latest")),
                    scrolls.then(|| Hint::own("pgup pgdn", "scroll")),
                    steps.then(|| key(Command::Steps)).flatten(),
                    key(Command::Threads),
                    Some(Hint::own("ctrl+c", "quit")),
                    key(Command::NextPane),
                ];
                hints.into_iter().flatten().collect()
            }
        };
        // The pane fits it to its rows.
        drop(conversation);
        pane.draw(app, &named, status, self.keys_in() == Some(Companion::Child(id)), hints);
    }

    fn draw_view(&mut self, app: &App, view: Over) {
        let down = self.disconnected.get(&self.on).map(down_word);
        match view {
            Over::List => self.draw_threads(app),
            Over::Details => {}
            Over::Chooser => self.chooser.draw(app),
            Over::Branches => {
                let listed = self.shown_folder().and_then(|folder| self.branches.get(&(self.on, folder)));
                self.branch_picker.draw(app, listed);
            }
            Over::Projects => {
                let offered = self.list.pickable(self.on, self.new_project());
                self.project_picker.draw(app, &offered);
            }
            Over::Rewind => self.rewind.draw(app),
            Over::Fork => self.fork.draw(app),
            Over::Accounts => self.accounts.draw(app),
            Over::Writer => self.writer.draw(app),
            Over::Setup => self.setup_page.draw(app),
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

    fn draw_terminal(&self, app: &App, number: TerminalNumber) {
        if let Shown::Thread(conversation) = &self.shown
            && let Some(page) = self.terminals.get(&number)
        {
            let conversation = conversation.borrow();
            let thread = conversation.thread();
            let folder = one_line(app, &folder_as_shown(&thread.folder, self.home.as_deref()));
            let (bindings, works) = (self.keys.borrow(), |command| self.works(app, command));
            // Named as they act in the terminal, whether it has the keys or not.
            let works = |command| match command {
                Command::TerminalClose => true,
                command => works(command),
            };
            let keys = BarKeys {
                back: bindings.key_of(Command::Terminal, works),
                close: bindings.key_of(Command::TerminalClose, works),
                several: self.terminals.len() > 1,
            };
            let down = self.disconnected.get(&self.on).map(down_word);
            let lit = self.keys_in() == Some(Companion::Terminal(number));
            page.draw(app, &folder, Stands::of(thread), down, &keys, lit);
        }
    }

    fn reveal(&mut self, app: &App) {
        self.wanted = None;
        self.acting = false;
        if let Some(over) = self.over.take() {
            self.hide(over);
        }
        if let Some(under) = self.under.take() {
            self.hide(under);
        }
        self.frame(app);
        self.draw_threads(app);
        let keys = self.keys_in();
        self.tell_showing(app);
        match keys {
            None if self.find.is_open() => self.find.focus(),
            None => self.message.focus(),
            Some(Companion::Child(id)) => {
                app.blur();
                if let Some(pane) = self.child_panes.get(&id).filter(|pane| pane.is_side_chat()) {
                    pane.writing.focus();
                }
            }
            Some(Companion::Changes | Companion::Launcher | Companion::File(_)) => app.blur(),
            Some(Companion::PullRequest(id)) => {
                app.blur();
                if let Some(pane) = self.pull_request_panes.get(&id) {
                    pane.focus(app);
                }
            }
            Some(Companion::Terminal(number)) => {
                // While it opens the terminal has no widget to take the keyboard, so the screen keeps its keys.
                app.blur();
                if let Some(page) = self.terminals.get(&number) {
                    page.focus();
                }
            }
        }
        self.message_box.border_color(self.box_edge(&app.theme()));
        self.draw_companions(app);
        self.refresh(app);
        self.visit();
        self.find_home(app);
    }

    /// Sent once per turn ended, so that a thread marked unread as it shows stays so until it is shown again or another
    /// turn ends.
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

    fn list_here<'a>(&self, folder: &'a str, agent: Option<&'a str>, project: Option<ProjectAt>) -> Here<'a> {
        let alone = self.starts_alone().is_some();
        Here { machine: self.on, thread: self.shown_id(), folder, agent, project, alone }
    }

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
                    self.leave(thread, &change);
                    self.opening(thread.machine).push_back(Opening::Organize(thread.id, change));
                } else {
                    let (_, done) = organizing(&change);
                    self.tell_organizing(thread, format!("Not {done}, as the daemon could not be reached."));
                }
            }
            Some(Chosen::ArchiveSettled(threads)) => {
                for thread in threads {
                    let archive = ClientMessage::Organize { thread: thread.id, change: Organize::Archive };
                    if (self.send)(thread.machine, archive) {
                        self.leave(thread, &Organize::Archive);
                        self.opening(thread.machine).push_back(Opening::Organize(thread.id, Organize::Archive));
                    } else {
                        self.not_organized(app, thread, &Organize::Archive, UNREACHED);
                    }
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

    fn changes_key(&mut self, app: &App, key: &KeyEvent, back: bool) -> bool {
        let (took, asked) = self.changes.key(app, key, back);
        match asked {
            Some(Asked::Back) => self.close_companion(app, Companion::Changes),
            Some(Asked::Read) => {
                if let Some(thread) = self.shown_id().filter(|_| self.reachable()) {
                    self.read_changes(app, thread);
                }
                self.draw_companions(app);
            }
            // The thread shown is the one whose changes show.
            Some(Asked::Comment(comment)) => {
                self.contexts.push(Context::Comment(comment));
                self.refresh(app);
                self.draw_companions(app);
            }
            Some(Asked::Uncomment(comment)) => {
                if let Some(at) = self.contexts.iter().rposition(|pending| pending.comment() == Some(&comment)) {
                    self.contexts.remove(at);
                }
                self.refresh(app);
                self.draw_companions(app);
            }
            None => self.draw_companions(app),
        }
        took
    }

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

    fn answered(&mut self, app: &App, request: u64, said: Result<&lithium_protocol::Diff, &String>) {
        let open = self.panes.shows(Companion::Changes);
        if self.changes.answered(app, request, said.map_err(String::as_str)) && open {
            self.draw_companions(app);
        }
    }

    /// Each conversation on screen takes only what it asked for.
    fn took_content(&mut self, app: &App, sha256: ContentHash, content: Result<&String, &String>) {
        let content = content.map(String::as_str).map_err(String::as_str);
        if let Shown::Thread(conversation) = &self.shown {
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

    fn opened(&mut self, app: &App, machine: Machine, thread: Thread) {
        let id = At::new(machine, thread.id);
        self.following.insert(id);
        match self.opening(machine).pop_front() {
            Some(Opening::Start) => {
                self.choice.reset();
                let agent = thread.agent.clone();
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
                let (Starting { first, files, contexts, first_id, selection, then_new, .. }, folder) =
                    match self.replace_shown(app, machine, Shown::Thread(conversation)) {
                        Shown::New(New { stage: Stage::Starting(starting), folder, .. }) => (*starting, folder),
                        _ => unreachable!("a thread starts only from the new thread shown, which shows until it has"),
                    };
                self.reveal(app);
                if let Some(selection) =
                    selection.map(|selection| *selection).or_else(|| self.starts_on(machine, &agent, &folder, None))
                {
                    self.chosen.insert(id, selection);
                }
                let selection = self.chosen.get(&id).cloned();
                let mut first = Submitted {
                    send_id: first_id,
                    text: first,
                    files,
                    contexts,
                    selection,
                    steer: None,
                    handed: false,
                };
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
                let running = thread.terminals.clone();
                self.install(app, machine, thread);
                if let Some(conversation) = self.conversation_of(id) {
                    conversation.borrow_mut().set_reachable(app, true);
                    for page in self.terminals.values_mut() {
                        if let Some(follow) = page.follow_again(id.id) {
                            (self.send)(machine, follow);
                        }
                    }
                }
                // A terminal pane kept while the link was down that never opened is gone with its shell, as one
                // restored then would have been.
                if self.shown_id() == Some(id) {
                    let pages = self.terminals.iter();
                    let unopened = pages.filter(|(_, page)| page.thread() != Some(id.id)).map(|(number, _)| *number);
                    let gone: Vec<TerminalNumber> = unopened.filter(|number| !running.contains(number)).collect();
                    let (middle, height) = self.panes_room(app);
                    for number in gone {
                        if self.panes.close(Companion::Terminal(number), middle, height) {
                            self.release_companion(Companion::Terminal(number));
                        }
                    }
                }
                // The daemon takes each message once, however many times it comes.
                for untaken in self.submitted.get_mut(&id).into_iter().flatten().filter(|sent| !sent.handed) {
                    untaken.handed = (self.send)(machine, untaken.message(id.id));
                }
                self.redraw(app);
            }
            Some(Opening::Fork) => {
                self.show_thread(app, machine, thread);
                self.refresh(app);
            }
            Some(Opening::SideChat(start)) => {
                let SideChatStart { parent, first } = *start;
                self.followed.insert(id, thread);
                if let Some(mut first) = first {
                    first.handed = (self.send)(machine, first.message(id.id));
                    self.submitted.entry(id).or_default().push(first);
                }
                match self.shown_id() == Some(At::new(machine, parent)) {
                    true => self.open_beside(app, id),
                    false => self.show_child(app, id),
                }
                self.refresh(app);
            }
            _ if self.wanted == Some(id) => self.show_thread(app, machine, thread),
            _ => self.hold(app, id, thread),
        }
    }

    /// The one way a held copy is replaced, so it settles what was handed to the daemon and any rewind asked here that
    /// it shows done, whose event may have been missed while behind or while the link was down.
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
            None => self.hold(app, id, thread),
        }
        for message in rewound {
            self.rewound(app, id, message, None);
        }
    }

    fn held(&self, id: ThreadAt) -> Option<Thread> {
        match self.conversation_of(id) {
            Some(conversation) => Some(conversation.borrow().thread().clone()),
            None => self.followed.get(&id).cloned(),
        }
    }

    fn project_answered(&mut self, app: &App, machine: Machine, project: Project) {
        let asked = self.opening(machine).pop_front();
        let (id, folder) = (At::new(machine, project.id), project.folder.clone());
        self.list.update_project(machine, project);
        let (_, agent, _) = self.here();
        let drafted = matches!(self.shown, Shown::New(New { stage: Stage::Typing, .. })) && self.typed_any();
        match asked {
            // As T3 Code moves a draft with something in it to the project added, rather than leave it behind.
            Some(Opening::AddProject(_)) if self.over == Some(Over::List) && drafted => {
                self.reveal(app);
                self.move_new(app, machine, folder);
                self.list.choose_project(id);
            }
            Some(Opening::AddProject(_)) if self.over == Some(Over::List) => match self.list.newest_in(id) {
                Some(thread) => self.open(app, thread),
                None => {
                    self.show_page(app, machine, Shown::New(New::carried(agent, None, folder)));
                    self.list.choose_project(id);
                }
            },
            // A new thread being started holds its first message, so it keeps the page.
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

    fn show_home(
        &mut self,
        app: &App,
        besides: Option<ProjectAt>,
        named: Option<String>,
        carried: Option<Box<(String, Option<Selection>)>>,
    ) {
        let home = self.home(besides);
        let (machine, folder) = home.clone().unwrap_or((Machine::HERE, String::new()));
        self.show_page(app, machine, Shown::New(New { named, carried, ..New::named(None, folder) }));
        self.homing = home.is_none();
    }

    fn find_home(&mut self, app: &App) {
        let Shown::New(New { named, carried, folder, stage: Stage::Typing, .. }) = &self.shown else { return };
        if !self.homing || self.over.is_some() || !self.message.text().is_empty() || self.carries() {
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
        let new = New { named: named.clone(), carried: carried.clone(), ..New::named(None, folder) };
        self.show_page(app, machine, Shown::New(new));
        self.homing = alone;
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
        (Some(At::new(machine, project.id)) != besides).then(|| (machine, last.folder.clone()))
    }

    fn unlisted(&self) -> bool {
        self.machines.all().any(|machine| self.up(machine) && !self.list.has_listed(machine))
    }

    /// A thread followed before the link dropped that the daemon will not open again is one it no longer has.
    fn refused(&mut self, app: &App, machine: Machine, asked: Opening, reason: &str) {
        match asked {
            Opening::Start => {
                self.start_refused(app, format!("Cannot start the thread: {}", shown_reason(app, reason)))
            }
            Opening::Fork => {
                self.note(format!("Cannot fork: {}", shown_reason(app, reason)));
                self.refresh(app);
            }
            Opening::SideChat(start) => {
                self.note(format!("Cannot start a side chat: {}", shown_reason(app, reason)));
                if let Some(Submitted { text, files, contexts, .. }) = start.first {
                    self.put_in_box(Some(At::new(machine, start.parent)), vec![text], files, contexts);
                }
                self.refresh(app);
            }
            Opening::Thread(id) => {
                let id = At::new(machine, id);
                self.unopened(app, id, reason);
                if self.wanted == Some(id) {
                    self.wanted = None;
                    self.refuse_open(app, reason);
                }
            }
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
            Opening::SetActions => {
                self.settings_view.tell(&format!("Cannot keep its setup command: {}", shown_reason(app, reason)));
                self.draw_over(app);
            }
            Opening::RemoveProject(id) => {
                self.list.not_removed(At::new(machine, id));
                self.list.tell(format!("Cannot remove it: {}", shown_reason(app, reason)));
            }
            Opening::Organize(id, change) => self.not_organized(app, At::new(machine, id), &change, reason),
            Opening::ChangeAccount if machine == self.accounts_on => {
                self.accounts.tell(app, reason);
                self.draw_over(app);
            }
            Opening::ChangeAccount => {}
        }
        self.list_changed(app);
    }

    fn not_kept(&mut self, app: &App, id: ThreadAt, send_id: SendId, reason: &str) {
        let Some(submitted) = self.submitted.get_mut(&id) else { return };
        let Some(at) = submitted.iter().position(|submitted| submitted.send_id == send_id) else { return };
        let Submitted { text, files, contexts, .. } = submitted.remove(at);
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
        if let Some(started_by) = self.held(id).and_then(|thread| thread.started_by) {
            self.forget(started_by);
        }
        self.following.remove(&id);
        self.let_go(app, id, DELETED.to_owned());
        self.list_changed(app);
    }

    /// Of a thread deleted.
    fn forget(&mut self, started_by: SendId) {
        self.kept_drafts.forget(started_by);
        self.interface.keep_panes(started_by, None);
    }

    fn start_refused(&mut self, app: &App, note: String) {
        let Shown::New(New { stage, .. }) = &mut self.shown else {
            unreachable!("a thread starts only from the new thread shown, which shows until it has")
        };
        let Stage::Starting(starting) = std::mem::replace(stage, Stage::Typing) else {
            unreachable!("a thread is started only once it has a first message")
        };
        let Starting { first, files, contexts, .. } = *starting;
        self.put_in_box(None, vec![first], files, contexts);
        self.note(note);
        self.refresh(app);
    }

    fn give_back(&mut self, app: &App, id: ThreadAt) {
        let (texts, files, contexts) = unsent(self.submitted.remove(&id));
        if !texts.is_empty() {
            self.put_in_box(Some(id), texts, files, contexts);
            self.tell(id, GAVE_UP);
        }
        self.refresh(app);
    }

    /// A choice carried by a message the daemon took is from then what the thread runs on, so it is no longer held
    /// here.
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

    fn submit(
        &mut self,
        id: ThreadAt,
        text: &str,
        files: Vec<Upload>,
        contexts: Vec<Context>,
        steer: Option<ItemId>,
    ) -> io::Result<()> {
        let send_id = SendId::new()?;
        let selection = self.chosen.get(&id).cloned();
        let submitted = Submitted { send_id, text: text.to_owned(), files, contexts, selection, steer, handed: false };
        let handed = (self.send)(id.machine, submitted.message(id.id));
        self.submitted.entry(id).or_default().push(Submitted { handed, ..submitted });
        // The daemon leaves releasing held messages to the client, which knows a person sent this one.
        if self.holds_queue(id) {
            (self.send)(id.machine, ClientMessage::Resume { thread: id.id });
        }
        Ok(())
    }

    fn holds_queue(&self, id: ThreadAt) -> bool {
        match self.conversation_of(id) {
            Some(conversation) => conversation.borrow().thread().holds_queue(),
            None => self.followed.get(&id).is_some_and(Thread::holds_queue),
        }
    }

    fn send_typed(&mut self, app: &App, text: &str, how: Sending) {
        let empty = text.trim().is_empty() && (!self.carries() || self.editing().is_some());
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
            return self.end_edit(app, Edited::Saved);
        }
        if let Some(rest) = side_command(text).filter(|_| self.side_chats()) {
            return self.start_side_chat(app, rest);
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
        // A thread without a project is in none to come back to.
        let used = (!alone).then(|| LastProject {
            machine: self.machines.paired_name(self.on).map(str::to_owned),
            folder: self.project_here().0,
        });
        let (files, contexts) = (self.attached.clone(), self.contexts.clone());
        // What a new thread starts on is settled as its first message is sent, and holds however often it is sent
        // again.
        let starts = match &self.shown {
            Shown::New(new) => (self.new_agent(self.on, new), self.selection()),
            Shown::Thread(_) => (None, None),
        };
        // What is sent and not taken, the connection having ended, is sent again on the next, as is what the daemon has
        // yet to show it took.
        let sent = match &mut self.shown {
            Shown::New(New { folder, stage, .. }) => {
                Starting::new(starts, worktree, text, (files, contexts)).map(|mut starting| {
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
                let steer = running.filter(|_| how != Sending::Queued);
                self.submit(At::new(self.on, thread), text, files, contexts, steer)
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
                if how == Sending::ThenNew && self.shown_id().is_some() {
                    self.new_in_project(app);
                }
            }
            Err(error) => self.note(format!("Not sent, as the system gave nothing to name it by: {error}.")),
        }
        self.refresh(app);
    }

    fn leave(&mut self, thread: ThreadAt, change: &Organize) {
        if self.shown_id() != Some(thread) {
            return;
        }
        let then = match change {
            Organize::Settle => self.list.after(thread),
            Organize::Archive => Vec::new(),
            _ => return,
        };
        self.onward = Some(Onward::Leaving { from: thread, then });
    }

    fn go_on(&mut self, app: &App, left: ThreadAt) {
        let Some(Onward::Leaving { then, .. }) =
            self.onward.take_if(|onward| matches!(onward, Onward::Leaving { from, .. } if *from == left))
        else {
            return;
        };
        if self.shown_id() != Some(left) {
            return;
        }
        let next = self.list.first_open(&then);
        if self.over == Some(Over::List) {
            self.onward = Some(Onward::Listed(next));
        }
        match next {
            Some(next) => self.open(app, next),
            None => self.new_in_project(app),
        }
    }

    fn new_in_project(&mut self, app: &App) {
        let (folder, agent) = self.project_here();
        let new = self.new_from_here(self.on, agent, folder);
        self.show_page(app, self.on, Shown::New(new));
    }

    fn resume(&mut self, app: &App, id: ThreadAt) {
        (self.send)(id.machine, ClientMessage::Resume { thread: id.id });
        self.refresh(app);
    }

    fn editing(&self) -> Option<(ThreadId, ItemId)> {
        let Shown::Thread(conversation) = &self.shown else { return None };
        let conversation = conversation.borrow();
        conversation.editing().map(|editing| (conversation.thread().id, editing.message))
    }

    fn edit_key(&mut self, app: &App, key: &KeyEvent) -> bool {
        let Shown::Thread(conversation) = &self.shown else { return false };
        let choosing = conversation.borrow().chooses_steps() || conversation.borrow().chooses_links();
        if !self.reachable() || choosing || self.editing().is_none() {
            return false;
        }
        if key.matches("enter") {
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

    fn end_edit(&mut self, app: &App, how: Edited) {
        let Shown::Thread(conversation) = &self.shown else { return };
        let (thread, running) = {
            let conversation = conversation.borrow();
            (conversation.thread().id, conversation.thread().running_turn)
        };
        let Some(Editing { message: item, original, draft }) = conversation.borrow_mut().end_edit(app) else { return };
        // The contexts it was sent with stay with it.
        let typed = self.message.text();
        let text = typed.clone() + comments::split(&original).1;
        if matches!(how, Edited::Saved | Edited::SentNow) && text != original && !typed.trim().is_empty() {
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

    fn follow_edit(&mut self, app: &App) {
        let Shown::Thread(conversation) = &self.shown else { return };
        let Some(Editing { original, draft, .. }) = conversation.borrow_mut().edit_gone(app) else { return };
        if !draft.is_empty() || self.message.text() == comments::typed(&original) {
            self.message.set_text(draft);
        }
    }

    fn edit_again(&mut self, app: &App, Edit { message, original, typed }: Edit, draft: String) -> String {
        let Shown::Thread(conversation) = &self.shown else { return draft };
        if conversation.borrow().thread().users_waiting(message) {
            conversation.borrow_mut().edit_again(app, Editing { message, original, draft });
            return typed;
        }
        if typed == comments::typed(&original) || typed.trim().is_empty() {
            return draft;
        }
        self.note("The message being edited no longer waits. The edit is in the box.".to_owned());
        above(vec![typed], &draft)
    }

    fn empty_box(&mut self) {
        self.message.set_text("");
        self.attached.clear();
        self.contexts.clear();
        self.follow_menu(false);
    }

    /// The box on screen that what is typed for `id` is in: the page's for the thread shown, or its side chat pane's.
    /// Without one, it waits in the thread's draft.
    fn box_of(&self, id: ThreadAt) -> Option<Textarea> {
        match self.shown_id() == Some(id) {
            true => Some(self.message.clone()),
            false => self.child_panes.get(&id).filter(|pane| pane.is_side_chat()).map(|pane| pane.writing.clone()),
        }
    }

    fn box_text(&self, id: Option<ThreadAt>) -> String {
        let Some(id) = id else { return self.message.text() };
        match self.box_of(id) {
            Some(typed) => typed.text(),
            None => self.drafts.get(&id).map(|draft| draft.text.clone()).unwrap_or_default(),
        }
    }

    /// Words sent as a reply, or with a denial, leave the box only once the thread has taken them, so an answer refused
    /// loses nothing typed. What is attached waits for a message, which an answer is not.
    fn answer_taken(&mut self, id: ThreadAt, event: &ThreadEvent) {
        let (ThreadEvent::Replied { reply: Reply::Wrote(words), .. }
        | ThreadEvent::Answered { answer: Answer::DenyWith(words), .. }) = event
        else {
            return;
        };
        if let Some(typed) = self.box_of(id).filter(|typed| typed.text() == *words) {
            typed.set_text("");
            self.follow_menu(false);
        }
    }

    /// Said on the page wherever the thread's box is on screen, as a side chat's pane has no line of its own for it.
    fn tell(&mut self, id: ThreadAt, note: &str) {
        match self.box_of(id).is_some() {
            true => self.note(note.to_owned()),
            false => {
                let notes = &mut self.drafts.entry(id).or_default().notes;
                if !notes.iter().any(|said| said == note) {
                    notes.push(note.to_owned());
                }
            }
        }
    }

    /// What was in the box stays, after what is put in.
    fn put_in_box(
        &mut self,
        id: Option<ThreadAt>,
        texts: Vec<String>,
        mut files: Vec<Upload>,
        mut contexts: Vec<Context>,
    ) {
        let text = above(texts, &self.box_text(id));
        let (attached, pending) = match id {
            Some(id) if self.shown_id() != Some(id) => {
                let beside = self.box_of(id);
                let draft = self.drafts.entry(id).or_default();
                match beside {
                    Some(typed) => drop(typed.set_text(text)),
                    None => draft.text = text,
                }
                (&mut draft.files, &mut draft.contexts)
            }
            _ => {
                self.message.set_text(text);
                self.follow_menu(false);
                (&mut self.attached, &mut self.contexts)
            }
        };
        files.append(attached);
        *attached = files;
        contexts.append(pending);
        *pending = contexts;
        if let Some(id) = id.filter(|id| self.shown_id() != Some(*id))
            && let Some(started_by) = self.followed.get(&id).and_then(|thread| thread.started_by)
            && let Some(draft) = self.drafts.get(&id)
        {
            let comments = comments::of(&draft.contexts);
            self.kept_drafts.keep_now(started_by, Written { text: self.box_text(Some(id)), comments });
        }
    }

    fn take_kept(&mut self, app: &App) {
        if self.kept.is_empty() {
            return;
        }
        let Kept { text, files, contexts, whose } = self.kept.remove(0);
        self.put_in_box(None, vec![text], files, contexts);
        self.note(format!("In the box: what you had typed for {whose}."));
        self.refresh(app);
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
            Some(name) => format!("{folder} on {}", one_line(app, name)),
            None => folder,
        }
    }

    fn not_organized(&mut self, app: &App, thread: ThreadAt, change: &Organize, reason: &str) {
        self.onward.take_if(|onward| matches!(onward, Onward::Leaving { from, .. } if *from == thread));
        if let Some(said) = self.list.not_organized(app, thread, change, reason) {
            self.tell_organizing(thread, said);
        }
    }

    /// Said where the user is, since a thread is settled from its page as well as from the list.
    fn tell_organizing(&mut self, thread: ThreadAt, said: String) {
        match self.over {
            Some(Over::List) => self.list.tell(said),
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
        self.chosen.remove(&id);
        let (mut texts, mut files, mut contexts) = unsent(self.submitted.remove(&id));
        let thread = match self.conversation_of(id) {
            Some(conversation) => {
                let thread = conversation.borrow().thread().clone();
                texts.push(self.message.text());
                files.append(&mut self.attached);
                contexts.append(&mut self.contexts);
                self.body.clear();
                // Not the thread's own folder, which may be a worktree deleted with it, or one made for it alone where
                // it had no project.
                let project = self.list.on(id.machine).project(thread.project);
                let folder = project.map_or_else(|| thread.folder.clone(), |project| project.folder.clone());
                self.replace_shown(app, id.machine, Shown::New(New::named(Some(thread.agent.clone()), folder)));
                self.empty_box();
                self.notes =
                    vec![format!("The daemon no longer has this thread: {why}. Enter starts a new thread here.")];
                thread
            }
            None => {
                texts.push(self.box_text(Some(id)));
                if let Some(pane) = self.child_panes.get_mut(&id) {
                    pane.writing.set_text("");
                    pane.say(format!("The daemon no longer has this thread: {why}."));
                    self.draw_child(app, id);
                }
                let draft = self.drafts.remove(&id).unwrap_or_default();
                files.extend(draft.files);
                contexts.extend(draft.contexts);
                let Some(thread) = self.followed.remove(&id) else { return };
                thread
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
            self.kept.push(Kept { text: above(texts, ""), files, contexts, whose });
        }
        self.refresh(app);
    }

    /// The connection that ended answers nothing it was asked: an open waiting on it is refused, and what the daemon
    /// had yet to show it took is sent again on the next connection or, if none is to come, given back.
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
            | Opening::Fork
            | Opening::SideChat(_)
            | Opening::AddProject(_)
            | Opening::NoProject
            | Opening::RenameProject
            | Opening::ProjectFromThread(_)
            | Opening::SetDefaults
            | Opening::SetActions = asked
            {
                self.refused(app, machine, asked, DROPPED);
            }
        }
        if self.on == machine {
            self.changes.unanswered(app, DROPPED);
            for pane in self.pull_request_panes.values_mut() {
                pane.changes_unanswered(app, DROPPED);
                pane.act_unanswered(app, DROPPED);
            }
            for pane in self.pull_request_panes_closed.values_mut() {
                pane.act_unanswered(app, DROPPED);
            }
            if let Some(Companion::PullRequest(id)) = self.keys_in() {
                self.refocus_pull_request(app, id);
            }
            for pane in self.file_panes.values_mut() {
                pane.unanswered(app, DROPPED);
            }
            self.actions.unanswered(DROPPED);
            self.issues.unanswered(DROPPED);
            self.search.unanswered(DROPPED);
            if let Shown::Thread(conversation) = &self.shown {
                conversation.borrow_mut().set_reachable(app, false);
            }
            for page in self.terminals.values_mut() {
                page.disconnected();
            }
        }
        for (_, conversation) in self.children_shown().filter(|(id, _)| id.machine == machine) {
            conversation.borrow_mut().set_reachable(app, false);
        }
        if machine == Machine::HERE {
            self.machines_page.daemon_lost();
        }
        // A machine that is down no longer holds up `find_home`, which waits for every machine to list.
        self.find_home(app);
        self.redraw(app);
    }

    /// The terminal shown is followed again once its thread is opened again, not here.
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
        let unopened = self.child_panes.keys().filter(|id| id.machine == machine && self.child(**id).is_none());
        for id in unopened.copied().collect::<Vec<_>>() {
            self.open_child(app, id);
        }
        if self.on == machine {
            let pull_requests: Vec<PullRequestId> = self.pull_request_panes.keys().copied().collect();
            for id in pull_requests {
                self.read_pull_request_again(app, id);
            }
        }
        if let Shown::New(New { folder, stage: Stage::Starting(starting), .. }) = &self.shown
            && self.on == machine
            && (self.send)(machine, starting.message(folder))
        {
            self.opening(machine).push_back(Opening::Start);
        }
        self.redraw(app);
    }

    /// The other of the palette and the keys view goes first, so that this one shows over what that one covered.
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

    fn keys_here(&self) -> KeysFrom {
        // While find is open its keys take the place of those that answer what the thread asks.
        let finding = self.over.is_none() && self.keys_in().is_none() && self.find.is_open();
        let (heading, hints) = match self.over {
            // The terminal's keys are its shell's.
            None if matches!(self.keys_in(), Some(Companion::Terminal(_))) => ("Here", Vec::new()),
            None if self.keys_in() == Some(Companion::Changes) => ("Here, in the changes", self.changes.named.all()),
            None if self.keys_in() == Some(Companion::Launcher) => ("Here, in the new pane", Vec::new()),
            None if let Some(Companion::Child(id)) = self.keys_in() => (
                "Here, in the agent's pane",
                self.child_panes.get(&id).map(|pane| pane.named.all()).unwrap_or_default(),
            ),
            None if let Some(Companion::PullRequest(id)) = self.keys_in() => (
                "Here, in the pull request",
                self.pull_request_panes.get(&id).map(|pane| pane.named.all()).unwrap_or_default(),
            ),
            None if let Some(Companion::File(id)) = self.keys_in() => {
                ("Here, in the file", self.file_panes.get(&id).map(|pane| pane.named.all()).unwrap_or_default())
            }
            None if finding => ("Here, on the page", self.named.all()),
            None => ("Here, on the page", self.answer_hints().into_iter().chain(self.named.all()).collect()),
            Some(Over::List) => ("Here, in the projects list", self.list.named.all()),
            Some(Over::Details) => ("Here, in the details", details::HINTS.to_vec()),
            Some(Over::Chooser) => ("Here, in the chooser", self.chooser.named.all()),
            Some(Over::Branches) => ("Here, among the branches", self.branch_picker.named.all()),
            Some(Over::Projects) => ("Here, among the projects", self.project_picker.named.all()),
            Some(Over::Agents) => ("Here, among the agents", self.agents.named.all()),
            Some(Over::Actions) => ("Here, in the Git actions", self.actions.named.all()),
            Some(Over::Rewind) => ("Here, in Edit from here", self.rewind.named.all()),
            Some(Over::Fork) => ("Here, in Fork from a reply", self.fork.named.all()),
            Some(Over::Issues) => ("Here, in the issues", self.issues.named.all()),
            Some(Over::Accounts) => ("Here, in the accounts", self.accounts.named.all()),
            Some(Over::Schedules) => ("Here, in the scheduled tasks", self.schedules.named.all()),
            Some(Over::Writer) => ("Here, in the writer", self.writer.named.all()),
            Some(Over::Setup) => ("Here, in the setup command", self.setup_page.named.all()),
            Some(Over::Machines) => ("Here, among the machines", self.machines_page.named.all()),
            Some(Over::Settings) => ("Here, in Settings", self.settings_view.named.all()),
            // `show_search` puts these away before this is asked.
            Some(Over::Search | Over::Keys) => ("Here", Vec::new()),
        };
        KeysFrom { heading, own: hints.into_iter().filter(|hint| hint.command.is_none()).collect() }
    }

    fn answer_hints(&self) -> Vec<Hint> {
        match &self.shown {
            Shown::Thread(conversation) => conversation.borrow().answer_hints().to_vec(),
            Shown::New(_) => Vec::new(),
        }
    }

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
            // Every key bound to it, even one that runs something else where that works now.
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

    fn view_of(&self, over: Over) -> &View {
        match over {
            Over::List => &self.list.view,
            Over::Details => &self.details.view,
            Over::Chooser => &self.chooser.view,
            Over::Branches => &self.branch_picker.view,
            Over::Projects => &self.project_picker.view,
            Over::Agents => &self.agents.view,
            Over::Actions => &self.actions.view,
            Over::Rewind => &self.rewind.view,
            Over::Fork => &self.fork.view,
            Over::Issues => &self.issues.view,
            Over::Schedules => &self.schedules.view,
            Over::Search | Over::Keys => &self.search.view,
            Over::Accounts => &self.accounts.view,
            Over::Writer => &self.writer.view,
            Over::Setup => &self.setup_page.view,
            Over::Machines => &self.machines_page.view,
            Over::Settings => &self.settings_view.view,
        }
    }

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

    fn command_title(&self, app: &App, command: Command) -> &'static str {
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
        // The page beside the threads gets back its room beside the details.
        if self.page_shows() {
            self.refresh(app);
        }
    }

    fn search_key(&mut self, app: &App, key: &KeyEvent, back: bool) -> bool {
        let Some(chosen) = self.search.key(key, &self.list.on(self.on), back) else { return false };
        match chosen {
            Some(search::Chosen::Back) => self.leave_search(app),
            Some(search::Chosen::Run(command)) => {
                self.leave_search(app);
                // A command runs where the palette was opened, in the list or else on the page, but one that works
                // anywhere runs over the view the palette covered.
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
            // The new thread being started holds its first message, so it keeps the page, as when the projects list is asked for.
            Some(search::Chosen::Open(_) | search::Chosen::Find { .. } | search::Chosen::Project(_))
                if self.starting() =>
            {
                self.draw_over(app)
            }
            Some(search::Chosen::Project(project)) => {
                let folder = self.list.on(project.machine).project(project.id).map(|project| project.folder.clone());
                match (self.list.newest_open_among(project), folder) {
                    (Some(thread), _) => {
                        self.find_after = None;
                        self.open(app, thread);
                    }
                    (None, Some(folder)) => {
                        let (_, agent, _) = self.here();
                        let new = self.new_from_here(project.machine, agent, folder);
                        self.show_page(app, project.machine, Shown::New(new));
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

    fn refuse_open(&mut self, app: &App, reason: &str) {
        self.find_after = None;
        if self.over == Some(Over::Search) {
            self.search.tell(format!("Cannot open it: {}", shown_reason(app, reason)));
            self.draw_over(app);
        } else {
            self.list.refuse(app, reason);
        }
    }

    fn open_find(&mut self, app: &App, query: Option<&str>, from: Option<ItemId>) {
        let Shown::Thread(conversation) = &self.shown else { return };
        self.find.open(query);
        conversation.borrow_mut().find(app, &self.find.query(), from);
        self.find_ran = self.find_typed;
        self.refresh(app);
    }

    /// A side chat's hit is lit in its pane, as the thread shown's is on the page.
    fn find_waiting(&mut self, app: &App) {
        let Some((thread, query, item)) = self.find_after.take() else { return };
        let beside = self.child(thread).filter(|_| self.is_side_chat_pane(thread)).cloned();
        match beside {
            _ if self.over.is_some() => {}
            _ if self.shown_id() == Some(thread) => return self.open_find(app, Some(&query), Some(item)),
            Some(conversation) => {
                conversation.borrow_mut().find(app, &query, Some(item));
                return self.draw_child(app, thread);
            }
            None => {}
        }
        let opening = self.side_chat_wanted == Some(thread) || self.child_panes.contains_key(&thread);
        if self.wanted == Some(thread) || opening {
            self.find_after = Some((thread, query, item));
        }
    }

    fn find_changed(&mut self) -> u64 {
        self.find_typed += 1;
        self.find_typed
    }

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

    fn find_key(&mut self, app: &App, key: &KeyEvent) -> bool {
        let Shown::Thread(conversation) = &self.shown else { return false };
        let conversation = conversation.clone();
        let forward = match () {
            () if key.matches("escape") => {
                self.find.close();
                conversation.borrow_mut().end_find(app);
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

    fn browse(&mut self) {
        let Some((machine, asks)) = self.list.browse() else { return };
        if !(self.up(machine) && (self.send)(machine, asks)) {
            self.list.not_browsed();
        }
    }

    fn list_typed(&mut self, app: &App) {
        self.list.typed_anew();
        self.list_changed(app);
    }

    /// Only the widgets whose colors stay as they are drawn.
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
        if let Shown::Thread(conversation) = &self.shown {
            conversation.borrow_mut().retheme(app);
        }
        for (_, conversation) in self.children_shown() {
            conversation.borrow_mut().retheme(app);
        }
        for page in self.terminals.values() {
            page.retheme(app);
        }
        self.redraw(app);
    }

    fn redraw(&mut self, app: &App) {
        self.frame(app);
        self.draw(app);
    }

    fn draw(&mut self, app: &App) {
        if self.beneath() != Some(Over::List) {
            self.draw_threads(app);
        }
        self.draw_companions(app);
        self.draw_over(app);
        self.refresh(app);
    }
}

/// T3 Code's `parseSideChatCommand`: `/side` or `/btw`, alone or before what the side chat is sent first.
fn side_command(text: &str) -> Option<&str> {
    let rest = text.trim_start().strip_prefix('/')?;
    let (name, after) = rest.split_at(rest.find(char::is_whitespace).unwrap_or(rest.len()));
    (name.eq_ignore_ascii_case("side") || name.eq_ignore_ascii_case("btw")).then(|| after.trim())
}

fn unsent(submitted: Option<Vec<Submitted>>) -> (Vec<String>, Vec<Upload>, Vec<Context>) {
    let (mut texts, mut files, mut contexts) = (Vec::new(), Vec::new(), Vec::new());
    for sent in submitted.into_iter().flatten() {
        texts.push(sent.text);
        files.extend(sent.files);
        contexts.extend(sent.contexts);
    }
    (texts, files, contexts)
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
        Answer, Change, Contents, Diff, FileDiff, FileEntry, ForkedFrom, Head, Heard, ItemId, ItemKind, Limit, Limits,
        Models, NewWorktree, Place, ProjectRepository, Question, RemoteChild, Reply, Setting, Settings, Since, Takes,
        ThreadEvent, ThreadState, ThreadSummary, Used, Window,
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
        let open = || starting_with(80, 20, Start::Thread(Box::new(earlier())), Drafts::in_state(&directory.0));
        let typed = |app: &TestApp| boxed(&settled(app)).contains("Half a thought");
        let (first, sent) = open();
        first.type_text("Half a thought");
        first.press("alt+c");
        let request = sent.borrow().iter().find_map(|message| match message {
            ClientMessage::Diff { request, .. } => Some(*request),
            _ => None,
        });
        let hunks = Contents::Hunks("@@ -1,2 +1,3 @@\n fn main() {\n+    run();\n }\n".to_owned());
        let file = FileDiff {
            path: "src/lib.rs".to_owned(),
            from: None,
            change: Change::Modified,
            lines: None,
            contents: hunks,
        };
        let diff = Diff { since: Since::Started("abc1234".to_owned()), files: vec![file], cut: vec![] };
        first.proxy().send(DaemonMessage::Diff { thread: THREAD, request: request.unwrap(), diff }).unwrap();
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

    fn palette_open(app: &TestApp, title: &str, thread: u64, request: u64) {
        use lithium_protocol::FoundThread;
        app.press("alt+k");
        app.type_text(title);
        app.advance(search::PAUSE);
        let threads = vec![FoundThread { thread: ThreadId(thread), hint: None }];
        app.proxy().send(DaemonMessage::Found { request, threads, messages: Vec::new() }).unwrap();
        settled(app);
        app.press("enter");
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
                takes: Takes::default(),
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
        palette_open(&app, "Earlier question", 1, 1);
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
    fn heard_of(minutes: u32, models: Option<Models>, used: Option<u8>, resets: Option<u64>) -> Heard {
        let window = Window { minutes: NonZeroU32::new(minutes).unwrap(), models };
        let used = used.map(|used| Used::try_from(used).unwrap());
        Heard { limit: Limit::new(window, used, resets.map(|resets| EPOCH + resets)).unwrap(), heard: EPOCH - 60 }
    }

    fn heard(minutes: u32, used: u8, resets: u64) -> Heard {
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

        app.press("alt+k");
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
                among(100, 24, Start::Home { agent: None }, &["framework", "mini"], |_| Machine::HERE);
            let (framework, mini) = (machines.named("framework").unwrap(), machines.named("mini").unwrap());
            let lists = [(framework, "/home/someone/app", 9), (mini, "/Users/someone/app", 1)];
            let first = usize::from(last.is_none());
            app.proxy().send(list(None, 0)).unwrap();
            for (machine, folder, active) in [lists[first], lists[1 - first]] {
                app.proxy().send(On { machine, said: list(Some(folder), active) }).unwrap();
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
        let (app, machines, sent) = among(100, 24, Start::Thread(Box::new(earlier())), &["mini"], |_| Machine::HERE);
        let mini = machines.named("mini").unwrap();
        let list = |projects, threads| {
            let (agents, choosing, remembered) = (vec!["test".to_owned()], Vec::new(), Default::default());
            DaemonMessage::List { agents, choosing, accounts: Vec::new(), remembered, projects, threads }
        };
        app.proxy().send(list(projects_of(&threads()), threads())).unwrap();
        let far = vec![summary(1, "/Users/someone/app", "Port the app", ThreadState::Asking)];
        app.proxy().send(On { machine: mini, said: list(projects_of(&far), far) }).unwrap();
        app.press("alt+l");
        let both = settled(&app);
        choose(&app, "Port the app");
        app.press("enter");
        let opening = sent.borrow().last().cloned();
        let far_thread =
            Thread { folder: "/Users/someone/app".to_owned(), project: project_of("/Users/someone/app"), ..earlier() };
        app.proxy().send(On { machine: mini, said: DaemonMessage::Opened { thread: far_thread } }).unwrap();
        let far_page = settled(&app);
        app.proxy().send(On { machine: mini, said: dropped() }).unwrap();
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
            ThreadSummary { parent: Some(ThreadId(7)), ..summary(8, PROJECT, "Check the old plan", ThreadState::Idle) },
        ];
        let far = vec![
            summary(1, APP, "Port the app", ThreadState::Working),
            summary(2, APP, "Review the port", ThreadState::Idle),
        ];
        app.proxy().send(On { machine: studio, said: list(here) }).unwrap();
        app.proxy().send(On { machine: mini, said: list(far) }).unwrap();
        app.press("alt+l");
        let listed = settled(&app);
        let unlisted = DaemonMessage::Unlisted { thread: ThreadId(2) };
        app.proxy().send(On { machine: studio, said: unlisted }).unwrap();
        let unlisted = settled(&app);

        assert!(listed.contains("Plan the release") && !listed.contains("Port the app"), "{listed}");
        assert!(!listed.contains("Review the port") && !listed.contains("Check the old plan"), "{listed}");
        assert!(unlisted.contains("Port the app"), "{unlisted}");
    }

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

        assert_eq!(above_box(&shown), "another thread is asking · alt+l", "{shown}");
    }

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
        app.proxy().send(On { machine: mini, said: DaemonMessage::Opened { thread: alone } }).unwrap();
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
        app.press("alt+l");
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

    /// A project with no thread has no folder in the list, so the headline is the way to it, and what was typed must
    /// go with the thread to that project's machine and folder.
    #[test]
    fn a_new_thread_moved_to_another_machines_project_from_its_headline_starts_there_with_what_was_typed() {
        let start = Start::New { agent: None, folder: "/home/someone/lithium".to_owned() };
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
        app.proxy().send(On { machine: Machine::HERE, said: list(projects_of(&here), here) }).unwrap();
        app.proxy().send(On { machine: mini, said: list(vec![project("/Users/someone/notes")], Vec::new()) }).unwrap();
        settled(&app);
        app.type_text("Write it down");
        app.press("ctrl+alt+k");
        app.type_text("not");
        app.press("enter");
        settled(&app);
        sent.borrow_mut().clear();
        app.press("enter");
        let thread = Thread::new(THREAD, "test", "/Users/someone/notes");
        app.proxy().send(On { machine: mini, said: DaemonMessage::Opened { thread } }).unwrap();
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
        app.proxy().send(On { machine: mini, said: DaemonMessage::Opened { thread: far_thread } }).unwrap();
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
        app.proxy().send(On { machine: b, said: DaemonMessage::Opened { thread: far } }).unwrap();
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
            takes: Takes { session: false, words: true },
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
