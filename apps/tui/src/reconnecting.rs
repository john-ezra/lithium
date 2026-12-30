use crate::reopen::{Found, Left, Replace, Wanted};
use crate::screen::StartPage;
use crate::testing::{COVERED, TestDirectory, boxed, lists, rows, settled};
use lithium_client::link::Link;
use lithium_client::machine::{Machine, Machines};
use lithium_local::{Reader, Writer, connect, split};
use lithium_protocol::request;
use lithium_protocol::{
    Call, ClientLine, ClientMessage, DaemonLine, Deleted, Failure, Hello, ItemKind, PROTOCOL_VERSION, RequestId,
    SendId, Streamed, Subscription, Thread, ThreadEvent, ThreadId, ThreadUpdate, Workspace, WorkspaceUpdate, decode,
    encode,
};
use lithiumd::{
    Agent, Agents, FromUser, Git, LocalSocket, Store, Terminals, TestAgent, Turn, TurnFailed, TurnFuture, serve,
};
use opentui::testing::TestApp;
use std::cell::RefCell;
use std::collections::HashMap;
use std::convert::Infallible;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader, Lines};
use tokio::runtime::Runtime;
use tokio::sync::mpsc;
use tokio::task::{JoinHandle, JoinSet};

const WAIT: Duration = Duration::from_secs(20);

const REPLY_ENDS: &str = "arrives.";

/// Shows once per reply, whole or cut off.
const REPLY_STARTS: &str = "Hello from the";

struct Places {
    directory: TestDirectory,
}

impl Places {
    fn new() -> Self {
        let directory = TestDirectory::new("reconnect");
        std::fs::create_dir_all(directory.0.join("folder")).unwrap();
        Self { directory }
    }

    fn socket(&self) -> PathBuf {
        self.directory.socket("lithiumd.sock")
    }

    fn home(&self) -> PathBuf {
        self.directory.0.join("lithium")
    }

    /// `sh` with its home here, so that it reads no one's start-up files and keeps any history here.
    fn terminals(&self) -> Terminals {
        let home = self.directory.0.join("home");
        std::fs::create_dir_all(&home).unwrap();
        Terminals::with_shell(lithium_testing::shell(&home, "$ "))
    }

    /// Canonical, as the daemon names it.
    fn folder(&self) -> String {
        let folder = lithium_protocol::canonical(self.directory.0.join("folder")).unwrap();
        folder.into_os_string().into_string().unwrap()
    }
}

/// Waits until interrupted or its daemon stops, so a turn is still running whenever a test stops the daemon, however
/// slow the machine.
struct Stalls;

impl Agent for Stalls {
    fn run_turn<'a>(&'a mut self, _start: lithiumd::TurnStart<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
        Box::pin(async move {
            let reply = turn.start_item(ItemKind::AssistantText, "");
            turn.append(&reply, &format!("{REPLY_STARTS} agent that stalls, "));
            while !matches!(turn.from_user().await, FromUser::Interrupt) {}
            Ok(())
        })
    }
}

type Given = Arc<Mutex<Vec<String>>>;

/// Notes a message once the daemon has recorded handing it over, the moment a provider gives its program a message.
struct Noting {
    agent: TestAgent,
    given: Given,
}

impl Noting {
    fn hand_over(&self, start: lithiumd::TurnStart<'_>, turn: &mut Turn) -> Result<(), TurnFailed> {
        turn.handing_over()?;
        if let lithiumd::TurnStart::Message(text) = start {
            self.given.lock().unwrap().push(text.to_owned());
        }
        Ok(())
    }
}

impl Agent for Noting {
    fn run_turn<'a>(&'a mut self, start: lithiumd::TurnStart<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
        Box::pin(async move {
            self.hand_over(start, turn)?;
            self.agent.run_turn(start, turn).await
        })
    }
}

/// In a runtime of its own, so that stopping it ends everything it started, connections included, as the end of its
/// process would.
struct Daemon {
    runtime: Runtime,
    store: Store,
    git: Git,
    terminals: Terminals,
    serving: JoinHandle<io::Result<Infallible>>,
}

impl Daemon {
    fn start(places: &Places) -> Self {
        Self::of(places, || Box::new(TestAgent::new(Duration::ZERO)))
    }

    fn noting(places: &Places, given: &Given) -> Self {
        let given = given.clone();
        Self::of(places, move || Box::new(Noting { agent: TestAgent::new(Duration::ZERO), given: given.clone() }))
    }

    fn holding(places: &Places, given: &Given, at: StopsAt, reached: std::sync::mpsc::Sender<()>) -> Self {
        let given = given.clone();
        Self::of(places, move || {
            let noting = Noting { agent: TestAgent::new(Duration::ZERO), given: given.clone() };
            Box::new(Holding { noting, at, reached: reached.clone() })
        })
    }

