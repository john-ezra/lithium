//! The fetch that keeps a branch's upstream current, as T3 Code's status keeps one. Asked how a thread's folder
//! stands for its Git actions, the daemon fetches from the remote the folder's branch has its upstream on, unless it
//! fetched from that remote in the last [`FRESH`], so that how far the branch is behind is told from what the remote
//! has now, with no pull. A folder on no branch, or on a branch with no upstream on a remote, is fetched for from
//! nowhere.
//!
//! The fetch is the user's own Git reaching the remote his settings name, and brings the remote's branches up to
//! date in the repository as his own `git fetch` of it would, with no tag and no `FETCH_HEAD`, changing nothing in
//! the folder. It asks the user nothing, as no `git` of the daemon's does, nor has Git's Credential Manager ask; one
//! that needs a password no helper gives fails at once. A fetch that fails is not tried again for [`COOLDOWN`], and
//! for twice as long after each further failure, up to [`COOLDOWN_MOST`]. It goes on whatever becomes of the read
//! that started it, at most [`FETCHES_AT_ONCE`] at a time, each ended after [`FETCH_LIMIT`]; a fetch ended part way
//! leaves what it had downloaded for Git's own housekeeping, as the user's own interrupted fetch does.

use super::{Git, PRINTED, Purpose};
use std::collections::HashMap;
use std::ffi::OsStr;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{Semaphore, watch};
use tokio::time::Instant;

/// How long after a fetch from a remote no other is started from it.
const FRESH: Duration = Duration::from_secs(15);

/// How long what waits on a fetch waits for it to end.
const AWAITED: Duration = Duration::from_secs(5);

/// The longest a fetch may take before it is ended.
pub(super) const FETCH_LIMIT: Duration = Duration::from_secs(5 * 60);

/// How long after a fetch that failed no other is started from its remote, which doubles with each further failure,
/// up to [`COOLDOWN_MOST`].
const COOLDOWN: Duration = Duration::from_secs(30);
const COOLDOWN_MOST: Duration = Duration::from_secs(15 * 60);

/// How many fetches run at once, however many folders are asked of.
const FETCHES_AT_ONCE: usize = 4;

/// The fetches of branches' upstreams, under way and lately ended, each by its repository's Git directory, which all
/// its worktrees share, and its remote's name.
pub(super) struct Refreshes {
    held: Mutex<HashMap<(String, String), Held>>,
    fetching: Arc<Semaphore>,
}

impl Default for Refreshes {
    fn default() -> Self {
        Self { held: Mutex::default(), fetching: Arc::new(Semaphore::new(FETCHES_AT_ONCE)) }
    }
}

#[derive(Default)]
struct Held {
    /// The fetch under way, which says whether it worked once it has ended.
    running: Option<watch::Receiver<Option<bool>>>,
    /// When another may start, after one that ended.
    not_before: Option<Instant>,
    /// How many in a row have failed.
    failures: u32,
}

impl Refreshes {
    /// Takes that the fetch `key` names ended, having worked or not.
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

/// A fetch of a branch's upstream under way.
pub(crate) struct Refreshing(watch::Receiver<Option<bool>>);

impl Refreshing {
    /// Waits for the fetch to end, and says whether it did within [`AWAITED`], and worked.
    pub(crate) async fn landed(mut self) -> bool {
        let ended = tokio::time::timeout(AWAITED, self.0.wait_for(Option::is_some)).await;
        ended.is_ok_and(|ended| ended.is_ok_and(|fetched| *fetched == Some(true)))
    }
}

impl Git {
    /// Has the upstream of the branch `folder` is on fetched, as this module says, and gives the fetch under way, the
    /// one this starts or one started before; or `None` where none is, as for a remote fetched from too lately.
    /// Must be called inside a Tokio runtime.
    pub(crate) async fn refresh_upstream(&self, folder: &Path) -> Option<Refreshing> {
        let read = |args: &'static [&'static str]| self.run(folder, Purpose::Read, PRINTED, args);
        let said = |ran: super::Ran| (ran.code == Some(0)).then(|| ran.value().to_owned());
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
            let waits = |held: &Held| held.not_before.is_some_and(|at| at > now);
            all.retain(|_, held| held.running.is_some() || held.failures > 0 || waits(held));
            let held = all.entry(key.clone()).or_default();
            if let Some(running) = &held.running {
                return Some(Refreshing(running.clone()));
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
        Some(Refreshing(running))
    }

    /// Fetches the branches of `remote` into the repository `folder` is in, and says whether Git did.
    async fn fetch(&self, folder: &Path, remote: &str) -> bool {
        let _fetching = self.refreshes.fetching.acquire().await.expect("the fetches are never closed");
        let fetching = ["fetch", "--quiet", "--no-tags", "--no-write-fetch-head", "--", remote];
        // Git's Credential Manager, where it is the user's helper, is not to put a window up to ask with.
        let given = [("GCM_INTERACTIVE", OsStr::new("never"))];
        let fetched = self.output_given(folder, Purpose::Refresh, PRINTED, fetching, &given).await;
        fetched.is_ok_and(|fetched| fetched.status.success())
    }
}
