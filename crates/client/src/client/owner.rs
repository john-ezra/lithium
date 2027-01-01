//! The library's own thread, which alone touches [`Daemons`]: it runs what the app posts, takes what the links heard,
//! follows what the app shows, publishes what moved, and tells the app's observer, always in that order, so that a
//! snapshot is never behind the notice that announced it.

use super::snapshot::{Read, Snapshot};
use super::thread::{OfThread, Outlined, Standing};
use super::{Notice, Observer, Outcome, StartFailed, Ticket};
use crate::daemons::{self, Daemons, ThreadCopy};
use crate::inbox::{Inbox, Waker};
use crate::link::{Link, Links, Outage, Route};
use crate::machine::{Machine, Machines, ThreadAt};
use crate::reopen::Typed;
use crate::response::Response;
use crate::response::machines::MachinesResponse;
use crate::response::thread::ThreadResponse;
use crate::revision::Revision;
use crate::unsent::Draft;
use lithium_protocol::SendId;
use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex, PoisonError};

/// What the app's threads post to the library's.
pub(super) enum Post {
    Run(Box<dyn FnOnce(&mut Owner) + Send>),
    /// The links heard something.
    Wake,
    End,
}

/// What a command came to as the library's thread ran it.
pub(super) enum Went {
    /// Asked of a daemon, whose answers come under this ticket.
    Asked(daemons::Ticket),
    /// Done with, as nothing more is to come of it.
    Done(Outcome),
}

/// What a [`Daemons`] command returns, as what it came to.
pub(super) trait Sent {
    fn went(self) -> Went;
}

fn not_sent(not_sent: daemons::NotSent) -> Went {
    Went::Done(Outcome::NotSent(not_sent))
}

impl Sent for Result<daemons::Ticket, daemons::NotSent> {
    fn went(self) -> Went {
        self.map_or_else(not_sent, Went::Asked)
    }
}

impl Sent for Result<(), daemons::NotSent> {
    fn went(self) -> Went {
        self.map_or_else(not_sent, |()| Went::Done(Outcome::Taken))
    }
}

impl Sent for Result<SendId, daemons::NotSent> {
    fn went(self) -> Went {
        self.map_or_else(not_sent, |send_id| Went::Done(Outcome::Sent(send_id)))
    }
}

/// Whether the daemon was told, which it is not while the link is down.
impl Sent for bool {
    fn went(self) -> Went {
        self.then_some(()).ok_or(daemons::NotSent::Down).went()
    }
}

impl Sent for Arc<Draft> {
    fn went(self) -> Went {
        Went::Done(Outcome::Draft(Arc::unwrap_or_clone(self)))
    }
}

/// `None` where it could not be asked, which is only while the link is down.
impl Sent for Option<daemons::Ticket> {
    fn went(self) -> Went {
        self.ok_or(daemons::NotSent::Down).went()
    }
}

impl Sent for Result<Option<daemons::Ticket>, daemons::NotSent> {
    fn went(self) -> Went {
        self.and_then(|asked| asked.ok_or(daemons::NotSent::Down)).went()
    }
}

/// Of the group, which is always asked.
impl Sent for daemons::Ticket {
    fn went(self) -> Went {
        Went::Asked(self)
    }
}

/// Snapshots are published here, and read from here on any thread. The lock is held only to take or put an `Arc`.
pub(super) type Published = Mutex<Arc<Snapshot>>;

