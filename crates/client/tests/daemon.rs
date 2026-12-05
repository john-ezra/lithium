//! Against the daemon itself, through the library's surface alone, as any client meets it: the faults these catch show
//! nothing wrong until a person reads a thread that is not what the daemon holds.

use lithium_client::daemons::{Daemons, ReceiveOutcome, Ticket};
use lithium_client::link::{Heard, Hearing, Link, Links, Listener};
use lithium_client::machine::{Machine, Machines, ThreadAt};
use lithium_protocol::{ClientMessage, DaemonMessage, ItemKind, SendId, Thread, ThreadId};
use lithium_testing::TestFolder;
use lithiumd::{Agents, Git, LocalSocket, Store, Terminals, TestAgent, serve};
use std::convert::Infallible;
use std::io;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::runtime::Runtime;
use tokio::task::JoinHandle;

const WAIT: Duration = Duration::from_secs(20);

const SOCKET: &str = "lithiumd.sock";

struct Places {
    folder: TestFolder,
}

impl Places {
    fn new(name: &str) -> Self {
        let folder = TestFolder::new(&format!("lithium-client-{name}"), "/".len() + SOCKET.len());
        for work in ["alpha", "beta"] {
            std::fs::create_dir_all(folder.path().join(work)).unwrap();
        }
        Self { folder }
    }

    fn socket(&self) -> PathBuf {
        self.folder.socket(SOCKET)
    }

    fn work(&self, name: &str) -> String {
        self.folder.path().join(name).into_os_string().into_string().unwrap()
    }
}

/// In a runtime of its own, so that stopping it ends its connections as the end of its process would.
struct Daemon {
    runtime: Runtime,
    store: Store,
    git: Git,
    terminals: Terminals,
    serving: JoinHandle<io::Result<Infallible>>,
}

impl Daemon {
    fn start(places: &Places) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let store = Store::open(&places.folder.path().join("lithium")).unwrap();
        let socket = runtime.block_on(async { LocalSocket::bind(&places.socket()) }).unwrap();
        let agents = Agents::new().register("test", |_, _| Box::new(TestAgent::new(Duration::from_millis(1))));
        let git = Git::with_settings("/dev/null");
        let home = places.folder.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let terminals = Terminals::with_shell(lithium_testing::shell(&home));
        let serving = runtime.spawn(serve(socket, store.clone(), agents, git.clone(), terminals.clone(), Vec::new()));
        Self { runtime, store, git, terminals, serving }
    }

    fn stop(self) {
        self.serving.abort();
        let _ = self.runtime.block_on(self.serving);
        self.store.close();
        self.runtime.block_on(async { tokio::join!(self.git.stop(), self.terminals.stop()) });
    }
}

struct Heeding(Mutex<Sender<Heard>>);

impl Listener for Heeding {
    fn hear(&self, _: Machine, heard: Heard) -> Hearing {
        match self.0.lock().unwrap().send(heard) {
            Ok(()) => Hearing::Taken,
            Err(_) => Hearing::Ended,
        }
    }
}

/// Does with what it hears what every client does, and hands on what the daemon says with what it changed.
struct Client {
    daemons: Daemons,
    heard: Receiver<Heard>,
    socket: PathBuf,
    runtime: Runtime,
}

