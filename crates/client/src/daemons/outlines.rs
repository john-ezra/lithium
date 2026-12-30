//! The outline of each thread at work under one shown: what it asks, what works under it in turn, and whether it may
//! have changed files. Its conversation is asked for only once the app opens it.

use super::{Daemons, ThreadStream};
use crate::changes::{self, Mutations};
use crate::daemons::streams::Reading;
use crate::machine::ThreadAt;
use crate::review::{self, DelegatedPrivate, DelegatedRequest};
use lithium_protocol::{Item, ItemId, PrivateRequest, RequestId, Streamed, Thread, ThreadId, ThreadOutline, request};
use std::collections::{HashSet, VecDeque};
use std::sync::Arc;

/// A thread at work under another, with its outline where one is held.
pub(crate) type Under = (ThreadId, Option<Arc<ThreadOutline>>);

/// The threads at work under `thread` on its machine, as far down as `outline` gives one of each. A task on another
/// machine asks on that machine's page.
pub(crate) fn under(thread: &Thread, outline: impl Fn(ThreadId) -> Option<Arc<ThreadOutline>>) -> Vec<Under> {
    let mut next: VecDeque<ThreadId> = thread.delegated().collect();
    let mut under = Vec::new();
    while let Some(id) = next.pop_front() {
        let outline = outline(id);
        next.extend(outline.iter().flat_map(|outline| &outline.delegated));
        under.push((id, outline));
    }
    under
}

#[derive(Default)]
pub(super) struct Outlined {
    /// Kept while the link is down, so that the next connection is asked at once for the outlines at every depth.
    outline: Option<Arc<ThreadOutline>>,
    /// The current connection's stream of it, kept once it has ended, so that a thread the daemon does not have is not
    /// asked for over and over.
    stream: Option<ThreadStream>,
}

impl Outlined {
    /// Whether anything is left to hold once its connection has ended.
    pub(super) fn dropped(&mut self) -> bool {
        self.stream = None;
        self.outline.is_some()
    }

    fn follows(&self) -> bool {
        self.stream.is_some_and(|stream| stream.opened)
    }
}

impl Daemons {
    fn outlined(&self, id: ThreadAt) -> Option<&Outlined> {
        self.each.get(&id.machine)?.outlines.get(&id.id)
    }

    /// Every outline held, with whether the current connection follows it.
    pub(crate) fn outlines(&self) -> impl Iterator<Item = (ThreadAt, &Arc<ThreadOutline>, bool)> {
        self.each.iter().flat_map(|(machine, daemon)| {
            let held = daemon.outlines.iter();
            held.filter_map(|(id, held)| Some((ThreadAt::new(*machine, *id), held.outline.as_ref()?, held.follows())))
        })
    }

    pub(super) fn under(&self, id: ThreadAt) -> Vec<Under> {
        let Some(thread) = self.thread(id) else { return Vec::new() };
        under(&thread, |child| self.outlined(ThreadAt::new(id.machine, child))?.outline.clone())
    }

    /// The threads of the unended tasks under the thread, on its machine, as far down as an outline is held of each. A
    /// child on another machine asks on that machine's page.
    pub fn delegated(&self, id: ThreadAt) -> Vec<ThreadId> {
        self.under(id).into_iter().map(|(child, _)| child).collect()
    }

    /// What asks in the threads under the thread, of those the current connection follows, as [`review::delegated`] says.
    pub fn asks_under(&self, id: ThreadAt) -> (Vec<DelegatedRequest>, Option<DelegatedPrivate>) {
        let followed = |child| self.outlined(ThreadAt::new(id.machine, child)).is_some_and(Outlined::follows);
        review::delegated(self.under(id).into_iter().filter(|(child, _)| followed(*child)))
    }

    /// As [`changes::mutations`], of a thread a copy is held of.
    pub fn mutations(&self, id: ThreadAt) -> Option<Mutations> {
        Some(changes::mutations(&*self.thread(id)?, self.under(id)))
    }

    /// The request or question as it still stands open, of a thread whose copy or outline is held.
    pub fn asked(&self, id: ThreadAt, item: ItemId) -> Option<Item> {
        let outline = || self.outlined(id)?.outline.clone();
        review::asked(self.thread(id).as_deref(), outline().as_deref(), item)
    }

    /// What the thread asks privately, while its daemon can be reached and says so on the current connection.
    pub fn private_request(&self, id: ThreadAt) -> Option<Box<PrivateRequest>> {
        if !self.up(id.machine) {
            return None;
        }
        let copy = self.thread(id).filter(|_| self.follows(id));
        let outline = self.outlined(id).filter(|held| held.follows()).and_then(|held| held.outline.as_ref());
        review::asked_privately(copy.as_deref(), outline.map(|outline| &**outline))
    }

    /// Whether its daemon has made the thread. A task is told of before its child is made, which a worktree of its own
    /// can hold up for seconds, and a child asked for until then is refused.
    pub(super) fn made(&self, id: ThreadAt) -> bool {
        self.list.read().threads.contains_key(&id)
    }

    /// Follows the outline of each of `wanted`, once it is made, and leaves every other but one an answer is kept for.
    pub(super) fn follow_outlines(&mut self, wanted: &HashSet<ThreadAt>) {
        let shown = &self.shown;
        let mut left = Vec::new();
        for (machine, daemon) in &mut self.each {
            daemon.outlines.retain(|id, held| {
                let at = ThreadAt::new(*machine, *id);
                let keeps = wanted.contains(&at) || shown.answering.contains(&at);
                left.extend(held.stream.filter(|_| !keeps).map(|stream| (*machine, stream.request)));
                keeps
            });
        }
        for (machine, stream) in left {
            self.leave_stream(machine, stream);
        }
        let held = self.outlines().map(|(id, ..)| id);
        let asked = |id: ThreadAt| self.outlined(id).is_some_and(|held| held.stream.is_some());
        let unasked = held.chain(wanted.iter().copied()).filter(|id| !asked(*id) && self.made(*id));
        let unasked: HashSet<ThreadAt> = unasked.collect();
        for id in unasked {
            self.follow_outline(id);
        }
    }

    fn follow_outline(&mut self, id: ThreadAt) {
        if !self.up(id.machine) {
            return;
        }
        let reading = Reading { told: false, held: true };
        let ticket =
            self.subscribing(id.machine, request::Outline { thread: id.id }, reading, move |daemons, _, said| {
                let held = daemons.daemon(id.machine).outlines.get_mut(&id.id)?;
                let stream = held.stream.as_mut()?;
                stream.opened = matches!(said, Streamed::Item(_));
                held.outline = match said {
                    Streamed::Item(outline) => Some(Arc::new(outline)),
                    Streamed::End(_) => None,
                };
                None
            });
        if let Ok(ticket) = ticket {
            let stream = ThreadStream { request: RequestId(ticket.request), opened: false };
            self.daemon(id.machine).outlines.entry(id.id).or_default().stream = Some(stream);
        }
    }
}
