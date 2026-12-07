//! What the links hear waits here until the app's own thread takes it through [`crate::daemons::Daemons::notice`], which
//! applies it there. The links run on the library's thread and only ever wake the app, so what the app reads changes
//! only while it is inside that call, and never while it draws.

use crate::link::{Heard, Hearing, Listener};
use crate::machine::Machine;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// The most that waits before the links are told the app is behind.
const CAPACITY: usize = 4096;

/// Tells the app that something heard waits.
pub trait Waker: Send + Sync {
    /// Called on the library's thread, holding nothing of the library's, when something is heard and no wake the app
    /// has yet to act on stands for it. It must return at once and call nothing of the library's; the app then calls
    /// [`crate::daemons::Daemons::notice`] on its own thread until it answers `None`. Answers whether the wake reached
    /// the app; one that did not is tried again with the next thing heard.
    fn wake(&self) -> bool;
}

/// Clones share the one inbox.
#[derive(Clone)]
pub struct Inbox(Arc<Shared>);

struct Shared {
    waiting: Mutex<Waiting>,
    waker: Arc<dyn Waker>,
}

#[derive(Default)]
struct Waiting {
    heard: VecDeque<(Machine, Heard)>,
    /// A wake the app has yet to act on stands for everything heard since the last drain began.
    woken: bool,
    /// How much of what waited when the drain began is still to be taken; `None` between drains.
    draining: Option<usize>,
    closed: bool,
}

impl Inbox {
    pub fn new(waker: Arc<dyn Waker>) -> Self {
        Self(Arc::new(Shared { waiting: Mutex::default(), waker }))
    }

    fn waiting(&self) -> MutexGuard<'_, Waiting> {
        // Nothing runs while the lock is held, so a poisoned lock still holds a whole queue.
        self.0.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The oldest thing heard, until what waited when this drain began is taken: then `None`, which ends the drain, so
    /// the app draws and reads its input before the next, however fast more is heard.
    pub(crate) fn take(&self) -> Option<(Machine, Heard)> {
        let mut waiting = self.waiting();
        let left = match waiting.draining {
            Some(left) => left,
            None => {
                waiting.woken = false;
                waiting.heard.len()
            }
        };
        if left == 0 {
            waiting.draining = None;
            return None;
        }
        waiting.draining = Some(left - 1);
        waiting.heard.pop_front()
    }

    /// The links are told the app has ended.
    pub(crate) fn close(&self) {
        let mut waiting = self.waiting();
        waiting.closed = true;
        waiting.heard.clear();
    }
}

impl Listener for Inbox {
    fn hear(&self, machine: Machine, heard: Heard) -> Hearing {
        let wake = {
            let mut waiting = self.waiting();
            if waiting.closed {
                return Hearing::Ended;
            }
            if waiting.heard.len() >= CAPACITY {
                return Hearing::Full;
            }
            waiting.heard.push_back((machine, heard));
            !std::mem::replace(&mut waiting.woken, true)
        };
        if wake && !self.0.waker.wake() {
            self.waiting().woken = false;
        }
        Hearing::Taken
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Default)]
    struct Counted(AtomicUsize);

    impl Waker for Counted {
        fn wake(&self) -> bool {
            self.0.fetch_add(1, Ordering::Relaxed);
            true
        }
    }

    #[test]
    fn a_drain_ends_at_what_waited_when_it_began_and_one_wake_stands_for_all_heard_since() {
        let wakes = Arc::new(Counted::default());
        let inbox = Inbox::new(wakes.clone());
        for _ in 0..3 {
            _ = inbox.hear(Machine::HERE, Heard::Reconnected);
        }
        assert_eq!(wakes.0.load(Ordering::Relaxed), 1);

        let mut taken = 0;
        while inbox.take().is_some() {
            taken += 1;
            _ = inbox.hear(Machine::HERE, Heard::Reconnected);
        }

        assert_eq!(taken, 3);
        assert_eq!(wakes.0.load(Ordering::Relaxed), 2);
    }
}