    fn of(places: &Places, agent: impl Fn() -> Box<dyn Agent> + Send + Sync + 'static) -> Self {
        Self::on(places, &places.home(), agent)
    }

    fn on(places: &Places, home: &Path, agent: impl Fn() -> Box<dyn Agent> + Send + Sync + 'static) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let store = Store::open(home).unwrap();
        let socket = runtime.block_on(async { LocalSocket::bind(&places.socket()) }).unwrap();
        let agents = Agents::new().register("test", move |_, _| agent());
        let git = Git::with_settings("/dev/null");
        let terminals = places.terminals();
        let serving = runtime.spawn(serve(
            socket,
            store.clone(),
            agents,
            git.clone(),
            terminals.clone(),
            Vec::new(),
            lithiumd::SleepRequests::Disabled,
        ));
        Self { runtime, store, git, terminals, serving }
    }

    /// As a stopping daemon does first: it still reads its clients' lines, and keeps nothing of them.
    fn close_store(&self) {
        self.store.close();
    }

    /// In the order a signal stops the daemon.
    fn stop(self) {
        self.serving.abort();
        let _ = self.runtime.block_on(self.serving);
        self.store.close();
        self.runtime.block_on(async { tokio::join!(self.git.stop(), self.terminals.stop()) });
    }
}

struct Interface {
    app: TestApp,
}

impl Interface {
    fn new_thread(places: &Places) -> Self {
        Self::new_thread_at(places, places.socket())
    }

    fn new_thread_at(places: &Places, socket: PathBuf) -> Self {
        Self::showing(socket, |_, _| StartPage::New { agent: Some("test".to_owned()), folder: places.folder() })
    }

    fn after_one_exchange(places: &Places, relay: &Relay) -> Self {
        let interface = Self::new_thread_at(places, relay.path.clone());
        interface.send("First question");
        interface.stands("idle", 1);
        interface
    }

    fn thread(socket: PathBuf, thread: ThreadId) -> Self {
        Self::showing(socket, |runtime, link| StartPage::Thread(Box::new(runtime.block_on(link.open(thread)).unwrap())))
    }

    fn showing(socket: PathBuf, start: impl FnOnce(&Runtime, &mut Link) -> StartPage) -> Self {
        // So that it reads and keeps nothing of the user's own.
        Self::built(socket, crate::Interface::kept_nowhere(), |runtime, link| (start(runtime, link), None))
    }

    fn built(
        socket: PathBuf,
        interface: crate::Interface,
        start: impl FnOnce(&Runtime, &mut Link) -> (StartPage, Option<Left>),
    ) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        let mut link = runtime.block_on(Link::connect(&socket)).unwrap();
        let (start, left) = start(&runtime, &mut link);
        let app = TestApp::new(100, 60);
        let own = crate::UserPlaces { home: None, state: None, interface, left };
        let linked = crate::Linked { runtime, links: vec![(Machine::HERE, link)] };
        crate::show(&app, linked, Machines::here_only(), Machine::HERE, socket, start, own);
        Self { app }
    }

    fn once(&self, what: &str, holds: impl Fn(&str) -> bool) -> String {
        let mut frame = String::new();
        let held = self.app.wait_until(WAIT, || {
            frame = self.app.render().text();
            holds(&frame)
        });
        assert!(held, "the interface never showed {what}:\n{frame}");
        frame
    }

    fn stands(&self, state: &str, ended: usize) -> String {
        self.once(&format!("the bar saying {state:?} after {ended} replies"), |frame| {
            says(frame, state) && count(frame, REPLY_ENDS) == ended && !frame.contains("Catching up")
        })
    }

    fn opened(&self, title: &str, ended: usize) -> String {
        self.once(&format!("the thread {title:?} idle after {ended} replies"), |frame| {
            rows(frame).first().is_some_and(|bar| bar.starts_with(title))
                && says(frame, "idle")
                && count(frame, REPLY_ENDS) == ended
                && !frame.contains("Catching up")
        })
    }

    fn list(&self, titles: &[&str]) -> String {
        crate::testing::shortcut(&self.app, "v l");
        self.once(&format!("the list of {titles:?}"), |frame| {
            lists(frame) && titles.iter().all(|title| frame.contains(title))
        })
    }

    fn send(&self, text: &str) {
        self.app.type_text(text);
        self.app.press("enter");
    }

    /// Narrowed so the terminal covers the thread and its rows read on their own.
    fn open_terminal(&self) {
        self.app.resize(COVERED, 60);
        crate::testing::shortcut(&self.app, "v t");
    }
}

fn count(frame: &str, text: &str) -> usize {
    frame.matches(text).count()
}

