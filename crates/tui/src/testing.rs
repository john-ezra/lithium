//! What the interface's tests share: screens built as the program builds them, the threads and lists they show, and
//! ways to read their frames.

use crate::conversation::ARM_AFTER;
use crate::drafts::Drafts;
use crate::interface::Interface;
use crate::keys::Keys;
use crate::link::{Disconnected, Reach};
use crate::machine::{Machine, Machines};
use crate::notify::{Notifications, Tell};
use crate::screen::{Start, build};
use crate::theme::Look;
use lithium_protocol::machines::MachinesRequest;
use lithium_protocol::{
    Attachment, Choice, ClientMessage, DaemonMessage, Item, ItemId, ItemKind, ItemState, Project, ProjectId, Question,
    SendId, Takes, Thread, ThreadEvent, ThreadId, ThreadState, ThreadSummary, decode,
};
use lithium_testing::TestFolder;
use opentui::testing::TestApp;
use std::cell::RefCell;
use std::rc::Rc;

pub(crate) const THREAD: ThreadId = ThreadId(1);

/// The name a test writes for a message or a start in place of the one the screen made for it, which it cannot know.
pub(crate) fn unnamed_id() -> SendId {
    decode("\"00000000000000000000000000000000\"").unwrap()
}

/// `sent`, each message and start in it named [`unnamed_id`], for a test that says what was sent but not by which
/// names.
pub(crate) fn unnamed(sent: &[ClientMessage]) -> Vec<ClientMessage> {
    let unnamed = |message: &ClientMessage| match message.clone() {
        ClientMessage::Send { thread, text, selection, steer, attachments, .. } => {
            ClientMessage::Send { thread, text, send_id: unnamed_id(), selection, steer, attachments }
        }
        ClientMessage::Start { agent, folder, worktree, first, .. } => {
            ClientMessage::Start { agent, folder, worktree, first, send_id: unnamed_id() }
        }
        other => other,
    };
    sent.iter().map(unnamed).collect()
}

/// `sent` as [`unnamed`] has it, without the visits that say the user saw a turn end, for a test about the rest.
pub(crate) fn besides_visits(sent: &[ClientMessage]) -> Vec<ClientMessage> {
    unnamed(sent).into_iter().filter(|message| !matches!(message, ClientMessage::Seen { .. })).collect()
}

/// The message `text` for the thread `thread`, as [`unnamed`] has it.
pub(crate) fn message(thread: ThreadId, text: &str) -> ClientMessage {
    ClientMessage::Send {
        steer: None,
        thread,
        text: text.to_owned(),
        send_id: unnamed_id(),
        selection: None,
        attachments: Vec::new(),
    }
}

/// The message `text` for the thread `thread`, as [`unnamed`] has it, sent while the turn `turn` opened runs, into
/// that turn.
pub(crate) fn message_into(thread: ThreadId, text: &str, turn: ItemId) -> ClientMessage {
    let (text, send_id, steer) = (text.to_owned(), unnamed_id(), Some(turn));
    ClientMessage::Send { thread, text, send_id, selection: None, steer, attachments: Vec::new() }
}

/// A screen for a thread that already holds one exchange, and the messages it hands to the daemon.
pub(crate) fn screen() -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
    screen_of_height(20)
}

pub(crate) fn screen_of_height(height: u16) -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
    showing(80, height, earlier())
}

/// The identifier of the start that made the thread [`earlier`] gives, the same each time.
pub(crate) fn started_by() -> SendId {
    decode("\"5e7e5e7e5e7e5e7e5e7e5e7e5e7e5e7e\"").unwrap()
}

