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
use lithium_client::link::{Disconnected, Heard, Listener, MachinesReply, Opened, Transport};
use lithium_client::machine::{Linked, Machine, Machines};
use lithium_protocol::machines::MachinesRequest;
use lithium_protocol::request;
use lithium_protocol::{
    AcceptedAnswers, Account, Action, Answer, Attachment, Choice, ClientLine, ClientMessage, DaemonLine, Ended,
    Failure, GroupUpdate, Item, ItemId, ItemKind, ItemState, ModelList, Project, ProjectId, ProjectRepository,
    Question, RememberedChoice, Replied, RequestId, ScheduleList, SendId, Sourced, Task, Thread, ThreadEvent, ThreadId,
    ThreadState, ThreadSummary, ThreadUpdate, Workspace, WorkspaceUpdate, Writer, decode,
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

/// Besides the leaving of a thread's stream.
pub(crate) fn besides_leaving(sent: &[ClientMessage]) -> Vec<ClientMessage> {
    let of_thread = |stream: &RequestId| THREADS_OPENED.with_borrow(|opened| opened.contains(stream));
    let leaving = |message: &ClientMessage| matches!(message, ClientMessage::LeaveStream(request::LeaveStream { stream }) if of_thread(stream));
    unnamed(sent).into_iter().filter(|message| !leaving(message)).collect()
}

fn opens_a_thread(asked: &ClientMessage) -> bool {
    matches!(
        asked,
        ClientMessage::Open(_) | ClientMessage::Start(_) | ClientMessage::Fork(_) | ClientMessage::SideChat(_)
    )
}

/// The app starting on the thread, as the link opened it, on a stream of its own: no request the app sends is
/// numbered as high.
pub(crate) fn thread_page(thread: Thread) -> StartPage {
    let stream = RequestId(SHOWN_NEXT.get());
    SHOWN_NEXT.set(stream.0 - 1);
    StartPage::Thread(Box::new(Opened { thread, stream, number: 1 }))
}

/// Of an app, the stream each thread was last opened on, as its snapshot came, which what a test says of the thread is
/// sent on.
#[derive(Clone, Default)]
struct ThreadStreams(Rc<RefCell<HashMap<(Machine, ThreadId), RequestId>>>);

impl ThreadStreams {
    fn opened_on(&self, machine: Machine, thread: ThreadId, stream: RequestId) {
        self.0.borrow_mut().insert((machine, thread), stream);
        THREADS_OPENED.with_borrow_mut(|opened| opened.insert(stream));
    }

    fn of(&self, machine: Machine, thread: ThreadId) -> Option<RequestId> {
        self.0.borrow().get(&(machine, thread)).copied()
    }

    fn gone(&self, machine: Machine, thread: ThreadId) {
        self.0.borrow_mut().remove(&(machine, thread));
    }

    /// A connection that ends carries no stream.
    fn dropped(&self, machine: Machine) {
        self.0.borrow_mut().retain(|(on, _), _| *on != machine);
    }

    fn last_built() -> Self {
        LAST_BUILT.with_borrow(Clone::clone)
    }
}

/// That the app last built ends the stream the thread was last opened on.
pub(crate) fn leaving(thread: ThreadId) -> ClientMessage {
    let stream = ThreadStreams::last_built().of(Machine::HERE, thread).expect("the thread was never opened");
    ClientMessage::LeaveStream(request::LeaveStream { stream })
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
        goal: None,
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
    starting(width, height, thread_page(thread))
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
    sent.borrow_mut().retain(|message| !follows_the_workspace(message));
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
    among_linked(width, height, start, paired.iter().map(|name| Linked::both(name)).collect(), on)
}

pub(crate) fn among_linked(
    width: u16,
    height: u16,
    start: StartPage,
    paired: Vec<Linked>,
    on: impl FnOnce(&Machines) -> Machine,
) -> (TestApp, Machines, SentTo) {
    let machines = Machines::new(paired);
    let sent = Rc::new(RefCell::new(Vec::new()));
    let app = built(width, height, start, Drafts::none(), machines.clone(), on(&machines), {
        let sent = sent.clone();
        move |machine, message| sent.borrow_mut().push((machine, message))
    });
    sent.borrow_mut().retain(|(_, message)| !follows_the_workspace(message));
    (app, machines, sent)
}

/// Asked of each machine as the app is built, which a test that reads what the app sends leaves out.
fn follows_the_workspace(message: &ClientMessage) -> bool {
    matches!(message, ClientMessage::Workspace(_) | ClientMessage::Group(_))
}

/// What a daemon lists, as a test sends it, the workspace's stream carrying it whole with nothing else offered.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct WholeList {
    pub agents: Vec<String>,
    pub choosing: Vec<String>,
    pub accounts: Vec<Account>,
    pub remembered: std::collections::BTreeMap<String, RememberedChoice>,
    pub projects: Vec<Project>,
    pub threads: Vec<ThreadSummary>,
}

