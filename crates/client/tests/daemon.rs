//! Against the daemon itself, through the library's surface alone, as any client meets it: the faults these catch show
//! nothing wrong until a person reads a thread that is not what the daemon holds.

use lithium_client::change::{Change, ThreadChange};
use lithium_client::daemons::{Daemons, Notice, ReceiveOutcome, Ticket};
use lithium_client::drafts::Drafts;
use lithium_client::inbox::{Inbox, Waker};
use lithium_client::link::{Link, Links};
use lithium_client::machine::{Machine, Machines, ProjectAt, ThreadAt};
use lithium_protocol::{
    ClientMessage, DaemonMessage, Item, ItemId, ItemKind, ItemState, NewSchedule, OrganizeAction, Project, Schedule,
    ScheduleAct, SendId, Thread, ThreadId, ThreadSummary,
};
use lithium_testing::TestFolder;
use lithiumd::{Agents, Git, LocalSocket, Store, Terminals, TestAgent, serve};
use std::collections::HashMap;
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

struct Woken(Mutex<Sender<()>>);

impl Waker for Woken {
    fn wake(&self) -> bool {
        self.0.lock().unwrap().send(()).is_ok()
    }
}

/// Takes what was heard as every client does, on its own thread whenever it is woken.
struct Client {
    daemons: Daemons,
    woken: Receiver<()>,
    socket: PathBuf,
    /// Every change noticed, in the order noticed.
    changes: Vec<Change>,
}

impl Client {
    fn new(places: &Places) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        let link = runtime.block_on(Link::connect(&places.socket())).unwrap();
        let (wake, woken) = channel();
        let inbox = Inbox::new(Arc::new(Woken(Mutex::new(wake))));
        let mut links = Links::new(runtime, places.socket(), Arc::new(inbox.clone()));
        links.carry(Machine::HERE, link);
        let daemons = Daemons::new(Box::new(links), inbox, Machines::here_only(), Drafts::none());
        Self { daemons, woken, socket: places.socket(), changes: Vec::new() }
    }

    fn notice(&mut self) -> Notice {
        loop {
            if let Some(notice) = self.taken() {
                return notice;
            }
            self.woken.recv_timeout(WAIT).expect("the daemon went quiet");
        }
    }

    /// What is heard already, if anything.
    fn taken(&mut self) -> Option<Notice> {
        let notice = self.daemons.next(None)?;
        if let Notice::Changed(change) = &notice {
            self.changes.push(change.clone());
        }
        Some(notice)
    }

    fn until<T>(&mut self, mut found: impl FnMut(&Daemons, DaemonMessage, ReceiveOutcome) -> Option<T>) -> T {
        loop {
            if let Notice::Said { message, outcome, .. } = self.notice()
                && let Some(found) = found(&self.daemons, *message, outcome)
            {
                return found;
            }
        }
    }

    fn wait_down(&mut self) {
        while !matches!(self.notice(), Notice::Dropped { .. }) {}
    }

    /// As the daemon lists them, asked on a connection of its own, each in increasing order of id.
    fn daemons_list(&self) -> (Vec<Project>, Vec<ThreadSummary>) {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async { Link::connect(&self.socket).await?.list().await }).unwrap()
    }

    /// What the library lists of this machine, in increasing order of id.
    fn held_list(&self) -> (Vec<Project>, Vec<ThreadSummary>) {
        let list = self.daemons.thread_list().read();
        let mut projects: Vec<Project> = list.projects.values().cloned().collect();
        let mut threads: Vec<ThreadSummary> = list.threads.values().cloned().collect();
        projects.sort_by_key(|project| project.id);
        threads.sort_by_key(|thread| thread.id.0);
        (projects, threads)
    }

    /// Takes what is heard until the library lists what the daemon lists now.
    fn listed_as_the_daemon_lists(&mut self) {
        let listed = self.daemons_list();
        while self.held_list() != listed {
            self.notice();
        }
    }

    /// As the daemon holds it, asked on a connection of its own.
    fn daemons_copy(&self, id: ThreadAt) -> Thread {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async { Link::connect(&self.socket).await?.open(id.id).await }).unwrap()
    }

    fn start(&mut self, places: &Places, work: &str) -> Option<Ticket> {
        let send_id = SendId::new().unwrap();
        let folder = places.work(work);
        let start =
            ClientMessage::Start { agent: Some("test".to_owned()), folder, worktree: None, first: None, send_id };
        self.daemons.ask(Machine::HERE, start)
    }

    /// Sent as the user sends it: typed into the thread's box, then sent from there.
    fn send(&mut self, id: ThreadAt, text: &str) {
        self.daemons.send_typed(id, text.to_owned(), None).unwrap();
    }

    /// Started, with one exchange done.
    fn begun(&mut self, places: &Places) -> ThreadAt {
        self.start(places, "alpha").unwrap();
        let id = self.until(|_, message, _| match message {
            DaemonMessage::Opened { thread } => Some(ThreadAt::new(Machine::HERE, thread.id)),
            _ => None,
        });
        self.send(id, "first");
        self.replied(id, 2);
        id
    }

    /// Idle, with `items` items, the last a whole reply.
    fn replied(&mut self, id: ThreadAt, items: usize) {
        let done = |thread: &Thread| {
            thread.running_turn.is_none() && thread.items.len() == items && thread.items.last().is_some_and(replied)
        };
        while !self.daemons.thread(id).is_some_and(|thread| done(&thread)) {
            self.notice();
        }
    }
}

