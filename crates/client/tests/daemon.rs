//! Against the daemon itself, through the library's surface alone, as any client meets it: the faults these catch show
//! nothing wrong until a person reads a thread that is not what the daemon holds.

use lithium_client::change::ThreadChange;
use lithium_client::daemons::{Daemons, Notice, Since, Ticket};
use lithium_client::inbox::{Inbox, Waker};
use lithium_client::link::{Link, Links};
use lithium_client::machine::{Machine, Machines, ProjectAt, ThreadAt};
use lithium_client::new_thread::NewThread;
use lithium_client::response::Response;
use lithium_client::response::project::ProjectResponse;
use lithium_client::response::thread::ThreadResponse;
use lithium_client::unsent::DraftOf;
use lithium_protocol::{
    Item, ItemId, ItemKind, ItemState, NewSchedule, OrganizeAction, Project, Schedule, ScheduleAct, Thread, ThreadId,
    ThreadSummary,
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
        let agents = Agents::new().register("test", |_, _| Box::new(TestAgent::new(Duration::from_millis(1))));
        Self::with_agents(places, agents)
    }

    fn with_agents(places: &Places, agents: Agents) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let store = Store::open(&places.folder.path().join("lithium")).unwrap();
        let socket = runtime.block_on(async { LocalSocket::bind(&places.socket()) }).unwrap();
        let git = Git::with_settings("/dev/null");
        let home = places.folder.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let terminals = Terminals::with_shell(lithium_testing::shell(&home, ""));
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
}

impl Client {
    fn new(places: &Places) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        let link = runtime.block_on(Link::connect(&places.socket())).unwrap();
        let (wake, woken) = channel();
        let inbox = Inbox::new(Arc::new(Woken(Mutex::new(wake))));
        let mut links = Links::new(runtime, places.socket(), Arc::new(inbox.clone()));
        links.carry(Machine::HERE, link);
        let daemons = Daemons::new(Box::new(links), inbox, Machines::here_only());
        Self { daemons, woken, socket: places.socket() }
    }

    /// What is heard next, waiting for it where nothing is: a notice, or `None` where it changed only the copy.
    fn step(&mut self) -> Option<Notice> {
        loop {
            let before = self.daemons.revision();
            if let Some(notice) = self.daemons.notice(&self.daemons.shows().clone()) {
                return Some(notice);
            }
            if self.daemons.revision() != before {
                return None;
            }
            self.woken.recv_timeout(WAIT).expect("the daemon went quiet");
        }
    }

    fn notice(&mut self) -> Notice {
        loop {
            if let Some(notice) = self.step() {
                return notice;
            }
        }
    }

    /// The answer under `ticket`, taking what is heard until it comes.
    fn answer(&mut self, ticket: Ticket) -> Response {
        loop {
            if let Notice::Response { ticket: answered, response } = self.notice()
                && answered == ticket
            {
                return response;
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
            self.step();
        }
    }

    /// As the daemon holds it, asked on a connection of its own.
    fn daemons_copy(&self, id: ThreadAt) -> Thread {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async { Link::connect(&self.socket).await?.open(id.id).await }).unwrap().thread
    }

    /// Started as the user starts one, with `first` typed into the new thread's box, and held once the daemon made it.
    fn start(&mut self, places: &Places, work: &str, first: &str) -> ThreadAt {
        self.daemons.open_new_thread(NewThread::named(Some("test".to_owned()), places.work(work)));
        self.daemons.type_into(DraftOf::New, first.to_owned());
        self.daemons.start(Machine::HERE, false).unwrap();
        loop {
            if let Notice::Started(id) = self.notice() {
                return id;
            }
        }
    }

    /// Sent as the user sends it: typed into the thread's box, then sent from there.
    fn send(&mut self, id: ThreadAt, text: &str) {
        self.daemons.send_typed(id, text.to_owned(), None).unwrap();
    }

    /// Started, with one exchange done.
    fn begun(&mut self, places: &Places, work: &str) -> ThreadAt {
        let id = self.start(places, work, "first");
        self.replied(id, 2);
        id
    }

    /// Idle, with `items` items, the last a whole reply.
    fn replied(&mut self, id: ThreadAt, items: usize) {
        let done = |thread: &Thread| {
            thread.running_turn.is_none() && thread.items.len() == items && thread.items.last().is_some_and(replied)
        };
        while !self.daemons.thread(id).is_some_and(|thread| done(&thread)) {
            self.step();
        }
    }
}

