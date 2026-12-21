//! The entry point for native apps: one object, [`Client`], that any of the app's threads holds and calls. The library
//! runs on a thread of its own, which alone holds what the daemons said and what the user typed, so that nothing inside
//! needs a lock. The app posts commands to it, each answered later under the [`Ticket`] it returns at once; reads an
//! owned [`Snapshot`] of what it holds, which never waits on the library; and hears through its [`Observer`] what moved
//! and what came of what it asked.
//!
//! Carrying another of [`Daemons`]' commands across is a method here of a line or two: [`Client::ask`] of one that
//! reaches a daemon, [`Client::change`] of one that only changes what the library holds. Carrying another read is a
//! part of [`Snapshot`], filled where the library's thread publishes.
//!
//! Everything public here is plain data, an object, or a trait the app implements, so that a binding tool can carry it
//! to Swift and Kotlin.

mod owner;
mod snapshot;

use crate::daemons::{Daemons, NotChanged, NotReopened, NotSent, Shown};
use crate::link::Disconnected;
use crate::machine::{Machine, ThreadAt};
use crate::new_thread::NewThread;
use crate::response::Response;
use crate::unsent::DraftOf;
use lithium_protocol::{Answer, ItemId, OrganizeAction, Reply, RuntimeMode, Selection, SendId, ThreadId};
use owner::{Owner, Post, Published, Sent};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

pub use snapshot::{MachineState, NewThreadState, OfThread, Snapshot};

/// Told on the library's own thread, holding nothing of the library's, so it may call anything of [`Client`]'s. It must
/// return soon: the library tells nothing more, and takes nothing more the daemons say, until it does. An app that draws
/// on a thread of its own passes each notice there and reads the snapshot when it draws.
pub trait Observer: Send + Sync {
    fn notice(&self, notice: Notice);
}

/// Names one command the app gave, so that it can tell what came of it from what came of every other.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Ticket(u64);

/// What happened, told once the snapshot holds it.
#[derive(Clone, Debug)]
pub enum Notice {
    /// The thread's copy, or what its next message would run on, moved, or the library let go of it. What changed of
    /// the thread is [`OfThread::since`] the revision last drawn.
    Thread(ThreadAt),
    /// A part of what the library holds moved.
    Changed(Part),
    /// What came of the command that gave out `ticket`. After its `last`, nothing more comes under it; every ticket
    /// has one.
    Answered {
        ticket: Ticket,
        outcome: Outcome,
        last: bool,
    },
    /// Whatever the link carried that the daemon had yet to answer is answered [`Outcome::Dropped`]. Where no
    /// connection is to come, what it had yet to take is back in the boxes of `given_back`, and of the new thread with
    /// `start_given_back`; else it goes again once the link is back.
    Dropped {
        machine: Machine,
        disconnected: Disconnected,
        given_back: Vec<ThreadId>,
        start_given_back: bool,
    },
    /// The link is back, and is asked again for the workspace and for each thread followed.
    Reconnected(Machine),
    /// A thread followed when the link dropped is followed again on the new connection.
    Reopened(ThreadAt),
    /// The new thread last started was made, and is held and followed, with its first message handed to it.
    Started(ThreadAt),
    /// The daemon would not make the new thread last started, and its first message is back in the new thread's box.
    NotStarted {
        reason: String,
    },
    /// A thread followed when the link dropped that the daemon did not open again.
    NotReopened {
        at: ThreadAt,
        why: NotReopened,
    },
    NotStopped {
        at: ThreadAt,
        task: u32,
        reason: String,
    },
    /// The daemon refused a message sent.
    NotKept {
        at: ThreadAt,
        send_id: SendId,
        reason: String,
    },
    /// The daemon did not edit or remove the message waiting. An edit not made is back in the thread's box.
    NotChanged {
        at: ThreadAt,
        item: ItemId,
        why: NotChanged,
    },
    /// The daemon no longer has the thread, which was deleted or lost.
    Gone(ThreadAt),
    /// The machine left the group.
    Went(Machine),
}

/// A part of [`Snapshot`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Part {
    /// The group's machines, and how each link stands.
    Machines,
    /// The projects and threads each daemon lists.
    List,
    /// What each daemon offers.
    Offers,
    Models,
    Drafts,
    /// The new thread the page would start, and what it would start on.
    NewThread,
}

