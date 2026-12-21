//! The library's own thread, which alone touches [`Daemons`]: it runs what the app posts, takes what the links heard,
//! follows what the app shows, publishes what moved, and tells the app's observer, always in that order, so that a
//! snapshot is never behind the notice that announced it.

use super::snapshot::{MachineState, NewThreadState, OfThread, Snapshot};
use super::{Notice, Observer, Outcome, Part, StartFailed, Ticket};
use crate::daemons::{self, Daemons, ThreadCopy};
use crate::inbox::{Inbox, Waker};
use crate::link::{Link, Links};
use crate::machine::{Machine, Machines, ThreadAt};
use crate::revision::Revision;
use crate::unsent::DraftOf;
use std::collections::HashMap;
use std::path::PathBuf;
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
    /// Taken, with nothing to answer.
    Taken,
    NotSent(daemons::NotSent),
}

/// What a [`Daemons`] command returns, as what it came to.
pub(super) trait Sent {
    fn went(self) -> Went;
}

impl Sent for Result<daemons::Ticket, daemons::NotSent> {
    fn went(self) -> Went {
        self.map_or_else(Went::NotSent, Went::Asked)
    }
}

impl Sent for Result<(), daemons::NotSent> {
    fn went(self) -> Went {
        self.map_or_else(Went::NotSent, |()| Went::Taken)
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
    /// Of each ticket the app was given for a daemon's, every one, as the library may give the one asking twice.
    heard: HashMap<daemons::Ticket, Vec<Ticket>>,
    /// Told once what the commands just run did is published.
    outcomes: Vec<Notice>,
    /// Of each thread a copy was ever published of.
    copies: HashMap<ThreadAt, Kept>,
    list: Revision,
    models: Revision,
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
    socket: PathBuf,
    on: Option<String>,
    observer: Box<dyn Observer>,
    posts: Sender<Post>,
    published: Arc<Published>,
) -> Result<Owner, StartFailed> {
    let failed = |error: &dyn std::fmt::Display| StartFailed { reason: error.to_string() };
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build();
    let runtime = runtime.map_err(|error| failed(&error))?;
    let link = match &on {
        Some(on) => runtime.block_on(Link::connect_on(&socket, on)),
        None => runtime.block_on(Link::connect(&socket)),
    };
    let link = link.map_err(|error| failed(&error))?;
    let machines = runtime.block_on(Machines::of_group(&socket)).map_err(|error| failed(&error))?;
    let named = match &on {
        Some(name) => machines.member(name).map_err(|error| failed(&error))?,
        None => Machine::HERE,
    };
    let mut made = Vec::new();
    if named != Machine::HERE {
        made.push((Machine::HERE, runtime.block_on(Link::connect(&socket)).map_err(|error| failed(&error))?));
    }
    made.push((named, link));
    let inbox = Inbox::new(Arc::new(Woken(posts)));
    let mut links = Links::new(runtime, socket, Arc::new(inbox.clone()));
    for (machine, link) in made {
        links.carry(machine, link);
    }
    let shown = daemons::Shown { page: daemons::Page::New(named), ..daemons::Shown::default() };
    let mut owner = Owner {
        daemons: Daemons::new(Box::new(links), inbox, machines),
        observer,
        published,
        shown,
        heard: HashMap::new(),
        outcomes: Vec::new(),
        copies: HashMap::new(),
        list: Revision::default(),
        models: Revision::default(),
    };
    owner.daemons.show(owner.shown.clone());
    owner.publish(false);
    Ok(owner)
}

impl Owner {
    /// Runs until the app ends it, taking everything posted that waits before it publishes.
    pub(super) fn run(mut self, posts: &Receiver<Post>) {
        while let Ok(mut post) = posts.recv() {
            let mut woken = false;
            loop {
                match post {
                    Post::Run(run) => run(&mut self),
                    Post::Wake => woken = true,
                    Post::End => return,
                }
                match posts.try_recv() {
                    Ok(next) => post = next,
                    Err(_) => break,
                }
            }
            self.settle();
            if woken {
                while let Some(notice) = self.daemons.notice(&self.shown) {
                    self.heard(notice);
                }
                self.settle();
            }
        }
    }

    /// The library follows what the app shows, what moved is published, and what the commands run came to is told.
    fn settle(&mut self) {
        self.daemons.show(self.shown.clone());
        self.publish(true);
        for outcome in std::mem::take(&mut self.outcomes) {
            self.observer.notice(outcome);
        }
    }

    /// Of a command the app was given `ticket` for.
    pub(super) fn went(&mut self, ticket: Ticket, went: Went) {
        let outcome = match went {
            // The group answers on a connection of its own, always once.
            Went::Asked(asked) if asked.link().is_none() || self.daemons.tells_more(asked) => {
                return self.heard.entry(asked).or_default().push(ticket);
            }
            // Its reply only folds into what the library holds, or tells of a refusal in a notice of its own.
            Went::Asked(_) => Outcome::Taken,
            Went::Taken => Outcome::Taken,
            Went::NotSent(not_sent) => Outcome::NotSent(not_sent),
        };
        self.outcomes.push(Notice::Answered { ticket, outcome, last: true });
    }

    /// Nothing more comes under the ticket.
    pub(super) fn stop_hearing(&mut self, ticket: Ticket) {
        let Some((&asked, tickets)) = self.heard.iter_mut().find(|(_, tickets)| tickets.contains(&ticket)) else {
            return;
        };
        tickets.retain(|heard| *heard != ticket);
        if tickets.is_empty() {
            self.heard.remove(&asked);
            self.daemons.stop_reading(asked);
        }
    }