/// A thread that holds one exchange.
pub(crate) fn earlier() -> Thread {
    Thread {
        id: THREAD,
        started_by: Some(started_by()),
        agent: "test".to_owned(),
        project: project_of(PROJECT),
        folder: "/home/someone/project".to_owned(),
        tasks: Vec::new(),
        delegated_from: None,
        turns: vec![ItemId(0)],
        turn_ends: Default::default(),
        issues: Vec::new(),
        context: None,
        starting: None,
        commands: Vec::new(),
        renamed: None,
        titled: None,
        titling: false,
        place: Default::default(),
        pull_requests: Vec::new(),
        branch_pull_request: None,
        watch_wakes: Vec::new(),
        items: vec![
            Item {
                id: ItemId(0),
                kind: ItemKind::UserMessage,
                text: "Earlier question".to_owned(),
                attachments: Vec::new(),
                input: None,
                state: ItemState::Complete,
                request: None,
                questions: None,
                send_id: None,
                started: None,
                ended: None,
            },
            Item {
                id: ItemId(1),
                kind: ItemKind::AssistantText,
                text: "Earlier answer".to_owned(),
                attachments: Vec::new(),
                input: None,
                state: ItemState::Complete,
                request: None,
                questions: None,
                send_id: None,
                started: None,
                ended: None,
            },
        ],
        waiting: Vec::new(),
        running_turn: None,
        head: None,
        worktree: false,
        terminal: false,
        settings: Default::default(),
        limits: lithium_protocol::Limits::NotYetKnown,
        selection: None,
        ended: Some(ItemId(0)),
        seen: Some(ItemId(0)),
    }
}

/// A screen `width` by `height` that shows `thread`, as a client that opens it does, and the messages it hands
/// to the daemon.
pub(crate) fn showing(width: u16, height: u16, thread: Thread) -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
    starting(width, height, Start::Thread(Box::new(thread)))
}

/// A screen `width` by `height` that shows `start` first, for a user whose home directory is `/home/someone`, and
/// the messages it hands to the daemon.
pub(crate) fn starting(width: u16, height: u16, start: Start) -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
    starting_with(width, height, start, Drafts::none())
}

/// The screen of [`starting`], keeping its drafts in `drafts`.
pub(crate) fn starting_with(
    width: u16,
    height: u16,
    start: Start,
    drafts: Drafts,
) -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
    let sent = Rc::new(RefCell::new(Vec::new()));
    let app = built(width, height, start, drafts, Machines::here_only(), Machine::HERE, {
        let sent = sent.clone();
        move |_, message| sent.borrow_mut().push(message)
    });
    (app, sent)
}

/// What a screen of several machines hands to each machine's daemon, in order.
pub(crate) type SentTo = Rc<RefCell<Vec<(Machine, ClientMessage)>>>;

/// A screen `width` by `height` of this machine and the other members of its group, named `paired`, that shows `start`, of the machine `on`, first, and the messages it hands to each machine's daemon.
pub(crate) fn among(
    width: u16,
    height: u16,
    start: Start,
    paired: &[&str],
    on: impl FnOnce(&Machines) -> Machine,
) -> (TestApp, Machines, SentTo) {
    let machines = Machines::new(paired.iter().map(|name| (*name).to_owned()));
    let sent = Rc::new(RefCell::new(Vec::new()));
    let app = built(width, height, start, Drafts::none(), machines.clone(), on(&machines), {
        let sent = sent.clone();
        move |machine, message| sent.borrow_mut().push((machine, message))
    });
    (app, machines, sent)
}

/// The screen the program builds of `machines`, as these tests take it to be, handing to `sent` what it sends but its
/// requests of each machine's repositories, which it keeps for [`repositories_asked`], and of where a new thread's
/// folder stands in Git and of its repository's branches, which it drops.
fn built(
    width: u16,
    height: u16,
    start: Start,
    drafts: Drafts,
    machines: Machines,
    on: Machine,
    mut sent: impl FnMut(Machine, ClientMessage) + 'static,
) -> TestApp {
    let app = TestApp::new(width, height);
    let notifications = Notifications::kept_nowhere(Box::new(Told));
    let home = Some("/home/someone".to_owned());
    build(
        &app,
        on,
        start,
        home,
        machines,
        drafts,
        notifications,
        Look::kept_nowhere(),
        RULES.with_borrow(|rules| rules.as_deref().map_or_else(Keys::defaults, Keys::with_rules)),
        Interface::kept_nowhere(),
        || NOW.get(),
        move |machine, message| {
            let taken = LINK_TAKES.get();
            match message {
                ClientMessage::Repositories { request } if taken => {
                    REPOSITORIES_ASKED.with_borrow_mut(|all| all.push((machine, request)));
                }
                ClientMessage::Head { .. } | ClientMessage::Branches { .. } => {}
                message if taken => sent(machine, message),
                _ => {}
            }
            taken
        },
        Box::new(NoLinks),
    );
    app
}