/// What came of a command.
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    /// What the daemon answered. A command that follows something answers more than once.
    Response(Response),
    /// Taken by the library: handed to the link, or, of a message, held to be sent until the daemon shows it took it.
    /// What it does is read from the snapshot as the daemon tells it.
    Taken,
    NotSent(NotSent),
    /// The link dropped before the daemon answered.
    Dropped,
}

/// Why the client did not start, in words for the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartFailed {
    pub reason: String,
}

impl std::fmt::Display for StartFailed {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.reason)
    }
}

impl std::error::Error for StartFailed {}

/// A binding tool calls it from whatever thread the app is on.
const _: fn() = || {
    fn shared<T: Send + Sync>() {}
    shared::<Client>();
};

pub struct Client {
    posts: Sender<Post>,
    published: Arc<Published>,
    tickets: AtomicU64,
    owner: Option<JoinHandle<()>>,
}

impl Client {
    /// Links to the daemon at `socket`, and to the member of its group named `on` with it, lists the group, and starts
    /// the library's thread, which tells `observer` from then on. Returns once the first snapshot is published, or why
    /// it could not be. The page shows a new thread on the machine started on until [`Client::show`] says otherwise.
    pub fn start(socket: PathBuf, on: Option<String>, observer: Box<dyn Observer>) -> Result<Self, StartFailed> {
        let (posts, taken) = mpsc::channel();
        let published = Arc::new(Mutex::default());
        let (started, starting) = mpsc::sync_channel(1);
        let owner = std::thread::Builder::new().name("lithium-client".to_owned()).spawn({
            let (posts, published) = (posts.clone(), published.clone());
            move || match owner::start(socket, on, observer, posts, published) {
                Ok(owner) => {
                    _ = started.send(Ok(()));
                    owner.run(&taken);
                }
                Err(failed) => _ = started.send(Err(failed)),
            }
        });
        let owner = owner.map_err(|error| StartFailed { reason: error.to_string() })?;
        let ended = || StartFailed { reason: "the client's thread ended as it started".to_owned() };
        starting.recv().map_err(|_| ended())??;
        Ok(Self { posts, published, tickets: AtomicU64::new(0), owner: Some(owner) })
    }

    /// What the library holds, as it stood when last published.
    pub fn snapshot(&self) -> Arc<Snapshot> {
        owner::read(&self.published)
    }

    /// The library follows what the app shows, and leaves what nothing does.
    pub fn show(&self, shown: Shown) {
        self.post(move |owner| owner.shown = shown);
    }

    /// Nothing more comes under the ticket, as the app no longer waits on it.
    pub fn stop_hearing(&self, ticket: Ticket) {
        self.post(move |owner| owner.stop_hearing(ticket));
    }

    /// Of a command that reaches a daemon: its ticket, given at once, under which the app hears what came of it.
    fn ask<S: Sent>(&self, command: impl FnOnce(&mut Daemons) -> S + Send + 'static) -> Ticket {
        let ticket = Ticket(self.tickets.fetch_add(1, Ordering::Relaxed));
        self.post(move |owner| {
            let went = command(&mut owner.daemons).went();
            owner.went(ticket, went);
        });
        ticket
    }

    /// Of a command that only changes what the library holds, read from the snapshot once it has.
    fn change(&self, command: impl FnOnce(&mut Daemons) + Send + 'static) {
        self.post(move |owner| command(&mut owner.daemons));
    }

    fn post(&self, run: impl FnOnce(&mut Owner) + Send + 'static) {
        // Fails only once the library's thread has ended, which it does only as this ends.
        _ = self.posts.send(Post::Run(Box::new(run)));
    }
}

/// The commands, each as [`Daemons`]' own says.
impl Client {
    pub fn open(&self, at: ThreadAt) -> Ticket {
        self.ask(move |daemons| daemons.open(at))
    }

    /// Of a thread that went or was not opened again, once the app is done with it.
    pub fn let_go(&self, at: ThreadAt) {
        self.change(move |daemons| _ = daemons.let_go(at));
    }

    pub fn connect(&self, machine: Machine) {
        self.change(move |daemons| daemons.connect(machine));
    }

    pub fn type_into(&self, of: DraftOf, text: String) {
        self.change(move |daemons| daemons.type_into(of, text));
    }

    pub fn put_back(&self, of: DraftOf, text: String) {
        self.change(move |daemons| daemons.put_back(of, text));
    }