fn replied(item: &lithium_protocol::Item) -> bool {
    item.kind == ItemKind::AssistantText && item.text == lithiumd::REPLY
}

/// A refusal is ready at once and a start is not, so the daemon answers these out of the order asked.
#[test]
fn overlapping_requests_are_each_answered_under_their_own_ticket_a_refusal_included() {
    let places = Places::new("tickets");
    let daemon = Daemon::start(&places);
    let mut client = Client::new(&places);
    let alpha = client.start(&places, "alpha").unwrap();
    // Asked with no ticket, so it must take no one's answer.
    client.daemons.send(Machine::HERE, ClientMessage::Models { agent: "test".to_owned() });
    let missing = client.daemons.ask(Machine::HERE, ClientMessage::Open { thread: ThreadId(9_999) }).unwrap();
    let beta = client.start(&places, "beta").unwrap();

    let mut answers = Vec::new();
    while answers.len() < 3 {
        let (ticket, said) = client.until(|_, message, outcome| match (outcome, message) {
            (ReceiveOutcome::Answered(ticket), DaemonMessage::Opened { thread }) => {
                Some((ticket, thread.folder.rsplit('/').next().unwrap().to_owned()))
            }
            (ReceiveOutcome::Answered(ticket), DaemonMessage::Refused { .. }) => Some((ticket, "refused".to_owned())),
            (ReceiveOutcome::Answered(_), other) => panic!("{other:?} answered nothing asked"),
            _ => None,
        });
        answers.push((ticket.expect("an answer to nothing asked"), said));
    }

    let expected = [(alpha, "alpha"), (missing, "refused"), (beta, "beta")];
    let expected = HashMap::from(expected.map(|(ticket, said)| (ticket, said.to_owned())));
    assert_eq!(answers.into_iter().collect::<HashMap<_, _>>(), expected);
    daemon.stop();
}

#[test]
fn a_thread_followed_through_a_turn_holds_what_the_daemon_holds() {
    let places = Places::new("folded");
    let daemon = Daemon::start(&places);
    let mut client = Client::new(&places);
    let id = client.begun(&places);
    client.send(id, "second");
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
    client.send(id, "second");
    let daemon = Daemon::start(&places);
    client.replied(id, 4);

    let held = client.daemons.thread(id).unwrap().clone();
    let messages: Vec<&str> =
        held.items.iter().filter(|item| item.kind == ItemKind::UserMessage).map(|item| item.text.as_str()).collect();
    assert_eq!(messages, ["first", "second"]);
    assert!(!client.daemons.unsettled(id));
    assert_eq!(*held, client.daemons_copy(id));
    daemon.stop();
}

/// The list a person reads is the library's: a thread or project it missed, or kept after the daemon dropped it, shows
/// nothing wrong until someone looks for it.
#[test]
fn the_list_held_is_the_daemons_through_its_changes_a_drop_and_a_daemon_that_comes_back() {
    let places = Places::new("list");
    std::fs::create_dir_all(places.folder.path().join("gamma")).unwrap();
    let daemon = Daemon::start(&places);
    let mut client = Client::new(&places);
    let ask = |client: &mut Client, message| client.daemons.ask(Machine::HERE, message).unwrap();
    client.start(&places, "alpha").unwrap();
    client.start(&places, "beta").unwrap();
    let mut started = Vec::new();
    while started.len() < 2 {
        started.push(client.until(|_, message, _| match message {
            DaemonMessage::Opened { thread } => Some(thread.id),
            _ => None,
        }));
    }
    let (alpha, beta) = (started[0], started[1]);
    let organize = |thread, change| ClientMessage::Organize { thread, change };
    ask(&mut client, organize(alpha, OrganizeAction::Pin));
    ask(&mut client, organize(beta, OrganizeAction::Rename("Renamed".to_owned())));
    ask(&mut client, organize(beta, OrganizeAction::Archive));
    ask(&mut client, ClientMessage::AddProject { folder: places.work("gamma") });
    let gamma = client.until(|_, message, _| match message {
        DaemonMessage::Project { project } if project.folder.ends_with("gamma") => Some(project.id),
        _ => None,
    });
    ask(&mut client, ClientMessage::RenameProject { project: gamma, title: "Gamma".to_owned() });
    client.until(|_, message, _| {
        matches!(message, DaemonMessage::Project { project } if project.title == "Gamma").then_some(())
    });
    // The daemon carries out each of these on its own, so each is answered before the next is asked.
    client.listed_as_the_daemon_lists();
    while client.taken().is_some() {}
    client.changes.clear();
    ask(&mut client, ClientMessage::RemoveProject { project: gamma });
    client.until(|_, message, _| matches!(message, DaemonMessage::ProjectRemoved { .. }).then_some(()));
    ask(&mut client, ClientMessage::Delete { thread: beta, remove_worktree: false });
    client.until(|_, message, _| matches!(message, DaemonMessage::Deleted { .. }).then_some(()));

    client.listed_as_the_daemon_lists();
    while client.taken().is_some() {}
    let changes = std::mem::take(&mut client.changes);
    assert!(changes.contains(&Change::Summary(ThreadAt::new(Machine::HERE, beta))), "{changes:?}");
    assert!(changes.contains(&Change::Project(ProjectAt::new(Machine::HERE, gamma))), "{changes:?}");
    let held = client.held_list();
    assert!(held.1.iter().any(|thread| thread.id == alpha) && held.1.iter().all(|thread| thread.id != beta));
    assert!(client.daemons.thread_list().read().listed.contains(&Machine::HERE));

    daemon.stop();
    client.wait_down();
    let dropped = client.daemons.thread_list().read();
    assert!(!dropped.listed.contains(&Machine::HERE), "listed on no connection");
    assert_eq!(client.held_list(), held, "drawn as last listed until listed anew");
    let daemon = Daemon::start(&places);
    while !client.changes.contains(&Change::List(Machine::HERE)) {
        client.notice();
    }
    assert!(client.daemons.thread_list().read().listed.contains(&Machine::HERE));
    assert_eq!(client.held_list(), client.daemons_list());
    daemon.stop();
}

