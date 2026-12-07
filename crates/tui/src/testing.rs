use crate::conversation::ARM_AFTER;
use crate::interface::{Interface, LastProject};
use crate::keys::Keys;
use crate::notify::{Notifications, Notifier};
use crate::screen::{StartPage, app_options, build};
use crate::theme::Look;
use crate::waker::AppWaker;
use lithium_client::drafts::Drafts;
use lithium_client::inbox::Inbox;
/// Sent by a test where a link would tell the app its connection is back.
pub(crate) use lithium_client::link::Reconnected;
use lithium_client::link::{Disconnected, Heard, Listener, MachinesReply, Transport};
use lithium_client::machine::{Machine, Machines};
use lithium_protocol::machines::MachinesRequest;
use lithium_protocol::request;
use lithium_protocol::{
    AcceptedAnswers, Action, Attachment, Choice, ClientLine, ClientMessage, DaemonLine, DaemonMessage, Failure, Item,
    ItemId, ItemKind, ItemState, ModelList, Project, ProjectId, Question, Replied, RequestId, SendId, Thread,
    ThreadEvent, ThreadId, ThreadState, ThreadSummary, decode,
};
use lithium_testing::TestFolder;
use opentui::prelude::App;
use opentui::testing::TestApp;
use serde::Serialize;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

pub(crate) const THREAD: ThreadId = ThreadId(1);

/// Stands in for the identifier the screen made, which a test cannot know.
pub(crate) fn unnamed_id() -> SendId {
    decode("\"00000000000000000000000000000000\"").unwrap()
}

pub(crate) fn unnamed(sent: &[ClientMessage]) -> Vec<ClientMessage> {
    let unnamed = |message: &ClientMessage| match message.clone() {
        ClientMessage::Send(request::Send { thread, text, selection, steer, attachments, .. }) => {
            ClientMessage::Send(request::Send { thread, text, send_id: unnamed_id(), selection, steer, attachments })
        }
        ClientMessage::Start(request::Start { agent, folder, worktree, first, .. }) => {
            ClientMessage::Start(request::Start { agent, folder, worktree, first, send_id: unnamed_id() })
        }
        other => other,
    };
    sent.iter().map(unnamed).collect()
}

pub(crate) fn besides_visits(sent: &[ClientMessage]) -> Vec<ClientMessage> {
    unnamed(sent).into_iter().filter(|message| !matches!(message, ClientMessage::Seen(request::Seen { .. }))).collect()
}

pub(crate) fn besides_leaving(sent: &[ClientMessage]) -> Vec<ClientMessage> {
    unnamed(sent)
        .into_iter()
        .filter(|message| !matches!(message, ClientMessage::Leave(request::Leave { .. })))
        .collect()
}

pub(crate) fn message(thread: ThreadId, text: &str) -> ClientMessage {
    ClientMessage::Send(request::Send {
        steer: None,
        thread,
        text: text.to_owned(),
        send_id: unnamed_id(),
        selection: None,
        attachments: Vec::new(),
    })
}

pub(crate) fn message_into(thread: ThreadId, text: &str, turn: ItemId) -> ClientMessage {
    let (text, send_id, steer) = (text.to_owned(), unnamed_id(), Some(turn));
    ClientMessage::Send(request::Send { thread, text, send_id, selection: None, steer, attachments: Vec::new() })
}

pub(crate) fn screen() -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
    screen_of_height(20)
}

pub(crate) fn screen_of_height(height: u16) -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
    showing(80, height, earlier())
}

pub(crate) fn started_by() -> SendId {
    decode("\"5e7e5e7e5e7e5e7e5e7e5e7e5e7e5e7e\"").unwrap()
}