/// The bar's last word, which it keeps whole however little room the rest leaves.
fn says(frame: &str, state: &str) -> bool {
    rows(frame).first().is_some_and(|bar| bar.rsplit(' ').next() == Some(state))
}

#[test]
fn the_interface_stays_up_while_its_daemon_restarts_and_catches_up_once_it_is_back() {
    let places = Places::new();
    let daemon = Daemon::start(&places);
    let interface = Interface::new_thread(&places);
    interface.send("First question");
    let connected = interface.stands("idle", 1);
    daemon.stop();
    let reconnecting = interface.stands("reconnecting", 1);
    interface.send("Second question");
    let held = settled(&interface.app);
    let daemon = Daemon::start(&places);
    let caught_up = interface.stands("idle", 1);
    interface.app.press("enter");
    let answered = interface.stands("idle", 2);
    daemon.stop();

    assert_eq!(count(&connected, REPLY_STARTS), 1, "{connected}");
    assert!(reconnecting.contains("No link to the daemon"), "{reconnecting}");
    assert!(reconnecting.contains("Reconnecting"), "{reconnecting}");
    assert!(boxed(&held).contains("Second question"), "what was typed left the box:\n{held}");
    assert_eq!(count(&caught_up, REPLY_STARTS), 1, "{caught_up}");
    assert!(!caught_up.contains("No link"), "{caught_up}");
    assert!(boxed(&caught_up).contains("Second question"), "what was typed left the box:\n{caught_up}");
    assert_eq!(count(&answered, "First question"), 2, "the title and the message:\n{answered}");
    assert_eq!(count(&answered, "Second question"), 1, "{answered}");
}

#[test]
fn a_turn_cut_off_by_the_daemon_restarting_shows_as_ended_once_the_interface_is_back() {
    let places = Places::new();
    let daemon = Daemon::of(&places, || Box::new(Stalls));
    let interface = Interface::new_thread(&places);
    interface.send("First question");
    let working = interface.once("the turn working", |frame| says(frame, "working") && frame.contains("stalls"));
    daemon.stop();
    interface.stands("reconnecting", 0);
    let daemon = Daemon::start(&places);
    let caught_up = interface.stands("failed", 0);
    interface.send("Second question");
    let answered = interface.stands("idle", 1);
    daemon.stop();

    assert_eq!(count(&working, REPLY_STARTS), 1, "{working}");
    assert!(caught_up.contains("The daemon stopped during this turn, so it ended here."), "{caught_up}");
    assert_eq!(count(&caught_up, REPLY_STARTS), 1, "{caught_up}");
    assert_eq!(count(&answered, REPLY_STARTS), 2, "{answered}");
    assert_eq!(count(&answered, "The daemon stopped during"), 1, "{answered}");
}

/// Stands for the network between two machines, so a test can cut and mend the link while the daemon runs.
struct Relay {
    runtime: Runtime,
    path: PathBuf,
    daemon: PathBuf,
    carrying: Option<JoinHandle<()>>,
    next: Arc<Mutex<Next>>,
    told: mpsc::UnboundedReceiver<Told>,
    telling: mpsc::UnboundedSender<Told>,
    sent: Sent,
}

type Sent = Arc<Mutex<Vec<String>>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Next {
    Carry,
    Hold,
    Muffle,
}

enum Told {
    Held(Held),
    Kept,
}

struct Held {
    line: String,
    #[cfg_attr(windows, expect(dead_code, reason = "read only where a connection can be half closed"))]
    lines: Lines<BufReader<Reader>>,
    writer: Writer,
}

impl Held {
    /// Returns only once the daemon has read the whole message and closed the connection. Windows closes no pipe by
    /// halves, so there the daemon reads it from the pipe closed as this returns.
    async fn release(mut self) {
        self.writer.write_all(format!("{}\n", self.line).as_bytes()).await.unwrap();
        #[cfg(unix)]
        {
            self.writer.shutdown().await.unwrap();
            while let Ok(Some(_)) = self.lines.next_line().await {}
        }
    }
}

