//! A client of the daemon for tests, driving it over its real socket as the interface does.

#![allow(dead_code, reason = "each test file uses its own part")]

use lithium_protocol::machines::{MachinesAnswer, MachinesHello, MachinesRequest};
use lithium_protocol::{
    ClientMessage, DaemonMessage, Hello, Home, ItemId, RuntimeMode, Selection, SendId, Thread, ThreadEvent, ThreadId,
    ThreadSummary, decode, encode,
};
use lithium_testing::TestFolder;
use lithiumd::{Agents, Git, Listen, LocalSocket, Store, Terminals, serve};
use std::future::Future;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};

/// How long a test waits for what the daemon is to do before taking the test as hung, so that it ends: no claim of how
/// fast the daemon is, and so far beyond anything a loaded machine takes, an interrupted agent's stopping, in which the
/// daemon may send nothing, and a refused start's every `git` among it.
pub const HUNG: Duration = Duration::from_secs(120);

/// What a message runs on for its agent to ask before it acts, as a new thread's Full access does not.
pub fn supervised() -> Option<Selection> {
    Some(Selection { mode: RuntimeMode::ApprovalRequired, ..Selection::default() })
}

/// The name of the socket in a [`SocketPath`]'s folder.
const SOCKET: &str = "lithiumd.sock";

/// A socket path in a [`TestFolder`] of its own, and every daemon [`start_daemon`] serves at it, which are stopped
/// when it is dropped, and waited for, before the folder goes.
pub struct SocketPath(pub PathBuf, std::sync::Mutex<Vec<Run>>, TestFolder);

impl SocketPath {
    pub fn new() -> Self {
        let folder = TestFolder::new("lithiumd-test", "/".len() + SOCKET.len());
        Self(folder.socket(SOCKET), Default::default(), folder)
    }

    /// Lithium's home for the daemon, beside the socket, so that no test makes or reads the user's own.
    pub fn home(&self) -> PathBuf {
        self.0.parent().unwrap().join("lithium")
    }

    /// The daemon's state directory, in its home.
    pub fn state(&self) -> PathBuf {
        Home::at(self.home()).userdata()
    }

    /// The test's `PATH`, after a folder beside the socket of stand-ins for each provider's program, `node` for
    /// Claude's adapter, `codex` and `agy`, which end at once, failing. A daemon run as a program asks every provider
    /// for the user's usage limits as soon as a client lists, and would otherwise start the user's own programs,
    /// signed in as the user, in the folder the tests run in.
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

/// Serves a daemon on `agents` at `path`, whose home is beside the socket, until `path` is dropped.
pub fn start_daemon(path: &SocketPath, agents: Agents) {
    start_daemon_with(path, agents, isolated_git());
}

/// Serves a daemon as [`start_daemon`] does, running `git` as `git` says.
pub fn start_daemon_with(path: &SocketPath, agents: Agents, git: Git) {
    let run = Run::start_with(path, agents, git);
    path.1.lock().unwrap().push(run);
}

/// Serves a daemon as [`start_daemon`] does, listening for other machines at `listen`.
pub fn start_daemon_listening(path: &SocketPath, agents: Agents, listen: SocketAddr) {
    let run = Run::start_serving(path, agents, isolated_git(), vec![listen.into()]);
    path.1.lock().unwrap().push(run);
}

/// The terminals a test's daemon opens, whose shell is `sh` at home beside the socket, so that it reads no one's
/// start-up files and keeps any history there.
pub fn isolated_terminals(path: &SocketPath) -> Terminals {
    let home = path.0.parent().unwrap().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let home = format!("HOME={}", home.display());
    Terminals::with_shell(["/usr/bin/env", &home, "ENV=", "HISTFILE=/dev/null", "PS1=$ ", "/bin/sh"])
}

/// The `git` a test's daemon runs, as [`limited_git`] runs it but given as long as a hung test is for each read,
/// diff, and taking away of what a start made, so that no test fails only because the machine is slow.
pub fn isolated_git() -> Git {
    limited_git().with_limit(HUNG)
}

/// The `git` for a test of the daemon's own limits on Git, which reads no one's settings and is given nothing of the
/// test's environment but its `PATH`, so that no test reads or depends on the user's settings, nor on what the shell
/// that runs it sets.
pub fn limited_git() -> Git {
    Git::with_settings("/dev/null")
}

/// A daemon in a runtime of its own, so that ending the run ends everything the daemon started, as the end of its
/// process would.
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

    /// Starts a daemon as [`Self::start`] does, running `git` as `git` says.
    pub fn start_with(path: &SocketPath, agents: Agents, git: Git) -> Self {
        Self::start_serving(path, agents, git, Vec::new())
    }

    fn start_serving(path: &SocketPath, agents: Agents, git: Git, listen: Vec<Listen>) -> Self {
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

    /// Stops the daemon as a signal does: it stops serving, letting go of every thread no client holds, closes its
    /// store, so what it held back is written, and the disk has it all, and then ends every `git` and terminal it
    /// runs. Returns
    /// whether the store said the disk has every change it recorded.
    pub fn stop(self) -> bool {
        self.stopping(|| {}, async {}).0
    }

    /// Stops the daemon as [`Self::stop`] does, doing `between` once it has stopped serving and before its store
    /// closes.
    pub fn stop_doing(self, between: impl FnOnce()) -> bool {
        self.stopping(between, async {}).0
    }

    /// Stops the daemon as [`Self::stop`] does, waiting for `stopping` before the end, as a daemon waits for its
    /// agents to end their programs, and returns what it came to.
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

    /// Ends the daemon as `kill -9` does: what it held back is lost, and only what it had written stays.
    pub fn kill(self) {}
}

/// The temporary directory, as the daemon names it once its links are resolved.
pub fn temp_folder() -> String {
    std::fs::canonicalize(std::env::temp_dir()).unwrap().into_os_string().into_string().unwrap()
}

pub struct Client {
    lines: Lines<BufReader<OwnedReadHalf>>,
    writer: OwnedWriteHalf,
}

impl Client {
    pub async fn connect(path: &Path) -> Self {
        let (reader, writer) = UnixStream::connect(path).await.expect("connect").into_split();
        Self { lines: BufReader::new(reader).lines(), writer }
    }

