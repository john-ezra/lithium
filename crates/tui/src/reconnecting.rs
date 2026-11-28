//! The interface over its real link to a real daemon, as the program runs them: tests that stop the daemon under a
//! running interface and start it again, idle and in the middle of a turn, that cut the link while the daemon runs on
//! and threads the interface follows change, that cut it at each point of a message's way to the daemon and back, and
//! that put a daemon of another protocol where the interface reconnects.

use crate::link::{LONGEST_WAIT, Link};
use crate::screen::{DELIVERED_AFTER_ALL, DELIVERED_AS_FIRST_SENT, Start};
use crate::testing::{TestDirectory, in_order, rows, settled};
use nullcode_protocol::{
    ClientMessage, DaemonMessage, Hello, ItemKind, PROTOCOL_VERSION, SendId, Thread, ThreadEvent, ThreadId, decode,
    encode,
};
use nullcoded::{
    Agent, Agents, FromUser, Git, LocalSocket, Store, Terminals, TestAgent, Turn, TurnFailed, TurnFuture, serve,
};
use opentui::testing::TestApp;
use std::convert::Infallible;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{UnixListener, UnixStream};
use tokio::runtime::Runtime;
use tokio::sync::mpsc;
use tokio::task::{JoinHandle, JoinSet};

/// The longest a test waits for the interface to show what it waits for.
const WAIT: Duration = Duration::from_secs(20);

/// How long the test agent waits before each piece of its reply: long enough that a turn can be stopped in the middle.
const PIECE: Duration = Duration::from_millis(25);

/// The end of the test agent's reply, which shows once the whole of it has.
const REPLY_ENDS: &str = "arrives.";

/// The start of the test agent's reply, which shows once for each reply, whole or cut off.
const REPLY_STARTS: &str = "Hello from the";

/// A directory of its own for one test, with the daemon's socket, its state, and a folder for its threads.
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
        self.directory.socket("nullcoded.sock")
    }

    fn state(&self) -> PathBuf {
        self.directory.0.join("state")
    }

    /// The terminals the daemon opens, whose shell is `sh` at home here, so that it reads no one's start-up files and
    /// keeps any history here.
    fn terminals(&self) -> Terminals {
        let home = self.directory.0.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let home = format!("HOME={}", home.display());
        Terminals::with_shell(["/usr/bin/env", &home, "ENV=", "HISTFILE=/dev/null", "PS1=$ ", "/bin/sh"])
    }

    /// The folder the threads work in, as the daemon names it, with every link in its path resolved.
    fn folder(&self) -> String {
        let folder = std::fs::canonicalize(self.directory.0.join("folder")).unwrap();
        folder.into_os_string().into_string().unwrap()
    }
}

/// An agent that begins its reply as the test agent does and then waits, however long, until it is interrupted or its
/// daemon stops: a turn that is still running whenever a test stops the daemon, however slow the machine.
struct Stalls;

impl Agent for Stalls {
    fn run_turn<'a>(&'a mut self, _start: nullcoded::Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
        Box::pin(async move {
            let reply = turn.start_item(ItemKind::AssistantText, "");
            turn.append(&reply, &format!("{REPLY_STARTS} agent that stalls, "));
            while !matches!(turn.from_user().await, FromUser::Interrupt) {}
            Ok(())
        })
    }
}

/// What the agents of a test's daemons were given to answer, in order, across every daemon the test starts.
type Given = Arc<Mutex<Vec<String>>>;

/// The test agent, noting in `given` each message it is given to answer, at the moment a provider gives its program a
/// message: once the daemon has recorded that it is handing the message over. A daemon that stops before then has
/// given the agent nothing, and the one that comes back gives it the message; one that stops after never gives it again.
struct Noting {
    agent: TestAgent,
    given: Given,
}

impl Noting {
    /// Hands the message `start` names to the program the agent stands for, as a provider does, noting it once the
    /// daemon has recorded the handing over.
    fn hand_over(&self, start: nullcoded::Start<'_>, turn: &mut Turn) -> Result<(), TurnFailed> {
        turn.handing_over()?;
        if let nullcoded::Start::Message(text) = start {
            self.given.lock().unwrap().push(text.to_owned());
        }
        Ok(())
    }
}

impl Agent for Noting {
    fn run_turn<'a>(&'a mut self, start: nullcoded::Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
        Box::pin(async move {
            self.hand_over(start, turn)?;
            self.agent.run_turn(start, turn).await
        })
    }
}

/// A daemon serving the test agent at the places' socket, in a runtime of its own, so that stopping it ends
/// everything it started, its connections among them, as the end of its process would.
struct Daemon {
    runtime: Runtime,
    store: Store,
    git: Git,
    terminals: Terminals,
    serving: JoinHandle<io::Result<Infallible>>,
}

impl Daemon {
    fn start(places: &Places) -> Self {
        Self::of(places, || Box::new(TestAgent::new(PIECE)))
    }

    /// A daemon whose test agent notes in `given` what it is given.
    fn noting(places: &Places, given: &Given) -> Self {
        let given = given.clone();
        Self::of(places, move || Box::new(Noting { agent: TestAgent::new(PIECE), given: given.clone() }))
    }

    /// A daemon whose test agent notes in `given` what it is given, and holds [`STOPPED_ON`] where `at` says, telling
    /// `reached` once it does.
    fn holding(places: &Places, given: &Given, at: StopsAt, reached: std::sync::mpsc::Sender<()>) -> Self {
        let given = given.clone();
        Self::of(places, move || {
            let noting = Noting { agent: TestAgent::new(PIECE), given: given.clone() };
            Box::new(Holding { noting, at, reached: reached.clone() })
        })
    }