/// The links of a screen these tests build, which link to nothing, and ask nothing, keeping what they were to ask for
/// [`machines_asked`].
struct NoLinks;

impl Reach for NoLinks {
    fn link(&mut self, _: Machine, _: &str) {}

    fn unlink(&mut self, _: Machine) {}

    fn ask(&mut self, request: u64, asked: MachinesRequest) {
        ASKED.with_borrow_mut(|all| all.push((request, asked)));
    }
}

/// What the screens of this test's thread have asked this machine's daemon since this was last asked, each by its
/// number, in order.
pub(crate) fn machines_asked() -> Vec<(u64, MachinesRequest)> {
    ASKED.with_borrow_mut(std::mem::take)
}

/// The requests the screens of this test's thread have made of each machine's daemon for its projects' repositories
/// since this was last asked, each by its machine and its number, in order.
pub(crate) fn repositories_asked() -> Vec<(Machine, u64)> {
    REPOSITORIES_ASKED.with_borrow_mut(std::mem::take)
}

thread_local! {
    /// Whether the screens of this test's thread are handed a connection that takes what they send, as one that has
    /// not ended does.
    static LINK_TAKES: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
    /// The keybindings file the screens of this test's thread read, if they read one.
    static RULES: RefCell<Option<String>> = const { RefCell::new(None) };
    /// The time the screens of this test's thread take it to be, in seconds since the Unix epoch.
    static NOW: std::cell::Cell<u64> = const { std::cell::Cell::new(EPOCH) };
    /// What the screens of this test's thread have told the user, as [`told`] gives it.
    static TOLD: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    /// What the screens of this test's thread have asked this machine's daemon, as [`machines_asked`] gives it.
    static ASKED: RefCell<Vec<(u64, MachinesRequest)>> = const { RefCell::new(Vec::new()) };
    /// What the screens of this test's thread have asked of each machine's repositories, as [`repositories_asked`]
    /// gives it.
    static REPOSITORIES_ASKED: RefCell<Vec<(Machine, u64)>> = const { RefCell::new(Vec::new()) };
}

/// A terminal that shows desktop notifications, whose bell and notifications this test's thread records.
struct Told;

impl Tell for Told {
    fn ring(&mut self, _: &opentui::prelude::App) {
        TOLD.with_borrow_mut(|told| told.push("bell".to_owned()));
    }

    fn show(&mut self, _: &opentui::prelude::App, title: &str, body: &str) {
        TOLD.with_borrow_mut(|told| told.push(format!("{title}: {body}")));
    }

    fn shows(&self, _: &opentui::prelude::App) -> bool {
        true
    }
}

/// What the screens of this test's thread have told the user since this was last asked: `bell` for each ring of the
/// bell, and each desktop notification as its title and body.
pub(crate) fn told() -> Vec<String> {
    TOLD.take()
}

/// The time each test's screens take it to be at first: 2026-01-01 00:00:00 UTC.
pub(crate) const EPOCH: u64 = 1_767_225_600;

/// Has the screens of this test's thread take the time to be `now`, in seconds since the Unix epoch.
pub(crate) fn set_now(now: u64) {
    NOW.set(now);
}

/// Has the screens this test's thread builds after it read `rules` as their keybindings file.
pub(crate) fn rebind(rules: &str) {
    RULES.set(Some(rules.to_owned()));
}

/// Has the screens of this test's thread hand what they send to a connection that takes it if `takes`, and else to
/// one that has ended, which takes nothing and keeps no record of it.
pub(crate) fn link_takes(takes: bool) {
    LINK_TAKES.set(takes);
}

/// The frame once the screen has drawn everything it was sent and stopped moving.
pub(crate) fn settled(app: &TestApp) -> String {
    let mut frame = app.render().text();
    for _ in 0..8 {
        if !app.needs_frame() {
            break;
        }
        frame = app.render().text();
    }
    frame
}

