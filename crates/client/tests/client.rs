//! Through [`Client`] alone, as a native app meets it: an observer told on the library's thread, and snapshots read on
//! the app's. Each notice is checked against the snapshot as it is told, as an app that reads the snapshot on a notice
//! draws what the snapshot says: a notice ahead of its snapshot draws nothing wrong until the next notice, if one comes.

mod served;

use lithium_client::chooser;
use lithium_client::client::{Client, Notice, Observer, Outcome, Snapshot, Ticket};
use lithium_client::comments::{Comment, MessageContext, Point, Rows, Side};
use lithium_client::daemons::{NotSent, Page, Shown};
use lithium_client::machine::{Machine, ThreadAt};
use lithium_client::message_box::typing::Typing;
use lithium_client::new_thread::{Handoff, NewThread};
use lithium_client::reopen::{Left, Typed};
use lithium_client::response::Response;
use lithium_client::response::project::ProjectResponse;
use lithium_client::response::thread::ThreadResponse;
use lithium_client::revision::Revision;
use lithium_client::unsent::DraftOf;
use lithium_protocol::{Bytes, ItemKind, Selection, Thread, ThreadId, Upload};
use lithiumd::{Agent, Agents, TestAgent, Turn, TurnFuture, TurnStart};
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
        Self::resuming(places, Typed::default())
    }

    /// As an app that an update replaced starts, with what the one before it left.
    fn resuming(places: &Places, typed: Typed) -> Self {
        let (sender, told) = channel();
        let (client, faults) = (Arc::new(OnceLock::new()), Arc::new(Mutex::default()));
        let observer = Checked {
            client: client.clone(),
            told: Mutex::new(sender),
            faults: faults.clone(),
            seen: Mutex::default(),
        };
        let started = Arc::new(
            Client::start(places.socket().to_string_lossy().into_owned(), None, Box::new(observer), typed).unwrap(),
        );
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

#[test]
fn all_that_was_typed_when_an_update_replaced_the_app_is_in_the_first_snapshot_of_the_one_in_its_place() {
    // Keep the first turn running so the second message stays editable across the update.
    struct Working;

    impl Agent for Working {
        fn run_turn<'a>(&'a mut self, _: TurnStart<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
            turn.taken_up();
            Box::pin(std::future::pending())
        }
    }

    let places = Places::new("client-resumed");
    let agents = Agents::new().register_choosing("test", |_, _| Box::new(Working), TestAgent::lister());
    let daemon = Daemon::with_agents(&places, agents);
    let mut app = App::start(&places);
    for work in ["alpha", "beta"] {
        let added = app.client.add_project(Machine::HERE, places.work(work));
        app.answer(added);
    }
    app.client.open_new_thread(NewThread::named(Some("test".to_owned()), places.work("alpha")));
    app.client.type_into(DraftOf::New, "first".to_owned());
    app.client.start_new(Machine::HERE, false);
    let Notice::Started(at) = app.until(|notice, _| matches!(notice, Notice::Started(_))) else { unreachable!() };
    app.client.send(at, "waiting".to_owned(), None);
    let waiting = |snapshot: &Snapshot| {
        let thread = snapshot.thread(at)?.thread();
        let message = thread.next_waiting()?;
        (message.text == "waiting").then_some(message.id)
    };
    app.until(|_, snapshot| waiting(snapshot).is_some());
    let waiting = waiting(&app.client.snapshot()).unwrap();

    // An unsent message with a file and a comment, an edit of the message that waits, and a model chosen.
    let thread = DraftOf::Thread(at);
    app.client.type_into(thread, "unsent".to_owned());
    let file = Upload {
        name: "a.txt".to_owned(),
        media_type: "text/plain".to_owned(),
        bytes: Bytes(b"hi".to_vec()),
        pasted: false,
    };
    app.client.attach_files(thread, vec![file.clone()]);
    let line = Point { side: Side::New, number: 3 };
    let comment = Comment {
        path: "README.md".to_owned(),
        section: "Changes".to_owned(),
        first: line,
        last: line,
        rows: Rows { first: 1, last: 1 },
        range: "+3".to_owned(),
        text: "Why?".to_owned(),
        diff: "@@ -2,0 +3,1 @@\n+line".to_owned(),
    };
    app.client.add_comment(thread, comment.clone());
    app.client.edit_next(at);
    app.client.type_into(thread, "waiting, edited".to_owned());
    let second = Selection { model: Some("second".to_owned()), ..Selection::default() };
    app.client.apply_choice(Some(at), "test".to_owned(), second.clone(), chooser::Part::Model);
    // A new thread put aside with its words, and the page's own in a project not used last, as a handoff to a new
    // worktree from a chosen branch.
    app.client.open_new_thread(NewThread::named(Some("test".to_owned()), places.work("alpha")));
    app.client.type_into(DraftOf::New, "put aside".to_owned());
    app.client.leave_new(Machine::HERE, false);
    let handoff = Handoff { source: at.id, folder: places.work("beta") };
    let new = NewThread {
        handoff: Some(handoff),
        base: Some("main".to_owned()),
        worktree: true,
        branch: "task".to_owned(),
        ..NewThread::named(Some("test".to_owned()), places.work("beta"))
    };
    app.client.open_new_thread(new.clone());
    app.client.type_into(DraftOf::New, "on the page".to_owned());

    let left = Left { version: "0.0.1".to_owned(), typed: app.client.typed(), ..Left::default() };
    let file_left = left.write(places.folder.path()).unwrap();
    drop(app);
    let mut app = App::resuming(&places, Left::read(file_left).unwrap().typed);

    // Before the app can do anything, as placing its new thread in the project used last.
    let first = app.client.snapshot();
    assert_eq!(first.new_thread().choices, new);
    assert_eq!(first.draft(DraftOf::New).text, "on the page");
    let aside: Vec<_> = first.new_thread().aside.parked.iter().map(|(_, parked)| parked.input.text.clone()).collect();
    assert_eq!(aside, ["put aside"]);
    let draft = first.draft(thread);
    assert_eq!(draft.text, "unsent");
    assert_eq!(draft.files, [file]);
    assert_eq!(draft.contexts, [MessageContext::Comment(comment)]);
    let edit = draft.edit.unwrap();
    assert_eq!(edit.message, waiting);
    assert_eq!(edit.original, "waiting");
    assert_eq!(edit.typed, "waiting, edited");

    // The chosen model is visible once the thread is open.
    let opened = app.client.open(at);
    app.answer(opened);
    assert_eq!(app.client.snapshot().thread(at).unwrap().selection(), Some(second));
    assert_eq!(app.faults(), Vec::<String>::new());
    drop(app);
    daemon.stop();
}

