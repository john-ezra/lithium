//! The threads the page showed, which Back and Forward step through. History advances when a page arrives, so an open
//! overtaken by another choice leaves no trace. A new thread's page is not in it: back from one goes to the thread it
//! came from. And the turn of the page's thread last seen, which marks the thread read as the user sees it end.

use crate::machine::{Machine, ThreadAt};
use lithium_protocol::ItemId;

/// The last turn of the thread shown to end while the user had it on screen. A thread is marked seen once per turn
/// ended, so that one marked unread as it shows stays so until it is shown again or another turn ends.
#[derive(Debug, Default)]
pub struct Visited(Option<ItemId>);

/// What a visit found of the page's thread, which a list by status follows, as [`crate::listing::ReadHere`] has it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Found {
    /// No turn ended since the last visit, or the page came to a thread with nothing to read.
    Nothing,
    /// A reply, read just now.
    Reply,
    /// A turn that ended while the page showed the thread and left nothing to read, as one its user stopped does.
    NoReply,
}

impl Visited {
    /// The page shows another thread, or none.
    pub fn left(&mut self) {
        self.0 = None;
    }

    /// The user sees the page's thread, whose last turn ended at `ended`, and which is `unseen`. Where that turn is
    /// yet to be marked seen, `mark_seen` sends it and says whether it was sent.
    pub fn visit(&mut self, ended: Option<ItemId>, unseen: bool, mark_seen: impl FnOnce(ItemId) -> bool) -> Found {
        if self.0 == ended {
            return Found::Nothing;
        }
        let read = ended.filter(|_| unseen);
        if let Some(turn) = read
            && !mark_seen(turn)
        {
            return Found::Nothing;
        }
        match (read, std::mem::replace(&mut self.0, ended)) {
            (Some(_), _) => Found::Reply,
            (None, Some(_)) => Found::NoReply,
            (None, None) => Found::Nothing,
        }
    }
}

#[derive(Debug, Default)]
pub struct History {
    pages: Vec<ThreadAt>,
    at: usize,
    stepping: Option<usize>,
}

impl History {
    /// Where Back, or else Forward, would go from the page showing `shown`, a thread or a new thread.
    pub fn destination(&self, shown: Option<ThreadAt>, back: bool) -> Option<ThreadAt> {
        self.step(shown, back).map(|i| self.pages[i])
    }

    /// As [`History::destination`], and the page that arrives there next is taken as that step.
    pub fn begin(&mut self, shown: Option<ThreadAt>, back: bool) -> Option<ThreadAt> {
        let to = self.step(shown, back)?;
        self.stepping = Some(to);
        Some(self.pages[to])
    }

    fn step(&self, shown: Option<ThreadAt>, back: bool) -> Option<usize> {
        let at = self.at;
        let on = shown.is_some_and(|shown| self.pages.get(at) == Some(&shown));
        match (back, on) {
            (true, true) => at.checked_sub(1),
            (true, false) => (at < self.pages.len()).then_some(at),
            (false, true) => (at + 1 < self.pages.len()).then_some(at + 1),
            (false, false) => None,
        }
    }

    /// The page shows `shown` now, a thread or a new thread.
    pub fn arrived(&mut self, shown: Option<ThreadAt>) {
        let Some(shown) = shown else {
            self.pages.truncate(self.at + 1);
            return;
        };
        if let Some(to) = self.stepping.take()
            && self.pages.get(to) == Some(&shown)
        {
            self.at = to;
            return;
        }
        if self.pages.get(self.at) == Some(&shown) {
            return;
        }
        self.pages.truncate(self.at + 1);
        self.pages.push(shown);
        self.at = self.pages.len() - 1;
    }

    /// The machine left the group, so its threads leave the history.
    pub fn prune(&mut self, machine: Machine) {
        let kept_through = self.pages.iter().take(self.at + 1).filter(|id| id.machine != machine).count();
        self.pages.retain(|id| id.machine != machine);
        (self.at, self.stepping) = (kept_through.saturating_sub(1), None);
    }
}