impl WholeList {
    pub(crate) fn of(threads: Vec<ThreadSummary>) -> Self {
        let projects = projects_of(&threads);
        Self { agents: vec!["test".to_owned()], projects, threads, ..Self::default() }
    }

    pub(crate) fn projects(projects: Vec<Project>) -> Self {
        Self { agents: vec!["test".to_owned()], projects, ..Self::default() }
    }

    pub(crate) fn agents(agents: &[&str]) -> Self {
        Self::default().with_agents(agents)
    }

    pub(crate) fn with_agents(mut self, agents: &[&str]) -> Self {
        self.agents = agents.iter().map(|agent| (*agent).to_owned()).collect();
        self
    }

    pub(crate) fn with_choosing(mut self) -> Self {
        self.choosing = self.agents.clone();
        self
    }

    pub(crate) fn with_projects(mut self, projects: Vec<Project>) -> Self {
        self.projects = projects;
        self
    }

    pub(crate) fn with_threads(mut self, threads: Vec<ThreadSummary>) -> Self {
        self.threads = threads;
        self
    }

    pub(crate) fn with_remembered(mut self, remembered: std::collections::BTreeMap<String, RememberedChoice>) -> Self {
        self.remembered = remembered;
        self
    }

    pub(crate) fn with_accounts(mut self, accounts: Vec<Account>) -> Self {
        self.accounts = accounts;
        self
    }

    /// With threads without a project kept in `folder`.
    pub(crate) fn with_scratch(self, folder: &str) -> WorkspaceUpdate {
        let mut whole = WorkspaceUpdate::from(self);
        if let WorkspaceUpdate::Snapshot { workspace } = &mut whole {
            workspace.scratch = Some(folder.to_owned());
        }
        whole
    }
}

impl From<WholeList> for WorkspaceUpdate {
    fn from(WholeList { agents, choosing, accounts, remembered, projects, threads }: WholeList) -> Self {
        let workspace = Workspace {
            agents,
            choosing,
            accounts,
            projects,
            remembered,
            threads,
            default_mode: Default::default(),
            last_agent: None,
            writer: Writer::default(),
            writers: Vec::new(),
            scratch: None,
            not_loaded: Vec::new(),
        };
        WorkspaceUpdate::Snapshot { workspace: Box::new(workspace) }
    }
}

/// On the machine's stream of `asked` that it last opened.
fn on_stream<T: Serialize + Sourced>(machine: Machine, asked: impl Fn(&ClientMessage) -> bool, item: &T) -> DaemonLine {
    let stream = LINES.with_borrow(|lines| {
        lines.iter().rev().find(|(on, _, sent)| *on == machine && asked(sent)).map(|(_, id, _)| *id)
    });
    numbered(stream.expect("the app follows no such stream"), item)
}

fn of_workspace(machine: Machine, update: &WorkspaceUpdate) -> DaemonLine {
    on_stream(machine, |asked| matches!(asked, ClientMessage::Workspace(_)), update)
}

fn of_schedules(machine: Machine, tasks: &ScheduleList) -> DaemonLine {
    on_stream(machine, |asked| matches!(asked, ClientMessage::Schedules(_)), tasks)
}

