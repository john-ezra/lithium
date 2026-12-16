//! Asked outside any turn, so that the limits show before any thread has run, and only while a client follows the
//! daemon's list. Each ask is a program started only to ask, which ends once it has answered.

use crate::daemon::Daemon;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Notify;
use tokio::task::JoinSet;
use tokio::time::Instant;

const EVERY: Duration = Duration::from_secs(5 * 60);

#[derive(Default)]
pub(crate) struct LimitsPoller {
    /// By account id.
    asked: Mutex<HashMap<String, Instant>>,
    looking: Notify,
}

impl LimitsPoller {
    pub(crate) fn look(&self) {
        self.looking.notify_one();
    }

    /// An answer to an ask made before this is dropped, as it may be of another account of the provider's.
    pub(crate) fn afresh(&self, id: &str, forget: impl FnOnce()) {
        let mut asked = self.lock();
        asked.remove(id);
        forget();
        drop(asked);
        self.look();
    }

    /// Takes those it returns as asked now.
    fn due(&self, ids: impl IntoIterator<Item = String>, refresh: bool) -> (Instant, Vec<String>) {
        let (mut asked, now) = (self.lock(), Instant::now());
        let due = |id: &String| refresh || asked.get(id).is_none_or(|at| now.duration_since(*at) >= EVERY);
        let due: Vec<String> = ids.into_iter().filter(due).collect();
        for id in &due {
            asked.insert(id.clone(), now);
        }
        (now, due)
    }

    /// Calls `keep` unless the account has been asked afresh since `at`.
    fn answered(&self, id: &str, at: Instant, keep: impl FnOnce()) {
        // Kept while the lock is held, so that no change forgets what was heard between the look and the keeping.
        let asked = self.lock();
        if asked.get(id) == Some(&at) {
            keep();
        }
    }

    fn next(&self, ids: impl IntoIterator<Item = String>) -> Instant {
        let (asked, now) = (self.lock(), Instant::now());
        ids.into_iter().map(|id| asked.get(&id).map_or(now, |at| *at + EVERY)).min().unwrap_or(now + EVERY)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Instant>> {
        // Nothing panics while the lock is held, so it is never poisoned.
        self.asked.lock().expect("the times asked are consistent")
    }
}

pub(crate) async fn run(daemon: Arc<Daemon>) {
    loop {
        let looking = daemon.accounts().asking().looking.notified();
        if !daemon.followed() {
            looking.await;
            continue;
        }
        let next = poll(&daemon, false).await;
        tokio::select! {
            () = tokio::time::sleep_until(next) => {}
            () = looking => {}
        }
    }
}

/// A manual refresh can follow a change of login. Discard windows that the new plan may never report.
pub(crate) async fn poll(daemon: &Arc<Daemon>, refresh: bool) -> Instant {
    let asking = daemon.accounts().asking();
    let askers: HashMap<String, _> = daemon.agents().askers().into_iter().collect();
    let mut asked = JoinSet::new();
    let (at, due) = asking.due(askers.keys().cloned(), refresh);
    for id in due {
        let (daemon, account, asker) = (daemon.clone(), daemon.accounts().asked(&id), askers[&id].clone());
        if refresh {
            account.forget();
        }
        asked.spawn(async move {
            let said = asker().await;
            daemon.accounts().asking().answered(&id, at, || match said {
                Some(windows) => account.hear(windows),
                None => account.none_said(),
            });
        });
    }
    asked.join_all().await;
    asking.next(askers.into_keys())
}
