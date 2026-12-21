//! Through [`Client`] alone, as a native app meets it: an observer told on the library's thread, and snapshots read on
//! the app's. Each notice is checked against the snapshot as it is told, as an app that reads the snapshot on a notice
//! draws what the snapshot says: a notice ahead of its snapshot draws nothing wrong until the next notice, if one comes.

mod served;

use lithium_client::client::{Client, Notice, Observer, Outcome, Snapshot, Ticket};
use lithium_client::daemons::{NotSent, Page, Shown};
use lithium_client::machine::{Machine, ThreadAt};
use lithium_client::new_thread::NewThread;
use lithium_client::response::Response;
use lithium_client::response::project::ProjectResponse;
use lithium_client::response::thread::ThreadResponse;
use lithium_client::revision::Revision;
use lithium_client::unsent::DraftOf;
use lithium_protocol::{ItemKind, Selection, Thread, ThreadId};
use served::{Daemon, Places, WAIT};
use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, OnceLock, Weak};

/// Passes each notice to the test's thread, having checked it against the snapshot as it is told. A fault is kept to
/// fail the test there, as a panic here would end the library's thread instead.
struct Checked {
    client: Arc<OnceLock<Weak<Client>>>,
    told: Mutex<Sender<Notice>>,
    faults: Arc<Mutex<Vec<String>>>,
    seen: Mutex<Seen>,
}

impl Observer for Checked {
    fn notice(&self, notice: Notice) {
        if let Some(client) = self.client.get().and_then(Weak::upgrade) {
            let fault = self.check(&notice, &client.snapshot());
            self.faults.lock().unwrap().extend(fault);
        }
        _ = self.told.lock().unwrap().send(notice);
    }
}

impl Checked {
    fn check(&self, notice: &Notice, snapshot: &Snapshot) -> Option<String> {
        let mut seen = self.seen.lock().unwrap();
        let Seen { ended, threads } = &mut *seen;
        match notice {
            Notice::Answered { ticket, .. } if ended.contains(ticket) => {
                return Some(format!("{ticket:?} was answered after its last answer: {notice:?}"));
            }
            Notice::Answered { ticket, last: true, .. } => _ = ended.insert(*ticket),
            Notice::Thread(at) => {
                let now = snapshot.thread(*at).map(|of| {
                    (of.revision(), of.agent(), of.selection(), of.follows(), of.unsettled(), of.rewinding())
                });
                if threads.insert(*at, now.clone()) == Some(now) {
                    return Some(format!("told {at:?} moved where the snapshot did not move it"));
                }
            }
            Notice::Started(at) if snapshot.thread(*at).is_none() => {
                return Some(format!("told {at:?} started before the snapshot held it"));
            }
            Notice::Answered { outcome: Outcome::Response(Response::Project(ProjectResponse::Made(id))), .. }
                if snapshot.list().projects.keys().all(|at| at.id != *id) =>
            {
                return Some("told a project was made before the snapshot listed it".to_owned());
            }
            Notice::Dropped { machine, .. } if !down(snapshot, *machine) => {
                return Some("told the link dropped before the snapshot showed it down".to_owned());
            }
            Notice::Reconnected(machine) if down(snapshot, *machine) => {
                return Some("told the link came back before the snapshot showed it up".to_owned());
            }
            _ => {}
        }
        None
    }
}

#[derive(Default)]
struct Seen {
    /// The tickets whose last answer came.
    ended: HashSet<Ticket>,
    /// Each thread as it was last told.
    threads: HashMap<ThreadAt, Option<Told>>,
}

/// All a thread's notice says moved.
type Told = (Revision, Option<String>, Option<Selection>, bool, bool, bool);

fn down(snapshot: &Snapshot, machine: Machine) -> bool {
    snapshot.machines().iter().any(|state| state.machine == machine && state.down.is_some())
}

struct App {
    client: Arc<Client>,
    told: Receiver<Notice>,
    faults: Arc<Mutex<Vec<String>>>,
    /// Every answer heard, by ticket.
    answers: HashMap<Ticket, Vec<(Outcome, bool)>>,
}