pub(crate) fn earlier() -> Thread {
    Thread {
        id: THREAD,
        started_by: Some(started_by()),
        agent: "test".to_owned(),
        project: project_of(PROJECT),
        folder: "/home/someone/project".to_owned(),
        tasks: Vec::new(),
        delegated_from: None,
        forked_from: None,
        inherited_turns: Vec::new(),
        turns: vec![ItemId(0)],
        turn_ends: Default::default(),
        issues: Vec::new(),
        context: None,
        starting: None,
        setup_printed: Vec::new(),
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
                todos: Vec::new(),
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
                todos: Vec::new(),
                send_id: None,
                started: None,
                ended: None,
            },
        ],
        waiting: Vec::new(),
        running_turn: None,
        head: None,
        worktree: false,
        terminals: Vec::new(),
        settings: Default::default(),
        limits: lithium_protocol::Limits::NotYetKnown,
        selection: None,
        ended: Some(ItemId(0)),
        seen: Some(ItemId(0)),
        rewinds: true,
    }
}

pub(crate) fn showing(width: u16, height: u16, thread: Thread) -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
    starting(width, height, StartPage::Thread(Box::new(thread)))
}

pub(crate) fn starting(width: u16, height: u16, start: StartPage) -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
    starting_with(width, height, start, Drafts::none())
}

pub(crate) fn starting_with(
    width: u16,
    height: u16,
    start: StartPage,
    drafts: Drafts,
) -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
    let sent = Rc::new(RefCell::new(Vec::new()));
    let app = built(width, height, start, drafts, Machines::here_only(), Machine::HERE, {
        let sent = sent.clone();
        move |_, message| sent.borrow_mut().push(message)
    });
    (app, sent)
}

pub(crate) type SentTo = Rc<RefCell<Vec<(Machine, ClientMessage)>>>;

pub(crate) fn among(
    width: u16,
    height: u16,
    start: StartPage,
    paired: &[&str],
    on: impl FnOnce(&Machines) -> Machine,
) -> (TestApp, Machines, SentTo) {
    let machines = Machines::new(paired.iter().map(|name| (*name).to_owned()).collect());
    let sent = Rc::new(RefCell::new(Vec::new()));
    let app = built(width, height, start, Drafts::none(), machines.clone(), on(&machines), {
        let sent = sent.clone();
        move |machine, message| sent.borrow_mut().push((machine, message))
    });
    (app, machines, sent)
}

fn built(
    width: u16,
    height: u16,
    start: StartPage,
    drafts: Drafts,
    machines: Machines,
    on: Machine,
    sent: impl FnMut(Machine, ClientMessage) + 'static,
) -> TestApp {
    let app = TestApp::with_options(width, height, app_options());
    FOLLOWINGS.with_borrow_mut(Vec::clear);
    NUMBERED.with_borrow_mut(HashMap::clear);
    LINES.with_borrow_mut(Vec::clear);
    UNANSWERED.with_borrow_mut(Vec::clear);
    let inbox = Inbox::new(Arc::new(AppWaker(app.proxy())));
    let notifications = Notifications::kept_nowhere(Box::new(RecordingNotifier));
    let home = Some("/home/someone".to_owned());
    build(
        &app,
        on,
        start,
        home,
        machines,
        drafts,
        notifications,
        crate::visibility::StoredVisibility::kept_nowhere(),
        Look::kept_nowhere(),
        RULES.with_borrow(|rules| rules.as_deref().map_or_else(Keys::defaults, Keys::with_rules)),
        LAST_PROJECT.take().map_or_else(Interface::kept_nowhere, |last| {
            let mut interface = Interface::kept_nowhere();
            interface.use_project(last);
            interface
        }),
        || NOW.get(),
        |_, text| {
            COPIED.with_borrow_mut(|copied| copied.push(text.to_owned()));
            true
        },
        Box::new(Sent(Box::new(sent))),
        inbox,
    );
    app
}

/// What a link would hear of another machine's daemon, sent to the app as a test's own message; this machine's daemon's
/// is sent bare.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FromMachine<M> {
    pub machine: Machine,
    pub said: M,
}

/// A reply the stand-in daemon gives the oldest request still unreplied that `to` says it replies to, as a daemon
/// given time to reply to each does, or under no request where there is none. A test replies to a request it names
/// with [`lithium_testing::reply`].
#[derive(Clone)]
pub(crate) struct Replying {
    to: Arc<dyn Fn(&ClientMessage) -> bool + Send + Sync>,
    replied: Replied,
}