    /// Connects and exchanges hellos.
    pub async fn join(path: &Path) -> Self {
        let mut client = Self::connect(path).await;
        client.write(&encode(&Hello::current())).await;
        assert_eq!(decode::<Hello>(&client.line().await.unwrap()).unwrap(), Hello::current());
        client
    }

    /// Connects to the daemon at `path` and asks it to link the connection to the daemon of the machine it knows as
    /// `machine`, returning its answer.
    pub async fn link(path: &Path, machine: &str) -> (Self, MachinesAnswer) {
        let mut client = Self::connect(path).await;
        let link = MachinesRequest::Link { name: machine.to_owned() };
        client.write(&[encode(&MachinesHello::current()), encode(&link)].concat()).await;
        decode::<Hello>(&client.line().await.unwrap()).unwrap();
        assert_eq!(decode::<MachinesHello>(&client.line().await.unwrap()).unwrap(), MachinesHello::current());
        let answer = decode(&client.line().await.unwrap()).unwrap();
        (client, answer)
    }

    /// Asks the daemon at `path` `request` of its machines, on a connection of its own, as `lithium pair` does.
    pub async fn ask_machines(path: &Path, request: &MachinesRequest) -> MachinesAnswer {
        let mut client = Self::connect(path).await;
        client.write(&[encode(&MachinesHello::current()), encode(request)].concat()).await;
        decode::<Hello>(&client.line().await.unwrap()).unwrap();
        assert_eq!(decode::<MachinesHello>(&client.line().await.unwrap()).unwrap(), MachinesHello::current());
        decode(&client.line().await.unwrap()).unwrap()
    }

    /// Links to the daemon of `machine` through the daemon at `path`, as [`Self::link`] does, and exchanges hellos
    /// with that daemon.
    pub async fn join_on(path: &Path, machine: &str) -> Self {
        let (mut client, answer) = Self::link(path, machine).await;
        assert_eq!(answer, MachinesAnswer::Done);
        client.write(&encode(&Hello::current())).await;
        assert_eq!(decode::<Hello>(&client.line().await.unwrap()).unwrap(), Hello::current());
        client
    }

    /// Joins and starts a thread on `agent` in `folder`, returning the thread as the daemon started it.
    pub async fn with_thread(path: &Path, agent: &str, folder: &str) -> (Self, Thread) {
        let mut client = Self::join(path).await;
        let thread = client.start(agent, folder).await;
        (client, thread)
    }

    /// Starts a thread on this connection.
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

    /// Follows the daemon's thread `thread` on this connection, returning it as it stands.
    pub async fn open(&mut self, thread: ThreadId) -> Thread {
        self.send(ClientMessage::Open { thread }).await;
        self.opened().await
    }

    /// Follows the daemon's list on this connection, returning it as it stands, once the daemon has said what new
    /// threads start on, who writes, where threads without a project are kept, which machines it reaches and allows,
    /// and how its machine can be reached, which come with it.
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
            Some(DaemonMessage::Machines { .. }) => {}
            other => panic!("the daemon did not say which machines it reaches: {other:?}"),
        }
        match self.message().await {
            Some(DaemonMessage::Reachability { .. }) => threads,
            other => panic!("the daemon did not say how its machine can be reached: {other:?}"),
        }
    }

    /// The next change to a thread in the list this connection follows, passing over those to its projects.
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

    /// Sends `text` to `thread` and applies the events of its turn to `thread`.
    pub async fn exchange(&mut self, thread: &mut Thread, text: &str) {
        self.exchange_on(thread, text, None).await;
    }

    /// As [`Self::exchange`], with the message sent to run on `selection`.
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

    /// Rewinds `thread` to before the turn its message `message` opened, its files too for `files`, and applies the
    /// rewind to `thread`, failing the test if the daemon refuses it.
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

    pub async fn send(&mut self, message: ClientMessage) {
        self.write(&encode(&message)).await;
    }

    pub async fn write(&mut self, line: &[u8]) {
        self.writer.write_all(line).await.expect("write");
    }

    /// The next line, or `None` once the daemon closes the connection.
    pub async fn line(&mut self) -> Option<String> {
        tokio::time::timeout(HUNG, self.lines.next_line())
            .await
            .expect("the daemon answered nothing for as long as a hung test is given")
            .expect("read")
    }

    pub async fn message(&mut self) -> Option<DaemonMessage> {
        Some(decode(&self.line().await?).expect("decode"))
    }

    /// Reads `thread`'s events, applying each, until no turn runs and no message waits.
    pub async fn settle(&mut self, thread: &mut Thread) {
        self.follow_until(thread, |thread| thread.running_turn.is_none() && thread.waiting.is_empty()).await;
    }

    /// Reads `thread`'s events, applying each, until `until` holds of it.
    pub async fn follow_until(&mut self, thread: &mut Thread, until: impl Fn(&Thread) -> bool) {
        while !until(thread) {
            match self.message().await {
                Some(DaemonMessage::Event { thread: id, event }) if id == thread.id => thread.apply(&event),
                other => panic!("expected an event of thread {:?}, got {other:?}", thread.id),
            }
        }
    }

    /// The thread's events until its turn completes, the completion included.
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
