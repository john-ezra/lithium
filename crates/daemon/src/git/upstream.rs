//! The one `git` the daemon runs unasked that reaches a remote. It changes nothing in the folder and asks the user
//! nothing: a fetch that needs a password no helper gives fails at once. A fetch goes on whatever becomes of the read
//! that started it.

use super::{Git, PRINTED, Purpose};
use std::collections::HashMap;
use std::ffi::OsStr;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{Semaphore, watch};
use tokio::time::Instant;

/// After a fetch from a remote, no other is started from it for this long.
const FRESH: Duration = Duration::from_secs(15);

const AWAITED: Duration = Duration::from_secs(5);

pub(super) const FETCH_LIMIT: Duration = Duration::from_secs(5 * 60);

/// Doubles with each further failure, up to [`COOLDOWN_MOST`].
const COOLDOWN: Duration = Duration::from_secs(30);
const COOLDOWN_MOST: Duration = Duration::from_secs(15 * 60);

const FETCHES_AT_ONCE: usize = 4;

/// Keyed by the repository's Git directory, which all its worktrees share, and the remote's name.
pub(super) struct Refreshes {
    held: Mutex<HashMap<(String, String), RemoteRefresh>>,
    fetching: Arc<Semaphore>,
}

impl Default for Refreshes {
    fn default() -> Self {
        Self { held: Mutex::default(), fetching: Arc::new(Semaphore::new(FETCHES_AT_ONCE)) }
    }
}

#[derive(Default)]
struct RemoteRefresh {
    /// `None` until it ends, then whether it worked.
    running: Option<watch::Receiver<Option<bool>>>,
    not_before: Option<Instant>,
    failures: u32,
}

impl Refreshes {
    fn ended(&self, key: &(String, String), fetched: bool) {
        let mut held = self.held.lock().expect("the fetches are consistent");
        let Some(held) = held.get_mut(key) else { return };
        held.running = None;
        held.failures = if fetched { 0 } else { held.failures + 1 };
        let wait = match held.failures {
            0 => FRESH,
            failures => COOLDOWN.saturating_mul(2_u32.saturating_pow(failures - 1)).min(COOLDOWN_MOST),
        };
        held.not_before = Some(Instant::now() + wait);
    }
}

pub(crate) struct PendingRefresh(watch::Receiver<Option<bool>>);

impl PendingRefresh {
    pub(crate) async fn landed(mut self) -> bool {
        let ended = tokio::time::timeout(AWAITED, self.0.wait_for(Option::is_some)).await;
        ended.is_ok_and(|ended| ended.is_ok_and(|fetched| *fetched == Some(true)))
    }
}

impl Git {
    /// `None` where no fetch is under way, as for a remote fetched from too lately. Must be called inside a Tokio
    /// runtime.
    pub(crate) async fn refresh_upstream(&self, folder: &Path) -> Option<PendingRefresh> {
        let read = |args: &'static [&'static str]| self.run(folder, Purpose::Read, PRINTED, args);
        let said = |ran: super::CommandOutput| (ran.code == Some(0)).then(|| ran.value().to_owned());
        let branch = said(read(&["symbolic-ref", "--quiet", "HEAD"]).await.ok()?)?;
        let tracked = ["for-each-ref", "--format=%(upstream:remotename)", &branch];
        let remote = said(self.run(folder, Purpose::Read, PRINTED, tracked).await.ok()?)?;
        // A branch that tracks another of the repository's own has `.` for its remote.
        if remote.is_empty() || remote == "." || remote.contains('\n') {
            return None;
        }
        let repository = said(read(&["rev-parse", "--path-format=absolute", "--git-common-dir"]).await.ok()?)?;
        let key = (repository, remote);
        let (ended, running) = {
            let mut all = self.refreshes.held.lock().expect("the fetches are consistent");
            let now = Instant::now();
            let waits = |held: &RemoteRefresh| held.not_before.is_some_and(|at| at > now);
            all.retain(|_, held| held.running.is_some() || held.failures > 0 || waits(held));
            let held = all.entry(key.clone()).or_default();
            if let Some(running) = &held.running {
                return Some(PendingRefresh(running.clone()));
            }
            if waits(held) {
                return None;
            }
            let (ended, running) = watch::channel(None);
            held.running = Some(running.clone());
            (ended, running)
        };
        let (git, folder) = (self.clone(), folder.to_owned());
        tokio::spawn(async move {
            let fetched = git.fetch(&folder, &key.1).await;
            git.refreshes.ended(&key, fetched);
            // No one may be waiting on it any longer.
            let _ = ended.send(Some(fetched));
        });
        Some(PendingRefresh(running))
    }

    async fn fetch(&self, folder: &Path, remote: &str) -> bool {
        let _fetching = self.refreshes.fetching.acquire().await.expect("the fetches are never closed");
        let fetching = ["fetch", "--quiet", "--no-tags", "--no-write-fetch-head", "--", remote];
        // Git's Credential Manager, where it is the user's helper, is not to put a window up to ask with.
        let given = [("GCM_INTERACTIVE", OsStr::new("never"))];
        let fetched = self.output_given(folder, Purpose::Refresh, PRINTED, fetching, &given).await;
        fetched.is_ok_and(|fetched| fetched.status.success())
    }
}