pub(crate) fn replying<T: Serialize>(
    to: impl Fn(&ClientMessage) -> bool + Send + Sync + 'static,
    result: Result<T, Failure>,
) -> Replying {
    let DaemonLine::Reply(replied) = lithium_testing::reply(RequestId(0), result) else { unreachable!() };
    Replying { to: Arc::new(to), replied }
}

/// The models the agent offers.
pub(crate) fn models_offered(agent: &str, listed: ModelList) -> Replying {
    let agent = agent.to_owned();
    replying(move |asked| matches!(asked, ClientMessage::Models(asked) if asked.agent == agent), Ok(listed))
}

/// The thread a start, an open, a fork, or a side chat asked for.
pub(crate) fn thread_given(thread: Thread) -> Replying {
    replying(
        |asked| {
            matches!(
                asked,
                ClientMessage::Open(_) | ClientMessage::Start(_) | ClientMessage::Fork(_) | ClientMessage::SideChat(_)
            )
        },
        Ok(thread),
    )
}

/// Of a thread or a project asked for or changed, or an account changed.
pub(crate) fn refusing(reason: impl Into<String>) -> Replying {
    let to = |asked: &ClientMessage| {
        use ClientMessage as Asked;
        matches!(
            asked,
            Asked::Open(_)
                | Asked::Start(_)
                | Asked::Fork(_)
                | Asked::SideChat(_)
                | Asked::Delete(_)
                | Asked::AddProject(_)
                | Asked::NoProject(_)
                | Asked::RenameProject(_)
                | Asked::SetProjectDefaults(_)
                | Asked::SetProjectActions(_)
                | Asked::RemoveProject(_)
                | Asked::Organize(_)
                | Asked::ProjectFromThread(_)
                | Asked::ChangeAccount(_)
        )
    };
    replying::<()>(to, Err(Failure::refused(reason)))
}

fn replied(machine: Machine, Replying { to, mut replied }: Replying) -> DaemonLine {
    replied.request = oldest(machine, &*to).unwrap_or(RequestId(0));
    DaemonLine::Reply(replied)
}

/// Of the requests still unanswered on the machine, the oldest that `is` says is the one, which is then answered.
fn oldest(machine: Machine, is: impl Fn(&ClientMessage) -> bool) -> Option<RequestId> {
    UNANSWERED.with_borrow_mut(|unanswered| {
        let at = unanswered.iter().position(|(on, _, asked)| *on == machine && is(asked))?;
        Some(unanswered.remove(at).1)
    })
}

/// The id of the last request sent that `asked` says is the one.
pub(crate) fn request_of(asked: impl Fn(&ClientMessage) -> bool) -> RequestId {
    let request = LINES.with_borrow(|lines| lines.iter().rev().find(|(_, _, sent)| asked(sent)).map(|(_, id, _)| *id));
    request.expect("no such request was sent")
}

/// Every request the app last built sent, with its id, in the order sent.
pub(crate) fn requests() -> Vec<(RequestId, ClientMessage)> {
    LINES.with_borrow(|lines| lines.iter().map(|(_, id, sent)| (*id, sent.clone())).collect())
}

