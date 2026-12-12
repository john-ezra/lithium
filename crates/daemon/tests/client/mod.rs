#![allow(dead_code, reason = "each test file uses its own part")]

use lithium_protocol::machines::{MachinesAnswer, MachinesHello, MachinesRequest};
use lithium_protocol::{
    Attachment, Call, ClientLine, ClientMessage, DaemonLine, Ended, Failure, GroupUpdate, Hello, Home, ItemId,
    ItemKind, ItemState, NewWorktree, Project, ProjectId, Replied, RequestId, RuntimeMode, ScheduleList, ScheduledTask,
    Selection, SendId, Streamed, Subscription, Task, TaskStatus, Thread, ThreadEvent, ThreadId, ThreadSummary,
    ThreadUpdate, Workspace, WorkspaceUpdate, decode, encode, request,
};
use lithium_testing::TestFolder;
use lithiumd::{Agents, Git, ListenAddress, LocalSocket, Store, Terminals, serve};
use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};

/// No claim of how fast the daemon is: it must outlast an interrupted agent's stopping, in which the daemon may send
/// nothing, and a refused start's every `git`.
pub const HUNG: Duration = Duration::from_secs(120);

pub fn supervised() -> Option<Selection> {
    Some(Selection { mode: RuntimeMode::ApprovalRequired, ..Selection::default() })
}

const SOCKET: &str = "lithiumd.sock";

/// Every daemon served at it is stopped, and waited for, before the folder goes.
pub struct SocketPath(pub PathBuf, std::sync::Mutex<Vec<Run>>, TestFolder);

impl SocketPath {
    pub fn new() -> Self {
        let folder = TestFolder::new("lithiumd-test", "/".len() + SOCKET.len());
        Self(folder.socket(SOCKET), Default::default(), folder)
    }

    /// Beside the socket, so that no test makes or reads the user's own.
    pub fn home(&self) -> PathBuf {
        self.0.parent().unwrap().join("lithium")
    }

    pub fn state(&self) -> PathBuf {
        Home::at(self.home()).userdata()
    }

    /// Stand-ins for each provider's program come first and end at once, failing: a daemon run as a program asks every
    /// provider for the user's usage limits as soon as a client lists, and would otherwise start the user's own
    /// programs, signed in as the user.
    pub fn without_providers(&self) -> std::ffi::OsString {
        let stand_ins = self.0.parent().unwrap().join("providers");
        if !stand_ins.exists() {
            std::fs::create_dir(&stand_ins).unwrap();
            for program in ["node", "codex", "agy"] {
                write_executable(&stand_ins.join(program), "#!/bin/sh\nexit 1\n");
            }
        }
        let rest = std::env::var_os("PATH").unwrap_or_default();
        std::env::join_paths(std::iter::once(stand_ins).chain(std::env::split_paths(&rest))).unwrap()
    }
}

impl Drop for SocketPath {
    fn drop(&mut self) {
        let runs = std::mem::take(self.1.get_mut().unwrap_or_else(|poisoned| poisoned.into_inner()));
        // Stopped on a thread of its own, since a runtime can be neither waited on nor dropped inside the test's.
        let stopped = std::thread::spawn(|| runs.into_iter().for_each(|run| _ = run.stop())).join();
        if let Err(panicked) = stopped
            && !std::thread::panicking()
        {
            std::panic::resume_unwind(panicked);
        }
    }
}

pub fn start_daemon(path: &SocketPath, agents: Agents) {
    start_daemon_with(path, agents, isolated_git());
}

pub fn start_daemon_with(path: &SocketPath, agents: Agents, git: Git) {
    let run = Run::start_with(path, agents, git);
    path.1.lock().unwrap().push(run);
}

pub fn start_daemon_listening(path: &SocketPath, agents: Agents, listen: SocketAddr) {
    let run = Run::start_serving(path, agents, isolated_git(), vec![listen.into()]);
    path.1.lock().unwrap().push(run);
}

/// `sh` with its home beside the socket.
pub fn isolated_terminals(path: &SocketPath) -> Terminals {
    let home = path.0.parent().unwrap().join("home");
    std::fs::create_dir_all(&home).unwrap();
    Terminals::with_shell(lithium_testing::shell(&home))
}