    /// A daemon whose test agent notes in `given` what it is given, on a store of its own rather than the places'
    /// state, as a daemon that comes back on other state is.
    fn noting_elsewhere(places: &Places, given: &Given) -> Self {
        let given = given.clone();
        let agent = move || Box::new(Noting { agent: TestAgent::new(PIECE), given: given.clone() }) as Box<dyn Agent>;
        Self::on(places, &places.directory.0.join("other state"), agent)
    }

    /// A daemon whose test agent is the one `agent` makes.
    fn of(places: &Places, agent: impl Fn() -> Box<dyn Agent> + Send + Sync + 'static) -> Self {
        Self::on(places, &places.state(), agent)
    }

    /// A daemon on the store at `state` whose test agent is the one `agent` makes.
    fn on(places: &Places, state: &Path, agent: impl Fn() -> Box<dyn Agent> + Send + Sync + 'static) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let store = Store::open(state).unwrap();
        let socket = runtime.block_on(async { LocalSocket::bind(&places.socket()) }).unwrap();
        let agents = Agents::new().register("test", move |_, _| agent());
        // Git with no settings of the user's, as the daemon's tests run it.
        let git = Git::with_settings("/dev/null");
        let terminals = places.terminals();
        let serving = runtime.spawn(serve(socket, store.clone(), agents, git.clone(), terminals.clone(), Vec::new()));
        Self { runtime, store, git, terminals, serving }
    }

    /// Closes the daemon's store, as a daemon that is stopping does first: it reads its clients' lines still, and keeps
    /// nothing of them.
    fn close_store(&self) {
        self.store.close();
    }

    /// Stops the daemon as a signal does: it stops serving, which removes its socket, closes its store, so the disk
    /// has what it held, and ends what it runs of Git and its terminals; then everything it started ends with its
    /// runtime, its connections among them.
    fn stop(self) {
        self.serving.abort();
        let _ = self.runtime.block_on(self.serving);
        self.store.close();
        self.runtime.block_on(async { tokio::join!(self.git.stop(), self.terminals.stop()) });
    }
}

/// The interface, 100 by 60, over its link to the daemon at `socket`, which a runtime of its own carries, as the
/// program's does.
struct Interface {
    app: TestApp,
    _runtime: Runtime,
}

impl Interface {
    /// The interface showing a new thread on the test agent in the places' folder.
    fn new_thread(places: &Places) -> Self {
        Self::new_thread_at(places, places.socket())
    }

    /// The interface showing a new thread on the test agent in the places' folder, over its link to `socket`.
    fn new_thread_at(places: &Places, socket: PathBuf) -> Self {
        Self::showing(socket, |_, _| Start::New { agent: Some("test".to_owned()), folder: places.folder() })
    }

    /// The interface showing a new thread on the test agent in the places' folder, over `relay`, which has been sent
    /// its first message, "First question", and answered it.
    fn after_one_exchange(places: &Places, relay: &Relay) -> Self {
        let interface = Self::new_thread_at(places, relay.path.clone());
        interface.send("First question");
        interface.stands("idle", 1);
        interface
    }

    /// The interface showing the daemon's thread `thread`, opened as the program opens one it is asked for.
    fn thread(socket: PathBuf, thread: ThreadId) -> Self {
        Self::showing(socket, |runtime, link| Start::Thread(Box::new(runtime.block_on(link.open(thread)).unwrap())))
    }

    fn showing(socket: PathBuf, start: impl FnOnce(&Runtime, &mut Link) -> Start) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        let entered = runtime.enter();
        let mut link = runtime.block_on(Link::connect(&socket)).unwrap();
        let start = start(&runtime, &mut link);
        let app = TestApp::new(100, 60);
        crate::show(&app, link, socket, start, None);
        drop(entered);
        Self { app, _runtime: runtime }
    }

    /// The frame once `holds` holds of it, which the test waits for as long as the daemon could need.
    fn once(&self, what: &str, holds: impl Fn(&str) -> bool) -> String {
        let mut frame = String::new();
        let held = self.app.wait_until(WAIT, || {
            frame = self.app.render().text();
            holds(&frame)
        });
        assert!(held, "the interface never showed {what}:\n{frame}");
        frame
    }

    /// The frame once its bar says `state`, where the thread or the link stands, `ended` replies have ended, and the
    /// interface is not catching up.
    fn stands(&self, state: &str, ended: usize) -> String {
        self.once(&format!("the bar saying {state:?} after {ended} replies"), |frame| {
            says(frame, state) && count(frame, REPLY_ENDS) == ended && !frame.contains("Catching up")
        })
    }

    /// The frame once it shows the thread named `title`, idle after `ended` replies, which only that thread's own
    /// page does once the daemon has opened it.
    fn opened(&self, title: &str, ended: usize) -> String {
        self.once(&format!("the thread {title:?} idle after {ended} replies"), |frame| {
            rows(frame).first().is_some_and(|bar| bar.starts_with(title))
                && says(frame, "idle")
                && count(frame, REPLY_ENDS) == ended
                && !frame.contains("Catching up")
        })
    }

    /// Shows the list, and the frame once it lists every one of `titles`.
    fn list(&self, titles: &[&str]) -> String {
        self.app.press("ctrl+t");
        self.once(&format!("the list of {titles:?}"), |frame| {
            rows(frame).first().is_some_and(|bar| bar.starts_with("Threads"))
                && titles.iter().all(|title| frame.contains(title))
        })
    }

    fn send(&self, text: &str) {
        self.app.type_text(text);
        self.app.press("enter");
    }
}