fn replied(item: &lithium_protocol::Item) -> bool {
    item.kind == ItemKind::AssistantText && item.text == lithiumd::REPLY
}

#[test]
fn refreshing_providers_replaces_the_previous_logins_models_and_limits() {
    use lithium_protocol::{AccountChange, CommandList, Limit, Limits, Model, ModelList, Window};
    use lithiumd::{Provider, ProviderParts};
    let (login, current) = tokio::sync::watch::channel(("old", 300u32));
    let provider = Provider {
        name: "Example".into(),
        programs: &[],
        hears_limits: true,
        takes_arguments: false,
        standard_speed: None,
        agent: Arc::new(move |_| {
            let (models, limits) = (current.clone(), current.clone());
            ProviderParts {
                constructor: Arc::new(|_, _| Box::new(TestAgent::default())),
                commander: Arc::new(|_| Box::pin(async { CommandList::Listed { commands: vec![], skills: vec![] } })),
                lister: Arc::new(move || {
                    let id = models.borrow().0.to_owned();
                    let model = Model { name: id.clone(), id, description: String::new() };
                    Box::pin(async {
                        ModelList::Listed {
                            models: vec![model],
                            options: Default::default(),
                            default: None,
                            resolved: Default::default(),
                        }
                    })
                }),
                asker: Some(Arc::new(move || {
                    let window = Window { minutes: limits.borrow().1.try_into().unwrap(), models: None };
                    Box::pin(async move { Some(vec![Limit::new(window, None, Some(100)).unwrap()]) })
                })),
                live: false,
                changed: None,
                writer: None,
            }
        }),
    };
    let places = Places::new("refresh");
    let daemon = Daemon::with_agents(&places, Agents::new().provide("example", provider));
    let mut client = Client::new(&places);
    let change = AccountChange::SetProviderEnabled { provider: "example".into(), enabled: true };
    client.answer(client.daemons.change_account(Machine::HERE, change).unwrap());
    for (model, minutes) in [("old", 300), ("new", 10080)] {
        login.send_replace((model, minutes));
        let ticket = client.daemons.refresh_providers(Machine::HERE).unwrap();
        client.answer(ticket);
        let listed = client.daemons.models().list(Machine::HERE, "example").unwrap();
        let ModelList::Listed { models, .. } = listed else { panic!("missing models") };
        assert_eq!(models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), [model]);
        let account = client.daemons.offered(Machine::HERE).unwrap().accounts.remove(0);
        let Limits::Heard { windows } = account.limits else { panic!("missing plan limits") };
        assert_eq!(windows.iter().map(|w| w.limit.window().minutes.get()).collect::<Vec<_>>(), [minutes]);
    }
    daemon.stop();
}

/// A refusal is ready at once and a fork is not, so the daemon answers these out of the order asked.
#[test]
fn overlapping_requests_are_each_answered_under_their_own_ticket_a_refusal_included() {
    let places = Places::new("tickets");
    let daemon = Daemon::start(&places);
    let mut client = Client::new(&places);
    let (alpha, beta) = (client.begun(&places, "alpha"), client.begun(&places, "beta"));
    let reply = |client: &Client, id| client.daemons.thread(id).unwrap().items[1].id;
    let (alpha_reply, beta_reply) = (reply(&client, alpha), reply(&client, beta));
    let alpha_fork = client.daemons.fork_thread(alpha, alpha_reply).unwrap();
    // Asked with no ticket, so it must take no one's answer.
    client.daemons.refresh_models(Machine::HERE, "test".to_owned()).unwrap();
    let missing = client.daemons.open(ThreadAt::new(Machine::HERE, ThreadId(9_999))).unwrap();
    let beta_fork = client.daemons.fork_thread(beta, beta_reply).unwrap();

    let mut answers = HashMap::new();
    while answers.len() < 3 {
        let Notice::Response { ticket, response } = client.notice() else { continue };
        let said = match response {
            Response::Thread(ThreadResponse::Opened(id)) => {
                let fork = client.daemons.thread(ThreadAt::new(Machine::HERE, id)).unwrap();
                fork.folder.rsplit(std::path::MAIN_SEPARATOR).next().unwrap().to_owned()
            }
            Response::Refused(_) => "refused".to_owned(),
            other => panic!("{other:?} answered nothing asked"),
        };
        assert!(answers.insert(ticket, said).is_none(), "answered twice under one ticket");
    }

    let expected = [(alpha_fork, "alpha"), (missing, "refused"), (beta_fork, "beta")];
    assert_eq!(answers, HashMap::from(expected.map(|(ticket, said)| (ticket, said.to_owned()))));
    daemon.stop();
}

