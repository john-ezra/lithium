//! Sets up a scratch daemon, which only the check or the person checking started, for the iPhone app to be seen against:
//! threads with the daemon's test agent in a few projects, in the standings that agent can leave them in, and one more
//! thread started as from another interface. It talks to the daemon at the socket it is given, as every app does, and
//! never to any other.
//!
//! lithium-ios-fixture <socket> seed <folder>     threads in projects made in new folders under <folder>
//! lithium-ios-fixture <socket> start <folder> <first message>
//! lithium-ios-fixture <socket> send <title> <message>   a message to the thread of that title
//! lithium-ios-fixture <socket> runs <title>      of each thread of that title, a line each, the folder it was started in and
//!                                               what it runs on: its agent, model, options and permissions
//! lithium-ios-fixture <socket> unread            the titles of the threads with a reply not yet read, a line each
//! lithium-ios-fixture <socket> link              a link that pairs a phone, as `lithium pair --phone` prints
//! lithium-ios-fixture <socket> phones            the names of the phones paired now, a line each
//! lithium-ios-fixture <socket> forget <name>     removes the phone, as `lithium pair --forget-phone` does

use lithium_client::chooser::mode_name;
use lithium_client::client::{Client, Notice, Observer, Outcome, Snapshot, StartFailed};
use lithium_client::daemons::{Page, Shown};
use lithium_client::data::OrganizeAction;
use lithium_client::link::{Link, Outage};
use lithium_client::machine::{Machine, ThreadAt};
use lithium_client::new_thread::NewThread;
use lithium_client::reopen::Typed;
use lithium_client::response::Response;
use lithium_client::response::machines::MachinesResponse;
use lithium_client::unsent::DraftOf;
use std::path::Path;
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

/// Longer than the test agent takes to answer, by far.
const WAIT: Duration = Duration::from_secs(30);

struct Told(Mutex<Sender<Notice>>);

impl Observer for Told {
    fn notice(&self, notice: Notice) {
        _ = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner).send(notice);
    }
}

struct Fixture {
    client: Client,
    told: Receiver<Notice>,
}

/// How a seeded thread is left.
enum Left {
    Read,
    Unread,
    Pinned,
    Settled,
}

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let fixture = |socket: &str| connect(|| Fixture::start(socket), |error| error.outage == Outage::Retrying);
    match arguments.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [socket, "seed", folder] => {
            let fixture = fixture(socket);
            let seeded = [
                ("atlas", "Draw the first page", Left::Read),
                ("atlas", "Write the release notes", Left::Unread),
                ("atlas", "Pretend to work on the greeting", Left::Unread),
                ("beacon", "Check the build", Left::Pinned),
                ("beacon", "Tidy the old branch", Left::Settled),
                ("comet", "Plan the next slice", Left::Unread),
            ];
            for (project, first, left) in seeded {
                let folder = Path::new(folder).join(project);
                std::fs::create_dir_all(&folder).unwrap_or_else(|error| fail(&error.to_string()));
                let at = fixture.begin(&folder.to_string_lossy(), first);
                fixture.leave(at, left);
            }
        }
        [socket, "start", folder, first] => {
            fixture(socket).begin(folder, first);
        }
        [socket, "send", title, message] => fixture(socket).send(title, message),
        [socket, "runs", title] => fixture(socket).runs(title),
        [socket, "unread"] => fixture(socket).unread(),
        [socket, "link"] => match on_the_machine(socket, async |link| link.make_phone_code(None).await) {
            MachinesResponse::Code { code, listening, .. } => println!("{}", code.phone_link(&listening)),
            other => fail(&format!("the daemon made no code: {other:?}")),
        },
        [socket, "phones"] => match on_the_machine(socket, async |link| link.list_phones().await) {
            MachinesResponse::Phones(phones) => phones.paired.iter().for_each(|phone| println!("{}", phone.name)),
            other => fail(&format!("the daemon listed no phones: {other:?}")),
        },
        [socket, "forget", name] => {
            let name = name.to_owned();
            match on_the_machine(socket, async |link| link.forget_phone(name).await) {
                MachinesResponse::Done => {}
                other => fail(&format!("the daemon did not forget the phone: {other:?}")),
            }
        }
        _ => fail(
            "lithium-ios-fixture <socket> seed <folder> | start <folder> <message> | send <title> <message> | runs <title> | \
             unread | link | phones | forget <name>",
        ),
    }
}

/// A busy simulator can keep the daemon from answering the hello in time. Only the connection can be tried again:
/// once a request has gone out, a missing answer does not mean the daemon did not take it.
fn connect<T, E: std::fmt::Display>(open: impl Fn() -> Result<T, E>, retry: impl Fn(&E) -> bool) -> T {
    let started = Instant::now();
    loop {
        match open() {
            Ok(connected) => return connected,
            Err(error) if retry(&error) && started.elapsed() < WAIT => std::thread::sleep(Duration::from_millis(250)),
            Err(error) => fail(&error.to_string()),
        }
    }
}

/// What the machine itself answers, as `lithium pair` asks it.
fn on_the_machine(socket: &str, ask: impl AsyncFnOnce(&mut Link) -> Response) -> MachinesResponse {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build();
    let runtime = runtime.unwrap_or_else(|error| fail(&error.to_string()));
    let mut link = connect(
        || runtime.block_on(Link::connect_for_machines(socket)),
        |error| error.kind() == std::io::ErrorKind::TimedOut,
    );
    match runtime.block_on(ask(&mut link)) {
        Response::Machines(response) => response,
        other => fail(&format!("the daemon answered otherwise: {other:?}")),
    }
}