fn of_group(update: &GroupUpdate) -> DaemonLine {
    let stream = LINES.with_borrow(|lines| {
        let group = |(on, _, sent): &&(Machine, RequestId, ClientMessage)| {
            *on == Machine::HERE && matches!(sent, ClientMessage::Group(_))
        };
        lines.iter().rev().find(group).map(|(_, id, _)| *id)
    });
    streamed(stream.expect("the app does not follow the group"), update)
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
    LINES.with_borrow_mut(Vec::clear);
    UNANSWERED.with_borrow_mut(Vec::clear);
    let shown = match &start {
        StartPage::Thread(opened) => Some((opened.thread.id, opened.stream)),
        _ => None,
    };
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
    if let Some((thread, stream)) = shown {
        ThreadStreams::last_built().opened_on(on, thread, stream);
        NUMBERED.with_borrow_mut(|numbered| numbered.insert(stream, 1));
    }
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
    /// The thread whose stream the request opened, its first item.
    opens: Option<Box<Thread>>,
}

pub(crate) fn replying<T: Serialize>(
    to: impl Fn(&ClientMessage) -> bool + Send + Sync + 'static,
    result: Result<T, Failure>,
) -> Replying {
    let DaemonLine::Reply(replied) = lithium_testing::reply(RequestId(0), result) else { unreachable!() };
    Replying { to: Arc::new(to), replied, opens: None }
}

/// The models the agent offers.
pub(crate) fn models_offered(agent: &str, listed: ModelList) -> Replying {
    let agent = agent.to_owned();
    replying(move |asked| matches!(asked, ClientMessage::Models(asked) if asked.agent == agent), Ok(listed))
}

/// The thread a start, an open, a fork, or a side chat asked for: its stream opens with it.
pub(crate) fn thread_given(thread: Thread) -> Replying {
    Replying { opens: Some(Box::new(thread)), ..replying(opens_a_thread, Ok(())) }
}

/// The thread an open of its number asked for: its stream opens with it.
pub(crate) fn opened_as(thread: Thread) -> Replying {
    let id = thread.id;
    let asked = move |asked: &ClientMessage| matches!(asked, ClientMessage::Open(asked) if asked.thread == id);
    Replying { opens: Some(Box::new(thread)), ..replying(asked, Ok(())) }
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
                | Asked::MakeProjectHome(_)
                | Asked::MakeProjectCheckout(_)
                | Asked::RemoveProject(_)
                | Asked::Organize(_)
                | Asked::ProjectFromThread(_)
                | Asked::ChangeAccount(_)
        )
    };
    replying::<()>(to, Err(Failure::refused(reason)))
}

fn replied(
    machine: Machine,
    Replying { to, mut replied, opens }: Replying,
    streams: &ThreadStreams,
) -> Vec<DaemonLine> {
    let request = oldest(machine, &*to);
    replied.request = request.unwrap_or(RequestId(0));
    let mut lines = vec![DaemonLine::Reply(replied)];
    if let (Some(stream), Some(thread)) = (request, opens) {
        streams.opened_on(machine, thread.id, stream);
        lines.push(numbered(stream, &ThreadUpdate::Snapshot { thread }));
    }
    lines
}

/// What the stand-in daemon says of a thread, on the stream it was last opened on, of this machine's daemon or, as
/// [`FromMachine`], another's. Nothing is said of a thread no stream was opened on.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum ThreadSaid {
    Event {
        thread: ThreadId,
        event: Box<ThreadEvent>,
    },
    /// The thread whole, as a connection that fell behind its events is sent it.
    Snapshot(Box<Thread>),
    /// Deleted, which ends its stream.
    Gone(ThreadId),
}

/// As this machine's daemon sends it to the app last built, of a thread opened.
pub(crate) fn said_of_thread(said: ThreadSaid) -> DaemonLine {
    thread_line(Machine::HERE, &said, &ThreadStreams::last_built()).expect("no stream was opened of the thread")
}