/// Drawn as an app draws a thread: each item once it begins, and again only where a change names it.
struct Drawn(Vec<(ItemId, ItemState, String)>);

impl Drawn {
    fn of(thread: &Thread) -> Self {
        Self(thread.items.iter().map(drawn).collect())
    }

    fn redraw(&mut self, thread: &Thread, change: ThreadChange) {
        match change {
            ThreadChange::Item(id) | ThreadChange::Answered(id) => {
                let item = thread.items.iter().find(|item| item.id == id).expect("a change names an item held");
                let at = self.0.iter().position(|(drawn, ..)| *drawn == id).expect("a change names an item drawn");
                self.0[at] = drawn(item);
            }
            ThreadChange::Rewound(_) => *self = Self::of(thread),
            _ => {
                self.0.extend(thread.items[self.0.len()..].iter().map(drawn));
            }
        }
    }
}

fn drawn(item: &Item) -> (ItemId, ItemState, String) {
    (item.id, item.state, item.text.clone())
}

#[test]
fn a_streamed_reply_drawn_only_where_each_change_names_it_shows_what_the_thread_holds_after_each() {
    let places = Places::new("changes");
    let daemon = Daemon::start(&places);
    let mut client = Client::new(&places);
    let id = client.begun(&places);
    let mut drawn = Drawn::of(&client.daemons.thread(id).unwrap());
    client.send(id, "second");

    let mut changes = 0;
    loop {
        let Notice::Changed(Change::Thread { at, change }) = client.notice() else { continue };
        assert_eq!(at, id);
        let thread = client.daemons.thread(id).unwrap();
        drawn.redraw(&thread, change);
        changes += 1;
        assert_eq!(drawn.0, Drawn::of(&thread).0, "drawn apart from the thread after {change:?}");
        if thread.running_turn.is_none() && thread.items.len() == 4 && thread.items.last().is_some_and(replied) {
            break;
        }
    }

    assert!(changes > lithiumd::REPLY.split_inclusive(' ').count(), "the reply did not come a piece at a time");
    daemon.stop();
}

/// A daemon that comes back is followed again: else its tasks would show as the last connection left them.
#[test]
fn the_scheduled_tasks_followed_are_the_daemons_own_after_it_comes_back() {
    let places = Places::new("schedules");
    let daemon = Daemon::start(&places);
    let mut client = Client::new(&places);
    client.daemons.ask(Machine::HERE, ClientMessage::AddProject { folder: places.work("alpha") }).unwrap();
    let project = client.until(|_, message, _| match message {
        DaemonMessage::Project { project } => Some(project.id),
        _ => None,
    });
    client.daemons.follow_schedules(Machine::HERE).unwrap();
    while client.daemons.schedules(Machine::HERE).is_none() {
        client.notice();
    }

    daemon.stop();
    client.wait_down();
    let daemon = Daemon::start(&places);
    while !matches!(client.notice(), Notice::Reconnected(_)) {}
    let task = NewSchedule {
        title: None,
        prompt: "Tidy up".to_owned(),
        schedule: Schedule::Interval { every_ms: 86_400_000 },
        project,
        worktree: false,
        agent: None,
    };
    client.daemons.act_on_schedule(Machine::HERE, ScheduleAct::Add { task }).unwrap();
    while client.daemons.schedules(Machine::HERE).is_none_or(|held| held.tasks.is_empty()) {
        client.notice();
    }

    let held = client.daemons.schedules(Machine::HERE).unwrap();
    assert_eq!(held.tasks.iter().map(|task| task.prompt.as_str()).collect::<Vec<_>>(), ["Tidy up"]);
    assert!(client.changes.contains(&Change::Schedules(Machine::HERE)));
    daemon.stop();
}
