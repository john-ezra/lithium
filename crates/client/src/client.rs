//! The entry point for native apps: one object, [`Client`], that any of the app's threads holds and calls. The library
//! runs on a thread of its own, which alone holds what the daemons said and what the user typed, so that nothing inside
//! needs a lock. The app posts commands to it, each answered later under the [`Ticket`] it returns at once; reads an
//! owned [`Snapshot`] of what it holds, which never waits on the library; and hears through its [`Observer`] what moved
//! and what came of what it asked.
//!
//! The commands and the reads are laid out by area, a file to each, as [`crate::commands`] lays out [`Daemons`]' own:
//! each file holds the area's commands, as [`Daemons`]' own say, the part of [`Snapshot`] they show with how it is read,
//! and the methods of [`Snapshot`] that read it. Carrying another command across is a method of a line or two in its
//! area's file: `Client::ask` of one that reaches a daemon, `Client::change` of one that only changes what the
//! library holds. Carrying another read is a field of the area's part, filled where the part is read, and the method
//! beside it that reads it, or a method that works it out from what the snapshot already holds.
//!
//! Everything public here is meant to be plain data, an object, or a trait the app implements, so that a binding tool
//! can carry it to Swift and Kotlin. Some of it does not carry yet: [`crate::thread_list::ThreadList`], shared with the
//! terminal interface, holds private fields beside its public ones, and tuples, `Result`s, `Box`es, borrowed
//! arguments, `usize`, `SocketAddr` and `BTreeMap` appear in a few reads, commands and the responses they carry.

mod agent;
mod browser;
mod drafts;
mod files;
mod git;
mod linear;
mod machines;
mod new_thread;
mod owner;
mod page;
mod project;
mod pull_request;
mod schedule;
mod search;
mod snapshot;
mod terminal;
mod thread;
mod usage;

use crate::connection_log::ConnectionLog;
use crate::daemons::{Daemons, NotChanged, NotReopened, NotSent, Shown};
use crate::link::{self, Disconnected, Outage, Route};
use crate::machine::{Machine, ThreadAt};
use crate::phone::{PairedDaemon, Remote};
use crate::reopen::Typed;
use crate::response::Response;
use crate::unsent::Draft;
use lithium_protocol::{ItemId, SendId, Thread, ThreadId};
use owner::{Owner, Post, Published, Sent};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

pub use machines::MachineState;
pub use new_thread::NewThreadState;
pub use page::PageFacts;
pub use snapshot::Snapshot;
pub use thread::{OfThread, PageHead};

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
    /// A different copy of this interface was installed from outside this window.
    InterfaceUpdated,
    /// The thread's copy, or what its next message would run on, moved, or the library let go of it. What changed of
    /// the thread is [`OfThread::since`] the revision last drawn. Told as well of a thread at work under one shown,
    /// which no copy need be held of, where what [`Snapshot`] says of what it asks or does there moved.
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
    /// A thread followed when the link dropped that the daemon did not open again. The library let go of it, and of
    /// what was typed or sent on it, which nothing could reach, as [`crate::gone`] says; `last` is its copy as the
    /// library last held it.
    NotReopened {
        at: ThreadAt,
        why: NotReopened,
        last: Option<Arc<Thread>>,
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
    /// The daemon did not take up the thread's failed run again.
    NotResumed {
        at: ThreadAt,
        reason: String,
    },
    /// The daemon no longer has the thread, which was deleted or lost. The library let go of it, and of what was typed
    /// or sent on it, which nothing could reach, as [`crate::gone`] says; `last` is its copy as the library last held
    /// it.
    Gone {
        at: ThreadAt,
        last: Option<Arc<Thread>>,
    },
    /// The machine left the group.
    Went(Machine),
}

/// A part of [`Snapshot`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Part {
    /// The group's machines, and how each link stands.
    Machines,
    /// The projects and threads each daemon lists, which of them are one, and those being removed.
    List,
    /// What each daemon offers.
    Offers,
    /// The models each agent lists, and the user's favorites among them.
    Models,
    /// The commands and skills each agent offers in a folder.
    Commands,
    Drafts,
    /// The new thread the page would start, and what it would start on.
    NewThread,
    /// Where the folders asked about stand in Git, their branches, and those switching.
    Git,
    /// The scheduled tasks of the machines whose tasks are followed.
    Schedules,
    /// This machine's group as its daemon lists it, and how the group reaches it.
    Group,
}

/// What came of a command.
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    /// What the daemon answered. A command that follows something answers more than once.
    Response(Response),
    /// Taken by the library: handed to the link, or, of a message, held to be sent until the daemon shows it took it.
    /// What it does is read from the snapshot as the daemon tells it.
    Taken,
    /// Taken as [`Outcome::Taken`] is, as the message named `send_id`, which a [`Notice::NotKept`] then names should
    /// the daemon refuse it.
    Sent(SendId),
    /// The draft the command took out of the box, which is the app's to keep.
    Draft(Draft),
    NotSent(NotSent),
    /// The link dropped before the daemon answered.
    Dropped,
    /// Nothing more comes of it: what it followed ended with nothing to say, or a newer asking of the same overtook it.
    Ended,
}