#[test]
fn a_message_given_back_never_takes_the_place_of_words_typed_since() {
    let places = Places::new("typing");
    let _daemon = Daemon::start(&places);
    let mut app = App::start(&places);
    let (of, mut typing) = (DraftOf::New, Typing::default());
    let holds = |snapshot: &Snapshot, text: &str| snapshot.draft(of).text == text;

    typing.typed(&app.client, of, "sent".to_owned());
    app.until(|_, snapshot| holds(snapshot, "sent"));
    // The box empties as the message goes, and its user types on while the library still holds the message.
    let before = app.client.snapshot();
    app.client.clear_draft(of);
    typing.typed(&app.client, of, String::new());
    typing.typed(&app.client, of, "typed".to_owned());
    assert_eq!(typing.follow(&before, of, "typed"), None);
    app.until(|_, snapshot| holds(snapshot, "typed"));
    assert_eq!(typing.follow(&app.client.snapshot(), of, "typed"), None);

    // It is given back, and more is typed before the box shows it.
    app.client.put_back(of, "sent".to_owned());
    typing.typed(&app.client, of, "typed s".to_owned());
    typing.typed(&app.client, of, "typed since".to_owned());
    app.until(|_, snapshot| holds(snapshot, "sent\ntyped since"));
    let shown = typing.follow(&app.client.snapshot(), of, "typed since");
    assert_eq!(shown.as_deref(), Some("sent\ntyped since"));

    // Shown, it is the box's as any other words are.
    typing.typed(&app.client, of, "typed since".to_owned());
    app.until(|_, snapshot| holds(snapshot, "typed since"));
    assert_eq!(typing.follow(&app.client.snapshot(), of, "typed since"), None);
}
