//! The limits are the account's, not a thread's, so the daemon holds one copy for each agent. They are held in memory
//! alone: after a restart they are not yet known until heard again.

use crate::accounts::{LaunchSetup, LaunchState};
use crate::thread::{ListChange, ListSender};
use lithium_protocol::{Limit, LimitReading, Limits};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone)]
pub(crate) struct Account(Arc<Mutex<AccountState>>);

struct AccountState {
    limits: Limits,
    list: Option<ListSender>,
    threads: Vec<(u64, Shows)>,
    next: u64,
    launching: LaunchSetup,
}

impl AccountState {
    fn tell(&self) {
        for (_, shows) in &self.threads {
            shows(&self.limits);
        }
        if let Some(list) = &self.list {
            list.send(ListChange::Accounts);
        }
    }
}

/// Shows the account's limits in one thread.
type Shows = Box<dyn Fn(&Limits) + Send>;

pub(crate) struct LimitsFollower {
    account: Account,
    key: u64,
}

impl Drop for LimitsFollower {
    fn drop(&mut self) {
        self.account.lock().threads.retain(|(key, _)| *key != self.key);
    }
}

impl Account {
    /// `told` when the agent's provider tells of its limits; otherwise there is no source for them.
    pub(crate) fn new(told: bool) -> Self {
        let launching = LaunchSetup::default();
        let limits = launching.unheard(told);
        Self(Arc::new(Mutex::new(AccountState { limits, list: None, threads: Vec::new(), next: 0, launching })))
    }

    /// One whose limits are `unheard` until any are heard, as [`LaunchSetup::unheard`] says them.
    pub(crate) fn telling(unheard: Limits, list: ListSender) -> Self {
        let account = Self::new(false);
        let mut held = account.lock();
        (held.limits, held.list) = (unheard, Some(list));
        drop(held);
        account
    }

    pub(crate) fn removed(name: &'static str) -> Self {
        let account = Self::new(false);
        account.lock().launching.remove(name);
        account
    }

    pub(crate) fn launched(&self, launching: LaunchSetup) {
        self.lock().launching = launching;
    }

    pub(crate) fn launch_state(&self) -> LaunchState {
        self.lock().launching.launch_state()
    }

    pub(crate) fn limits(&self) -> Limits {
        self.lock().limits.clone()
    }

    /// The thread `shows` the limits until the returned [`LimitsFollower`] is dropped.
    pub(crate) fn follow(&self, shows: impl Fn(&Limits) + Send + 'static) -> LimitsFollower {
        let mut held = self.lock();
        shows(&held.limits);
        let key = held.next;
        held.next += 1;
        held.threads.push((key, Box::new(shows)));
        LimitsFollower { account: self.clone(), key }
    }

    /// A provider reports a window as it stands now, so a window heard replaces all that was heard of it before. Of two
    /// windows of one name in one report, the more used is kept: it stops the user first.
    pub(crate) fn hear(&self, windows: Vec<Limit>) {
        if windows.is_empty() {
            return;
        }
        let heard = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs());
        let mut report: Vec<Limit> = Vec::new();
        for limit in windows {
            match report.iter_mut().find(|said| said.window() == limit.window()) {
                Some(said) if limit.used() > said.used() => *said = limit,
                Some(_) => {}
                None => report.push(limit),
            }
        }
        let mut held = self.lock();
        let mut known = match std::mem::replace(&mut held.limits, Limits::NotYetKnown) {
            Limits::Heard { windows } => windows,
            // What a program says of limits is not this account's, where nothing is.
            none @ Limits::NoSource { .. } => return held.limits = none,
            Limits::NotYetKnown | Limits::Unavailable => Vec::new(),
        };
        for limit in report {
            match known.iter_mut().find(|known| known.limit.window() == limit.window()) {
                Some(known) => *known = LimitReading { limit, heard },
                None => known.push(LimitReading { limit, heard }),
            }
        }
        held.limits = Limits::Heard { windows: known };
        held.tell();
    }

    /// Nothing heard over the route before is of the one its programs now start over.
    pub(crate) fn reroute(&self, unheard: Limits) {
        let mut held = self.lock();
        held.limits = unheard;
        held.tell();
    }

    /// For an account whose program now starts otherwise, and so may be signed in to another account of the provider's.
    pub(crate) fn forget(&self) {
        let mut held = self.lock();
        if matches!(held.limits, Limits::Heard { .. } | Limits::Unavailable) {
            held.limits = Limits::NotYetKnown;
            held.tell();
        }
    }

    /// What was heard before is kept, as a report that may since have changed, whose age says so.
    pub(crate) fn none_said(&self) {
        let mut held = self.lock();
        if held.limits == Limits::NotYetKnown {
            held.limits = Limits::Unavailable;
            held.tell();
        }
    }

    #[cfg(test)]
    pub(crate) fn followers(&self) -> usize {
        self.lock().threads.len()
    }

    fn lock(&self) -> MutexGuard<'_, AccountState> {
        // Nothing panics while the lock is held, so it is never poisoned.
        self.0.lock().expect("the account's limits are consistent")
    }
}