/// Opens Settings by their key, and goes along `path`, a section and the choices on from it, each by its name, as the
/// user does with the arrows and enter.
pub(crate) fn in_settings(app: &TestApp, path: &[&str]) {
    app.press("alt+s");
    for name in path {
        mark(app, name);
        app.press("enter");
    }
}

/// Moves the mark among the choices shown onto the one named `name`.
pub(crate) fn mark(app: &TestApp, name: &str) {
    let marked = |frame: &str| {
        let marked = frame.lines().filter_map(|line| line.split_once('›').map(|(_, rest)| rest));
        marked.map(|rest| rest.trim_start_matches([' ', '●'])).any(|rest| rest.starts_with(name))
    };
    for key in std::iter::repeat_n("up", 16).chain(std::iter::repeat_n("down", 32)) {
        if marked(&settled(app)) {
            return;
        }
        app.press(key);
    }
    panic!("no choice is named {name:?}:\n{}", settled(app));
}

/// The link's word that its connection to the daemon ended, and that it is bringing the link back.
pub(crate) fn dropped() -> Disconnected {
    Disconnected { reason: "the daemon closed the connection".to_owned(), retrying: true }
}

pub(crate) fn event(event: ThreadEvent) -> DaemonMessage {
    DaemonMessage::Event { thread: THREAD, event }
}

pub(crate) fn waiting(id: u64, text: &str) -> DaemonMessage {
    event(ThreadEvent::MessageWaiting {
        item: ItemId(id),
        text: text.to_owned(),
        send_id: None,
        selection: None,
        attachments: Vec::new(),
        held: false,
        unattended: false,
    })
}

pub(crate) fn started(id: u64, kind: ItemKind, text: &str) -> DaemonMessage {
    event(ThreadEvent::ItemStarted { item: ItemId(id), kind, text: text.to_owned(), at: None })
}

/// What `row` holds behind the line down its left side, if it has one.
fn behind_line(row: &str) -> Option<&str> {
    row.split_once('┃').map(|(_, held)| held.trim())
}

/// The row of `frame` the message box begins in, the empty one above its text, if the box shows: it is the last
/// thing on the screen with a line down its left side, empty rows are its first and its last, and an empty row sets
/// its footer off from its text where it has one.
pub(crate) fn box_top(frame: &str) -> Option<usize> {
    let rows: Vec<Option<&str>> = frame.lines().map(behind_line).collect();
    let empty = |row: usize| rows[row] == Some("");
    let held = |row: usize| rows[row].is_some_and(|held| !held.is_empty());
    let last = rows.iter().rposition(Option::is_some).filter(|&last| empty(last))?;
    let above = |end: usize| (0..end).rev().find(|&row| !held(row));
    let mut top = above(last)?;
    if top > 0 && empty(top) && held(top - 1) {
        top = above(top)?;
    }
    empty(top).then_some(top)
}

/// What the message box holds, as `frame` shows it, its rows that are not empty each on a line; nothing where no
/// box shows.
pub(crate) fn boxed(frame: &str) -> String {
    let Some(top) = box_top(frame) else { return String::new() };
    let rows = frame.lines().skip(top + 1).map_while(behind_line).filter(|held| !held.is_empty());
    rows.collect::<Vec<_>>().join("\n")
}

/// What asks directly above the message box, row by row, without the line down its left side.
pub(crate) fn panel(frame: &str) -> Vec<String> {
    let Some(top) = box_top(frame) else { return Vec::new() };
    let rows: Vec<&str> = frame.lines().take(top).collect();
    let held = rows.iter().rev().map_while(|row| behind_line(row));
    let mut panel: Vec<String> = held.map(str::to_owned).collect();
    panel.reverse();
    panel
}

pub(crate) const WRITE: &str = "Write /home/someone/project/notes.txt";

pub(crate) const INPUT: &str = "file_path: /home/someone/project/notes.txt\ncontent: Two\nlines";

/// A screen whose running turn calls a tool, as the item 3, and asks permission for it as the item 4, about
/// the call `call`.
pub(crate) fn asked_with(call: Option<ItemId>) -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
    let (app, sent) = asked_unarmed_with(call);
    app.advance(ARM_AFTER);
    settled(&app);
    (app, sent)
}