    fn heard(&mut self, notice: daemons::Notice) {
        let told = match notice {
            daemons::Notice::Response { ticket, response } => {
                let last = !self.daemons.tells_more(ticket);
                return self.answer(ticket, &Outcome::Response(response), last);
            }
            daemons::Notice::Dropped { machine, disconnected, dropped } => {
                for ticket in dropped.unanswered {
                    self.answer(ticket, &Outcome::Dropped, true);
                }
                let (given_back, start_given_back) = (dropped.given_back, dropped.start_given_back);
                Notice::Dropped { machine, disconnected, given_back, start_given_back }
            }
            daemons::Notice::Reconnected(machine) => Notice::Reconnected(machine),
            daemons::Notice::Reopened(at) => Notice::Reopened(at),
            daemons::Notice::Started(at) => Notice::Started(at),
            daemons::Notice::NotStarted => {
                Notice::NotStarted { reason: self.daemons.start_refused().unwrap_or_default().to_owned() }
            }
            daemons::Notice::NotReopened(at) => match self.daemons.not_reopened(at) {
                Some(why) => Notice::NotReopened { at, why: why.clone() },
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
            daemons::Notice::Gone(at) => Notice::Gone(at),
            daemons::Notice::Went(machine) => Notice::Went(machine),
        };
        self.tell(told);
    }

    /// To each ticket the app was given for `asked`, once what it answers is published.
    fn answer(&mut self, asked: daemons::Ticket, outcome: &Outcome, last: bool) {
        let tickets = match last {
            true => self.heard.remove(&asked),
            false => self.heard.get(&asked).cloned(),
        };
        for ticket in tickets.unwrap_or_default() {
            self.tell(Notice::Answered { ticket, outcome: outcome.clone(), last });
        }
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
        let mut part = |part: Part, changed: bool| {
            if changed {
                moved.push(Notice::Changed(part));
            }
        };

        let machines = self.machines();
        part(Part::Machines, *before.machines != machines);
        after.machines = Arc::new(machines);

        let list = self.daemons.thread_list();
        if list.revision() != self.list {
            self.list = list.revision();
            after.list = list.read();
            part(Part::List, true);
        }

        let offers = self.daemons.offers().every();
        part(Part::Offers, *before.offers != offers);
        after.offers = Arc::new(offers);

        let models = self.daemons.models();
        if models.revision() != self.models {
            self.models = models.revision();
            after.models = Arc::new(models.every());
            part(Part::Models, true);
        }

        let unsent = self.daemons.unsent();
        let mut drafts: HashMap<DraftOf, _> =
            unsent.threads().map(|at| (DraftOf::Thread(at), unsent.draft(DraftOf::Thread(at)))).collect();
        drafts.insert(DraftOf::New, unsent.draft(DraftOf::New));
        part(Part::Drafts, *before.drafts != drafts);
        after.drafts = Arc::new(drafts);

        let new_thread = self.new_thread();
        part(Part::NewThread, *before.new_thread != new_thread);
        after.new_thread = Arc::new(new_thread);

        let threads = self.threads(&before);
        moved.extend(threads.moved.into_iter().map(Notice::Thread));
        after.threads = Arc::new(threads.held);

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

    fn machines(&self) -> Vec<MachineState> {
        let every = self.daemons.machines().every();
        let state = |(machine, name, kind)| {
            let (down, updating) = (self.daemons.down(machine), self.daemons.updating(machine));
            MachineState { machine, name, kind, down, updating }
        };
        every.into_iter().map(state).collect()
    }

    fn new_thread(&self) -> NewThreadState {
        let machine = match self.shown.page {
            daemons::Page::New(machine) => machine,
            daemons::Page::Thread(at) => at.machine,
        };
        let unsent = self.daemons.unsent();
        let (agent, selection) = (self.daemons.new_agent(machine), self.daemons.new_selection(machine));
        NewThreadState { machine, choices: unsent.new_thread(), starting: unsent.starting(), agent, selection }
    }

    /// Each thread a copy is held of, and those that moved: changed, newly held, or let go.
    fn threads(&mut self, before: &Snapshot) -> Threads {
        let mut threads = Threads { held: HashMap::new(), moved: Vec::new() };
        for at in self.daemons.followed() {
            let Some(copy) = self.daemons.copy(at) else { continue };
            let kept = self.copies.entry(at).or_default();
            if !kept.copy.as_ref().is_some_and(|held| held.same(&copy)) {
                kept.base = kept.revision.next();
                kept.copy = Some(copy.clone());
            }
            kept.revision = kept.base.past(copy.revision());
            let (agent, selection) = (self.daemons.agent(at), self.daemons.selection(at));
            let (follows, unsettled, rewinding) =
                (self.daemons.follows(at), self.daemons.unsettled(at), self.daemons.rewinding(at));
            let unmoved = before.threads.get(&at).filter(|held| {
                held.revision() == kept.revision
                    && (&held.agent, &held.selection, held.follows, held.unsettled, held.rewinding)
                        == (&agent, &selection, follows, unsettled, rewinding)
            });
            let of = match unmoved {
                Some(held) => held.clone(),
                None => {
                    threads.moved.push(at);
                    let copy = copy.snapshot();
                    Arc::new(OfThread { copy, base: kept.base, agent, selection, follows, unsettled, rewinding })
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

struct Threads {
    held: HashMap<ThreadAt, Arc<OfThread>>,
    moved: Vec<ThreadAt>,
}