/// Given [`HUNG`] for each read, diff, and cleanup of a start, so that no test fails only because the machine is slow.
pub fn isolated_git() -> Git {
    limited_git().with_limit(HUNG)
}

/// Reads no one's settings and is given nothing of the environment but `PATH`, so that no test depends on the user's
/// settings or on what the shell that runs it sets.
pub fn limited_git() -> Git {
    Git::with_settings("/dev/null")
}

/// In a runtime of its own, so that ending the run ends everything the daemon started, as the end of its process would.
pub struct Run {
    runtime: tokio::runtime::Runtime,
    store: Store,
    git: Git,
    terminals: Terminals,
    serving: tokio::task::JoinHandle<std::io::Result<std::convert::Infallible>>,
}

impl Run {
    pub fn start(path: &SocketPath, agents: Agents) -> Self {
        Self::start_with(path, agents, isolated_git())
    }

    pub fn start_with(path: &SocketPath, agents: Agents, git: Git) -> Self {
        Self::start_serving(path, agents, git, Vec::new())
    }

    fn start_serving(path: &SocketPath, agents: Agents, git: Git, listen: Vec<ListenAddress>) -> Self {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let store = Store::open(&path.home()).expect("open the state");
        let socket = {
            let _entered = runtime.enter();
            LocalSocket::bind(&path.0).expect("bind the socket")
        };
        let terminals = isolated_terminals(path);
        let serving = runtime.spawn(serve(socket, store.clone(), agents, git.clone(), terminals.clone(), listen));
        Self { runtime, store, git, terminals, serving }
    }

    pub fn block_on<F: Future>(&self, future: F) -> F::Output {
        self.runtime.block_on(future)
    }

    /// Stops the daemon as a signal does. Returns whether the store said the disk has every change it recorded.
    pub fn stop(self) -> bool {
        self.stopping(|| {}, async {}).0
    }

    pub fn stop_doing(self, between: impl FnOnce()) -> bool {
        self.stopping(between, async {}).0
    }

    pub fn stop_after<F: Future>(self, stopping: F) -> F::Output {
        self.stopping(|| {}, stopping).1
    }

    fn stopping<F: Future>(self, between: impl FnOnce(), stopping: F) -> (bool, F::Output) {
        self.serving.abort();
        // Aborting only asks; waiting for the task is what makes sure the serving has been dropped, as the daemon's is
        // when a signal comes.
        let _ = self.runtime.block_on(self.serving);
        between();
        let saved = self.store.close();
        let (stopped, (), ()) =
            self.runtime.block_on(async { tokio::join!(stopping, self.git.stop(), self.terminals.stop()) });
        (saved, stopped)
    }

    /// As `kill -9` does: what it held back is lost, and only what it had written stays.
    pub fn kill(self) {}
}