impl Relay {
    fn new(places: &Places) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        let path = places.directory.socket("relay.sock");
        let (telling, told) = mpsc::unbounded_channel();
        let next = Arc::new(Mutex::new(Next::Carry));
        let sent = Sent::default();
        let mut relay = Self { runtime, path, daemon: places.socket(), carrying: None, next, told, telling, sent };
        relay.mend();
        relay
    }

    fn mend(&mut self) {
        let listener = self.runtime.block_on(async { LocalSocket::bind(&self.path) }).unwrap();
        let (daemon, next, telling, sent) =
            (self.daemon.clone(), self.next.clone(), self.telling.clone(), self.sent.clone());
        self.carrying = Some(self.runtime.spawn(async move {
            // Dropped with the task, which ends every connection carried.
            let mut connections = JoinSet::new();
            while let Ok(near) = listener.accept().await {
                connections.spawn(carry(near, daemon.clone(), next.clone(), telling.clone(), sent.clone()));
            }
        }));
    }

    /// The far end of a held connection stays open.
    fn cut(&mut self) {
        if let Some(carrying) = self.carrying.take() {
            carrying.abort();
            let _ = self.runtime.block_on(carrying);
        }
    }

    fn then(&self, next: Next) {
        *self.next.lock().unwrap() = next;
    }

    fn told(&mut self) -> Told {
        let told = self.runtime.block_on(async { tokio::time::timeout(WAIT, self.told.recv()).await });
        told.expect("the interface sent no message through the relay").unwrap()
    }

    fn held(&mut self) -> Held {
        match self.told() {
            Told::Held(held) => held,
            Told::Kept => panic!("the relay carried a message it was to hold"),
        }
    }

    fn sent(&self, text: &str) -> usize {
        self.sent.lock().unwrap().iter().filter(|sent| *sent == text).count()
    }

    fn kept(&mut self) {
        assert!(matches!(self.told(), Told::Kept), "the relay held a message it was to muffle");
    }
}

enum Carried {
    Line(String),
    Hold(String),
}

async fn carry(
    near: impl AsyncRead + AsyncWrite,
    daemon: PathBuf,
    next: Arc<Mutex<Next>>,
    telling: mpsc::UnboundedSender<Told>,
    sent: Sent,
) {
    let Ok(far) = connect(&daemon).await else { return };
    let ((near_reader, mut near_writer), (far_reader, mut far_writer)) = (tokio::io::split(near), split(far));
    let (mut near_lines, mut far_lines) = (BufReader::new(near_reader).lines(), BufReader::new(far_reader).lines());
    let mut muffled = false;
    loop {
        let carried = tokio::select! {
            line = near_lines.next_line() => {
                let Ok(Some(line)) = line else { return };
                let next = match decode::<ClientLine>(&line).map(|line| line.message) {
                    Ok(ClientMessage::Send(request::Send { text, .. })) => {
                        sent.lock().unwrap().push(text);
                        std::mem::replace(&mut *next.lock().unwrap(), Next::Carry)
                    }
                    _ => Next::Carry,
                };
                muffled |= next == Next::Muffle;
                match next {
                    Next::Hold => Carried::Hold(line),
                    _ => Carried::Line(line),
                }
            }
            line = far_lines.next_line() => {
                let Ok(Some(line)) = line else { return };
                if muffled {
                    let said = decode::<DaemonLine>(&line);
                    if let Ok(DaemonLine::Stream { line, .. }) = said
                        && let Ok(Streamed::Item(ThreadUpdate::Event { event: ThreadEvent::MessageWaiting { .. } })) =
                            line.read::<ThreadUpdate, ()>()
                    {
                        let _ = telling.send(Told::Kept);
                    }
                    continue;
                }
                if near_writer.write_all(format!("{line}\n").as_bytes()).await.is_err() {
                    return;
                }
                continue;
            }
        };
        match carried {
            Carried::Line(line) => {
                if far_writer.write_all(format!("{line}\n").as_bytes()).await.is_err() {
                    return;
                }
            }
            Carried::Hold(line) => {
                let _ = telling.send(Told::Held(Held { line, lines: far_lines, writer: far_writer }));
                // Held open, carrying nothing, as a stopped link is until the interface notices.
                let _open = (near_lines, near_writer);
                return std::future::pending().await;
            }
        }
    }
}

struct Client {
    lines: Lines<BufReader<Reader>>,
    writer: Writer,
    asked: u64,
    /// The thread each stream opened is of.
    threads: HashMap<RequestId, ThreadId>,
}

impl Client {
    async fn join(places: &Places) -> Self {
        let (reader, mut writer) = split(connect(&places.socket()).await.unwrap());
        let mut lines = BufReader::new(reader).lines();
        // Offering nothing, so that every line comes whole.
        writer.write_all(&encode(&Hello { capabilities: Vec::new(), ..Hello::current() })).await.unwrap();
        lines.next_line().await.unwrap().unwrap();
        Self { lines, writer, asked: 0, threads: HashMap::new() }
    }

    async fn send(&mut self, message: impl Into<ClientMessage>) -> RequestId {
        self.asked += 1;
        let id = RequestId(self.asked);
        self.writer.write_all(&encode(&ClientLine { id, message: message.into() })).await.unwrap();
        id
    }

    async fn line(&mut self) -> DaemonLine {
        decode(&self.lines.next_line().await.unwrap().unwrap()).unwrap()
    }