/// What a test sends the app reaches the library's inbox as the links would hand it over, in the order sent, and the
/// screen takes it in the same turn, as it takes what the links hear in the turn the links' wake comes in.
pub(crate) fn heard_through(app: &App, inbox: &Inbox, take: impl Fn(&App) + Clone + 'static) {
    let hear = |inbox: &Inbox| {
        let (inbox, take) = (inbox.clone(), take.clone());
        move |app: &App, machine, heard| {
            _ = inbox.hear(machine, heard);
            take(app);
        }
    };
    let said = hear(inbox);
    app.on_message(move |cx, message: &DaemonMessage| {
        said(cx.app(), Machine::HERE, Heard::Said(Box::new(DaemonLine::told(message.clone()))));
    });
    let said = hear(inbox);
    app.on_message(move |cx, FromMachine { machine, said: message }: &FromMachine<DaemonMessage>| {
        said(cx.app(), *machine, Heard::Said(Box::new(DaemonLine::told(message.clone()))));
    });
    let said = hear(inbox);
    app.on_message(move |cx, reply: &Replying| {
        said(cx.app(), Machine::HERE, Heard::Said(Box::new(replied(Machine::HERE, reply.clone()))));
    });
    let said = hear(inbox);
    app.on_message(move |cx, FromMachine { machine, said: reply }: &FromMachine<Replying>| {
        said(cx.app(), *machine, Heard::Said(Box::new(replied(*machine, reply.clone()))));
    });
    let said = hear(inbox);
    app.on_message(move |cx, line: &DaemonLine| said(cx.app(), Machine::HERE, Heard::Said(Box::new(line.clone()))));
    let said = hear(inbox);
    app.on_message(move |cx, FromMachine { machine, said: line }: &FromMachine<DaemonLine>| {
        said(cx.app(), *machine, Heard::Said(Box::new(line.clone())));
    });
    let dropped = hear(inbox);
    app.on_message(move |cx, disconnected: &Disconnected| {
        unanswered_dropped(Machine::HERE);
        dropped(cx.app(), Machine::HERE, Heard::Dropped(disconnected.clone()));
    });
    let dropped = hear(inbox);
    app.on_message(move |cx, FromMachine { machine, said }: &FromMachine<Disconnected>| {
        unanswered_dropped(*machine);
        dropped(cx.app(), *machine, Heard::Dropped(said.clone()));
    });
    let back = hear(inbox);
    app.on_message(move |cx, Reconnected: &Reconnected| back(cx.app(), Machine::HERE, Heard::Reconnected));
    let back = hear(inbox);
    app.on_message(move |cx, FromMachine { machine, .. }: &FromMachine<Reconnected>| {
        back(cx.app(), *machine, Heard::Reconnected);
    });
    let answered = hear(inbox);
    app.on_message(move |cx, reply: &MachinesReply| answered(cx.app(), Machine::HERE, Heard::Machines(reply.clone())));
}

/// A connection that ends answers nothing it was asked.
fn unanswered_dropped(machine: Machine) {
    UNANSWERED.with_borrow_mut(|unanswered| unanswered.retain(|(to, ..)| *to != machine));
}

/// Records what the screen sends, and takes it while [`LINK_TAKES`] says the link does.
struct Sent(Box<dyn FnMut(Machine, ClientMessage)>);

impl Transport for Sent {
    fn send(&mut self, machine: Machine, ClientLine { id, message }: ClientLine) -> bool {
        if !LINK_TAKES.get() {
            return false;
        }
        LINES.with_borrow_mut(|lines| lines.push((machine, id, message.clone())));
        UNANSWERED.with_borrow_mut(|unanswered| unanswered.push((machine, id, message.clone())));
        match message {
            ClientMessage::OpenTerminal(request::OpenTerminal { .. })
            | ClientMessage::FollowTerminal(request::FollowTerminal { .. }) => {
                FOLLOWINGS.with_borrow_mut(|all| all.push(id));
                (self.0)(machine, message);
            }
            ClientMessage::Repositories(request::Repositories {}) => {
                REPOSITORIES_ASKED.with_borrow_mut(|all| all.push((machine, id)))
            }
            ClientMessage::Head(request::Head { .. }) | ClientMessage::Branches(request::Branches { .. }) => {}
            message => (self.0)(machine, message),
        }
        true
    }

    fn link(&mut self, _: Machine, _: &str) {}

    fn unlink(&mut self, _: Machine) {}

    fn reconnected(&mut self, _: Machine) {}

    fn ask_machines(&mut self, request: u64, asked: MachinesRequest) {
        ASKED.with_borrow_mut(|all| all.push((request, asked)));
    }
}

pub(crate) fn machines_asked() -> Vec<(u64, MachinesRequest)> {
    ASKED.with_borrow_mut(std::mem::take)
}

/// The next item of the stream the request sent under `stream` opened, numbered one more than the last a test sent of
/// it, as the daemon numbers them.
pub(crate) fn streamed<T: Serialize>(stream: RequestId, item: &T) -> DaemonLine {
    let number = NUMBERED.with_borrow_mut(|numbered| {
        let number = numbered.entry(stream).or_default();
        *number += 1;
        *number
    });
    lithium_testing::item(stream, number, item)
}

