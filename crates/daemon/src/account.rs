//! The user's account with an agent's provider, as far as the daemon hears of it: its usage limits, which the
//! provider's own program tells of during the turns the user starts, or, where the agent asks it, as one ends, and
//! which the daemon asks of it outside any turn, as [`limits`](crate::limits) says. They are the account's and not a
//! thread's, so the daemon holds one copy for each agent, which every thread of that agent shows. It holds them in
//! memory alone: after the daemon restarts they are not yet known until it hears of them again. It knows how the
//! account's program is started, so that none of the account's values reaches a thread through what that program says
//! of why it failed.

use crate::accounts::Launching;
use crate::thread::{ListChange, Listing, Record};
use lithium_protocol::{Heard, Limit, Limits};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

/// The limits of the account an agent's threads run under, the threads that show them, and how its program is
/// started. Clones share them.
#[derive(Clone)]
pub(crate) struct Account(Arc<Mutex<Held>>);

struct Held {
    limits: Limits,
    /// Where each change to them is told, for the list of accounts.
    list: Option<Listing>,
    /// Every thread that shows them, each by the key its [`Following`] holds.
    threads: Vec<(u64, Arc<Record>)>,
    next: u64,
    launching: Launching,
}

impl Held {
    /// Tells every thread that shows the limits, and the list of accounts, what they are now.
    fn tell(&self) {
        for (_, record) in &self.threads {
            record.show_limits(&self.limits);
        }
        if let Some(list) = &self.list {
            // Fails only where no one follows the list.
            let _ = list.send(ListChange::Accounts);
        }
    }
}

/// A thread's place among those that show an account's limits, which it keeps until this is dropped.
pub(crate) struct Following {
    account: Account,
    key: u64,
}

impl Drop for Following {
    fn drop(&mut self) {
        self.account.lock().threads.retain(|(key, _)| *key != self.key);
    }
}

impl Account {
    /// The account of an agent whose provider tells of its limits if `told`, which are not yet known, or else of one
    /// with no source for them.
    pub(crate) fn new(told: bool) -> Self {
        let limits = if told { Limits::NotYetKnown } else { Limits::NoSource };
        let launching = Launching::default();
        Self(Arc::new(Mutex::new(Held { limits, list: None, threads: Vec::new(), next: 0, launching })))
    }

    /// The account as [`Self::new`] makes it, each change to whose limits is also told to `list`.
    pub(crate) fn telling(told: bool, list: Listing) -> Self {
        let account = Self::new(told);
        account.lock().list = Some(list);
        account
    }

    /// Has the account's program be started as `launching` says from now on, as the user's account of that id now
    /// is.
    pub(crate) fn launched(&self, launching: Launching) {
        self.lock().launching = launching;
    }

    /// `said`, what the account's program or its provider said of why it failed, with none of the account's values in
    /// it, as [`Setup::hidden`](crate::Setup::hidden) says.
    pub(crate) fn hidden(&self, said: &str) -> String {
        let launching = self.lock().launching.clone();
        launching.now().hidden(said)
    }

    /// Its limits, as they stand now.
    pub(crate) fn limits(&self) -> Limits {
        self.lock().limits.clone()
    }

    /// Has the thread `record` show the account's limits, as they stand now and as they change, until what this
    /// returns is dropped.
    pub(crate) fn follow(&self, record: &Arc<Record>) -> Following {
        let mut held = self.lock();
        record.show_limits(&held.limits);
        let key = held.next;
        held.next += 1;
        held.threads.push((key, record.clone()));
        Following { account: self.clone(), key }
    }

    /// Takes what the provider says now of `windows`, each in place of what was heard of the same window before, and
    /// tells every thread that shows the account's limits. A provider's report of a window is of the window as it
    /// stands now, so what it leaves out is not known now either, and nothing of an earlier report of it is kept. Of
    /// two windows of one name in one report, the more used is kept, since it is the one that stops the user first.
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
            Limits::NoSource | Limits::NotYetKnown | Limits::Unavailable => Vec::new(),
        };
        for limit in report {
            match known.iter_mut().find(|known| known.limit.window() == limit.window()) {
                Some(known) => *known = Heard { limit, heard },
                None => known.push(Heard { limit, heard }),
            }
        }
        held.limits = Limits::Heard { windows: known };
        held.tell();
    }

    /// Forgets what was heard of the limits, as of an account whose program now starts otherwise, and so may be
    /// signed in to another account of the provider's: they are not yet known until it is asked again.
    pub(crate) fn forget(&self) {
        let mut held = self.lock();
        if matches!(held.limits, Limits::Heard { .. } | Limits::Unavailable) {
            held.limits = Limits::NotYetKnown;
            held.tell();
        }
    }

    /// Takes it that the provider's program, asked, said none of the limits. What was heard of them before is kept,
    /// as a report that may since have changed, whose age says so.
    pub(crate) fn none_said(&self) {
        let mut held = self.lock();
        if held.limits == Limits::NotYetKnown {
            held.limits = Limits::Unavailable;
            held.tell();
        }
    }

    /// How many threads show the account's limits.
    #[cfg(test)]
    pub(crate) fn followers(&self) -> usize {
        self.lock().threads.len()
    }

    fn lock(&self) -> MutexGuard<'_, Held> {
        // Nothing panics while the lock is held, so it is never poisoned.
        self.0.lock().expect("the account's limits are consistent")
    }
}