pub(super) fn read(published: &Published) -> Arc<Snapshot> {
    published.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

pub(super) struct Owner {
    pub(super) daemons: Daemons,
    observer: Box<dyn Observer>,
    published: Arc<Published>,
    /// What the app said it shows.
    pub(super) shown: daemons::Shown,
    /// Each thread the app asked to open, or that was forked or started for it, followed until the app shows it or
    /// releases it, as the app can say it shows one only once it has heard it was opened, which may be long after the
    /// library is told.
    opened: Vec<ThreadAt>,
    /// Of the commands still heard that make a thread the app learns of from their answer, the daemon's tickets.
    making: HashSet<daemons::Ticket>,
    /// Of each ticket the app was given for a daemon's, every one, as the library may give the one asking twice.
    heard: HashMap<daemons::Ticket, Vec<Ticket>>,
    /// Told once what the commands just run did is published.
    outcomes: Vec<Notice>,
    /// Of each thread a copy was ever published of.
    copies: HashMap<ThreadAt, Kept>,
}

/// What was last published of a thread's copy.
#[derive(Default)]
struct Kept {
    /// While a copy is held.
    copy: Option<ThreadCopy>,
    base: Revision,
    /// As published: the copy's, past `base`.
    revision: Revision,
}

/// Wakes the library's own thread, which then takes what the links heard.
struct Woken(Sender<Post>);

impl Waker for Woken {
    fn wake(&self) -> bool {
        self.0.send(Post::Wake).is_ok()
    }
}

/// Of the start: the links made, the group listed, and the first snapshot published, or why not.
pub(super) fn start(
    route: Route,
    on: Option<String>,
    observer: Box<dyn Observer>,
    typed: Typed,
    posts: Sender<Post>,
    published: Arc<Published>,
) -> Result<Owner, StartFailed> {
    let failed = |error: &dyn std::fmt::Display| StartFailed { reason: error.to_string(), outage: Outage::Retrying };
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build();
    let runtime = runtime.map_err(|error| failed(&error))?;
    let link = crate::startup::connect(&runtime, &route, on.as_deref())?;
    let machines = runtime.block_on(Machines::of_group(&route)).map_err(|error| failed(&error))?;
    let named = match &on {
        Some(name) => machines.member(name).map_err(|error| failed(&error))?,
        None => Machine::HERE,
    };
    let mut made = Vec::new();
    if named != Machine::HERE {
        made.push((Machine::HERE, runtime.block_on(Link::connect(route.clone())).map_err(|error| failed(&error))?));
    }
    made.push((named, link));
    let inbox = Inbox::new(Arc::new(Woken(posts)));
    let mut links = Links::new(runtime, route, Arc::new(inbox.clone()));
    for (machine, link) in made {
        links.carry(machine, link);
    }
    let shown = daemons::Shown { page: daemons::Page::New(named), ..daemons::Shown::default() };
    let mut owner = Owner {
        daemons: Daemons::new(Box::new(links), inbox, machines),
        observer,
        published,
        shown,
        opened: Vec::new(),
        making: HashSet::new(),
        heard: HashMap::new(),
        outcomes: Vec::new(),
        copies: HashMap::new(),
    };
    typed.take_up(&mut owner.daemons);
    owner.daemons.show(owner.shown.clone());
    owner.publish(false);
    Ok(owner)
}

impl Owner {
    /// Runs until the app ends it, taking everything posted that waits before it publishes. What waits to be told is
    /// taken whether or not the links woke it, as a command may leave something to tell, such as an edit the daemon
    /// could not be asked for.
    pub(super) fn run(mut self, posts: &Receiver<Post>) {
        while let Ok(mut post) = posts.recv() {
            loop {
                match post {
                    Post::Run(run) => run(&mut self),
                    Post::Wake => {}
                    Post::End => return,
                }
                match posts.try_recv() {
                    Ok(next) => post = next,
                    Err(_) => break,
                }
            }
            self.settle();
            while let Some(notice) = self.daemons.notice(&self.shown) {
                self.heard(notice);
            }
            self.ended_quietly();
            self.settle();
        }
    }

    /// The library follows what the app shows, what moved is published, and what the commands run came to is told.
    fn settle(&mut self) {
        let shown = &self.shown;
        let names = |at: &ThreadAt| {
            shown.page == daemons::Page::Thread(*at) || shown.panes.contains(at) || shown.answering.contains(at)
        };
        self.opened.retain(|at| !names(at));
        let mut followed = self.shown.clone();
        followed.answering.extend(&self.opened);
        self.daemons.show(followed);
        self.publish(true);
        for outcome in std::mem::take(&mut self.outcomes) {
            self.observer.notice(outcome);
        }
    }

    /// Of a command the app was given `ticket` for.
    pub(super) fn went(&mut self, ticket: Ticket, went: Went) {
        let outcome = match went {
            // The group answers on a connection of its own.
            Went::Asked(asked) if asked.link().is_none() || self.daemons.tells_more(asked) => {
                return self.heard.entry(asked).or_default().push(ticket);
            }
            // Its reply only folds into what the library holds, or tells of a refusal in a notice of its own.
            Went::Asked(_) => Outcome::Taken,
            Went::Done(outcome) => outcome,
        };
        self.outcomes.push(Notice::Answered { ticket, outcome, last: true });
    }

    /// As [`Self::went`], of a command that makes a thread whose number the app learns from its answer: the thread is
    /// held for the app as one it opens is.
    pub(super) fn made(&mut self, ticket: Ticket, went: Went) {
        let asked = match went {
            Went::Asked(asked) => Some(asked),
            Went::Done(_) => None,
        };
        self.went(ticket, went);
        self.making.extend(asked.filter(|asked| self.heard.contains_key(asked)));
    }

    /// Followed for the app until it shows the thread or releases it.
    pub(super) fn hold(&mut self, at: ThreadAt) {
        if !self.opened.contains(&at) {
            self.opened.push(at);
        }
    }

    /// The app will not show the thread, which is followed from now on only while what it shows or anything typed or
    /// sent on it needs it.
    pub(super) fn release(&mut self, at: ThreadAt) {
        self.opened.retain(|opened| *opened != at);
    }

    /// Of a thread the daemon no longer has, or holds as another conversation: nothing typed or sent on it can reach
    /// it, and a thread made under its number later is another.
    fn discard(&mut self, at: ThreadAt) {
        self.release(at);
        self.daemons.let_go(at);
    }

    /// Nothing more comes under the ticket.
    pub(super) fn stop_hearing(&mut self, ticket: Ticket) {
        let Some((&asked, tickets)) = self.heard.iter_mut().find(|(_, tickets)| tickets.contains(&ticket)) else {
            return;
        };
        tickets.retain(|heard| *heard != ticket);
        if tickets.is_empty() {
            self.heard.remove(&asked);
            self.making.remove(&asked);
            self.daemons.stop_reading(asked);
        }
    }

    fn heard(&mut self, notice: daemons::Notice) {
        let told = match notice {
            daemons::Notice::InterfaceUpdated => Notice::InterfaceUpdated,
            daemons::Notice::Response { ticket, response } => {
                if let Response::Thread(ThreadResponse::Opened(id)) = response
                    && self.making.contains(&ticket)
                {
                    self.hold(ThreadAt::new(ticket.machine(), id));
                }
                let last = !matches!(response, Response::Machines(MachinesResponse::PairingPending { .. }))
                    && !self.daemons.tells_more(ticket);
                return self.answer(ticket, Outcome::Response(response), last);
            }
            daemons::Notice::Dropped { machine, disconnected, dropped } => {
                for ticket in dropped.unanswered {
                    self.answer(ticket, Outcome::Dropped, true);
                }
                let (given_back, start_given_back) = (dropped.given_back, dropped.start_given_back);
                Notice::Dropped { machine, disconnected, given_back, start_given_back }
            }
            daemons::Notice::Reconnected(machine) => Notice::Reconnected(machine),
            daemons::Notice::Reopened(at) => Notice::Reopened(at),
            daemons::Notice::Started(at) => {
                self.hold(at);
                Notice::Started(at)
            }
            daemons::Notice::NotStarted => {
                Notice::NotStarted { reason: self.daemons.start_refused().unwrap_or_default().to_owned() }
            }
            daemons::Notice::NotReopened(at) => match self.daemons.not_reopened(at) {
                Some(why) => {
                    let (why, last) = (why.clone(), self.daemons.thread(at));
                    self.discard(at);
                    Notice::NotReopened { at, why, last }
                }
                None => return,
            },
            daemons::Notice::NotStopped { at, task } => {
                let reason = self.daemons.not_stopped(at, task).unwrap_or_default().to_owned();
                Notice::NotStopped { at, task, reason }
            }
            daemons::Notice::NotKept { at, send_id } => {
                let reason = self.daemons.not_kept(at, send_id).unwrap_or_default().to_owned();
                Notice::NotKept { at, send_id, reason }
            }
            daemons::Notice::NotChanged { at, item } => match self.daemons.not_changed(at, item) {
                Some(why) => Notice::NotChanged { at, item, why: why.clone() },
                None => return,
            },
            daemons::Notice::NotResumed { at, reason } => Notice::NotResumed { at, reason },
            daemons::Notice::Gone(at) => {
                let last = self.daemons.thread(at);
                self.discard(at);
                Notice::Gone { at, last }
            }
            daemons::Notice::Went(machine) => {
                self.daemons.retire(machine);
                Notice::Went(machine)
            }
        };
        self.tell(told);
    }

    /// Of the askings of a daemon still heard that the library has stopped telling of without a last word, as one whose
    /// reply says nothing more, or whose stream ended with nothing to say: each is answered that it ended, so that
    /// every ticket has its last answer. One that ended as its link dropped was answered so as the drop was told.
    fn ended_quietly(&mut self) {
        let told = |asked: &daemons::Ticket| asked.link().is_none() || self.daemons.tells_more(*asked);
        let ended: Vec<daemons::Ticket> = self.heard.keys().filter(|asked| !told(asked)).copied().collect();
        for asked in ended {
            self.answer(asked, Outcome::Ended, true);
        }
    }

    /// To each ticket the app was given for `asked`, once what it answers is published. What may be large, such as a
    /// file's text, is copied only where more than one ticket hears it.
    fn answer(&mut self, asked: daemons::Ticket, outcome: Outcome, last: bool) {
        let tickets = match last {
            true => {
                self.making.remove(&asked);
                self.heard.remove(&asked)
            }
            false => self.heard.get(&asked).cloned(),
        };
        let Some((&final_ticket, others)) = tickets.as_deref().and_then(<[Ticket]>::split_last) else { return };
        for &ticket in others {
            self.tell(Notice::Answered { ticket, outcome: outcome.clone(), last });
        }
        self.tell(Notice::Answered { ticket: final_ticket, outcome, last });
    }

    fn tell(&mut self, notice: Notice) {
        self.publish(true);
        self.observer.notice(notice);
    }

    /// What moved since the last snapshot is published in a new one, and then, with `tell`, told part by part.
    fn publish(&mut self, tell: bool) {
        let before = read(&self.published);
        let mut after = Snapshot::clone(&before);
        let mut moved = Vec::new();
        let mut parts = Parts { daemons: &self.daemons, shown: &self.shown, moved: &mut moved };
        parts.read(&mut after.machines);
        parts.read(&mut after.group);
        parts.read(&mut after.list);
        parts.read(&mut after.offers);
        parts.read(&mut after.models);
        parts.read(&mut after.commands);
        parts.read(&mut after.drafts);
        parts.read(&mut after.new_thread);
        parts.read(&mut after.git);
        parts.read(&mut after.schedules);

        let threads = self.threads(&before);
        moved.extend(threads.moved.into_iter().map(Notice::Thread));
        after.threads = Arc::new(threads.held);
        let outlines = self.outlines(&before);
        moved.extend(outlines.moved.into_iter().map(Notice::Thread));
        after.outlines = Arc::new(outlines.held);

        if moved.is_empty() {
            return;
        }
        *self.published.lock().unwrap_or_else(PoisonError::into_inner) = Arc::new(after);
        if tell {
            for notice in moved {
                self.observer.notice(notice);
            }
        }
    }

    /// Each thread at work under one shown, and those that moved, as [`Self::threads`] says.
    fn outlines(&self, before: &Snapshot) -> Held<Outlined> {
        let held = self.daemons.outlines();
        let held = held.map(|(at, outline, follows)| (at, Outlined { outline: outline.clone(), follows }));
        let held: HashMap<ThreadAt, Outlined> = held.collect();
        let changed = held.iter().filter(|(at, now)| before.outlines.get(at) != Some(now)).map(|(at, _)| *at);
        let gone = before.outlines.keys().filter(|at| !held.contains_key(at)).copied();
        let moved = changed.chain(gone).collect();
        Held { held, moved }
    }

    /// Each thread a copy is held of, and those that moved: changed, newly held, or let go.
    fn threads(&mut self, before: &Snapshot) -> Held<Arc<OfThread>> {
        let mut threads = Held { held: HashMap::new(), moved: Vec::new() };
        for at in self.daemons.followed() {
            let Some(copy) = self.daemons.copy(at) else { continue };
            let kept = self.copies.entry(at).or_default();
            if !kept.copy.as_ref().is_some_and(|held| held.same(&copy)) {
                kept.base = kept.revision.next();
                kept.copy = Some(copy.clone());
            }
            kept.revision = kept.base.past(copy.revision());
            let standing = Standing::read(&self.daemons, at);
            let unmoved =
                before.threads.get(&at).filter(|held| held.revision() == kept.revision && held.stands(&standing));
            let of = match unmoved {
                Some(held) => held.clone(),
                None => {
                    threads.moved.push(at);
                    Arc::new(OfThread::new(copy.snapshot(), kept.base, standing))
                }
            };
            threads.held.insert(at, of);
        }
        for (at, kept) in &mut self.copies {
            if !threads.held.contains_key(at) && kept.copy.take().is_some() {
                threads.moved.push(*at);
            }
        }
        threads
    }
}

struct Held<T> {
    held: HashMap<ThreadAt, T>,
    moved: Vec<ThreadAt>,
}

/// Reads each part of a snapshot in turn, noting each that moved.
struct Parts<'a> {
    daemons: &'a Daemons,
    shown: &'a daemons::Shown,
    moved: &'a mut Vec<Notice>,
}

impl Parts<'_> {
    /// `part` is the last published, which it replaces where it moved.
    fn read<P: Read>(&mut self, part: &mut Arc<P>) {
        if let Some(now) = P::read(self.daemons, self.shown, part) {
            *part = Arc::new(now);
            self.moved.push(Notice::Changed(P::PART));
        }
    }
}