/// The id the `nth` following of a terminal the app last built sent carries, counting from 1.
pub(crate) fn following(nth: usize) -> RequestId {
    FOLLOWINGS.with_borrow(|all| all.get(nth - 1).copied()).unwrap_or_else(|| panic!("no terminal followed {nth}th"))
}

pub(crate) fn repositories_asked() -> Vec<(Machine, RequestId)> {
    REPOSITORIES_ASKED.with_borrow_mut(std::mem::take)
}

thread_local! {
    static LINK_TAKES: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
    static RULES: RefCell<Option<String>> = const { RefCell::new(None) };
    static LAST_PROJECT: RefCell<Option<LastProject>> = const { RefCell::new(None) };
    /// Seconds since the Unix epoch.
    static NOW: std::cell::Cell<u64> = const { std::cell::Cell::new(EPOCH) };
    static TOLD: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static COPIED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static ASKED: RefCell<Vec<(u64, MachinesRequest)>> = const { RefCell::new(Vec::new()) };
    static REPOSITORIES_ASKED: RefCell<Vec<(Machine, RequestId)>> = const { RefCell::new(Vec::new()) };
    static FOLLOWINGS: RefCell<Vec<RequestId>> = const { RefCell::new(Vec::new()) };
    /// Of each stream a test sent items of, the number of the last.
    static NUMBERED: RefCell<HashMap<RequestId, u64>> = RefCell::new(HashMap::new());
    /// Every line the app last built sent, with the id its answers carry.
    static LINES: RefCell<Vec<(Machine, RequestId, ClientMessage)>> = const { RefCell::new(Vec::new()) };
    /// Of [`LINES`], those the stand-in daemon has yet to answer.
    static UNANSWERED: RefCell<Vec<(Machine, RequestId, ClientMessage)>> = const { RefCell::new(Vec::new()) };
}

struct RecordingNotifier;

impl Notifier for RecordingNotifier {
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

pub(crate) fn notifications() -> Vec<String> {
    TOLD.take()
}

/// What was written to the clipboard, oldest first.
pub(crate) fn copied() -> Vec<String> {
    COPIED.take()
}

/// 2026-01-01 00:00:00 UTC.
pub(crate) const EPOCH: u64 = 1_767_225_600;

pub(crate) fn set_now(now: u64) {
    NOW.set(now);
}

pub(crate) fn rebind(rules: &str) {
    RULES.set(Some(rules.to_owned()));
}

/// For the next screen built.
pub(crate) fn last_used(machine: Option<&str>, folder: &str) {
    LAST_PROJECT.set(Some(LastProject { machine: machine.map(str::to_owned), folder: folder.to_owned() }));
}

pub(crate) fn link_takes(takes: bool) {
    LINK_TAKES.set(takes);
}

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

pub(crate) fn in_settings(app: &TestApp, path: &[&str]) {
    app.press("alt+,");
    for name in path {
        mark(app, name);
        app.press("enter");
    }
}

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

fn behind_line(row: &str) -> Option<&str> {
    row.split_once('┃').map(|(_, held)| held.trim())
}

/// The box is the last thing on the screen with a line down its left side; empty rows are its first and its last, and
/// one sets its footer off from its text.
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

pub(crate) fn boxed(frame: &str) -> String {
    let Some(top) = box_top(frame) else { return String::new() };
    let rows = frame.lines().skip(top + 1).map_while(behind_line).filter(|held| !held.is_empty());
    rows.collect::<Vec<_>>().join("\n")
}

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

pub(crate) fn asked_with(call: Option<ItemId>) -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
    let (app, sent) = asked_unarmed_with(call);
    app.advance(ARM_AFTER);
    settled(&app);
    (app, sent)
}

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
        takes: AcceptedAnswers::default(),
        at: None,
    })
}

pub(crate) fn asked() -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
    asked_with(Some(ItemId(3)))
}

pub(crate) fn question(text: &str, choices: &[(&str, &str)], several: bool) -> Question {
    let choices = choices
        .iter()
        .map(|&(label, description)| Choice { label: label.to_owned(), description: description.to_owned() })
        .collect();
    Question { header: "Header".to_owned(), text: text.to_owned(), choices, several }
}