    /// What the daemon replies, past every line before it.
    async fn call<C: Call>(&mut self, asked: C) -> Result<C::Reply, Failure> {
        let id = self.send(asked).await;
        loop {
            if let DaemonLine::Reply(replied) = self.line().await
                && replied.request == id
            {
                return replied.read();
            }
        }
    }

    /// The workspace, read whole from its stream, past every line before it.
    async fn workspace(&mut self) -> Workspace {
        let stream = self.send(request::Workspace::default()).await;
        loop {
            if let DaemonLine::Stream { stream: of, line } = self.line().await
                && of == stream
                && let Ok(Streamed::Item(WorkspaceUpdate::Snapshot { workspace })) = line.read::<WorkspaceUpdate, ()>()
            {
                return *workspace;
            }
        }
    }

    async fn start(&mut self, places: &Places) -> Thread {
        let send_id = SendId::new().unwrap();
        let start = request::Start {
            agent: Some("test".to_owned()),
            selection: None,
            folder: places.folder(),
            worktree: None,
            first: None,
            send_id,
        };
        self.opened(start).await.unwrap_or_else(|refused| panic!("the daemon did not start the thread: {refused:?}"))
    }

    /// The thread whose stream the request opens, past every line before it.
    async fn opened<S: Subscription<Item = ThreadUpdate>>(&mut self, asked: S) -> Result<Thread, Failure> {
        let id = self.send(asked).await;
        loop {
            match self.line().await {
                DaemonLine::Reply(replied) if replied.request == id => replied.read::<()>()?,
                DaemonLine::Stream { stream, line } if stream == id => {
                    let Ok(Streamed::Item(ThreadUpdate::Snapshot { thread })) = line.read::<ThreadUpdate, ()>() else {
                        panic!("the thread's stream began with {line:?}")
                    };
                    self.threads.insert(id, thread.id);
                    return Ok(*thread);
                }
                _ => {}
            }
        }
    }

    async fn exchange(&mut self, thread: ThreadId, text: &str) {
        self.send(request::Send {
            agent: None,
            steer: None,
            thread,
            text: text.to_owned(),
            send_id: SendId::new().unwrap(),
            selection: None,
            attachments: Vec::new(),
        })
        .await;
        loop {
            if let DaemonLine::Stream { stream, line } = self.line().await
                && self.threads.get(&stream) == Some(&thread)
                && let Ok(Streamed::Item(ThreadUpdate::Event { event: ThreadEvent::TurnCompleted { .. } })) =
                    line.read::<ThreadUpdate, ()>()
            {
                return;
            }
        }
    }
}

#[test]
fn threads_followed_that_change_while_the_link_is_cut_show_what_happened_once_it_is_back() {
    let places = Places::new();
    let daemon = Daemon::start(&places);
    let mut relay = Relay::new(&places);
    let mut client = daemon.runtime.block_on(Client::join(&places));
    let (shown, other) = daemon.runtime.block_on(async {
        let (shown, other) = (client.start(&places).await, client.start(&places).await);
        client.exchange(shown.id, "Shown question").await;
        client.exchange(other.id, "Other question").await;
        (shown.id, other.id)
    });
    let interface = Interface::thread(relay.path.clone(), shown);
    interface.opened("Shown question", 1);
    // The list shows the newest first, so the other thread is above the one shown.
    interface.list(&["Shown question", "Other question"]);
    interface.app.press("up");
    interface.app.press("enter");
    interface.opened("Other question", 1);
    // What is typed for it keeps it followed once it no longer shows.
    interface.app.type_text("Typed for later");
    interface.list(&["Shown question", "Other question"]);
    interface.app.press("down");
    interface.app.press("enter");
    interface.opened("Shown question", 1);
    relay.cut();
    interface.stands("reconnecting", 1);
    daemon.runtime.block_on(async {
        client.exchange(shown, "Shown meanwhile").await;
        client.exchange(other, "Other meanwhile").await;
    });
    interface.list(&["Shown question", "Other question"]);
    interface.app.press("up");
    interface.app.press("enter");
    let at_once = interface.once("the other thread from the copy held", |frame| {
        rows(frame).first().is_some_and(|bar| bar.starts_with("Other question"))
    });
    relay.mend();
    let other_back = interface.once("the other thread caught up", |frame| {
        count(frame, "Other meanwhile") == 1 && count(frame, REPLY_ENDS) == 2 && says(frame, "idle")
    });
    interface.list(&["Shown question", "Other question"]);
    interface.app.press("down");
    interface.app.press("enter");
    let shown_back = interface.once("the thread shown caught up", |frame| {
        count(frame, "Shown meanwhile") == 1 && count(frame, REPLY_ENDS) == 2 && says(frame, "idle")
    });
    drop(interface);
    daemon.stop();

    assert!(says(&at_once, "reconnecting"), "{at_once}");
    assert_eq!(count(&at_once, "Other question"), 2, "the bar and the message:\n{at_once}");
    assert_eq!(count(&at_once, REPLY_ENDS), 1, "{at_once}");
    assert!(!at_once.contains("meanwhile"), "{at_once}");
    assert!(rows(&other_back)[0].starts_with("Other question"), "{other_back}");
    assert_eq!(count(&other_back, REPLY_STARTS), 2, "{other_back}");
    assert!(rows(&shown_back)[0].starts_with("Shown question"), "{shown_back}");
    assert_eq!(count(&shown_back, REPLY_STARTS), 2, "{shown_back}");
    assert!(!shown_back.contains("Other meanwhile"), "{shown_back}");
}