/// The screen of [`asked_with`], the moment the request comes to ask.
pub(crate) fn asked_unarmed_with(call: Option<ItemId>) -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
    let (app, sent) = screen_of_height(30);
    for message in [
        waiting(2, "Take notes"),
        event(ThreadEvent::TurnStarted { message: ItemId(2), at: None }),
        started(3, ItemKind::ToolCall, WRITE),
        asks(4, WRITE, call),
        attached(4, inline(INPUT)),
    ] {
        app.proxy().send(message).unwrap();
    }
    settled(&app);
    (app, sent)
}

pub(crate) fn asks(item: u64, text: &str, call: Option<ItemId>) -> DaemonMessage {
    event(ThreadEvent::Asked {
        item: ItemId(item),
        text: text.to_owned(),
        call,
        input: None,
        takes: Takes::default(),
        at: None,
    })
}

/// A screen whose running turn asks permission to write notes, as the item 4, about the call it shows as the
/// item 3.
pub(crate) fn asked() -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
    asked_with(Some(ItemId(3)))
}

/// A question `text`, with a choice for each of `choices`, a label and its description, that takes `several` of them
/// if it says so.
pub(crate) fn question(text: &str, choices: &[(&str, &str)], several: bool) -> Question {
    let choices = choices
        .iter()
        .map(|&(label, description)| Choice { label: label.to_owned(), description: description.to_owned() })
        .collect();
    Question { header: "Header".to_owned(), text: text.to_owned(), choices, several }
}

/// The question of which library, one of two.
pub(crate) fn library() -> Question {
    question("Which library?", &[("date-fns", "Small and modular"), ("Luxon", "Time zones built in")], false)
}

/// The question of which features, any of three.
pub(crate) fn features() -> Question {
    question(
        "Which features?",
        &[("Dark mode", "Follows the system"), ("Export", "To CSV"), ("Sync", "Across devices")],
        true,
    )
}

/// A screen `width` by `height` whose running turn puts `questions` to the user, as the item 3, the moment they come.
pub(crate) fn questioned_unarmed(
    width: u16,
    height: u16,
    questions: Vec<Question>,
) -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
    let (app, sent) = showing(width, height, earlier());
    for message in [
        waiting(2, "Pick a date library"),
        event(ThreadEvent::TurnStarted { message: ItemId(2), at: None }),
        event(ThreadEvent::Questioned { item: ItemId(3), questions, at: None }),
    ] {
        app.proxy().send(message).unwrap();
    }
    settled(&app);
    (app, sent)
}

/// The screen of [`questioned_unarmed`] once the questions have asked for a moment.
pub(crate) fn questioned(
    width: u16,
    height: u16,
    questions: Vec<Question>,
) -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
    let (app, sent) = questioned_unarmed(width, height, questions);
    app.advance(ARM_AFTER);
    settled(&app);
    (app, sent)
}

pub(crate) fn attached(item: u64, attachment: Attachment) -> DaemonMessage {
    event(ThreadEvent::AttachmentAdded { item: ItemId(item), attachment })
}

pub(crate) fn inline(text: &str) -> Attachment {
    Attachment::Inline { media_type: "text/plain".to_owned(), text: text.to_owned() }
}

/// Whether each of `texts` is in `frame`, in order.
pub(crate) fn in_order(frame: &str, texts: &[&str]) -> bool {
    let positions: Vec<_> = texts.iter().map(|text| frame.find(text)).collect();
    positions.iter().all(Option::is_some) && positions.is_sorted()
}

pub(crate) const PROJECT: &str = "/home/someone/project";

/// The project a test's daemon keeps `folder` in, the same each time for the same folder.
pub(crate) fn project_of(folder: &str) -> ProjectId {
    ProjectId(folder.bytes().fold(7, |id: u64, byte| id.wrapping_mul(31).wrapping_add(u64::from(byte))))
}

/// The projects of the folders `threads` work in, each titled by its folder's last name.
pub(crate) fn projects_of(threads: &[ThreadSummary]) -> Vec<Project> {
    let mut folders: Vec<&str> = threads.iter().map(|thread| thread.folder.as_str()).collect();
    folders.sort_unstable();
    folders.dedup();
    folders.into_iter().map(project).collect()
}