    pub fn clear_draft(&self, of: DraftOf) {
        self.change(move |daemons| daemons.clear_draft(of));
    }

    /// Sends `text` as the user's message, joining the running turn `steer`, or else waiting its own.
    pub fn send(&self, at: ThreadAt, text: String, steer: Option<ItemId>) -> Ticket {
        self.ask(move |daemons| daemons.send_typed(at, text, steer))
    }

    /// Sends what the thread's box holds.
    pub fn send_draft(&self, at: ThreadAt, steer: Option<ItemId>) -> Ticket {
        self.ask(move |daemons| daemons.send_draft(at, steer))
    }

    pub fn resume_thread(&self, at: ThreadAt) -> Ticket {
        self.ask(move |daemons| daemons.resume_thread(at))
    }

    pub fn stop_thread(&self, at: ThreadAt) -> Ticket {
        self.ask(move |daemons| daemons.stop_thread(at))
    }

    pub fn interrupt_turn(&self, at: ThreadAt, turn: ItemId) -> Ticket {
        self.ask(move |daemons| daemons.interrupt_turn(at, turn))
    }

    pub fn stop_subagent(&self, at: ThreadAt, task: u32) -> Ticket {
        self.ask(move |daemons| daemons.stop_subagent(at, task))
    }

    pub fn answer_request(&self, at: ThreadAt, item: ItemId, answer: Answer) -> Ticket {
        self.ask(move |daemons| daemons.answer_request(at, item, answer))
    }

    pub fn reply_to_questions(&self, at: ThreadAt, item: ItemId, first: u32, replies: Vec<Reply>) -> Ticket {
        self.ask(move |daemons| daemons.reply_to_questions(at, item, first, replies))
    }

    /// What the thread's next message runs on.
    pub fn choose(&self, at: ThreadAt, agent: String, selection: Selection) {
        self.change(move |daemons| daemons.choose(at, agent, selection));
    }

    pub fn open_new_thread(&self, new: NewThread) {
        self.change(move |daemons| daemons.open_new_thread(new));
    }

    pub fn move_new(&self, machine: Machine, folder: String) {
        self.change(move |daemons| daemons.move_new(machine, folder));
    }

    pub fn choose_new_model(&self, agent: String, selection: Selection) {
        self.change(move |daemons| daemons.choose_new_model(agent, selection));
    }

    pub fn choose_new_mode(&self, mode: RuntimeMode) {
        self.change(move |daemons| daemons.choose_new_mode(mode));
    }

    pub fn choose_new_plan(&self, plan: bool) {
        self.change(move |daemons| daemons.choose_new_plan(plan));
    }

    /// Starts the new thread on `machine` with what its box holds as its first message: [`Notice::Started`] once made,
    /// or [`Notice::NotStarted`].
    pub fn start_new(&self, machine: Machine, alone: bool) -> Ticket {
        self.ask(move |daemons| daemons.start(machine, alone))
    }

    pub fn refresh_models(&self, machine: Machine, agent: String) -> Ticket {
        self.ask(move |daemons| daemons.refresh_models(machine, agent))
    }

    pub fn organize_thread(&self, at: ThreadAt, change: OrganizeAction) -> Ticket {
        self.ask(move |daemons| daemons.organize_thread(at, change))
    }

    pub fn fork_thread(&self, at: ThreadAt, reply: ItemId) -> Ticket {
        self.ask(move |daemons| daemons.fork_thread(at, reply))
    }

    pub fn delete_thread(&self, at: ThreadAt, remove_worktree: bool) -> Ticket {
        self.ask(move |daemons| daemons.delete_thread(at, remove_worktree))
    }

    pub fn mark_seen(&self, at: ThreadAt, turn: ItemId) -> Ticket {
        self.ask(move |daemons| daemons.mark_seen(at, turn))
    }

    pub fn add_project(&self, machine: Machine, folder: String) -> Ticket {
        self.ask(move |daemons| daemons.add_project(machine, folder))
    }
}

impl Drop for Client {
    /// The links close and the library's thread ends before this returns, unless it is the library's own thread that
    /// lets the client go, from its observer.
    fn drop(&mut self) {
        _ = self.posts.send(Post::End);
        if let Some(owner) = self.owner.take()
            && owner.thread().id() != std::thread::current().id()
        {
            _ = owner.join();
        }
    }
}