#[test]
fn a_message_the_daemon_read_and_never_kept_is_sent_again_to_the_daemon_that_comes_back_and_taken_once() {
    let (places, given) = (Places::new(), Given::default());
    let daemon = Daemon::noting(&places, &given);
    let mut relay = Relay::new(&places);
    let interface = Interface::after_one_exchange(&places, &relay);
    relay.then(Next::Hold);
    interface.send("Read, never kept");
    let held = relay.held();
    daemon.close_store();
    relay.runtime.block_on(held.release());
    relay.cut();
    interface.stands("reconnecting", 1);
    daemon.stop();
    let daemon = Daemon::noting(&places, &given);
    relay.mend();
    let back = interface.stands("idle", 2);
    drop(interface);
    daemon.stop();

    assert_eq!(*given.lock().unwrap(), ["First question", "Read, never kept"]);
    assert_eq!(count(&back, "Read, never kept"), 1, "{back}");
}

#[test]
fn a_message_the_daemon_kept_whose_word_the_link_lost_shows_once_and_is_not_sent_again() {
    let (places, given) = (Places::new(), Given::default());
    let daemon = Daemon::noting(&places, &given);
    let mut relay = Relay::new(&places);
    let interface = Interface::after_one_exchange(&places, &relay);
    relay.then(Next::Muffle);
    interface.send("Kept, never heard");
    relay.kept();
    relay.cut();
    interface.stands("reconnecting", 1);
    relay.mend();
    let back = interface.stands("idle", 2);
    interface.send("After it");
    interface.stands("idle", 3);
    drop(interface);
    daemon.stop();

    assert_eq!(*given.lock().unwrap(), ["First question", "Kept, never heard", "After it"]);
    assert_eq!(relay.sent("Kept, never heard"), 1, "the message the daemon kept was sent again");
    assert_eq!(count(&back, "Kept, never heard"), 1, "{back}");
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StopsAt {
    Unread,
    Kept,
    Handed,
    TakenUp,
}

const STOPPED_ON: &str = "Sent as it stopped";

struct Holding {
    noting: Noting,
    at: StopsAt,
    reached: std::sync::mpsc::Sender<()>,
}

impl Agent for Holding {
    fn run_turn<'a>(&'a mut self, start: lithiumd::TurnStart<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
        if start != lithiumd::TurnStart::Message(STOPPED_ON) {
            return self.noting.run_turn(start, turn);
        }
        Box::pin(async move {
            if self.at != StopsAt::Kept {
                self.noting.hand_over(start, turn)?;
            }
            if self.at == StopsAt::TakenUp {
                turn.taken_up();
            }
            let _ = self.reached.send(());
            std::future::pending().await
        })
    }
}

#[test]
fn a_message_sent_as_the_daemon_stops_is_taken_once_by_the_daemon_that_comes_back() {
    for at in [StopsAt::Unread, StopsAt::Kept, StopsAt::Handed, StopsAt::TakenUp] {
        let (places, given) = (Places::new(), Given::default());
        let (reached, reaches) = std::sync::mpsc::channel();
        let daemon = Daemon::holding(&places, &given, at, reached);
        let mut relay = Relay::new(&places);
        let interface = Interface::after_one_exchange(&places, &relay);
        relay.then(if at == StopsAt::Unread { Next::Hold } else { Next::Muffle });
        interface.send(STOPPED_ON);
        if at == StopsAt::Unread {
            drop(relay.held());
        } else {
            relay.kept();
            reaches.recv_timeout(WAIT).expect("the agent never held the message");
        }
        daemon.stop();
        relay.cut();
        interface.stands("reconnecting", 1);
        let daemon = Daemon::noting(&places, &given);
        relay.mend();
        let ended = if matches!(at, StopsAt::Unread | StopsAt::Kept) { "idle" } else { "failed" };
        let back = interface.once("the thread caught up", |frame| {
            count(frame, STOPPED_ON) == 1 && says(frame, ended) && !frame.contains("Catching up")
        });
        interface.send("After it");
        let after = interface.once("the message after it answered", |frame| {
            says(frame, "idle") && given.lock().unwrap().last().is_some_and(|last| last == "After it")
        });
        drop(interface);
        daemon.stop();

        let case = format!("stopped at: {at:?}");
        assert_eq!(*given.lock().unwrap(), ["First question", STOPPED_ON, "After it"], "{case}");
        assert_eq!(relay.sent(STOPPED_ON), if at == StopsAt::Unread { 2 } else { 1 }, "{case}");
        assert_eq!(count(&back, STOPPED_ON), 1, "{case}\n{back}");
        assert_eq!(count(&after, STOPPED_ON), 1, "{case}\n{after}");
    }
}

