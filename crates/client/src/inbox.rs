//! What the links hear waits here until the app's own thread takes it through [`crate::daemons::Daemons::next`], which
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
    /// Called on the library's thread, holding nothing of the library's, once for each thing heard. It must return at
    /// once and call nothing of the library's; the app then calls [`crate::daemons::Daemons::next`] on its own thread
    /// until it answers `None`. A wake that cannot be delivered may be skipped, since any later one takes everything
    /// that waits.
    fn wake(&self);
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

    pub(crate) fn take(&self) -> Option<(Machine, Heard)> {
        self.waiting().heard.pop_front()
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
        {
            let mut waiting = self.waiting();
            if waiting.closed {
                return Hearing::Ended;
            }
            if waiting.heard.len() >= CAPACITY {
                return Hearing::Full;
            }
            waiting.heard.push_back((machine, heard));
        }
        self.0.waker.wake();
        Hearing::Taken
    }
}
