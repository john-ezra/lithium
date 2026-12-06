#![allow(dead_code, reason = "each test file uses its own part")]

use lithium_protocol::machines::{MachinesAnswer, MachinesHello, MachinesRequest};
use lithium_protocol::{
    ClientLine, ClientMessage, DaemonLine, DaemonMessage, Hello, Home, ItemId, RequestId, RuntimeMode, Selection,
    SendId, Thread, ThreadEvent, ThreadId, ThreadSummary, decode, encode,
};
use lithium_testing::TestFolder;
use lithiumd::{Agents, Git, ListenAddress, LocalSocket, Store, Terminals, serve};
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
        use std::os::unix::fs::PermissionsExt;
        let stand_ins = self.0.parent().unwrap().join("providers");
        if !stand_ins.exists() {
            std::fs::create_dir(&stand_ins).unwrap();
            for program in ["node", "codex", "agy"] {
                std::fs::write(stand_ins.join(program), "#!/bin/sh\nexit 1\n").unwrap();
                std::fs::set_permissions(stand_ins.join(program), std::fs::Permissions::from_mode(0o755)).unwrap();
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

pub fn temp_folder() -> String {
    std::fs::canonicalize(std::env::temp_dir()).unwrap().into_os_string().into_string().unwrap()
}

pub struct Client {
    lines: Lines<BufReader<OwnedReadHalf>>,
    writer: OwnedWriteHalf,
    asked: u64,
}

impl Client {
    pub async fn connect(path: &Path) -> Self {
        let (reader, writer) = UnixStream::connect(path).await.expect("connect").into_split();
        Self { lines: BufReader::new(reader).lines(), writer, asked: 0 }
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
        self.send(ClientMessage::Start {
            agent: Some(agent.to_owned()),
            folder: folder.to_owned(),
            worktree: None,
            first: None,
            send_id: SendId::new().unwrap(),
        })
        .await;
        self.opened().await
    }

    pub async fn open(&mut self, thread: ThreadId) -> Thread {
        self.send(ClientMessage::Open { thread }).await;
        self.opened().await
    }

    /// Also waits for the messages the daemon sends with the list, such as what new threads start on and which machines
    /// it reaches.
    pub async fn list(&mut self) -> Vec<ThreadSummary> {
        self.send(ClientMessage::List).await;
        let threads = match self.message().await {
            Some(DaemonMessage::List { threads, .. }) => threads,
            other => panic!("the daemon did not list its threads: {other:?}"),
        };
        match self.message().await {
            Some(DaemonMessage::NewThreads { .. }) => {}
            other => panic!("the daemon did not say what new threads start on: {other:?}"),
        }
        match self.message().await {
            Some(DaemonMessage::Writer { .. }) => {}
            other => panic!("the daemon did not say who writes: {other:?}"),
        }
        match self.message().await {
            Some(DaemonMessage::Scratch { .. }) => {}
            other => panic!("the daemon did not say where threads without a project are kept: {other:?}"),
        }
        match self.message().await {
            Some(DaemonMessage::NotLoaded { .. }) => {}
            other => panic!("the daemon did not say which threads it did not load: {other:?}"),
        }
        match self.message().await {
            Some(DaemonMessage::Machines { .. }) => {}
            other => panic!("the daemon did not say which machines it reaches: {other:?}"),
        }
        match self.message().await {
            Some(DaemonMessage::Reachability { .. }) => threads,
            other => panic!("the daemon did not say how its machine can be reached: {other:?}"),
        }
    }

    pub async fn listed(&mut self) -> ThreadSummary {
        loop {
            match self.message().await {
                Some(DaemonMessage::Listed { thread }) => return thread,
                Some(DaemonMessage::ProjectListed { .. } | DaemonMessage::ProjectUnlisted { .. }) => {}
                other => panic!("expected a change to the list, got {other:?}"),
            }
        }
    }

    async fn opened(&mut self) -> Thread {
        match self.message().await {
            Some(DaemonMessage::Opened { thread }) => thread,
            other => panic!("the daemon did not open the thread: {other:?}"),
        }
    }

    pub async fn exchange(&mut self, thread: &mut Thread, text: &str) {
        self.exchange_on(thread, text, None).await;
    }

    pub async fn exchange_on(&mut self, thread: &mut Thread, text: &str, selection: Option<Selection>) {
        let (text, send_id) = (text.to_owned(), SendId::new().unwrap());
        self.send(ClientMessage::Send {
            steer: None,
            attachments: Vec::new(),
            thread: thread.id,
            text,
            send_id,
            selection,
        })
        .await;
        for event in self.events_until_turn_completes(thread.id).await {
            thread.apply(&event);
        }
    }

    pub async fn fork(&mut self, thread: ThreadId, reply: ItemId) -> Thread {
        self.send(ClientMessage::Fork { thread, reply, send_id: SendId::new().unwrap() }).await;
        self.opened().await
    }

    pub async fn rewind(&mut self, thread: &mut Thread, message: ItemId, files: bool) {
        self.send(ClientMessage::Rewind { thread: thread.id, message, files }).await;
        loop {
            match self.message().await.expect("the daemon answers") {
                DaemonMessage::Event { thread: id, event: event @ ThreadEvent::Rewound { .. } } if id == thread.id => {
                    return thread.apply(&event);
                }
                DaemonMessage::NotRewound { reason, .. } => panic!("not rewound: {reason}"),
                _ => {}
            }
        }
    }

    /// The id its answers carry.
    pub async fn send(&mut self, message: ClientMessage) -> RequestId {
        let (id, line) = self.asking(message);
        self.write(&line).await;
        id
    }

    /// The line that asks, for a test that writes several at once.
    pub fn asking(&mut self, message: ClientMessage) -> (RequestId, Vec<u8>) {
        self.asked += 1;
        let id = RequestId(self.asked);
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

    pub async fn message(&mut self) -> Option<DaemonMessage> {
        Some(self.said().await?.message)
    }

    /// With the request it answers, if any.
    pub async fn said(&mut self) -> Option<DaemonLine> {
        Some(decode(&self.line().await?).expect("decode"))
    }

    pub async fn settle(&mut self, thread: &mut Thread) {
        self.follow_until(thread, |thread| thread.running_turn.is_none() && thread.waiting.is_empty()).await;
    }

    pub async fn follow_until(&mut self, thread: &mut Thread, until: impl Fn(&Thread) -> bool) {
        while !until(thread) {
            match self.message().await {
                Some(DaemonMessage::Event { thread: id, event }) if id == thread.id => thread.apply(&event),
                other => panic!("expected an event of thread {:?}, got {other:?}", thread.id),
            }
        }
    }

    pub async fn events_until_turn_completes(&mut self, thread: ThreadId) -> Vec<ThreadEvent> {
        let mut events = Vec::new();
        while !matches!(events.last(), Some(ThreadEvent::TurnCompleted { .. })) {
            match self.message().await {
                Some(DaemonMessage::Event { thread: id, event }) if id == thread => events.push(event),
                other => panic!("expected an event of thread {thread:?}, got {other:?}"),
            }
        }
        events
    }
}