/// Speaks a newer protocol than the interface, as the daemon an update started does.
fn updated_daemon(runtime: &Runtime, socket: &Path) {
    let listener = runtime.block_on(async { LocalSocket::bind(socket) }).unwrap();
    runtime.spawn(async move {
        while let Ok(mut stream) = listener.accept().await {
            let _ =
                stream.write_all(&encode(&Hello { protocol: PROTOCOL_VERSION + 1, capabilities: Vec::new() })).await;
            // Held open, as a daemon holds a connection whose hello it refuses until the client closes it.
            tokio::spawn(async move {
                let mut ignored = Vec::new();
                let _ = tokio::io::AsyncReadExt::read_to_end(&mut stream, &mut ignored).await;
            });
        }
    });
}

#[test]
fn the_interface_that_takes_over_after_an_update_has_what_was_typed_and_sends_once_what_was_not_taken() {
    for next in [Next::Hold, Next::Muffle] {
        let (places, given) = (Places::new(), Given::default());
        let daemon = Daemon::noting(&places, &given);
        let mut relay = Relay::new(&places);
        let state = places.directory.0.join("state");
        std::fs::create_dir_all(&state).unwrap();
        // Preferences already kept, as an installation being updated has, leave no first-run setup owed.
        std::fs::write(state.join("interface.json"), "{}").unwrap();
        let interface = Interface::built(relay.path.clone(), crate::Interface::in_state(&state), |_, _| {
            (StartPage::New { agent: Some("test".to_owned()), folder: places.folder() }, None)
        });
        let left = Rc::new(RefCell::new(None));
        interface.app.on_message(|cx, _: &Wanted| cx.app().proxy().send(Found(Ok("lithium".into()))).unwrap());
        interface.app.on_message({
            let left = left.clone();
            move |_, replace: &Replace| *left.borrow_mut() = Some(replace.left.clone())
        });
        interface.send("First question");
        interface.stands("idle", 1);
        relay.then(next);
        interface.send(STOPPED_ON);
        match next {
            Next::Hold => drop(relay.held()),
            _ => relay.kept(),
        }
        interface.app.type_text("Typed after it");
        relay.cut();
        let updated = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        updated_daemon(&updated, &relay.path);
        assert!(interface.app.wait_until(WAIT, || left.borrow().is_some()), "{}", interface.app.render().text());
        drop(interface);

        let interface = Interface::built(places.socket(), crate::Interface::kept_nowhere(), |runtime, link| {
            let mut left = Left::read(left.take().unwrap()).unwrap();
            let nowhere = crate::Interface::kept_nowhere();
            let (path, here) = (places.socket(), Machines::here_only());
            let page = crate::page_left(runtime, &path, &here, &nowhere, link, &mut Vec::new(), &mut left);
            (page.unwrap().1, Some(left))
        });
        let shown = interface.once("the message answered once", |frame| {
            count(frame, STOPPED_ON) == 1 && count(frame, REPLY_ENDS) == 2 && says(frame, "idle")
        });
        drop(interface);
        daemon.stop();

        assert_eq!(*given.lock().unwrap(), ["First question", STOPPED_ON], "{next:?}");
        assert!(boxed(&shown).contains("Typed after it"), "{next:?}\n{shown}");
    }
}