fn fail(reason: &str) -> ! {
    eprintln!("lithium-ios-fixture: {reason}");
    std::process::exit(1);
}

impl Fixture {
    fn start(socket: &str) -> Result<Self, StartFailed> {
        let (sender, told) = channel();
        let observer = Box::new(Told(Mutex::new(sender)));
        let client = Client::start(socket.to_owned(), None, observer, Typed::default())?;
        Ok(Self { client, told })
    }

    fn until<T>(&self, found: impl Fn(&Notice, &Snapshot) -> Option<T>) -> T {
        loop {
            let notice = self.told.recv_timeout(WAIT).unwrap_or_else(|_| fail("the daemon went quiet"));
            if let Some(found) = found(&notice, &self.client.snapshot()) {
                return found;
            }
        }
    }

    /// As [`Self::until`], of what may be so already.
    fn once<T>(&self, found: impl Fn(&Snapshot) -> Option<T>) -> T {
        found(&self.client.snapshot()).unwrap_or_else(|| self.until(|_, snapshot| found(snapshot)))
    }

    /// A thread with the test agent in `folder`, which is made a project where it is none, begun with `first`, which
    /// the daemon has taken: until it has, ending this program would leave the thread without it.
    fn begin(&self, folder: &str, first: &str) -> ThreadAt {
        self.client.open_new_thread(NewThread::named(Some("test".to_owned()), folder.to_owned()));
        self.client.type_into(DraftOf::New, first.to_owned());
        self.client.start_new(Machine::HERE, false);
        let at = self.until(|notice, _| match notice {
            Notice::Started(at) => Some(*at),
            Notice::NotStarted { reason } => fail(reason),
            _ => None,
        });
        self.taken(at);
        at
    }

    /// Waits until the daemon has taken everything sent to the thread.
    fn taken(&self, at: ThreadAt) {
        self.once(|snapshot| snapshot.thread(at).filter(|thread| !thread.unsettled()).map(|_| ()));
    }

    /// Once the daemon has listed its threads, which it does as one, as it keeps what they are seen to.
    fn unread(&self) {
        let list = self.once(|snapshot| Some(snapshot.list()).filter(|list| !list.threads.is_empty()));
        list.threads.values().filter(|thread| thread.unseen).for_each(|thread| println!("{}", thread.title));
    }

    /// `message` to the thread titled `title`, as from another interface.
    fn send(&self, title: &str, message: &str) {
        let at = self.once(|snapshot| {
            snapshot.list().threads.iter().find(|(_, thread)| thread.title == title).map(|(at, _)| *at)
        });
        self.client.open(at);
        self.once(|snapshot| snapshot.thread(at).map(|_| ()));
        self.client.send(at, message.to_owned(), None);
        // Only once the library has taken the message does the thread stand unsettled.
        self.until(|notice, _| matches!(notice, Notice::Answered { outcome: Outcome::Taken, .. }).then_some(()));
        self.taken(at);
    }

    /// As the daemon has each thread titled so, once it has listed its threads.
    fn runs(&self, title: &str) {
        let list = self.once(|snapshot| Some(snapshot.list()).filter(|list| !list.threads.is_empty()));
        for (&at, _) in list.threads.iter().filter(|(_, thread)| thread.title == title) {
            self.client.open(at);
            let thread = self.once(|snapshot| Some(snapshot.thread(at)?.thread()));
            let selection = thread.selection.clone().unwrap_or_default();
            let options = selection.options.values().map(|value| value.label.as_str());
            let runs_on = [thread.agent.as_str(), selection.model.as_deref().unwrap_or("no model")];
            let runs_on: Vec<_> = runs_on.into_iter().chain(options).chain([mode_name(selection.mode)]).collect();
            println!("{} {}", thread.folder, runs_on.join(" · "));
        }
    }

    /// Waits for the agent's reply, and leaves the thread as `left` says.
    fn leave(&self, at: ThreadAt, left: Left) {
        self.client.show(Shown { page: Page::Thread(at), ..Shown::default() });
        let ended = self.until(|_, snapshot| {
            let thread = snapshot.thread(at)?.thread();
            thread.running_turn.is_none().then_some(thread.ended).flatten()
        });
        match left {
            Left::Unread => {}
            Left::Read => _ = self.client.mark_seen(at, ended),
            Left::Pinned => {
                self.client.mark_seen(at, ended);
                self.client.organize_thread(at, OrganizeAction::Pin);
            }
            Left::Settled => {
                self.client.mark_seen(at, ended);
                self.client.organize_thread(at, OrganizeAction::Settle);
            }
        }
        self.once(|snapshot| {
            let listed = snapshot.list();
            let thread = listed.threads.get(&at)?;
            let done = match left {
                Left::Unread => thread.unseen,
                Left::Read => !thread.unseen,
                Left::Pinned => !thread.unseen && thread.place.pinned.is_some(),
                Left::Settled => thread.place.settled.is_some(),
            };
            done.then_some(())
        });
        self.client.show(Shown::default());
    }
}
