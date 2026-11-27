//! The interface over its real link to a real daemon, as the program runs them: tests that stop the daemon under a
//! running interface and start it again, idle and in the middle of a turn, that cut the link while the daemon runs on
//! and threads the interface follows change, and that put a daemon of another protocol where the interface reconnects.

use crate::link::{LONGEST_WAIT, Link};
use crate::screen::Start;
use crate::testing::{TestDirectory, rows, settled};
use nullcode_protocol::{
    ClientMessage, DaemonMessage, Hello, ItemKind, PROTOCOL_VERSION, Thread, ThreadEvent, ThreadId, decode, encode,
};
use nullcoded::{Agent, Agents, FromUser, Git, LocalSocket, Store, Terminals, TestAgent, Turn, TurnFuture, serve};
use opentui::testing::TestApp;
use std::convert::Infallible;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::runtime::Runtime;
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
        self.directory.0.join("nullcoded.sock")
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

    /// A daemon whose test agent is the one `agent` makes.
    fn of(places: &Places, agent: fn() -> Box<dyn Agent>) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let store = Store::open(&places.state()).unwrap();
        let socket = runtime.block_on(async { LocalSocket::bind(&places.socket()) }).unwrap();
        let agents = Agents::new().register("test", move |_, _| agent());
        // Git with no settings of the user's, as the daemon's tests run it.
        let git = Git::with_settings("/dev/null");
        let terminals = places.terminals();
        let serving = runtime.spawn(serve(socket, store.clone(), agents, git.clone(), terminals.clone()));
        Self { runtime, store, git, terminals, serving }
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
        Self::showing(places.socket(), |_, _| Start::New { agent: Some("test".to_owned()), folder: places.folder() })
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
/// between two machines can drop: it listens at its own socket and carries each connection to the daemon's.
struct Relay {
    runtime: Runtime,
    path: PathBuf,
    daemon: PathBuf,
    carrying: Option<JoinHandle<()>>,
}

impl Relay {
    fn new(places: &Places) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        let path = places.directory.0.join("relay.sock");
        let mut relay = Self { runtime, path, daemon: places.socket(), carrying: None };
        relay.mend();
        relay
    }

    /// Listens again, and carries each connection to the daemon.
    fn mend(&mut self) {
        let listener = self.runtime.block_on(async { UnixListener::bind(&self.path) }).unwrap();
        let daemon = self.daemon.clone();
        self.carrying = Some(self.runtime.spawn(async move {
            // Dropped with the task, which ends every connection carried.
            let mut connections = JoinSet::new();
            while let Ok((mut near, _)) = listener.accept().await {
                let daemon = daemon.clone();
                connections.spawn(async move {
                    if let Ok(mut far) = UnixStream::connect(&daemon).await {
                        let _ = tokio::io::copy_bidirectional(&mut near, &mut far).await;
                    }
                });
            }
        }));
    }

    /// Ends every connection carried, and listens no more.
    fn cut(&mut self) {
        if let Some(carrying) = self.carrying.take() {
            carrying.abort();
            let _ = self.runtime.block_on(carrying);
        }
        std::fs::remove_file(&self.path).unwrap();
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
        self.send(ClientMessage::Start { agent: Some("test".to_owned()), folder: places.folder(), worktree: None })
            .await;
        match self.message().await {
            DaemonMessage::Opened { thread } => thread,
            other => panic!("the daemon did not start the thread: {other:?}"),
        }
    }

    /// Sends `text` to `thread`, which this connection follows, idle, and waits for the turn that answers it to end.
    async fn exchange(&mut self, thread: ThreadId, text: &str) {
        self.send(ClientMessage::Send { thread, text: text.to_owned() }).await;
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

/// A daemon of another protocol, met on reconnecting, is said to be so, and the interface does not try again.
#[test]
fn a_daemon_of_another_protocol_met_on_reconnecting_is_reported_and_not_tried_again() {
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
    // Past the longest wait between tries, so that any try again would have come.
    std::thread::sleep(LONGEST_WAIT + Duration::from_secs(1));
    interface.send("Anyone there?");
    let later = settled(&interface.app);

    let said = rows(&lost)[1..3].join(" ");
    let speaks =
        format!("the daemon speaks protocol {}, and this nullcode speaks {PROTOCOL_VERSION}", PROTOCOL_VERSION + 1);
    assert!(said.starts_with("No link to the daemon, and nullcode will not reconnect: "), "{lost}");
    assert!(said.contains(&speaks), "{lost}");
    assert_eq!((at_once, accepted.load(Ordering::Relaxed)), (1, 1), "the interface tried again");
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
        client.send(ClientMessage::Delete { thread: ThreadId(1) }).await;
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

    assert_eq!(deleted, DaemonMessage::Deleted { thread: ThreadId(1), ended: true });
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
                    .send(ClientMessage::Start { agent: Some("test".to_owned()), folder: elsewhere, worktree: None })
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