impl App {
    fn start(places: &Places) -> Self {
        let (sender, told) = channel();
        let (client, faults) = (Arc::new(OnceLock::new()), Arc::new(Mutex::default()));
        let observer = Checked {
            client: client.clone(),
            told: Mutex::new(sender),
            faults: faults.clone(),
            seen: Mutex::default(),
        };
        let started =
            Arc::new(Client::start(places.socket().to_string_lossy().into_owned(), None, Box::new(observer)).unwrap());
        client.set(Arc::downgrade(&started)).unwrap();
        Self { client: started, told, faults, answers: HashMap::new() }
    }

    /// Takes what is told until `until` holds of a notice and the snapshot read as the app takes it.
    fn until(&mut self, until: impl Fn(&Notice, &Snapshot) -> bool) -> Notice {
        loop {
            let notice = self.told.recv_timeout(WAIT).expect("the library went quiet");
            if let Notice::Answered { ticket, outcome, last } = &notice {
                self.answers.entry(*ticket).or_default().push((outcome.clone(), *last));
            }
            if until(&notice, &self.client.snapshot()) {
                return notice;
            }
        }
    }

    fn answer(&mut self, ticket: Ticket) -> Outcome {
        let answered =
            |notice: &Notice, _: &Snapshot| matches!(notice, Notice::Answered { ticket: t, .. } if *t == ticket);
        let Notice::Answered { outcome, .. } = self.until(answered) else { unreachable!() };
        outcome
    }

    /// Until the thread is idle with `items` items, the last the test agent's whole reply.
    fn replied(&mut self, at: ThreadAt, items: usize) -> Arc<Thread> {
        let done = |thread: &Thread| {
            thread.running_turn.is_none()
                && thread.items.len() == items
                && thread.items.last().is_some_and(|item| item.text == lithiumd::REPLY)
        };
        let held = |snapshot: &Snapshot| snapshot.thread(at).map(|of| of.thread()).filter(|thread| done(thread));
        if let Some(thread) = held(&self.client.snapshot()) {
            return thread;
        }
        self.until(|_, snapshot| held(snapshot).is_some());
        self.client.snapshot().thread(at).unwrap().thread()
    }

    fn faults(&self) -> Vec<String> {
        self.faults.lock().unwrap().clone()
    }
}

#[test]
fn a_message_typed_while_the_daemon_is_down_is_sent_once_it_comes_back_and_every_notice_follows_its_snapshot() {
    let places = Places::new("client");
    let daemon = Daemon::start(&places);
    let mut app = App::start(&places);
    let added = app.client.add_project(Machine::HERE, places.work("alpha"));
    assert!(matches!(app.answer(added), Outcome::Response(Response::Project(ProjectResponse::Made(_)))));

    app.client.open_new_thread(NewThread::named(Some("test".to_owned()), places.work("alpha")));
    app.client.type_into(DraftOf::New, "first".to_owned());
    let start = app.client.start_new(Machine::HERE, false);
    let Notice::Started(at) = app.until(|notice, _| matches!(notice, Notice::Started(_))) else { unreachable!() };
    app.client.show(Shown { page: Page::Thread(at), ..Shown::default() });
    app.replied(at, 2);

    daemon.stop();
    app.until(|notice, _| matches!(notice, Notice::Dropped { .. }));
    let second = app.client.send(at, "second".to_owned(), None);
    let missing = app.client.open(ThreadAt::new(Machine::HERE, ThreadId(9_999)));
    let daemon = Daemon::start(&places);
    let thread = app.replied(at, 4);
    let reopened = app.client.open(ThreadAt::new(Machine::HERE, ThreadId(9_999)));
    app.answer(reopened);

    let messages: Vec<&str> =
        thread.items.iter().filter(|item| item.kind == ItemKind::UserMessage).map(|item| item.text.as_str()).collect();
    assert_eq!(messages, ["first", "second"]);
    assert!(!app.client.snapshot().thread(at).unwrap().unsettled());
    assert!(app.client.snapshot().draft(DraftOf::Thread(at)).is_empty());
    for ticket in [added, start, second, missing, reopened] {
        let lasts = app.answers.get(&ticket).map_or(0, |answers| answers.iter().filter(|(_, last)| *last).count());
        assert_eq!(lasts, 1, "{ticket:?} was answered {:?}", app.answers.get(&ticket));
    }
    assert_eq!(app.answers[&missing], [(Outcome::NotSent(NotSent::Down), true)]);
    assert!(matches!(app.answers[&reopened][..], [(Outcome::Response(Response::Refused(_)), true)]));
    assert!(!matches!(app.answers[&second][..], [(Outcome::NotSent(_), _)]));
    assert_eq!(app.faults(), Vec::<String>::new());
    drop(app);
    daemon.stop();
}