#[test]
fn a_threads_terminal_outlives_the_interface_and_shows_again_once_it_is_back() {
    let places = Places::new();
    let daemon = Daemon::start(&places);
    let interface = Interface::new_thread(&places);
    interface.send("First question");
    interface.stands("idle", 1);
    interface.open_terminal();
    interface.once("the shell's prompt", |frame| rows(frame).iter().any(|row| row == "$"));
    let pwd = if cfg!(windows) { "pwd -W" } else { "pwd" };
    interface
        .app
        .type_text(&format!("echo \"in $({pwd}).\"; while [ ! -e go ]; do sleep 0.01; done; echo later.; : > wrote"));
    interface.app.press("enter");
    let ran = format!("in {}.", lithium_testing::slashed(&places.folder()));
    interface.once("the command's output", |frame| rows(frame).contains(&ran));
    let thread = ThreadId(1);
    drop(interface);
    let folder = places.directory.0.join("folder");
    std::fs::write(folder.join("go"), "").unwrap();
    let waited = std::time::Instant::now();
    while !folder.join("wrote").exists() {
        assert!(waited.elapsed() < WAIT, "the shell wrote nothing once the interface had left");
        std::thread::sleep(Duration::from_millis(10));
    }

    let interface = Interface::thread(places.socket(), thread);
    let back =
        interface.once("the thread", |frame| rows(frame).first().is_some_and(|bar| bar.ends_with("terminal open")));
    interface.open_terminal();
    let shown = interface.once("the terminal", |frame| rows(frame).iter().any(|row| row == "later."));
    interface.app.type_text("exit");
    interface.app.press("enter");
    let ended = interface.once("the shell exited", |frame| frame.contains("shell exited"));
    crate::testing::shortcut(&interface.app, "v t");
    let after = interface.once("the thread", |frame| says(frame, "idle"));
    daemon.stop();

    assert!(rows(&back)[0].starts_with("First question · "), "{back}");
    assert!(rows(&shown).contains(&ran), "what the shell wrote before is gone:\n{shown}");
    assert!(rows(&ended).iter().any(|row| row == "$ exit"), "{ended}");
    assert!(
        !rows(&after)[0].contains("terminal"),
        "the thread says its terminal is open once its shell exited:\n{after}"
    );
}

fn showing_a_terminal(places: &Places, socket: PathBuf) -> Interface {
    let start = || StartPage::New { agent: Some("test".to_owned()), folder: places.folder() };
    let interface = Interface::showing(socket, |_, _| start());
    interface.send("First question");
    interface.stands("idle", 1);
    interface.open_terminal();
    interface.once("the shell's prompt", |frame| rows(frame).iter().any(|row| row == "$"));
    interface.app.type_text("echo drawn.");
    interface.app.press("enter");
    interface.once("the shell's output", |frame| rows(frame).iter().any(|row| row == "drawn."));
    interface
}

fn runs_a_terminal(daemon: &Daemon, places: &Places, thread: ThreadId) -> bool {
    daemon.runtime.block_on(async {
        let mut client = Client::join(places).await;
        let opened = client.opened(request::Open { thread, held: None }).await;
        !opened.unwrap_or_else(|refused| panic!("the daemon did not open the thread: {refused:?}")).terminals.is_empty()
    })
}

/// The link is cut first: a daemon that stops with its connections open may tell the interface the terminal ended while
/// the link is still up.
#[test]
fn a_terminal_shown_as_its_daemon_restarts_keeps_what_it_drew_and_starts_no_shell() {
    let places = Places::new();
    let daemon = Daemon::start(&places);
    let mut relay = Relay::new(&places);
    let interface = showing_a_terminal(&places, relay.path.clone());

    relay.cut();
    interface.once("the link down", |frame| frame.contains("reconnecting"));
    daemon.stop();
    let daemon = Daemon::start(&places);
    relay.mend();
    let ended = interface.once("the terminal ended", |frame| frame.contains("ended while disconnected"));
    interface.app.type_text("echo typed.");
    interface.app.press("enter");
    std::thread::sleep(Duration::from_millis(200));
    let after = settled(&interface.app);
    let running = runs_a_terminal(&daemon, &places, ThreadId(1));
    drop(interface);
    daemon.stop();

    assert!(rows(&ended).iter().any(|row| row == "drawn."), "what the terminal drew is gone:\n{ended}");
    assert_eq!(rows(&after), rows(&ended), "the ended terminal took what was typed");
    assert!(!running, "the interface started a shell as it reconnected");
}

#[test]
fn a_terminal_shown_goes_with_its_thread_when_another_interface_deletes_it() {
    let places = Places::new();
    let daemon = Daemon::start(&places);
    let interface = showing_a_terminal(&places, places.socket());

    let deleted = daemon.runtime.block_on(async {
        let mut client = Client::join(&places).await;
        client.call(request::Delete { thread: ThreadId(1), remove_worktree: false }).await
    });
    let gone = interface.once("the thread let go", |frame| frame.contains("this conversation was deleted"));
    let listed = daemon.runtime.block_on(async { Client::join(&places).await.workspace().await });
    drop(interface);
    daemon.stop();

    assert_eq!(deleted, Ok(Deleted::default()));
    assert!(!rows(&gone)[0].starts_with("terminal"), "the terminal stayed:\n{gone}");
    assert!(!rows(&gone)[0].contains("reconnecting"), "the interface lost its link:\n{gone}");
    assert!(listed.threads.is_empty(), "the thread is still listed");
}