fn thread_line(machine: Machine, said: &ThreadSaid, streams: &ThreadStreams) -> Option<DaemonLine> {
    let thread = match said {
        ThreadSaid::Event { thread, .. } | ThreadSaid::Gone(thread) => *thread,
        ThreadSaid::Snapshot(snapshot) => snapshot.id,
    };
    let stream = streams.of(machine, thread)?;
    Some(match said {
        ThreadSaid::Event { event, .. } => numbered(stream, &ThreadUpdate::Event { event: (**event).clone() }),
        ThreadSaid::Snapshot(thread) => numbered(stream, &ThreadUpdate::Snapshot { thread: thread.clone() }),
        ThreadSaid::Gone(_) => {
            streams.gone(machine, thread);
            lithium_testing::end(stream, Ended::<()>::Deleted)
        }
    })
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

fn hear_on<M: Send + Sync + 'static>(
    app: &App,
    inbox: &Inbox,
    take: &(impl Fn(&App) + Clone + 'static),
    handle: impl Fn(Machine, &M, &dyn Fn(Machine, Heard)) + Clone + 'static,
) {
    let run = {
        let (inbox, take) = (inbox.clone(), take.clone());
        move |app: &App, machine: Machine, msg: &M| {
            handle(machine, msg, &|target, heard| {
                _ = inbox.hear(target, heard);
                take(app);
            });
        }
    };
    let here = run.clone();
    app.on_message(move |cx, msg: &M| here(cx.app(), Machine::HERE, msg));
    app.on_message(move |cx, FromMachine { machine, said }: &FromMachine<M>| run(cx.app(), *machine, said));
}

/// What a test sends the app reaches the library's inbox as the links would hand it over, in the order sent, and the
/// screen takes it in the same turn, as it takes what the links hear in the turn the links' wake comes in.
pub(crate) fn heard_through(app: &App, inbox: &Inbox, take: impl Fn(&App) + Clone + 'static) {
    let streams = ThreadStreams::default();
    LAST_BUILT.set(streams.clone());

    hear_on(app, inbox, &take, |machine, list: &WholeList, emit| {
        emit(machine, Heard::Said(Box::new(of_workspace(machine, &list.clone().into()))));
    });
    hear_on(app, inbox, &take, |machine, update: &WorkspaceUpdate, emit| {
        emit(machine, Heard::Said(Box::new(of_workspace(machine, update))));
    });
    hear_on(app, inbox, &take, |machine, tasks: &ScheduleList, emit| {
        emit(machine, Heard::Said(Box::new(of_schedules(machine, tasks))));
    });
    let of = streams.clone();
    hear_on(app, inbox, &take, move |machine, reply: &Replying, emit| {
        for line in replied(machine, reply.clone(), &of) {
            emit(machine, Heard::Said(Box::new(line)));
        }
    });
    let of = streams.clone();
    hear_on(app, inbox, &take, move |machine, of_thread: &ThreadSaid, emit| {
        if let Some(line) = thread_line(machine, of_thread, &of) {
            emit(machine, Heard::Said(Box::new(line)));
        }
    });
    hear_on(app, inbox, &take, |machine, line: &DaemonLine, emit| {
        emit(machine, Heard::Said(Box::new(line.clone())));
    });
    hear_on(app, inbox, &take, move |machine, disconnected: &Disconnected, emit| {
        unanswered_dropped(machine);
        streams.dropped(machine);
        emit(machine, Heard::Dropped(disconnected.clone()));
    });
    hear_on(app, inbox, &take, |machine, Reconnected: &Reconnected, emit| {
        emit(machine, Heard::Reconnected);
    });

    let (inbox_group, take_group) = (inbox.clone(), take.clone());
    app.on_message(move |cx, update: &GroupUpdate| {
        _ = inbox_group.hear(Machine::HERE, Heard::Said(Box::new(of_group(update))));
        take_group(cx.app());
    });
    let inbox_machines = inbox.clone();
    app.on_message(move |cx, reply: &MachinesReply| {
        _ = inbox_machines.hear(Machine::HERE, Heard::Machines(reply.clone()));
        take(cx.app());
    });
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

    fn ask_machines(&mut self, _: u64, _: MachinesRequest) {}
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

/// As [`streamed`], of a stream numbered by what it follows: one that restates the whole stands where the last did.
fn numbered<T: Serialize + Sourced>(stream: RequestId, item: &T) -> DaemonLine {
    if !item.whole() {
        return streamed(stream, item);
    }
    let number = NUMBERED.with_borrow(|numbered| numbered.get(&stream).copied().unwrap_or(0));
    lithium_testing::whole(stream, number, item)
}

/// The id the `nth` following of a terminal the app last built sent carries, counting from 1.
pub(crate) fn following(nth: usize) -> RequestId {
    FOLLOWINGS.with_borrow(|all| all.get(nth - 1).copied()).unwrap_or_else(|| panic!("no terminal followed {nth}th"))
}

pub(crate) fn repositories_asked() -> Vec<(Machine, RequestId)> {
    REPOSITORIES_ASKED.with_borrow_mut(std::mem::take)
}

pub(crate) fn reply_repositories(app: &TestApp, projects: impl Fn(Machine) -> Vec<ProjectRepository>) {
    for (machine, request) in repositories_asked() {
        send_from(app, machine, lithium_testing::reply(request, Ok(projects(machine))));
    }
}

pub(crate) fn send<M: Send + 'static>(app: &TestApp, message: M) {
    app.proxy().send(message).unwrap();
}

pub(crate) fn send_all<M: Send + 'static>(app: &TestApp, messages: impl IntoIterator<Item = M>) {
    let proxy = app.proxy();
    for message in messages {
        proxy.send(message).unwrap();
    }
}