#[test]
fn a_thread_followed_through_a_turn_holds_what_the_daemon_holds() {
    let places = Places::new("folded");
    let daemon = Daemon::start(&places);
    let mut client = Client::new(&places);
    let id = client.begun(&places, "alpha");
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
    let id = client.begun(&places, "alpha");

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
    let (alpha, beta) = (client.begun(&places, "alpha"), client.begun(&places, "beta"));
    for (id, change) in [
        (alpha, OrganizeAction::Pin),
        (beta, OrganizeAction::Rename("Renamed".to_owned())),
        (beta, OrganizeAction::Archive),
    ] {
        client.daemons.organize_thread(id, change).unwrap();
    }
    let added = client.daemons.add_project(Machine::HERE, places.work("gamma")).unwrap();
    let Response::Project(ProjectResponse::Made(gamma)) = client.answer(added) else { panic!("not added") };
    let gamma = ProjectAt::new(Machine::HERE, gamma);
    assert!(client.daemons.project(gamma).is_some(), "the list holds the project once its adding is told");
    let renamed = client.daemons.rename_project(gamma, "Gamma".to_owned()).unwrap();
    client.answer(renamed);
    // The daemon carries out each of these on its own, so each is answered before the next is asked.
    client.listed_as_the_daemon_lists();
    let removed = client.daemons.remove_project(gamma).unwrap();
    client.answer(removed);
    let deleted = client.daemons.delete_thread(beta, false).unwrap();
    client.answer(deleted);

    client.listed_as_the_daemon_lists();
    assert!(client.daemons.project(gamma).is_none(), "the list no longer holds the project once its removal is told");
    let held = client.held_list();
    assert!(held.1.iter().any(|thread| thread.id == alpha.id) && held.1.iter().all(|thread| thread.id != beta.id));
    assert!(client.daemons.thread_list().read().listed.contains(&Machine::HERE));

    daemon.stop();
    client.wait_down();
    let dropped = client.daemons.thread_list().read();
    assert!(!dropped.listed.contains(&Machine::HERE), "listed on no connection");
    assert_eq!(client.held_list(), held, "drawn as last listed until listed anew");
    let daemon = Daemon::start(&places);
    while !client.daemons.thread_list().read().listed.contains(&Machine::HERE) {
        client.step();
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
            ThreadChange::Item(id) => {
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
    let id = client.begun(&places, "alpha");
    let mut drawn = Drawn::of(&client.daemons.thread(id).unwrap());
    client.send(id, "second");

    let (copy, mut drawn_at, mut changes) =
        (client.daemons.copy(id).unwrap(), client.daemons.copy(id).unwrap().revision(), 0);
    loop {
        client.step();
        let hints = match copy.since(drawn_at) {
            Since::Nothing => continue,
            Since::Afresh => panic!("the copy was replaced as the reply streamed"),
            Since::Hints(hints) => hints,
        };
        drawn_at = copy.revision();
        let thread = client.daemons.thread(id).unwrap();
        for change in hints {
            drawn.redraw(&thread, change);
            changes += 1;
        }
        assert_eq!(drawn.0, Drawn::of(&thread).0, "drawn apart from the thread after a step");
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
    let added = client.daemons.add_project(Machine::HERE, places.work("alpha")).unwrap();
    let Response::Project(ProjectResponse::Made(project)) = client.answer(added) else { panic!("not added") };
    client.daemons.follow_schedules(Machine::HERE).unwrap();
    while client.daemons.schedules(Machine::HERE).is_none() {
        client.step();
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
        client.step();
    }

    let held = client.daemons.schedules(Machine::HERE).unwrap();
    assert_eq!(held.tasks.iter().map(|task| task.prompt.as_str()).collect::<Vec<_>>(), ["Tidy up"]);
    daemon.stop();
}
