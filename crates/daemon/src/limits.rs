//! The user's usage limits on each of their accounts, asked of its provider's own program outside any turn, so that
//! they show before any thread has run, as T3 Code asks: as soon as a client follows the daemon's list, and then every
//! five minutes while one does, as T3 Code asks only while a client is in view. An account is asked at most once in
//! five minutes, but at once after the user changes it, as T3 Code checks a provider again when its settings change.
//! Each is asked through a program started only to ask, which ends once it has answered, and what it says goes to the
//! account, which every thread of it and the list of accounts show.

use crate::daemon::Daemon;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Notify;
use tokio::task::JoinSet;
use tokio::time::Instant;

/// How often the limits are asked for while a client follows the list, as T3 Code's default refresh of its
/// providers.
const EVERY: Duration = Duration::from_secs(5 * 60);

/// When each account was last asked for its limits, and what wakes the asking early.
#[derive(Default)]
pub(crate) struct Asking {
    /// When each account was last asked, by its id.
    asked: Mutex<HashMap<String, Instant>>,
    looking: Notify,
}

impl Asking {
    /// Has each account not asked in the last five minutes asked now, as a client has begun to follow the list.
    pub(crate) fn look(&self) {
        self.looking.notify_one();
    }

    /// Has the account `id` asked again at once, as it has changed, once `forget` has forgotten what was heard of it.
    /// An answer to an ask made before is no longer kept, as it may be of another account of the provider's.
    pub(crate) fn afresh(&self, id: &str, forget: impl FnOnce()) {
        let mut asked = self.lock();
        asked.remove(id);
        forget();
        drop(asked);
        self.look();
    }

    /// Those of `ids` not asked in the last five minutes, which are taken as asked now, and when that is.
    fn due(&self, ids: impl IntoIterator<Item = String>) -> (Instant, Vec<String>) {
        let (mut asked, now) = (self.lock(), Instant::now());
        let due = |id: &String| asked.get(id).is_none_or(|at| now.duration_since(*at) >= EVERY);
        let due: Vec<String> = ids.into_iter().filter(due).collect();
        for id in &due {
            asked.insert(id.clone(), now);
        }
        (now, due)
    }

    /// Has `keep` keep the answer to the ask of the account `id` made `at`, unless it has been asked afresh since.
    fn answered(&self, id: &str, at: Instant, keep: impl FnOnce()) {
        // Kept while the lock is held, so that no change forgets what was heard between the look and the keeping.
        let asked = self.lock();
        if asked.get(id) == Some(&at) {
            keep();
        }
    }

    /// When the first of `ids` is next due, one never asked being due now.
    fn next(&self, ids: impl IntoIterator<Item = String>) -> Instant {
        let (asked, now) = (self.lock(), Instant::now());
        ids.into_iter().map(|id| asked.get(&id).map_or(now, |at| *at + EVERY)).min().unwrap_or(now + EVERY)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Instant>> {
        // Nothing panics while the lock is held, so it is never poisoned.
        self.asked.lock().expect("the times asked are consistent")
    }
}

/// Asks for the limits of `daemon`'s accounts as this module says, for as long as the future runs.
pub(crate) async fn run(daemon: Arc<Daemon>) {
    loop {
        let looking = daemon.asking().looking.notified();
        if !daemon.followed() {
            looking.await;
            continue;
        }
        let asking = daemon.asking();
        let askers: HashMap<String, _> = daemon.askers().into_iter().collect();
        let mut asked = JoinSet::new();
        let (at, due) = asking.due(askers.keys().cloned());
        for id in due {
            let (daemon, account, asker) = (daemon.clone(), daemon.account_asked(&id), askers[&id].clone());
            asked.spawn(async move {
                let said = asker().await;
                daemon.asking().answered(&id, at, || match said {
                    Some(windows) => account.hear(windows),
                    None => account.none_said(),
                });
            });
        }
        asked.join_all().await;
        tokio::select! {
            () = tokio::time::sleep_until(asking.next(askers.into_keys())) => {}
            () = looking => {}
        }
    }
}