impl Client {
    fn new(places: &Places) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        let _entered = runtime.enter();
        let link = runtime.block_on(Link::connect(&places.socket())).unwrap();
        let (tell, heard) = channel();
        let mut links = Links::new(places.socket(), Arc::new(Heeding(Mutex::new(tell))));
        links.carry(Machine::HERE, link);
        let daemons = Daemons::new(Box::new(links), Machines::here_only());
        Self { daemons, heard, socket: places.socket(), runtime }
    }

    fn next(&mut self) -> (DaemonMessage, ReceiveOutcome) {
        loop {
            match self.heard.recv_timeout(WAIT).expect("the daemon went quiet") {
                Heard::Said(message) => {
                    let outcome = self.daemons.receive(Machine::HERE, &message);
                    if let ReceiveOutcome::Reopened(id) = outcome {
                        self.daemons.resend(id);
                    }
                    return (*message, outcome);
                }
                Heard::Dropped(disconnected) => _ = self.daemons.disconnected(Machine::HERE, disconnected),
                Heard::Reconnected => {
                    self.daemons.reconnected(Machine::HERE);
                    self.daemons.follow_again(Machine::HERE, None);
                }
                Heard::Machines(_) => {}
            }
        }
    }

    fn until<T>(&mut self, mut found: impl FnMut(&Daemons, DaemonMessage, ReceiveOutcome) -> Option<T>) -> T {
        loop {
            let (message, outcome) = self.next();
            if let Some(found) = found(&self.daemons, message, outcome) {
                return found;
            }
        }
    }

    fn wait_down(&mut self) {
        loop {
            match self.heard.recv_timeout(WAIT).expect("the link never dropped") {
                Heard::Dropped(disconnected) => {
                    _ = self.daemons.disconnected(Machine::HERE, disconnected);
                    return;
                }
                Heard::Said(message) => _ = self.daemons.receive(Machine::HERE, &message),
                _ => {}
            }
        }
    }

    /// As the daemon holds it, asked on a connection of its own.
    fn daemons_copy(&self, id: ThreadAt) -> Thread {
        self.runtime.block_on(async { Link::connect(&self.socket).await?.open(id.id).await }).unwrap()
    }

    fn start(&mut self, places: &Places, work: &str) -> Option<Ticket> {
        let send_id = SendId::new().unwrap();
        let folder = places.work(work);
        let start =
            ClientMessage::Start { agent: Some("test".to_owned()), folder, worktree: None, first: None, send_id };
        self.daemons.ask(Machine::HERE, start)
    }

    /// Started, with one exchange done.
    fn begun(&mut self, places: &Places) -> ThreadAt {
        self.start(places, "alpha").unwrap();
        let id = self.until(|_, message, _| match message {
            DaemonMessage::Opened { thread } => Some(ThreadAt::new(Machine::HERE, thread.id)),
            _ => None,
        });
        self.daemons.submit(id, "first", Vec::new(), Vec::new(), None).unwrap();
        self.replied(id, 2);
        id
    }

    /// Idle, with `items` items, the last a whole reply.
    fn replied(&mut self, id: ThreadAt, items: usize) {
        let done = |thread: &Thread| {
            thread.running_turn.is_none() && thread.items.len() == items && thread.items.last().is_some_and(replied)
        };
        self.until(|daemons, _, _| daemons.thread(id).filter(|thread| done(thread)).map(|_| ()));
    }
}

fn replied(item: &lithium_protocol::Item) -> bool {
    item.kind == ItemKind::AssistantText && item.text == lithiumd::REPLY
}

#[test]
fn each_answer_comes_back_under_the_ticket_of_what_it_answers() {
    let places = Places::new("tickets");
    let daemon = Daemon::start(&places);
    let mut client = Client::new(&places);
    let alpha = client.start(&places, "alpha").unwrap();
    // Not answered in turn, so it takes no ticket and must not take another's answer.
    client.daemons.send(Machine::HERE, ClientMessage::Models { agent: "test".to_owned() });
    let missing = client.daemons.ask(Machine::HERE, ClientMessage::Open { thread: ThreadId(9_999) }).unwrap();
    let beta = client.start(&places, "beta").unwrap();

    let mut answers = Vec::new();
    while answers.len() < 3 {
        let answered = client.until(|_, message, outcome| match outcome {
            ReceiveOutcome::Answered(ticket) => Some((ticket, message)),
            _ => None,
        });
        answers.push(answered);
    }

    let said = |(ticket, message): &(Option<Ticket>, DaemonMessage)| match message {
        DaemonMessage::Opened { thread } => (*ticket, thread.folder.rsplit('/').next().unwrap().to_owned()),
        DaemonMessage::Refused { .. } => (*ticket, "refused".to_owned()),
        other => panic!("{other:?} answered nothing asked"),
    };
    let said: Vec<_> = answers.iter().map(said).collect();
    let expected = [(Some(alpha), "alpha"), (Some(missing), "refused"), (Some(beta), "beta")];
    assert_eq!(said, expected.map(|(ticket, text)| (ticket, text.to_owned())));
    daemon.stop();
}

#[test]
fn a_thread_followed_through_a_turn_holds_what_the_daemon_holds() {
    let places = Places::new("folded");
    let daemon = Daemon::start(&places);
    let mut client = Client::new(&places);
    let id = client.begun(&places);
    client.daemons.submit(id, "second", Vec::new(), Vec::new(), None).unwrap();
    client.replied(id, 4);

    assert_eq!(*client.daemons.thread(id).unwrap(), client.daemons_copy(id));
    daemon.stop();
}

#[test]
fn a_followed_thread_and_a_message_sent_while_the_daemon_is_down_carry_over_to_the_daemon_that_comes_back() {
    let places = Places::new("restart");
    let daemon = Daemon::start(&places);
    let mut client = Client::new(&places);
    let id = client.begun(&places);

    daemon.stop();
    client.wait_down();
    client.daemons.submit(id, "second", Vec::new(), Vec::new(), None).unwrap();
    let daemon = Daemon::start(&places);
    client.replied(id, 4);

    let held = client.daemons.thread(id).unwrap().clone();
    let messages: Vec<&str> =
        held.items.iter().filter(|item| item.kind == ItemKind::UserMessage).map(|item| item.text.as_str()).collect();
    assert_eq!(messages, ["first", "second"]);
    assert!(!client.daemons.unsettled(id));
    assert_eq!(held, client.daemons_copy(id));
    daemon.stop();
}