pub fn write_executable(path: &Path, contents: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(path, contents).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

pub fn folder_beside(path: &SocketPath, name: &str) -> String {
    let folder = path.0.parent().unwrap().join(name);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::canonicalize(folder).unwrap().into_os_string().into_string().unwrap()
}

pub fn conversation(thread: &Thread) -> Vec<(ItemKind, &str, bool)> {
    assert!(
        thread.running_turn.is_none() && thread.items.iter().all(|item| item.state != ItemState::Open),
        "{thread:#?}"
    );
    thread.items.iter().map(|item| (item.kind, item.text.as_str(), item.state == ItemState::Failed)).collect()
}

pub struct SpawnedGroup {
    pub group: libc::pid_t,
    pub child: libc::pid_t,
}

impl SpawnedGroup {
    pub fn read_from(launches: &Path) -> Self {
        let ids = std::fs::read_to_string(format!("{}.child", launches.display())).unwrap();
        let [group, child] = ids.split_whitespace().map(|id| id.parse().unwrap()).collect::<Vec<_>>()[..] else {
            panic!("not two ids: {ids:?}");
        };
        Self { group, child }
    }
}

impl Drop for SpawnedGroup {
    fn drop(&mut self) {
        // SAFETY: getpgid and kill take integers and touch no memory.
        unsafe {
            let group = libc::getpgid(self.child);
            // Only a process still in a group the test made is one of the test's, whatever has reused an id since.
            if group == self.group || group == self.child {
                libc::kill(-group, libc::SIGKILL);
            }
        }
    }
}

/// The daemon reaps an adapter once its group is empty, and only then is the group gone.
pub async fn emptied(group: libc::pid_t) -> bool {
    poll_signal(-group, 100).await
}

/// A process killed is gone once its parent, here whichever process adopted it, has reaped it.
pub async fn gone(pid: libc::pid_t) -> bool {
    poll_signal(pid, 50).await
}

async fn poll_signal(target: libc::pid_t, attempts: usize) -> bool {
    for _ in 0..attempts {
        // SAFETY: a signal of 0 is never sent; kill only checks that the target exists.
        if unsafe { libc::kill(target, 0) } != 0 {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    false
}

pub async fn subagents(path: &SocketPath, thread: ThreadId, count: usize) -> Vec<(Task, Thread)> {
    let mut client = Client::join(&path.0).await;
    let mut parent = client.open(thread).await;
    let ended = |thread: &Thread| {
        thread.tasks.len() == count && thread.tasks.iter().all(|task| task.ended.is_some() && task.delivered.is_some())
    };
    client.follow_until(&mut parent, ended).await;
    let mut shown = Vec::new();
    for task in parent.tasks.clone() {
        let mut client = Client::join(&path.0).await;
        let mut child = client.open(task.child).await;
        client.settle(&mut child).await;
        shown.push((task, child));
    }
    shown
}

pub fn ending(task: &Task) -> (TaskStatus, &str) {
    let ended = task.ended.as_ref().expect("the task ended");
    let Attachment::Inline { text, .. } = &ended.result else { panic!("{:?} kept its result in a file", task.title) };
    (ended.status, text)
}

/// A `lithiumd` child process started for a test, terminated on drop if the test did not stop it cleanly.
pub struct SpawnedDaemon {
    child: std::process::Child,
}

impl SpawnedDaemon {
    pub fn spawn(mut command: std::process::Command) -> Self {
        Self { child: command.spawn().unwrap() }
    }

    pub fn command(path: &SocketPath) -> std::process::Command {
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_lithiumd"));
        command
            .env("LITHIUM_HOME", path.home())
            .env("LITHIUM_SOCKET", &path.0)
            .env("PATH", path.without_providers())
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped());
        command
    }

    pub async fn wait_listening(&self, path: &SocketPath) {
        let started = std::time::Instant::now();
        while UnixStream::connect(&path.0).await.is_err() {
            assert!(started.elapsed() < HUNG, "the daemon did not listen");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    pub fn wait_listening_blocking(&self, path: &SocketPath) {
        let started = std::time::Instant::now();
        while std::os::unix::net::UnixStream::connect(&path.0).is_err() {
            assert!(started.elapsed() < HUNG, "the daemon did not listen");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    pub fn stop(mut self) -> (std::process::ExitStatus, String) {
        use std::io::Read;
        // SAFETY: kill takes integers and touches no memory, and the daemon is this test's child, not yet reaped.
        unsafe { libc::kill(self.child.id() as libc::pid_t, libc::SIGTERM) };
        let status = self.child.wait().unwrap();
        let mut stderr = String::new();
        if let Some(mut err) = self.child.stderr.take() {
            err.read_to_string(&mut stderr).unwrap();
        }
        (status, stderr)
    }
}

impl Drop for SpawnedDaemon {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            // SAFETY: kill takes integers and touches no memory, and the daemon is this test's child, not yet reaped.
            unsafe { libc::kill(self.child.id() as libc::pid_t, libc::SIGTERM) };
            let _ = self.child.wait();
        }
    }
}

pub fn temp_folder() -> String {
    std::fs::canonicalize(std::env::temp_dir()).unwrap().into_os_string().into_string().unwrap()
}

/// Replies are kept until asked for, and what came meanwhile until read, so that a test reads the replies it waits
/// for and the messages it follows apart, whichever of them comes first.
pub struct Client {
    lines: Lines<BufReader<OwnedReadHalf>>,
    writer: OwnedWriteHalf,
    asked: u64,
    replies: HashMap<RequestId, Replied>,
    held: VecDeque<DaemonLine>,
    /// Of each stream open, the number of its last item.
    numbered: HashMap<RequestId, u64>,
    /// Of each stream that follows a thread, the thread, once its first item has said which.
    threads: HashMap<RequestId, Option<ThreadId>>,
    /// What each other stream [`Client::message`] reads follows.
    follows: HashMap<RequestId, Follows>,
}

#[derive(Clone, Copy)]
enum Follows {
    Workspace,
    Group,
    Schedules,
}

/// What [`Client::message`] reads: what the streams of the workspace, the group, the scheduled tasks, and each thread
/// say.
#[derive(Debug, PartialEq)]
pub enum Heard {
    Workspace(WorkspaceUpdate),
    Group(GroupUpdate),
    Schedules(ScheduleList),
    Event {
        thread: ThreadId,
        event: ThreadEvent,
    },
    Snapshot(Box<Thread>),
    /// The thread's stream ended as deleted.
    Gone(ThreadId),
}

impl Client {
    pub async fn connect(path: &Path) -> Self {
        let (reader, writer) = UnixStream::connect(path).await.expect("connect").into_split();
        let lines = BufReader::new(reader).lines();
        let (replies, held, numbered, threads) = (HashMap::new(), VecDeque::new(), HashMap::new(), HashMap::new());
        Self { lines, writer, asked: 0, replies, held, numbered, threads, follows: HashMap::new() }
    }

    pub async fn join(path: &Path) -> Self {
        let mut client = Self::connect(path).await;
        client.write(&encode(&Hello::current())).await;
        assert_eq!(decode::<Hello>(&client.line().await.unwrap()).unwrap(), Hello::current());
        client
    }

    pub async fn link(path: &Path, machine: &str) -> (Self, MachinesAnswer) {
        let mut client = Self::connect(path).await;
        let link = MachinesRequest::Link { name: machine.to_owned() };
        client.write(&[encode(&MachinesHello::current()), encode(&link)].concat()).await;
        decode::<Hello>(&client.line().await.unwrap()).unwrap();
        assert_eq!(decode::<MachinesHello>(&client.line().await.unwrap()).unwrap(), MachinesHello::current());
        let answer = decode(&client.line().await.unwrap()).unwrap();
        (client, answer)
    }

    pub async fn ask_machines(path: &Path, request: &MachinesRequest) -> MachinesAnswer {
        let mut client = Self::connect(path).await;
        client.write(&[encode(&MachinesHello::current()), encode(request)].concat()).await;
        decode::<Hello>(&client.line().await.unwrap()).unwrap();
        assert_eq!(decode::<MachinesHello>(&client.line().await.unwrap()).unwrap(), MachinesHello::current());
        decode(&client.line().await.unwrap()).unwrap()
    }

    pub async fn join_on(path: &Path, machine: &str) -> Self {
        let (mut client, answer) = Self::link(path, machine).await;
        assert_eq!(answer, MachinesAnswer::Done);
        client.write(&encode(&Hello::current())).await;
        assert_eq!(decode::<Hello>(&client.line().await.unwrap()).unwrap(), Hello::current());
        client
    }

    pub async fn with_thread(path: &Path, agent: &str, folder: &str) -> (Self, Thread) {
        let mut client = Self::join(path).await;
        let thread = client.start(agent, folder).await;
        (client, thread)
    }

    pub async fn start(&mut self, agent: &str, folder: &str) -> Thread {
        self.start_with(agent, folder, None)
            .await
            .unwrap_or_else(|failure| panic!("the daemon did not start the thread: {}", failure.message))
    }

    pub async fn start_with(
        &mut self,
        agent: &str,
        folder: &str,
        worktree: Option<NewWorktree>,
    ) -> Result<Thread, Failure> {
        let send_id = SendId::new().unwrap();
        let (agent, folder) = (Some(agent.to_owned()), folder.to_owned());
        self.opened(request::Start { agent, folder, worktree, first: None, send_id }).await
    }

    pub async fn say(&mut self, thread: ThreadId, text: &str) -> RequestId {
        self.say_on(thread, text, None).await
    }

    pub async fn say_on(&mut self, thread: ThreadId, text: &str, selection: Option<Selection>) -> RequestId {
        self.send(request::Send {
            steer: None,
            attachments: Vec::new(),
            thread,
            text: text.to_owned(),
            send_id: SendId::new().unwrap(),
            selection,
        })
        .await
    }

    pub async fn steer(&mut self, thread: ThreadId, text: &str, turn: ItemId) -> RequestId {
        self.send(request::Send {
            steer: Some(turn),
            attachments: Vec::new(),
            thread,
            text: text.to_owned(),
            send_id: SendId::new().unwrap(),
            selection: None,
        })
        .await
    }

    pub async fn open(&mut self, thread: ThreadId) -> Thread {
        let opened = self.opened(request::Open { thread }).await;
        opened.unwrap_or_else(|failure| panic!("the daemon did not open the thread: {}", failure.message))
    }

    /// Asks, and waits for the thread the stream it opens begins with, or why not.
    pub async fn opened<S: Subscription<Item = ThreadUpdate, Outcome = ()>>(
        &mut self,
        asked: S,
    ) -> Result<Thread, Failure> {
        let stream = self.send(asked).await;
        self.first_of(stream).await
    }

    /// The thread the stream the request sent under `stream` opened begins with, or why it did not.
    pub async fn first_of(&mut self, stream: RequestId) -> Result<Thread, Failure> {
        self.reply(stream).await.read::<()>()?;
        match self.streamed::<request::Open>(stream).await {
            Streamed::Item(ThreadUpdate::Snapshot { thread }) => Ok(*thread),
            other => panic!("the thread's stream began with {other:?}"),
        }
    }

    /// The stream that follows the thread.
    pub fn stream_of(&self, thread: ThreadId) -> RequestId {
        let of = self.threads.iter().find(|(_, of)| **of == Some(thread));
        *of.expect("no stream of this connection follows the thread").0
    }

    /// Follows the workspace, and waits for it whole. What else comes meanwhile is passed over.
    pub async fn workspace(&mut self) -> Workspace {
        let workspace = self.subscribe(request::Workspace {}).await.expect("the workspace's stream opens");
        match self.streamed::<request::Workspace>(workspace).await {
            Streamed::Item(WorkspaceUpdate::Snapshot { workspace }) => *workspace,
            other => panic!("the workspace's stream did not begin whole: {other:?}"),
        }
    }

    /// As the workspace stands, read on a connection of its own.
    pub async fn project(path: &Path, id: ProjectId) -> Project {
        let projects = Self::join(path).await.workspace().await.projects;
        projects.into_iter().find(|project| project.id == id).expect("the workspace holds the project")
    }

    /// Follows the scheduled tasks, and waits for them as they stand. What else comes meanwhile is passed over.
    pub async fn schedules(&mut self) -> Vec<ScheduledTask> {
        let tasks = self.subscribe(request::Schedules {}).await.expect("the stream of the tasks opens");
        match self.streamed::<request::Schedules>(tasks).await {
            Streamed::Item(ScheduleList { tasks, .. }) => tasks,
            other => panic!("the stream of the tasks did not begin with them: {other:?}"),
        }
    }

    /// Follows the workspace and the group, and waits for the workspace whole and the group's first word of its machines
    /// and of how its machine can be reached. What else comes meanwhile is passed over.
    pub async fn list(&mut self) -> Vec<ThreadSummary> {
        let workspace = self.workspace().await;
        let group = self.subscribe(request::Group {}).await.expect("the group's stream opens");
        let machines = self.streamed::<request::Group>(group).await;
        let reachability = self.streamed::<request::Group>(group).await;
        match (machines, reachability) {
            (Streamed::Item(GroupUpdate::Machines(_)), Streamed::Item(GroupUpdate::Reachability(_))) => {}
            other => panic!("the group's stream did not begin as it does: {other:?}"),
        }
        workspace.threads
    }

    pub async fn listed(&mut self) -> ThreadSummary {
        loop {
            match self.message().await {
                Some(Heard::Workspace(WorkspaceUpdate::Listed { thread })) => return thread,
                Some(Heard::Workspace(
                    WorkspaceUpdate::ProjectListed { .. } | WorkspaceUpdate::ProjectUnlisted { .. },
                )) => {}
                other => panic!("expected a change to the list, got {other:?}"),
            }
        }
    }

    pub async fn exchange(&mut self, thread: &mut Thread, text: &str) {
        self.exchange_on(thread, text, None).await;
    }

    pub async fn exchange_on(&mut self, thread: &mut Thread, text: &str, selection: Option<Selection>) {
        self.say_on(thread.id, text, selection).await;
        for event in self.events_until_turn_completes(thread.id).await {
            thread.apply(&event);
        }
    }

    pub async fn fork(&mut self, thread: ThreadId, reply: ItemId) -> Thread {
        let forked = self.opened(request::Fork { thread, reply, send_id: SendId::new().unwrap() }).await;
        forked.unwrap_or_else(|failure| panic!("the daemon did not fork the thread: {}", failure.message))
    }

    pub async fn rewind(&mut self, thread: &mut Thread, message: ItemId, files: bool) {
        let rewound = self.call(request::Rewind { thread: thread.id, message, files }).await;
        rewound.unwrap_or_else(|failure| panic!("not rewound: {}", failure.message));
        loop {
            match self.message().await.expect("the daemon answers") {
                Heard::Event { thread: id, event: event @ ThreadEvent::Rewound { .. } } if id == thread.id => {
                    return thread.apply(&event);
                }
                _ => {}
            }
        }
    }

    /// Asks, and waits for the reply.
    pub async fn call<C: Call>(&mut self, asked: C) -> Result<C::Reply, Failure> {
        let id = self.send(asked).await;
        self.reply(id).await.read()
    }

    /// The reply to the request sent under `id`, whatever came before it kept to be read.
    pub async fn reply(&mut self, id: RequestId) -> Replied {
        if let Some(replied) = self.replies.remove(&id) {
            return replied;
        }
        loop {
            match self.decoded().await.expect("the daemon ended before it replied") {
                DaemonLine::Reply(replied) if replied.request == id => return replied,
                DaemonLine::Reply(replied) => _ = self.replies.insert(replied.request, replied),
                other => self.held.push_back(other),
            }
        }
    }

    /// The id its reply carries.
    pub async fn send(&mut self, message: impl Into<ClientMessage>) -> RequestId {
        let (id, line) = self.asking(message);
        self.write(&line).await;
        id
    }

    /// The line that asks, for a test that writes several at once.
    pub fn asking(&mut self, message: impl Into<ClientMessage>) -> (RequestId, Vec<u8>) {
        let message = message.into();
        self.asked += 1;
        let id = RequestId(self.asked);
        match message {
            ClientMessage::Start(_) | ClientMessage::Open(_) | ClientMessage::Fork(_) | ClientMessage::SideChat(_) => {
                _ = self.threads.insert(id, None);
            }
            ClientMessage::Workspace(_) => _ = self.follows.insert(id, Follows::Workspace),
            ClientMessage::Group(_) => _ = self.follows.insert(id, Follows::Group),
            ClientMessage::Schedules(_) => _ = self.follows.insert(id, Follows::Schedules),
            _ => {}
        }
        (id, encode(&ClientLine { id, message }))
    }

    pub async fn write(&mut self, line: &[u8]) {
        self.writer.write_all(line).await.expect("write");
    }

    pub async fn line(&mut self) -> Option<String> {
        tokio::time::timeout(HUNG, self.lines.next_line())
            .await
            .expect("the daemon answered nothing for as long as a hung test is given")
            .expect("read")
    }

    /// The next item or deletion said by a stream it reads, as [`Self::hear`] says, any reply or other line before it
    /// kept.
    pub async fn message(&mut self) -> Option<Heard> {
        if let Some(at) = self.held.iter().position(|line| self.hear(line).is_some()) {
            let line = self.held.remove(at)?;
            return self.hear(&line);
        }
        loop {
            match self.decoded().await? {
                DaemonLine::Reply(replied) => _ = self.replies.insert(replied.request, replied),
                line => match self.hear(&line) {
                    Some(heard) => return Some(heard),
                    None => self.held.push_back(line),
                },
            }
        }
    }

    /// As [`Self::message`] reads it, where it reads it at all.
    pub fn hear(&self, line: &DaemonLine) -> Option<Heard> {
        match line {
            DaemonLine::Stream { stream, line } if self.follows.contains_key(stream) => {
                fn item<I>(read: Streamed<I, ()>) -> Option<I> {
                    match read {
                        Streamed::Item(item) => Some(item),
                        Streamed::End(_) => None,
                    }
                }
                Some(match self.follows[stream] {
                    Follows::Workspace => Heard::Workspace(item(line.read().expect("of the workspace"))?),
                    Follows::Group => Heard::Group(item(line.read().expect("of the group"))?),
                    Follows::Schedules => Heard::Schedules(item(line.read().expect("of the tasks"))?),
                })
            }
            DaemonLine::Stream { stream, line } => {
                let thread = (*self.threads.get(stream)?)?;
                match line.read::<ThreadUpdate, ()>().expect("a thread's stream carries its updates") {
                    Streamed::Item(ThreadUpdate::Event { event }) => Some(Heard::Event { thread, event }),
                    Streamed::Item(ThreadUpdate::Snapshot { thread }) => Some(Heard::Snapshot(thread)),
                    Streamed::End(Ended::Deleted) => Some(Heard::Gone(thread)),
                    Streamed::End(_) => None,
                }
            }
            DaemonLine::Reply(_) => None,
        }
    }

    /// Asks, and waits for the reply: the stream it opened, named by the request, or why not.
    pub async fn subscribe<S: Subscription>(&mut self, asked: S) -> Result<RequestId, Failure> {
        let id = self.send(asked).await;
        self.reply(id).await.read::<()>().map(|()| id)
    }

    /// The next line of the stream the request sent under `stream` opened, anything else before it kept.
    pub async fn streamed<S: Subscription>(&mut self, stream: RequestId) -> Streamed<S::Item, S::Outcome> {
        let of = |line: &DaemonLine| matches!(line, DaemonLine::Stream { stream: of, .. } if *of == stream);
        let line = match self.held.iter().position(of) {
            Some(at) => self.held.remove(at).unwrap(),
            None => loop {
                match self.decoded().await.expect("the daemon ended before the stream did") {
                    line if of(&line) => break line,
                    DaemonLine::Reply(replied) => _ = self.replies.insert(replied.request, replied),
                    other => self.held.push_back(other),
                }
            },
        };
        let DaemonLine::Stream { line, .. } = line else { unreachable!() };
        line.read().expect("the stream's item is of its type")
    }

    async fn decoded(&mut self) -> Option<DaemonLine> {
        Some(self.line_as_sent().await?.1)
    }

    /// The next line read, as sent and decoded, every stream's numbers checked as the client library checks them, so
    /// that no test passes over a lost item.
    pub async fn line_as_sent(&mut self) -> Option<(String, DaemonLine)> {
        let sent = self.line().await?;
        let line: DaemonLine = decode(&sent).expect("decode");
        if let DaemonLine::Stream { stream, line } = &line {
            let last = self.numbered.get(stream).copied().unwrap_or(0);
            if let Err(skipped) = line.follows(last) {
                panic!("the stream of request {}: {skipped}", stream.0);
            }
            match line.number() {
                Some(number) => _ = self.numbered.insert(*stream, number),
                None => _ = self.numbered.remove(stream),
            }
        }
        if let DaemonLine::Stream { stream, line } = &line
            && let Some(None) = self.threads.get(stream)
            && let Ok(Streamed::Item(ThreadUpdate::Snapshot { thread })) = line.read::<ThreadUpdate, ()>()
        {
            self.threads.insert(*stream, Some(thread.id));
        }
        Some((sent, line))
    }

    /// The next line but a reply, any reply before it kept.
    pub async fn heard(&mut self) -> Option<DaemonLine> {
        loop {
            match self.said().await? {
                DaemonLine::Reply(replied) => _ = self.replies.insert(replied.request, replied),
                line => return Some(line),
            }
        }
    }

    /// The next line, reply or not.
    pub async fn said(&mut self) -> Option<DaemonLine> {
        if let Some(held) = self.held.pop_front() {
            return Some(held);
        }
        self.decoded().await
    }

    pub async fn settle(&mut self, thread: &mut Thread) {
        self.follow_until(thread, |thread| thread.running_turn.is_none() && thread.waiting.is_empty()).await;
    }

    pub async fn follow_until(&mut self, thread: &mut Thread, until: impl Fn(&Thread) -> bool) {
        while !until(thread) {
            match self.message().await {
                Some(Heard::Event { thread: id, event }) if id == thread.id => thread.apply(&event),
                other => panic!("expected an event of thread {:?}, got {other:?}", thread.id),
            }
        }
    }

    pub async fn events_until_turn_completes(&mut self, thread: ThreadId) -> Vec<ThreadEvent> {
        let mut events = Vec::new();
        while !matches!(events.last(), Some(ThreadEvent::TurnCompleted { .. })) {
            match self.message().await {
                Some(Heard::Event { thread: id, event }) if id == thread => events.push(event),
                other => panic!("expected an event of thread {thread:?}, got {other:?}"),
            }
        }
        events
    }
}
