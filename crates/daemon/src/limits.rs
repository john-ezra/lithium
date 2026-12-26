//! Asked outside any turn, so that the limits show before any thread has run, and only while a client follows the
//! daemon's list. Each ask is a program started only to ask, which ends once it has answered. It says who is signed in
//! first, and is not asked for the limits of a subscription that a proxy tells of.

use crate::agent::Who;
use crate::daemon::Daemon;
use lithium_protocol::Limits;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Notify;
use tokio::task::JoinSet;
use tokio::time::Instant;

const EVERY: Duration = Duration::from_secs(5 * 60);

/// When each of what is asked for its limits, an account or a proxy connection, was last asked.
#[derive(Default)]
pub(crate) struct LimitsPoller {
    /// By the id of the account or the connection.
    asked: Mutex<HashMap<String, Instant>>,
    looking: Notify,
}

impl LimitsPoller {
    pub(crate) fn look(&self) {
        self.looking.notify_one();
    }

    /// Completes once [`LimitsPoller::look`] is called after this.
    pub(crate) fn looked(&self) -> tokio::sync::futures::Notified<'_> {
        self.looking.notified()
    }

    /// An answer to an ask made before this is dropped, as it may be of another account of the provider's, or of the
    /// connection as it was before it changed.
    pub(crate) fn afresh(&self, id: &str, forget: impl FnOnce()) {
        let mut asked = self.lock();
        asked.remove(id);
        forget();
        drop(asked);
        self.look();
    }

    /// Takes those it returns as asked now.
    pub(crate) fn due(&self, ids: impl IntoIterator<Item = String>, refresh: bool) -> (Instant, Vec<String>) {
        let (mut asked, now) = (self.lock(), Instant::now());
        let due = |id: &String| refresh || asked.get(id).is_none_or(|at| now.duration_since(*at) >= EVERY);
        let due: Vec<String> = ids.into_iter().filter(due).collect();
        for id in &due {
            asked.insert(id.clone(), now);
        }
        (now, due)
    }

    /// Calls `keep` unless it has been asked afresh since `at`.
    pub(crate) fn answered<T>(&self, id: &str, at: Instant, keep: impl FnOnce() -> T) -> Option<T> {
        // Kept while the lock is held, so that no change forgets what was heard between the look and the keeping.
        let asked = self.lock();
        (asked.get(id) == Some(&at)).then(keep)
    }

    pub(crate) fn next(&self, ids: impl IntoIterator<Item = String>) -> Instant {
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
        let looking = daemon.accounts().subscriptions().asking().looked();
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

/// A manual refresh can follow a change of login or plan. Discard windows that the new one may never report.
pub(crate) async fn poll(daemon: &Arc<Daemon>, refresh: bool) -> Instant {
    let subscriptions = daemon.accounts().subscriptions();
    let askers: HashMap<String, _> = daemon.agents().askers().into_iter().collect();
    let mut asked = JoinSet::new();
    let (at, due) = subscriptions.asking().due(askers.keys().cloned(), refresh);
    for id in due {
        let (subscriptions, asker) = (subscriptions.clone(), askers[&id].clone());
        let account = subscriptions.account(&id, Limits::NotYetKnown);
        if refresh {
            subscriptions.forget(&id);
        }
        asked.spawn(async move {
            let who: Who = {
                let (subscriptions, account, id) = (subscriptions.clone(), account.clone(), id.clone());
                Box::new(move |subscription| {
                    let asked = subscriptions.asking().answered(&id, at, || {
                        account.signed_in(subscription);
                        !account.relayed()
                    });
                    asked.unwrap_or(false)
                })
            };
            let said = asker(who).await;
            subscriptions.asking().answered(&id, at, || match said {
                Some(windows) => account.hear(windows),
                None => account.none_said(),
            });
        });
    }
    asked.join_all().await;
    subscriptions.asking().next(askers.into_keys())
}