/// The project of `folder`, titled by its last name.
pub(crate) fn project(folder: &str) -> Project {
    let title = folder.rsplit('/').next().unwrap_or(folder).to_owned();
    let defaults = Default::default();
    Project { id: project_of(folder), title, folder: folder.to_owned(), added: None, active: None, defaults }
}

pub(crate) fn summary(id: u64, folder: &str, title: &str, state: ThreadState) -> ThreadSummary {
    let (id, agent, folder, title) = (ThreadId(id), "test".to_owned(), folder.to_owned(), title.to_owned());
    let project = project_of(&folder);
    let (started_by, unseen) = (None, state == ThreadState::Failed);
    let (head, worktree, parent, place) = (None, false, None, Default::default());
    let titling = false;
    ThreadSummary {
        id,
        project,
        started_by,
        agent,
        folder,
        title,
        state,
        head,
        worktree,
        parent,
        place,
        unseen,
        titling,
        pull_request: None,
        tasks_running: 0,
        commands_running: 0,
        remote_children: Vec::new(),
    }
}

/// The daemon's threads: the one [`earlier`] is, and three more in two folders, one of which asks.
pub(crate) fn threads() -> Vec<ThreadSummary> {
    vec![
        summary(1, PROJECT, "Earlier question", ThreadState::Idle),
        summary(2, PROJECT, "Fix the flaky test", ThreadState::Working),
        summary(3, "/srv/site", "Deploy the site", ThreadState::Failed),
        summary(4, PROJECT, "Write the notes", ThreadState::Asking),
    ]
}

/// A screen `width` by `height` that shows [`earlier`], to which the daemon has listed `threads`.
pub(crate) fn listing(
    width: u16,
    height: u16,
    threads: Vec<ThreadSummary>,
) -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
    let (app, sent) = showing(width, height, earlier());
    let (agents, choosing, remembered) = (vec!["test".to_owned()], Vec::new(), Default::default());
    let projects = projects_of(&threads);
    app.proxy()
        .send(DaemonMessage::List { agents, choosing, accounts: Vec::new(), remembered, projects, threads })
        .unwrap();
    settled(&app);
    (app, sent)
}

pub(crate) fn listed(thread: ThreadSummary) -> DaemonMessage {
    DaemonMessage::Listed { thread }
}

/// Whether `frame` shows the list with the keyboard, as the mark of its row chosen, at the list's left edge, says.
pub(crate) fn lists(frame: &str) -> bool {
    frame.lines().any(|line| line.starts_with(" › ") || line.starts_with("▎› "))
}

/// The frame's rows that show anything, each without the spaces at its ends and with each run of spaces inside
/// it as one.
pub(crate) fn rows(frame: &str) -> Vec<String> {
    let rows = frame.lines().map(|row| row.split_whitespace().collect::<Vec<_>>().join(" "));
    rows.filter(|row| !row.is_empty()).collect()
}

/// The columns of a screen that has no room for a companion beside the thread's pane, so that one opened covers it
/// and its rows are not read with the conversation's.
pub(crate) const COVERED: u16 = 90;

/// The longest path inside its [`TestDirectory`] that a test binds or reaches a socket at, in bytes: the one whose
/// name holds what a terminal must not be shown.
const LONGEST_SOCKET_NAME: usize = 27;

/// A private directory of its own for one test, `0`, which is a [`TestFolder`] that goes when dropped.
pub(crate) struct TestDirectory(pub(crate) std::path::PathBuf, TestFolder);

impl TestDirectory {
    /// Makes one named for `name`, in which a socket fits anywhere up to [`LONGEST_SOCKET_NAME`] bytes inside it.
    pub(crate) fn new(name: &str) -> Self {
        let folder = TestFolder::new(&format!("lithium-{name}"), "/".len() + LONGEST_SOCKET_NAME);
        Self(folder.path().to_owned(), folder)
    }

    /// The path `inside` the directory at which a socket is bound or reached, as [`TestFolder::socket`] hands it out.
    #[track_caller]
    pub(crate) fn socket(&self, inside: &str) -> std::path::PathBuf {
        self.1.socket(inside)
    }
}