/// How many times `text` shows in `frame`.
fn count(frame: &str, text: &str) -> usize {
    frame.matches(text).count()
}

/// Whether the bar of `frame` says `state` where the thread or the link stands: its last word, which the bar keeps
/// whole however little room the rest leaves, as a long folder leaves the agent's name none.
fn says(frame: &str, state: &str) -> bool {
    rows(frame).first().is_some_and(|bar| bar.rsplit(' ').next() == Some(state))
}

/// While the link is down the interface stays up and says it is reconnecting, sends nothing, and keeps what is typed
/// in its box; once the daemon is back it is caught up, with nothing shown twice, and what was typed can be sent.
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
    assert!(held.contains("│ Second question"), "what was typed left the box:\n{held}");
    assert_eq!(count(&caught_up, REPLY_STARTS), 1, "{caught_up}");
    assert!(!caught_up.contains("No link"), "{caught_up}");
    assert!(caught_up.contains("│ Second question"), "what was typed left the box:\n{caught_up}");
    assert_eq!(count(&answered, "First question"), 2, "the title and the message:\n{answered}");
    assert_eq!(count(&answered, "Second question"), 1, "{answered}");
}

/// A turn the daemon is stopped in the middle of shows, once it is back, as the daemon ended it, and only once.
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

/// A link between the interface and the daemon that the test can cut and mend while the daemon runs, as the network
/// between two machines can drop: it listens at its own socket and carries each connection to the daemon's, line by
/// line, and does with the next message the interface sends what the test asked of it.
struct Relay {
    runtime: Runtime,
    path: PathBuf,
    daemon: PathBuf,
    carrying: Option<JoinHandle<()>>,
    next: Arc<Mutex<Next>>,
    told: mpsc::UnboundedReceiver<Told>,
    telling: mpsc::UnboundedSender<Told>,
    /// The text of every message the interface sent through the relay, in order, whatever the relay did with it.
    sent: Sent,
}

/// The text of every message an interface sent through a relay.
type Sent = Arc<Mutex<Vec<String>>>;

/// What the relay does with the next message the interface sends through it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Next {
    /// Carries it, as everything else.
    Carry,
    /// Keeps it from the daemon, which reads nothing more of the connection, and hands it to the test with the
    /// connection's far end, carrying nothing more either way.
    Hold,
    /// Carries it, and keeps from the interface everything the daemon sends on the connection from then on, telling
    /// the test once the daemon says the message waits, which it says once it has kept it.
    Muffle,
    /// Keeps it from the daemon, and answers the interface as a daemon that could not keep it does, as one whose disk
    /// is full: the one write of the message that fails.
    Refuse,
}

/// Why the relay says the daemon could not keep a message it refuses.
const REFUSED: &str = "the disk is full";

/// What the relay tells the test of the message it was asked to do something with.
enum Told {
    Held(Held),
    /// The daemon has kept the message, and the interface has not heard of it.
    Kept,
}

/// A message kept from the daemon, and the end of the connection it was on that reaches the daemon, still open.
struct Held {
    line: String,
    lines: Lines<BufReader<OwnedReadHalf>>,
    writer: OwnedWriteHalf,
}