impl Outcome {
    /// Why nothing came of the command, where its daemon refused it or never answered it.
    pub fn refused(&self) -> Option<&str> {
        match self {
            Self::Response(Response::Refused(reason)) => Some(reason),
            Self::Dropped => Some(link::DROPPED),
            Self::NotSent(_) => Some(link::UNREACHED),
            _ => None,
        }
    }
}

/// Why the client did not start, in words for the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartFailed {
    pub reason: String,
    /// Whether trying again can bring the link, as a drop says it: a daemon that is not running yet can be started,
    /// and one whose Lithium is older can be updated, while one whose Lithium is newer waits for a newer app.
    pub outage: Outage,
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
    /// Counts the edits told of a box's field.
    typed: AtomicU64,
    owner: Option<JoinHandle<()>>,
}

impl Client {
    /// Links to the daemon at `socket`, and to the member of its group named `on` with it, lists the group, and starts
    /// the library's thread, which tells `observer` from then on. Returns once the first snapshot is published, or why
    /// it could not be. The page shows a new thread on the machine started on until [`Client::show`] says otherwise.
    /// What an app that an update replaced had `typed` is held from the first snapshot, so nothing the app does as it
    /// opens, as placing its new thread, meets the library without it.
    pub fn start(
        socket: String,
        on: Option<String>,
        observer: Box<dyn Observer>,
        typed: Typed,
    ) -> Result<Self, StartFailed> {
        Self::through(Route::from(&socket), on, observer, typed)
    }

    /// As [`Client::start`], on a phone: links to the daemon it is `paired` with, which stands in everywhere for this
    /// machine's own, over one connection. Fails with [`Outage::Removed`] where that machine's user removed the phone.
    /// What becomes of that connection, from the first dial, is written to `log`.
    pub fn start_paired(
        paired: PairedDaemon,
        on: Option<String>,
        observer: Box<dyn Observer>,
        typed: Typed,
        log: ConnectionLog,
    ) -> Result<Self, StartFailed> {
        let refused = |reason| StartFailed { reason, outage: Outage::Refused };
        let remote = Remote::logging(paired, log).map_err(refused)?;
        Self::through(Route::from(remote), on, observer, typed)
    }

    fn through(
        route: Route,
        on: Option<String>,
        observer: Box<dyn Observer>,
        typed: Typed,
    ) -> Result<Self, StartFailed> {
        let (posts, taken) = mpsc::channel();
        let published = Arc::new(Mutex::default());
        let (started, starting) = mpsc::sync_channel(1);
        let owner = std::thread::Builder::new().name("lithium-client".to_owned()).spawn({
            let (posts, published) = (posts.clone(), published.clone());
            move || match owner::start(route, on, observer, typed, posts, published) {
                Ok(owner) => {
                    _ = started.send(Ok(()));
                    owner.run(&taken);
                }
                Err(failed) => _ = started.send(Err(failed)),
            }
        });
        let owner = owner.map_err(|error| StartFailed { reason: error.to_string(), outage: Outage::Retrying })?;
        let ended =
            || StartFailed { reason: "the client's thread ended as it started".to_owned(), outage: Outage::Retrying };
        starting.recv().map_err(|_| ended())??;
        Ok(Self { posts, published, tickets: AtomicU64::new(0), typed: AtomicU64::new(0), owner: Some(owner) })
    }

    /// What the library holds, as it stood when last published.
    pub fn snapshot(&self) -> Arc<Snapshot> {
        owner::read(&self.published)
    }

    /// The library follows what the app shows, and what was opened, forked or started for it until it shows that or
    /// releases it, and leaves what nothing does.
    pub fn show(&self, shown: Shown) {
        self.post(move |owner| owner.shown = shown);
    }

    /// The app is back in front after the system held it still, as a phone does an app in the background: what it
    /// shows is brought up to date within moments, where a broken connection would otherwise go unnoticed until the
    /// daemon had been silent for over a minute.
    pub fn woke(&self) {
        self.change(|daemons| daemons.woke());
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

    /// As [`Client::ask`], of a command that makes a thread whose number the app learns from its answer, which is
    /// held for the app as [`Client::open`] holds one.
    fn make<S: Sent>(&self, command: impl FnOnce(&mut Daemons) -> S + Send + 'static) -> Ticket {
        let ticket = Ticket(self.tickets.fetch_add(1, Ordering::Relaxed));
        self.post(move |owner| {
            let went = command(&mut owner.daemons).went();
            owner.made(ticket, went);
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