pub(crate) fn send_from<M: Send + 'static>(app: &TestApp, machine: Machine, said: M) {
    send(app, FromMachine { machine, said });
}

pub(crate) fn press(app: &TestApp, keys: &[&str]) {
    for key in keys {
        app.press(key);
    }
}

pub(crate) fn type_enter(app: &TestApp, text: &str) {
    app.type_text(text);
    app.press("enter");
}

thread_local! {
    static LINK_TAKES: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
    static RULES: RefCell<Option<String>> = const { RefCell::new(None) };
    static LAST_PROJECT: RefCell<Option<LastProject>> = const { RefCell::new(None) };
    /// Seconds since the Unix epoch.
    static NOW: std::cell::Cell<u64> = const { std::cell::Cell::new(EPOCH) };
    static TOLD: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static COPIED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static REPOSITORIES_ASKED: RefCell<Vec<(Machine, RequestId)>> = const { RefCell::new(Vec::new()) };
    static FOLLOWINGS: RefCell<Vec<RequestId>> = const { RefCell::new(Vec::new()) };
    /// Of each stream a test sent items of, the number of the last. Kept as another app is built, as no two apps have a
    /// stream in common.
    static NUMBERED: RefCell<HashMap<RequestId, u64>> = RefCell::new(HashMap::new());
    /// Every line the app last built sent, with the id its answers carry.
    static LINES: RefCell<Vec<(Machine, RequestId, ClientMessage)>> = const { RefCell::new(Vec::new()) };
    static LAST_BUILT: RefCell<ThreadStreams> = RefCell::new(ThreadStreams::default());
    /// Every stream a thread was opened on.
    static THREADS_OPENED: RefCell<std::collections::HashSet<RequestId>> = RefCell::new(Default::default());
    static SHOWN_NEXT: std::cell::Cell<u64> = const { std::cell::Cell::new(u64::MAX) };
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

fn move_to(app: &TestApp, up: usize, down: usize, label: &str, matches: impl Fn(&str) -> bool) {
    for key in std::iter::repeat_n("up", up).chain(std::iter::repeat_n("down", down)) {
        if matches(&settled(app)) {
            return;
        }
        app.press(key);
    }
    panic!("no choice matches {label:?}:\n{}", settled(app));
}

pub(crate) fn mark(app: &TestApp, name: &str) {
    move_to(app, 16, 32, name, |frame| {
        frame
            .lines()
            .filter_map(|line| line.split_once('›').map(|(_, rest)| rest))
            .map(|rest| rest.trim_start_matches([' ', '●']))
            .any(|rest| rest.starts_with(name))
    });
}

pub(crate) fn mark_row(app: &TestApp, title: &str) {
    move_to(app, 12, 24, title, |frame| rows(frame).into_iter().any(|row| row.starts_with('›') && row.contains(title)));
}

pub(crate) fn choose_shown(app: &TestApp, named: &str) {
    move_to(app, 32, 32, named, |frame| frame.lines().any(|line| line.contains("› ") && line.contains(named)));
    app.press("enter");
}

pub(crate) fn dropped() -> Disconnected {
    Disconnected { reason: "the daemon closed the connection".to_owned(), retrying: true, untried: false }
}

pub(crate) fn event(event: ThreadEvent) -> ThreadSaid {
    event_of(THREAD, event)
}

pub(crate) fn event_of(thread: ThreadId, event: ThreadEvent) -> ThreadSaid {
    ThreadSaid::Event { thread, event: Box::new(event) }
}

pub(crate) fn waiting_event(id: u64, text: &str) -> ThreadEvent {
    ThreadEvent::MessageWaiting {
        item: ItemId(id),
        text: text.to_owned(),
        send_id: None,
        selection: None,
        attachments: Vec::new(),
        held: false,
        unattended: false,
    }
}

pub(crate) fn waiting(id: u64, text: &str) -> ThreadSaid {
    event(waiting_event(id, text))
}

pub(crate) fn started_event(id: u64, kind: ItemKind, text: &str) -> ThreadEvent {
    ThreadEvent::ItemStarted { item: ItemId(id), kind, text: text.to_owned(), at: None }
}

pub(crate) fn started(id: u64, kind: ItemKind, text: &str) -> ThreadSaid {
    event(started_event(id, kind, text))
}

pub(crate) fn turn_started_event(id: u64) -> ThreadEvent {
    ThreadEvent::TurnStarted { message: ItemId(id), at: None }
}

pub(crate) fn turn_started(id: u64) -> ThreadSaid {
    event(turn_started_event(id))
}

pub(crate) fn turn_completed_event() -> ThreadEvent {
    ThreadEvent::TurnCompleted { at: None }
}

pub(crate) fn turn_completed() -> ThreadSaid {
    event(turn_completed_event())
}

pub(crate) fn item_completed_event(id: u64) -> ThreadEvent {
    ThreadEvent::ItemCompleted { item: ItemId(id), at: None }
}

pub(crate) fn item_completed(id: u64) -> ThreadSaid {
    event(item_completed_event(id))
}

pub(crate) fn item_failed_event(id: u64) -> ThreadEvent {
    ThreadEvent::ItemFailed { item: ItemId(id), at: None }
}

pub(crate) fn item_failed(id: u64) -> ThreadSaid {
    event(item_failed_event(id))
}

pub(crate) fn answered_event(item: u64, answer: Answer) -> ThreadEvent {
    ThreadEvent::Answered { item: ItemId(item), answer, at: None }
}

pub(crate) fn answered(item: u64, answer: Answer) -> ThreadSaid {
    event(answered_event(item, answer))
}

pub(crate) fn appended_event(id: u64, text: &str) -> ThreadEvent {
    ThreadEvent::TextAppended { item: ItemId(id), text: text.to_owned() }
}

pub(crate) fn appended(id: u64, text: &str) -> ThreadSaid {
    event(appended_event(id, text))
}

pub(crate) fn task(id: u32, child: u64, title: &str, after: Option<ItemId>) -> Task {
    Task {
        id,
        child: ThreadId(child),
        machine: None,
        title: title.to_owned(),
        agent: "test".to_owned(),
        selection: None,
        request: None,
        after,
        ended: None,
        delivered: None,
        native: None,
        progress: None,
        started: None,
    }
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
    send_all(
        &app,
        [
            waiting(2, "Take notes"),
            turn_started(2),
            started(3, ItemKind::ToolCall, WRITE),
            asks(4, WRITE, call),
            attached(4, inline(INPUT)),
        ],
    );
    settled(&app);
    (app, sent)
}

pub(crate) fn asks(item: u64, text: &str, call: Option<ItemId>) -> ThreadSaid {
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
    send_all(
        &app,
        [
            waiting(2, "Pick a date library"),
            turn_started(2),
            event(ThreadEvent::Questioned { item: ItemId(3), questions, at: None }),
        ],
    );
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

pub(crate) fn attached(item: u64, attachment: Attachment) -> ThreadSaid {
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
    Project { id, title, folder, added: None, active: None, defaults, actions, checkout: false }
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
    send(&app, WholeList::of(threads));
    settled(&app);
    (app, sent)
}

pub(crate) fn listed(thread: ThreadSummary) -> WorkspaceUpdate {
    WorkspaceUpdate::Listed { thread }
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