impl Held {
    /// Writes the message to the daemon on the connection it was on, at last, ends that connection, and returns once
    /// the daemon has read the whole of it and closed it.
    async fn release(mut self) {
        self.writer.write_all(format!("{}\n", self.line).as_bytes()).await.unwrap();
        self.writer.shutdown().await.unwrap();
        while let Ok(Some(_)) = self.lines.next_line().await {}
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

    /// Listens again, and carries each connection to the daemon.
    fn mend(&mut self) {
        let listener = self.runtime.block_on(async { UnixListener::bind(&self.path) }).unwrap();
        let (daemon, next, telling, sent) =
            (self.daemon.clone(), self.next.clone(), self.telling.clone(), self.sent.clone());
        self.carrying = Some(self.runtime.spawn(async move {
            // Dropped with the task, which ends every connection carried.
            let mut connections = JoinSet::new();
            while let Ok((near, _)) = listener.accept().await {
                connections.spawn(carry(near, daemon.clone(), next.clone(), telling.clone(), sent.clone()));
            }
        }));
    }

    /// Ends every connection carried, but for the far end of one held, and listens no more.
    fn cut(&mut self) {
        if let Some(carrying) = self.carrying.take() {
            carrying.abort();
            let _ = self.runtime.block_on(carrying);
        }
        std::fs::remove_file(&self.path).unwrap();
    }

    /// Has the relay do `next` with the next message the interface sends.
    fn then(&self, next: Next) {
        *self.next.lock().unwrap() = next;
    }

    /// What the relay tells of the message it was asked to do something with, once it does.
    fn told(&mut self) -> Told {
        let told = self.runtime.block_on(async { tokio::time::timeout(WAIT, self.told.recv()).await });
        told.expect("the interface sent no message through the relay").unwrap()
    }

    /// The message the relay was asked to hold, once it does.
    fn held(&mut self) -> Held {
        match self.told() {
            Told::Held(held) => held,
            Told::Kept => panic!("the relay carried a message it was to hold"),
        }
    }

    /// How many times the interface sent a message of `text` through the relay, whatever the relay did with each.
    fn sent(&self, text: &str) -> usize {
        self.sent.lock().unwrap().iter().filter(|sent| *sent == text).count()
    }

    /// The message the relay was asked to hold, once `interface`, which goes on running meanwhile, sends it, as a
    /// new thread's first message is sent only once the interface has heard the thread started.
    fn held_from(&mut self, interface: &Interface) -> Held {
        let mut told = None;
        interface.app.wait_until(WAIT, || {
            told = self.told.try_recv().ok();
            told.is_some()
        });
        match told.expect("the interface sent no message through the relay") {
            Told::Held(held) => held,
            Told::Kept => panic!("the relay carried a message it was to hold"),
        }
    }

    /// Returns once the daemon has kept the message the relay was asked to muffle.
    fn kept(&mut self) {
        assert!(matches!(self.told(), Told::Kept), "the relay held a message it was to muffle");
    }
}

/// What a relay's connection does with a line the interface sent.
enum Carried {
    Line(String),
    Hold(String),
    /// The message of the thread named so, which the relay answers in the daemon's place.
    Refuse(ThreadId, SendId),
}

/// Carries the connection `near` to the daemon at `daemon`, line by line, doing with the next message sent what
/// `next` says, telling the test of it by `telling`, and noting in `sent` the text of each message sent.
async fn carry(
    near: UnixStream,
    daemon: PathBuf,
    next: Arc<Mutex<Next>>,
    telling: mpsc::UnboundedSender<Told>,
    sent: Sent,
) {
    let Ok(far) = UnixStream::connect(&daemon).await else { return };
    let ((near_reader, mut near_writer), (far_reader, mut far_writer)) = (near.into_split(), far.into_split());
    let (mut near_lines, mut far_lines) = (BufReader::new(near_reader).lines(), BufReader::new(far_reader).lines());
    let mut muffled = false;
    loop {
        let carried = tokio::select! {
            line = near_lines.next_line() => {
                let Ok(Some(line)) = line else { return };
                let sends = match decode::<ClientMessage>(&line) {
                    Ok(ClientMessage::Send { text, thread, send_id, .. }) => {
                        sent.lock().unwrap().push(text);
                        Some((thread, send_id))
                    }
                    _ => None,
                };
                let next = match sends {
                    Some(_) => std::mem::replace(&mut *next.lock().unwrap(), Next::Carry),
                    None => Next::Carry,
                };
                muffled |= next == Next::Muffle;
                match (next, sends) {
                    (Next::Hold, _) => Carried::Hold(line),
                    (Next::Refuse, Some((thread, send_id))) => Carried::Refuse(thread, send_id),
                    _ => Carried::Line(line),
                }
            }
            line = far_lines.next_line() => {
                let Ok(Some(line)) = line else { return };
                if muffled {
                    if let Ok(DaemonMessage::Event { event: ThreadEvent::MessageWaiting { .. }, .. }) = decode(&line) {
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
            Carried::Refuse(thread, send_id) => {
                let refusal = DaemonMessage::NotKept { thread, send_id, reason: REFUSED.to_owned() };
                if near_writer.write_all(&encode(&refusal)).await.is_err() {
                    return;
                }
            }
            Carried::Hold(line) => {
                let _ = telling.send(Told::Held(Held { line, lines: far_lines, writer: far_writer }));
                // Open, carrying nothing, as a link that has stopped is until the interface finds it has, at the cut.
                let _open = (near_lines, near_writer);
                return std::future::pending().await;
            }
        }
    }
}

/// A client of the daemon beside the interface, as another interface would be.
struct Client {
    lines: tokio::io::Lines<BufReader<tokio::net::unix::OwnedReadHalf>>,
    writer: tokio::net::unix::OwnedWriteHalf,
}

impl Client {
    async fn join(places: &Places) -> Self {
        let (reader, mut writer) = UnixStream::connect(places.socket()).await.unwrap().into_split();
        let mut lines = BufReader::new(reader).lines();
        writer.write_all(&encode(&Hello::current())).await.unwrap();
        lines.next_line().await.unwrap().unwrap();
        Self { lines, writer }
    }

    async fn send(&mut self, message: ClientMessage) {
        self.writer.write_all(&encode(&message)).await.unwrap();
    }

    async fn message(&mut self) -> DaemonMessage {
        decode(&self.lines.next_line().await.unwrap().unwrap()).unwrap()
    }

    /// Starts a thread on the test agent in the places' folder and follows it.
    async fn start(&mut self, places: &Places) -> Thread {
        let send_id = SendId::new().unwrap();
        self.send(ClientMessage::Start {
            agent: Some("test".to_owned()),
            folder: places.folder(),
            worktree: None,
            send_id,
        })
        .await;
        match self.message().await {
            DaemonMessage::Opened { thread } => thread,
            other => panic!("the daemon did not start the thread: {other:?}"),
        }
    }

    /// Sends `text` to `thread`, which this connection follows, idle, and waits for the turn that answers it to end.
    async fn exchange(&mut self, thread: ThreadId, text: &str) {
        self.send(ClientMessage::Send {
            thread,
            text: text.to_owned(),
            send_id: SendId::new().unwrap(),
            selection: None,
        })
        .await;
        loop {
            if let DaemonMessage::Event { thread: changed, event: ThreadEvent::TurnCompleted } = self.message().await
                && changed == thread
            {
                return;
            }
        }
    }
}

/// While the link is cut and the daemon runs on, both threads the interface follows change, the one shown and one
/// opened before; the other, chosen while the link is still cut, shows at once from the copy held of it, and once the
/// link is back each shows what happened meanwhile, once.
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
    // Chosen while the link is cut, the other thread can show only from the copy held of it.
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

/// The thread the interface starts first in a test, the daemon's first.
const FIRST: ThreadId = ThreadId(1);

/// A message the daemon never read, as the link it went on dropped, is sent again on the next connection, by the name
/// it was first sent with, and the daemon takes it, once: the agent is given it once, and the conversation shows it
/// once, in its place, with nothing back in the box.
#[test]
fn a_message_the_daemon_never_read_as_the_link_dropped_is_sent_again_and_taken_once() {
    let (places, given) = (Places::new(), Given::default());
    let daemon = Daemon::noting(&places, &given);
    let mut relay = Relay::new(&places);
    let interface = Interface::after_one_exchange(&places, &relay);
    relay.then(Next::Hold);
    interface.send("Lost on the way");
    drop(relay.held());
    relay.cut();
    let down = interface.stands("reconnecting", 1);
    relay.mend();
    let back = interface.stands("idle", 2);
    drop(interface);
    daemon.stop();

    assert!(!down.contains("│ Lost on the way"), "{down}");
    assert_eq!(*given.lock().unwrap(), ["First question", "Lost on the way"]);
    assert_eq!(count(&back, "Lost on the way"), 1, "{back}");
    assert!(!back.contains("│ Lost on the way"), "{back}");
}

/// A message the daemon read and kept nothing of, as a daemon that is stopping does, is sent again to the daemon that
/// comes back, which takes it once.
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

/// A message the daemon kept, whose word the link lost before the interface heard it, is the thread's when the
/// interface catches up, and is not sent again.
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

/// A daemon back on the socket with another store, whose thread of the same number is as empty as the one the
/// interface started, on the same agent and in the same folder, has another thread under that number: the interface
/// knows its own by the start that made it, so it sends that one nothing it has yet to see taken, and keeps what was
/// typed, saying whose it was.
#[test]
fn another_stores_empty_thread_of_the_same_number_is_sent_nothing_meant_for_the_one_started() {
    let (places, given) = (Places::new(), Given::default());
    let daemon = Daemon::noting(&places, &given);
    let mut relay = Relay::new(&places);
    let interface = Interface::new_thread_at(&places, relay.path.clone());
    relay.then(Next::Hold);
    interface.send("Meant for the first");
    drop(relay.held_from(&interface));
    relay.cut();
    interface.stands("reconnecting", 0);
    daemon.stop();
    let daemon = Daemon::noting_elsewhere(&places, &given);
    let elsewhere = daemon.runtime.block_on(async { Client::join(&places).await.start(&places).await });
    relay.mend();
    let came_back = interface.once("the thread caught up or let go", |frame| {
        frame.contains("Kept: what you had typed") || !given.lock().unwrap().is_empty()
    });
    drop(interface);
    daemon.stop();

    assert_eq!(elsewhere.id, FIRST, "the other store's thread has another number");
    assert!(given.lock().unwrap().is_empty(), "the other store's thread was given {:?}", given.lock().unwrap());
    assert_eq!(relay.sent("Meant for the first"), 1, "the message was sent again to the other store's thread");
    assert!(rows(&came_back).join(" ").contains("is another conversation"), "{came_back}");
}

/// A thread that was empty when the link was cut, to which another client sent its first message meanwhile, is still
/// the thread the interface started, known by the start that made it whatever it now holds: the message the interface
/// has yet to see taken is sent again to it and taken once, after the other's, and nothing is back in the box.
#[test]
fn a_thread_empty_as_the_link_was_cut_that_another_client_spoke_in_first_is_still_the_one_started() {
    let (places, given) = (Places::new(), Given::default());
    let daemon = Daemon::noting(&places, &given);
    let mut relay = Relay::new(&places);
    let interface = Interface::new_thread_at(&places, relay.path.clone());
    relay.then(Next::Hold);
    interface.send("Mine, held");
    drop(relay.held_from(&interface));
    relay.cut();
    interface.stands("reconnecting", 0);
    daemon.runtime.block_on(async {
        let mut client = Client::join(&places).await;
        client.send(ClientMessage::Open { thread: FIRST }).await;
        assert!(matches!(client.message().await, DaemonMessage::Opened { .. }));
        client.exchange(FIRST, "From elsewhere").await;
    });
    relay.mend();
    let came_back = interface.once("the thread caught up or let go", |frame| {
        frame.contains("Kept: what you had typed") || (says(frame, "idle") && count(frame, REPLY_ENDS) == 2)
    });
    drop(interface);
    daemon.stop();

    assert_eq!(*given.lock().unwrap(), ["From elsewhere", "Mine, held"]);
    assert!(in_order(&came_back, &["From elsewhere", "Mine, held"]), "{came_back}");
    assert!(!came_back.contains("│ Mine") && !came_back.contains("Kept:"), "{came_back}");
}

/// A message whose first sending reaches the daemon only after the interface, caught up on another connection, sent
/// it again, as one held up on a slow link may, is taken once, whichever comes first.
#[test]
fn a_message_whose_first_sending_reaches_the_daemon_after_its_second_is_taken_once() {
    let (places, given) = (Places::new(), Given::default());
    let daemon = Daemon::noting(&places, &given);
    let mut relay = Relay::new(&places);
    let interface = Interface::after_one_exchange(&places, &relay);
    relay.then(Next::Hold);
    interface.send("Sent twice, taken once");
    let held = relay.held();
    relay.cut();
    interface.stands("reconnecting", 1);
    relay.mend();
    interface.stands("idle", 2);
    relay.runtime.block_on(held.release());
    interface.send("After it");
    let after = interface.stands("idle", 3);
    drop(interface);
    daemon.stop();

    assert_eq!(*given.lock().unwrap(), ["First question", "Sent twice, taken once", "After it"]);
    assert_eq!(count(&after, "Sent twice, taken once"), 1, "{after}");
}

/// A message whose sending again the daemon could not keep is back in the box, by its name; its first sending, held up
/// on the connection that dropped, then reaches the daemon, which keeps it. The message is the thread's, once, and the
/// box gives it up, saying it was delivered after all, so Enter has nothing of it to send; or, if the user had changed
/// it, the box keeps what they typed, which is theirs, saying the message was delivered as first sent, and Enter sends
/// what they typed as a message of its own.
#[test]
fn a_message_back_in_the_box_whose_first_sending_arrives_after_all_is_never_sent_twice() {
    for changed in [false, true] {
        let (places, given) = (Places::new(), Given::default());
        let daemon = Daemon::noting(&places, &given);
        let mut relay = Relay::new(&places);
        let interface = Interface::after_one_exchange(&places, &relay);
        relay.then(Next::Hold);
        interface.send("Held, then refused");
        let held = relay.held();
        relay.cut();
        interface.stands("reconnecting", 1);
        relay.then(Next::Refuse);
        relay.mend();
        let refused = interface.once("the message back in the box", |frame| {
            frame.contains("│ Held, then refused") && frame.contains("could not keep it") && says(frame, "idle")
        });
        if changed {
            interface.app.press("home");
            interface.app.type_text("Also: ");
        }
        relay.runtime.block_on(held.release());
        let delivered = if changed { DELIVERED_AS_FIRST_SENT } else { DELIVERED_AFTER_ALL };
        let arrived = interface.once("the first sending taken", |frame| {
            count(frame, REPLY_ENDS) == 2 && says(frame, "idle") && rows(frame).join(" ").contains(delivered)
        });
        interface.app.press("enter");
        let after = match changed {
            true => interface.stands("idle", 3),
            false => {
                interface.send("After it");
                interface.stands("idle", 3)
            }
        };
        drop(interface);
        daemon.stop();

        let at = format!("changed: {changed}");
        assert!(refused.contains("Not taken, as the daemon could not keep it: the disk is full."), "{at}\n{refused}");
        let said = rows(&arrived).join(" ");
        if changed {
            assert!(arrived.contains("│ Also: Held, then refused"), "{at}\n{arrived}");
            assert_eq!(*given.lock().unwrap(), ["First question", "Held, then refused", "Also: Held, then refused"]);
        } else {
            assert!(!arrived.contains("│ Held"), "{at}\n{arrived}");
            assert_eq!(*given.lock().unwrap(), ["First question", "Held, then refused", "After it"]);
        }
        assert!(!said.contains("could not keep it"), "the words still say it was not taken:\n{arrived}");
        assert_eq!(relay.sent("Held, then refused"), 2, "{at}: sent other than first and once again");
        assert_eq!(count(&after, "Held, then refused"), 1 + usize::from(changed), "{at}\n{after}");
    }
}

/// Where a message is on its way to the agent as a test stops the daemon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StopsAt {
    /// The daemon has yet to read it.
    Unread,
    /// The daemon has kept it and begun its turn, and the agent has yet to hand it to its program.
    Kept,
    /// The agent has handed it to its program, which has yet to take it up.
    Handed,
    /// The agent's program has taken it up, and is answering it.
    TakenUp,
}

/// The message a test stops the daemon on.
const STOPPED_ON: &str = "Sent as it stopped";

/// [`Noting`], but for [`STOPPED_ON`], which it takes only as far as `at` says, then tells `reached` it has, and waits
/// for its daemon to stop.
struct Holding {
    noting: Noting,
    at: StopsAt,
    reached: std::sync::mpsc::Sender<()>,
}

impl Agent for Holding {
    fn run_turn<'a>(&'a mut self, start: nullcoded::Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
        if start != nullcoded::Start::Message(STOPPED_ON) {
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

/// The daemon stopped and started between a message's first sending and the next, wherever the message was on its way
/// to the agent. One it never read is sent again to it, and taken once. One it kept is in the thread it comes back
/// with, and is not sent again: still waiting if the agent had yet to hand it to its program, and given to the agent
/// then, or else ended with its turn, and never given again. Either way the agent is given it once, and the
/// conversation shows it once.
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

/// Two interfaces follow one thread, and each sends the same words while one's link is cut: each message is its own,
/// told apart by its name, never its text, so the one sent again is taken too, once, and both show the two.
#[test]
fn two_interfaces_on_one_thread_each_have_their_message_of_the_same_words_taken_once() {
    let (places, given) = (Places::new(), Given::default());
    let daemon = Daemon::noting(&places, &given);
    let mut relay = Relay::new(&places);
    let interface = Interface::after_one_exchange(&places, &relay);
    let other = Interface::thread(places.socket(), FIRST);
    other.opened("First question", 1);
    relay.then(Next::Hold);
    interface.send("Same words");
    drop(relay.held());
    relay.cut();
    interface.stands("reconnecting", 1);
    other.send("Same words");
    other.stands("idle", 2);
    relay.mend();
    let back = interface.stands("idle", 3);
    let seen = other.stands("idle", 3);
    drop((interface, other));
    daemon.stop();

    assert_eq!(*given.lock().unwrap(), ["First question", "Same words", "Same words"]);
    for frame in [&back, &seen] {
        assert_eq!(count(frame, "Same words"), 2, "{frame}");
    }
}

/// A thread deleted while a message for it waits to be sent again is one the daemon no longer has: the message is
/// sent nowhere, and the interface keeps it, saying whose it was, until the user puts it in a box.
#[test]
fn a_thread_deleted_while_a_message_for_it_waits_to_be_sent_again_keeps_the_message_and_sends_it_nowhere() {
    let (places, given) = (Places::new(), Given::default());
    let daemon = Daemon::noting(&places, &given);
    let mut relay = Relay::new(&places);
    let interface = Interface::after_one_exchange(&places, &relay);
    relay.then(Next::Hold);
    interface.send("For a thread deleted");
    drop(relay.held());
    relay.cut();
    interface.stands("reconnecting", 1);
    daemon.runtime.block_on(async {
        let mut client = Client::join(&places).await;
        client.send(ClientMessage::Delete { thread: FIRST, remove_worktree: false }).await;
        while !matches!(client.message().await, DaemonMessage::Deleted { .. }) {}
    });
    relay.mend();
    let let_go = interface.once("the thread let go", |frame| frame.contains("Kept: what you had typed"));
    interface.app.press("ctrl+r");
    let taken = settled(&interface.app);
    drop(interface);
    daemon.stop();

    assert_eq!(*given.lock().unwrap(), ["First question"]);
    assert!(rows(&let_go).join(" ").contains("which the daemon no longer has"), "{let_go}");
    assert!(taken.contains("│ For a thread deleted"), "{taken}");
}

/// A daemon of another protocol, met on reconnecting, is said to be so, once, and what is typed then stays in the
/// box. That the link then tries no more is the link's own test.
#[test]
fn a_daemon_of_another_protocol_met_on_reconnecting_is_reported_and_what_is_typed_stays_in_the_box() {
    let places = Places::new();
    let daemon = Daemon::start(&places);
    let interface = Interface::new_thread(&places);
    interface.stands("idle", 0);
    daemon.stop();
    let other = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
    let listener = other.block_on(async { UnixListener::bind(places.socket()) }).unwrap();
    let accepted = Arc::new(AtomicUsize::new(0));
    other.spawn({
        let accepted = accepted.clone();
        async move {
            let hello = encode(&Hello { protocol: PROTOCOL_VERSION + 1 });
            while let Ok((mut stream, _)) = listener.accept().await {
                accepted.fetch_add(1, Ordering::Relaxed);
                let _ = stream.write_all(&hello).await;
                // Held open, as a daemon holds a connection whose hello it refuses until the client closes it.
                tokio::spawn(async move {
                    let mut ignored = Vec::new();
                    let _ = tokio::io::AsyncReadExt::read_to_end(&mut stream, &mut ignored).await;
                });
            }
        }
    });
    let lost = interface.stands("disconnected", 0);
    let at_once = accepted.load(Ordering::Relaxed);
    interface.send("Anyone there?");
    let later = settled(&interface.app);

    let said = rows(&lost)[1..3].join(" ");
    let speaks =
        format!("the daemon speaks protocol {}, and this nullcode speaks {PROTOCOL_VERSION}", PROTOCOL_VERSION + 1);
    assert!(said.starts_with("No link to the daemon, and nullcode will not reconnect: "), "{lost}");
    assert!(said.contains(&speaks), "{lost}");
    assert_eq!(at_once, 1, "the interface tried more than once");
    assert!(later.contains("│ Anyone there?"), "{later}");
}

/// A thread's terminal runs on the daemon, in the thread's folder, so it outlives the interface: an interface that
/// comes back to the thread finds it says its terminal is open, and ctrl+] shows what the shell wrote while no
/// interface showed it, the shell still running.
#[test]
fn a_threads_terminal_outlives_the_interface_and_shows_again_once_it_is_back() {
    let places = Places::new();
    let daemon = Daemon::start(&places);
    let interface = Interface::new_thread(&places);
    interface.send("First question");
    interface.stands("idle", 1);
    interface.app.press("ctrl+]");
    interface.once("the shell's prompt", |frame| rows(frame).get(1).is_some_and(|row| row == "$"));
    interface.app.type_text("echo \"in $(pwd).\"; sleep 1; echo later.");
    interface.app.press("enter");
    let ran = format!("in {}.", places.folder());
    interface.once("the command's output", |frame| rows(frame).contains(&ran));
    let thread = ThreadId(1);
    drop(interface);
    std::thread::sleep(Duration::from_millis(1500));

    let interface = Interface::thread(places.socket(), thread);
    let back =
        interface.once("the thread", |frame| rows(frame).first().is_some_and(|bar| bar.ends_with("terminal open")));
    interface.app.press("ctrl+]");
    let shown = interface.once("the terminal", |frame| rows(frame).iter().any(|row| row == "later."));
    interface.app.type_text("exit");
    interface.app.press("enter");
    let ended = interface.once("the shell exited", |frame| rows(frame)[0].contains("shell exited"));
    interface.app.press("ctrl+]");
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

/// The interface showing a new thread's terminal through `socket`, the shell having written `drawn.`.
fn showing_a_terminal(places: &Places, socket: PathBuf) -> Interface {
    let start = || Start::New { agent: Some("test".to_owned()), folder: places.folder() };
    let interface = Interface::showing(socket, |_, _| start());
    interface.send("First question");
    interface.stands("idle", 1);
    interface.app.press("ctrl+]");
    interface.once("the shell's prompt", |frame| rows(frame).get(1).is_some_and(|row| row == "$"));
    interface.app.type_text("echo drawn.");
    interface.app.press("enter");
    interface.once("the shell's output", |frame| rows(frame).iter().any(|row| row == "drawn."));
    interface
}

/// Whether the daemon runs a terminal for the thread `thread`, as a client that opens the thread is told.
fn runs_a_terminal(daemon: &Daemon, places: &Places, thread: ThreadId) -> bool {
    daemon.runtime.block_on(async {
        let mut client = Client::join(places).await;
        client.send(ClientMessage::Open { thread }).await;
        match client.message().await {
            DaemonMessage::Opened { thread } => thread.terminal,
            other => panic!("the daemon did not open the thread: {other:?}"),
        }
    })
}

/// A daemon that restarts while the link to a thread's terminal shown is down ends the terminal, and comes back
/// without it: the interface keeps what the terminal last drew, says it ended while disconnected, and that the daemon
/// cannot say all of it did, which the run before it ended, takes nothing typed, and starts no shell of its own
/// accord. The link is cut first, so that the interface is not told of the end while it is up, as a daemon that stops
/// with its connections still open may tell it.
#[test]
fn a_terminal_shown_as_its_daemon_restarts_keeps_what_it_drew_and_starts_no_shell() {
    let places = Places::new();
    let daemon = Daemon::start(&places);
    let mut relay = Relay::new(&places);
    let interface = showing_a_terminal(&places, relay.path.clone());

    relay.cut();
    interface.once("the link down", |frame| rows(frame)[0].contains("reconnecting"));
    daemon.stop();
    let daemon = Daemon::start(&places);
    relay.mend();
    let ended = interface.once("the terminal ended", |frame| rows(frame)[0].contains("disconnected, maybe not all"));
    interface.app.type_text("echo typed.");
    interface.app.press("enter");
    std::thread::sleep(Duration::from_millis(500));
    let after = settled(&interface.app);
    let running = runs_a_terminal(&daemon, &places, ThreadId(1));
    drop(interface);
    daemon.stop();

    assert!(rows(&ended).iter().any(|row| row == "drawn."), "what the terminal drew is gone:\n{ended}");
    assert_eq!(rows(&after), rows(&ended), "the ended terminal took what was typed");
    assert!(!running, "the interface started a shell as it reconnected");
}

/// A thread whose terminal shows, deleted from another interface, takes the terminal away with it: the interface says
/// the conversation was deleted in its place, stays connected, and no shell runs for the thread any more.
#[test]
fn a_terminal_shown_goes_with_its_thread_when_another_interface_deletes_it() {
    let places = Places::new();
    let daemon = Daemon::start(&places);
    let interface = showing_a_terminal(&places, places.socket());

    let deleted = daemon.runtime.block_on(async {
        let mut client = Client::join(&places).await;
        client.send(ClientMessage::Delete { thread: ThreadId(1), remove_worktree: false }).await;
        client.message().await
    });
    let gone = interface.once("the thread let go", |frame| frame.contains("this conversation was deleted"));
    let listed = daemon.runtime.block_on(async {
        let mut client = Client::join(&places).await;
        client.send(ClientMessage::List).await;
        client.message().await
    });
    drop(interface);
    daemon.stop();

    assert_eq!(deleted, DaemonMessage::Deleted { thread: ThreadId(1), not_removed: None });
    assert!(!rows(&gone)[0].starts_with("terminal"), "the terminal stayed:\n{gone}");
    assert!(!rows(&gone)[0].contains("reconnecting"), "the interface lost its link:\n{gone}");
    assert!(matches!(listed, DaemonMessage::List { threads, .. } if threads.is_empty()), "the thread is still listed");
}

/// A daemon that comes back without the thread whose terminal shows, or with another conversation under its number,
/// takes the terminal away with the thread: the explanation shows at once, the interface stays connected, and no shell
/// starts, in the other conversation's folder or anywhere.
#[test]
fn a_terminal_shown_goes_with_its_thread_when_the_daemon_comes_back_without_it() {
    for another in [false, true] {
        let places = Places::new();
        let daemon = Daemon::start(&places);
        let mut relay = Relay::new(&places);
        let interface = showing_a_terminal(&places, relay.path.clone());

        relay.cut();
        interface.once("the link down", |frame| rows(frame)[0].contains("reconnecting"));
        daemon.stop();
        std::fs::remove_dir_all(places.state()).unwrap();
        let daemon = Daemon::start(&places);
        if another {
            let elsewhere = places.directory.0.join("elsewhere");
            std::fs::create_dir_all(&elsewhere).unwrap();
            let elsewhere = std::fs::canonicalize(elsewhere).unwrap().into_os_string().into_string().unwrap();
            daemon.runtime.block_on(async {
                let mut client = Client::join(&places).await;
                client
                    .send(ClientMessage::Start {
                        agent: Some("test".to_owned()),
                        folder: elsewhere,
                        worktree: None,
                        send_id: SendId::new().unwrap(),
                    })
                    .await;
                assert!(matches!(client.message().await, DaemonMessage::Opened { .. }));
            });
        }
        relay.mend();
        let gone = interface.once("the thread let go", |frame| frame.contains("The daemon no longer has this thread"));
        // Past the longest wait between tries, so that a connection the daemon had closed would have been tried again.
        std::thread::sleep(LONGEST_WAIT + Duration::from_secs(1));
        let later = settled(&interface.app);
        let running = another && runs_a_terminal(&daemon, &places, ThreadId(1));
        drop(interface);
        daemon.stop();

        assert!(!rows(&gone)[0].starts_with("terminal"), "the terminal stayed:\n{gone}");
        assert!(!rows(&later)[0].contains("reconnecting"), "the interface lost its link:\n{later}");
        assert!(later.contains("The daemon no longer has this thread"), "{later}");
        assert!(!running, "a shell started in the other conversation");
    }
}