#[test]
fn a_stream_that_ends_with_nothing_to_say_still_gives_its_ticket_its_one_last_answer() {
    let places = Places::new("client-stream");
    let git = std::process::Command::new("git").args(["init", "--quiet"]).current_dir(places.work("alpha")).status();
    assert!(git.unwrap().success());
    let daemon = Daemon::start(&places);
    let mut app = App::start(&places);
    let added = app.client.add_project(Machine::HERE, places.work("alpha"));
    app.answer(added);
    app.client.open_new_thread(NewThread::named(Some("test".to_owned()), places.work("alpha")));
    app.client.type_into(DraftOf::New, "first".to_owned());
    app.client.start_new(Machine::HERE, false);
    let Notice::Started(at) = app.until(|notice, _| matches!(notice, Notice::Started(_))) else { unreachable!() };

    // Where the folder stands, and then the stream's end, which says nothing more.
    let status = app.client.git_status(at);
    app.until(|notice, _| matches!(notice, Notice::Answered { ticket, last: true, .. } if *ticket == status));

    assert!(matches!(app.answers[&status][..], [.., (Outcome::Response(_), false), (Outcome::Ended, true)]));
    assert_eq!(app.faults(), Vec::<String>::new());
    drop(app);
    daemon.stop();
}

#[test]
fn a_thread_the_app_started_or_forked_stays_held_until_the_app_shows_it_however_long_that_takes() {
    let places = Places::new("client-opened");
    let daemon = Daemon::start(&places);
    let mut app = App::start(&places);
    let added = app.client.add_project(Machine::HERE, places.work("alpha"));
    app.answer(added);
    app.client.open_new_thread(NewThread::named(Some("test".to_owned()), places.work("alpha")));
    app.client.type_into(DraftOf::New, "first".to_owned());
    app.client.start_new(Machine::HERE, false);
    // As an app does, which hands the notice to its own thread before it shows what it names, here after the daemon
    // has had time to settle the thread.
    let Notice::Started(at) = app.until(|notice, _| matches!(notice, Notice::Started(_))) else { unreachable!() };
    std::thread::sleep(std::time::Duration::from_millis(500));
    app.client.show(Shown { page: Page::Thread(at), ..Shown::default() });
    let reply = app.replied(at, 2).items[1].id;

    let fork = app.client.fork_thread(at, reply);
    let Outcome::Response(Response::Thread(ThreadResponse::Opened(id))) = app.answer(fork) else { panic!() };
    let forked = ThreadAt::new(Machine::HERE, id);
    std::thread::sleep(std::time::Duration::from_millis(500));
    app.client.show(Shown { page: Page::Thread(forked), ..Shown::default() });
    app.until(|_, snapshot| snapshot.thread(forked).is_some_and(|of| of.thread().items.len() == 2));

    assert_eq!(app.faults(), Vec::<String>::new());
    drop(app);
    daemon.stop();
}

#[test]
fn a_thread_released_unshown_keeps_what_was_typed_and_sent_on_it() {
    let places = Places::new("client-released");
    let daemon = Daemon::start(&places);
    let mut app = App::start(&places);
    let added = app.client.add_project(Machine::HERE, places.work("alpha"));
    app.answer(added);
    app.client.open_new_thread(NewThread::named(Some("test".to_owned()), places.work("alpha")));
    app.client.type_into(DraftOf::New, "first".to_owned());
    app.client.start_new(Machine::HERE, false);
    app.client.type_into(DraftOf::New, "typed while it started".to_owned());
    // The user moved on before it started, so the app will not show it.
    let Notice::Started(at) = app.until(|notice, _| matches!(notice, Notice::Started(_))) else { unreachable!() };
    app.client.release(at);
    app.replied(at, 2);
    assert_eq!(app.client.snapshot().draft(DraftOf::Thread(at)).text, "typed while it started");

    // Opened from elsewhere, and the user switched away before it showed.
    let opened = app.client.open(at);
    app.client.release(at);
    app.answer(opened);
    assert_eq!(app.client.snapshot().draft(DraftOf::Thread(at)).text, "typed while it started");
    assert_eq!(app.faults(), Vec::<String>::new());
    drop(app);
    daemon.stop();
}
