//! The user's account with an agent's provider, as far as the daemon hears of it: its usage limits, which the
//! provider's own program tells of during the turns the user starts. They are the account's and not a thread's, so the
//! daemon holds one copy for each agent, which every thread of that agent shows. It holds them in memory alone, and
//! asks the provider for none: after the daemon restarts they are not yet known until a turn hears of them again.

use crate::thread::Record;
use nullcode_protocol::{Heard, Limit, Limits};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{SystemTime, UNIX_EPOCH};

/// The limits of the account an agent's threads run under, and the threads that show them. Clones share them.
#[derive(Clone)]
pub(crate) struct Account(Arc<Mutex<Held>>);

struct Held {
    limits: Limits,
    /// Every thread that shows them, until it is gone.
    threads: Vec<Weak<Record>>,
}

impl Account {
    /// The account of an agent whose provider tells of its limits during turns if `told`, which are not yet known,
    /// or else of one with no source for them.
    pub(crate) fn new(told: bool) -> Self {
        let limits = if told { Limits::NotYetKnown } else { Limits::NoSource };
        Self(Arc::new(Mutex::new(Held { limits, threads: Vec::new() })))
    }

    /// Has the thread `record` show the account's limits, as they stand now and as they change.
    pub(crate) fn follow(&self, record: &Arc<Record>) {
        let mut held = self.lock();
        record.show_limits(&held.limits);
        held.threads.push(Arc::downgrade(record));
    }

    /// Takes what the provider says now of `windows`, each in place of what was heard of the same window before, and
    /// tells every thread that shows the account's limits.
    pub(crate) fn hear(&self, windows: Vec<Limit>) {
        if windows.is_empty() {
            return;
        }
        let heard = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs());
        let mut held = self.lock();
        let mut known = match std::mem::replace(&mut held.limits, Limits::NotYetKnown) {
            Limits::Heard { windows } => windows,
            Limits::NoSource | Limits::NotYetKnown => Vec::new(),
        };
        for limit in windows {
            match known.iter_mut().find(|known| known.limit.window == limit.window) {
                Some(known) => *known = Heard { limit, heard },
                None => known.push(Heard { limit, heard }),
            }
        }
        held.limits = Limits::Heard { windows: known };
        let Held { limits, threads } = &mut *held;
        threads.retain(|thread| match thread.upgrade() {
            Some(record) => {
                record.show_limits(limits);
                true
            }
            None => false,
        });
    }

    fn lock(&self) -> MutexGuard<'_, Held> {
        // Nothing panics while the lock is held, so it is never poisoned.
        self.0.lock().expect("the account's limits are consistent")
    }
}