pub(crate) fn library() -> Question {
    question("Which library?", &[("date-fns", "Small and modular"), ("Luxon", "Time zones built in")], false)
}

pub(crate) fn features() -> Question {
    question(
        "Which features?",
        &[("Dark mode", "Follows the system"), ("Export", "To CSV"), ("Sync", "Across devices")],
        true,
    )
}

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

pub(crate) fn in_order(frame: &str, texts: &[&str]) -> bool {
    let positions: Vec<_> = texts.iter().map(|text| frame.find(text)).collect();
    positions.iter().all(Option::is_some) && positions.is_sorted()
}

pub(crate) const PROJECT: &str = "/home/someone/project";

pub(crate) fn project_of(folder: &str) -> ProjectId {
    ProjectId(folder.bytes().fold(7, |id: u64, byte| id.wrapping_mul(31).wrapping_add(u64::from(byte))))
}

pub(crate) fn projects_of(threads: &[ThreadSummary]) -> Vec<Project> {
    let mut folders: Vec<&str> = threads.iter().map(|thread| thread.folder.as_str()).collect();
    folders.sort_unstable();
    folders.dedup();
    folders.into_iter().map(project).collect()
}

pub(crate) fn project(folder: &str) -> Project {
    let title = folder.rsplit('/').next().unwrap_or(folder).to_owned();
    let defaults = Default::default();
    let (id, folder, actions) = (project_of(folder), folder.to_owned(), Vec::new());
    Project { id, title, folder, added: None, active: None, defaults, actions }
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
        side_chat: false,
        place,
        unseen,
        titling,
        pull_request: None,
        tasks_running: 0,
        commands_running: 0,
        remote_children: Vec::new(),
        active: None,
        allowed: listed_allows(state, unseen),
    }
}

/// What the daemon would list a thread as allowing, as far as its state tells.
fn listed_allows(state: ThreadState, unseen: bool) -> Vec<Action> {
    let runs = matches!(state, ThreadState::Working | ThreadState::Asking);
    let allows = |action: &Action| match action {
        Action::Archive => !runs && state != ThreadState::Waiting,
        Action::Settle | Action::ChangeProject => !runs,
        Action::MarkUnread => !unseen,
        Action::Unarchive => false,
        _ => true,
    };
    Action::LISTED.into_iter().filter(allows).collect()
}

pub(crate) fn threads() -> Vec<ThreadSummary> {
    vec![
        summary(1, PROJECT, "Earlier question", ThreadState::Idle),
        summary(2, PROJECT, "Fix the flaky test", ThreadState::Working),
        summary(3, "/srv/site", "Deploy the site", ThreadState::Failed),
        summary(4, PROJECT, "Write the notes", ThreadState::Asking),
    ]
}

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

/// The chosen row's mark at the list's left edge shows that the list has the keyboard.
pub(crate) fn lists(frame: &str) -> bool {
    frame.lines().any(|line| line.starts_with(" › ") || line.starts_with("▎› "))
}

pub(crate) fn rows(frame: &str) -> Vec<String> {
    let rows = frame.lines().map(|row| row.split_whitespace().collect::<Vec<_>>().join(" "));
    rows.filter(|row| !row.is_empty()).collect()
}

/// Too narrow for a companion beside the thread's pane, so that one opened covers it.
pub(crate) const COVERED: u16 = 90;

/// In bytes: the longest socket path a test uses inside its directory, the one whose name holds what a terminal must
/// not be shown.
const LONGEST_SOCKET_NAME: usize = 27;

pub(crate) struct TestDirectory(pub(crate) std::path::PathBuf, TestFolder);

impl TestDirectory {
    pub(crate) fn new(name: &str) -> Self {
        let folder = TestFolder::new(&format!("lithium-{name}"), "/".len() + LONGEST_SOCKET_NAME);
        Self(folder.path().to_owned(), folder)
    }

    #[track_caller]
    pub(crate) fn socket(&self, inside: &str) -> std::path::PathBuf {
        self.1.socket(inside)
    }
}
