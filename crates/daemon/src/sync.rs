//! When a pull request last changed and when it closed are kept in memory alone, so a daemon newly started reads each
//! open or closed one once to learn them.
//!
//! A command that has `gh` merge or close a pull request rereads the thread's as it ends and again as its turn does,
//! since a merge set to happen by itself returns before it has.

mod branch;

use crate::daemon::Daemon;
use crate::git::Git;
use crate::github::Target;
use crate::github::pulls::{self, Summary};
use crate::thread::Thread;
use crate::watch::{closes_any, now, target_of};
use lithium_protocol::{At, ItemId, PullRequestLink, PullRequestSnapshot, PullRequestState, ThreadEvent, ThreadId};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;
use tokio::sync::{Notify, mpsc};
use tokio::task::JoinSet;

const SWEEP: Duration = Duration::from_secs(60);

const SLOW_MS: u64 = 15 * 60_000;

const QUIET_AFTER_MS: u64 = 30 * 60_000;
const QUIET_MS: u64 = 5 * 60_000;

const CLOSED_FINAL_MS: u64 = 24 * 60 * 60_000;

const FAILED_MS: u64 = 60_000;

const READS_AT_ONCE: usize = 25;

const LOOKUPS_KEPT: usize = 2048;

/// Host, repository, and number.
type Key = (String, String, u64);

#[derive(Default)]
pub(crate) struct SyncQueue {
    asked: Mutex<SyncRequests>,
    waking: Notify,
}

#[derive(Default)]
struct SyncRequests {
    wanted: HashSet<Key>,
    /// Its state, and whether it is a draft.
    looked_up: HashMap<Key, (PullRequestState, bool)>,
    branches: HashSet<ThreadId>,
}

impl SyncQueue {
    pub(crate) fn request(&self, host: &str, repository: &str, number: u64) {
        self.asked().wanted.insert((host.to_owned(), repository.to_owned(), number));
        self.waking.notify_one();
    }

    fn request_branch(&self, thread: ThreadId) {
        self.asked().branches.insert(thread);
        self.waking.notify_one();
    }

    fn request_unmerged(&self, thread: &Thread) {
        let unmerged =
            |link: &PullRequestLink| link.snapshot.as_ref().is_some_and(|read| read.state != PullRequestState::Merged);
        for link in thread.pull_requests().links().into_iter().filter(unmerged) {
            self.request(&link.host, &link.repository, link.number);
        }
        if thread.glance(|held| held.branch_pull_request.as_ref().is_some_and(unmerged)) == Some(true) {
            self.request_branch(thread.id());
        }
    }

    /// A first lookup counts as following one that found it open and no draft.
    pub(crate) fn looked_up(&self, url: &str, state: PullRequestState, is_draft: bool) {
        let Some(target) = Target::parse(url) else { return };
        let key = (target.host.clone(), target.repository(), target.number);
        let mut asked = self.asked();
        // Forgetting them all costs one read of each that is not open, at its next lookup.
        if asked.looked_up.len() >= LOOKUPS_KEPT && !asked.looked_up.contains_key(&key) {
            asked.looked_up.clear();
        }
        let before = asked.looked_up.insert(key, (state, is_draft));
        drop(asked);
        if before.unwrap_or((PullRequestState::Open, false)) != (state, is_draft) {
            self.request(&target.host, &target.repository(), target.number);
        }
    }

    fn asked(&self) -> std::sync::MutexGuard<'_, SyncRequests> {
        self.asked.lock().expect("what was asked is consistent")
    }
}

/// Where the threads that took it did.
pub(crate) fn record(daemon: &Daemon, target: &Target, snapshot: &PullRequestSnapshot) -> At {
    let read =
        |thread: Arc<Thread>| thread.pull_requests().read(&target.host, &target.repository(), target.number, snapshot);
    daemon.threads().into_iter().filter_map(read).fold(At::default(), At::and)
}

/// Must be called inside a Tokio runtime.
pub(crate) fn follow(thread: &Arc<Thread>, syncing: &Arc<SyncQueue>) {
    let (seeing, seen) = mpsc::unbounded_channel();
    thread.watch(move |event| {
        if let Some(seen) = ResyncCause::of(event) {
            // The follower ends only with the thread.
            let _ = seeing.send(seen);
        }
    });
    tokio::spawn(followed(Arc::downgrade(thread), seen, syncing.clone()));
}

/// What of a thread's changes its pull requests are read again for. Small, since each thread's channel of them
/// allocates room for several at once.
enum ResyncCause {
    /// A link yet to be read.
    Linked(Box<PullRequestLink>),
    ItemEnded(ItemId),
    TurnEnded,
    Settled,
    Resumed,
}

impl ResyncCause {
    fn of(event: &ThreadEvent) -> Option<Self> {
        Some(match event {
            ThreadEvent::PullRequestLinked { link } if link.snapshot.is_none() => Self::Linked(Box::new(link.clone())),
            ThreadEvent::ItemCompleted { item, .. } | ThreadEvent::ItemFailed { item, .. } => Self::ItemEnded(*item),
            ThreadEvent::TurnCompleted { .. } => Self::TurnEnded,
            ThreadEvent::Settled { .. } => Self::Settled,
            ThreadEvent::Unsettled | ThreadEvent::Unarchived => Self::Resumed,
            _ => return None,
        })
    }
}

async fn followed(thread: Weak<Thread>, mut seen: mpsc::UnboundedReceiver<ResyncCause>, syncing: Arc<SyncQueue>) {
    // Whether a command of the turn under way had `gh` merge or close a pull request.
    let mut closing = false;
    while let Some(seen) = seen.recv().await {
        let Some(thread) = thread.upgrade() else { return };
        match seen {
            ResyncCause::Linked(link) => syncing.request(&link.host, &link.repository, link.number),
            ResyncCause::ItemEnded(item) => {
                if thread.pull_requests().command(item).is_some_and(|command| closes_any(&command)) {
                    closing = true;
                    syncing.request_unmerged(&thread);
                }
            }
            ResyncCause::TurnEnded => {
                if std::mem::take(&mut closing) {
                    syncing.request_unmerged(&thread);
                }
                syncing.request_branch(thread.id());
            }
            ResyncCause::Settled => syncing.request_unmerged(&thread),
            ResyncCause::Resumed => syncing.request_branch(thread.id()),
        }
    }
}

#[derive(Default)]
pub(crate) struct Memory {
    links: HashMap<Key, SyncedPullRequest>,
    branches: branch::Memory,
}

#[derive(Default)]
pub(super) struct Backoff(Option<(u64, u64)>);

impl Backoff {
    pub(super) fn waiting(&self, now: u64) -> bool {
        self.0.is_some_and(|(retry_at, _)| retry_at > now)
    }

    /// An ask runs at once; a failure after it still backs off from the last wait, not from the start.
    pub(super) fn poke(&mut self, now: u64) {
        self.0 = self.0.map(|(_, wait)| (now, wait));
    }

    pub(super) fn record_failure(&mut self, now: u64, initial: u64, max: u64) {
        let wait = self.0.map_or(initial, |(_, wait)| (wait * 2).min(max));
        self.0 = Some((now + wait, wait));
    }

    pub(super) fn clear(&mut self) {
        self.0 = None;
    }
}

pub(super) async fn run_bounded<T, F>(futures: impl IntoIterator<Item = F>) -> Vec<T>
where
    T: Send + 'static,
    F: std::future::Future<Output = T> + Send + 'static,
{
    let mut set = JoinSet::new();
    let mut results = Vec::new();
    for fut in futures {
        if set.len() == READS_AT_ONCE {
            results.extend(set.join_next().await.and_then(Result::ok));
        }
        set.spawn(fut);
    }
    while let Some(ended) = set.join_next().await {
        results.extend(ended.ok());
    }
    results
}

#[derive(Default)]
struct SyncedPullRequest {
    requested: bool,
    read_at: Option<u64>,
    /// Whether GitHub has no such pull request, or nothing here can read one.
    unreadable: bool,
    failed: Backoff,
    updated_at: Option<u64>,
    closed_at: Option<u64>,
}

struct Group {
    target: Target,
    /// The folder of the first thread that links it, which `gh` reads it from.
    folder: PathBuf,
    /// For each link, whether its thread is settled, and how it last read the pull request.
    links: Vec<(bool, Option<PullRequestState>)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Scope {
    All,
    Requested,
}

pub(crate) async fn run(daemon: Arc<Daemon>) {
    let mut memory = Memory::default();
    let mut sweeps = tokio::time::interval(SWEEP);
    sweeps.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        let scope = tokio::select! {
            _ = sweeps.tick() => Scope::All,
            () = daemon.syncing().waking.notified() => Scope::Requested,
        };
        look(&daemon, &mut memory, scope, now()).await;
    }
}

pub(crate) async fn look(daemon: &Daemon, memory: &mut Memory, scope: Scope, now: u64) {
    tokio::join!(
        read_links(daemon, &mut memory.links, scope, now),
        branch::look(daemon, &mut memory.branches, scope, now),
    );
}

async fn read_links(daemon: &Daemon, memory: &mut HashMap<Key, SyncedPullRequest>, scope: Scope, now: u64) {
    let mut groups: HashMap<Key, Group> = HashMap::new();
    for thread in daemon.threads() {
        let Some((place, links)) = thread.glance(|held| (held.place, held.pull_requests.clone())) else { continue };
        if place.archived.is_some() {
            continue;
        }
        for link in links {
            let Some(target) = target_of(&link) else { continue };
            let read = link.snapshot.map(|read| read.state);
            let group = groups.entry((link.host, link.repository, link.number)).or_insert_with(|| Group {
                target,
                folder: PathBuf::from(thread.folder()),
                links: Vec::new(),
            });
            group.links.push((place.settled.is_some(), read));
        }
    }
    memory.retain(|key, _| groups.contains_key(key));
    let wanted = std::mem::take(&mut daemon.syncing().asked().wanted);
    for key in wanted.into_iter().filter(|key| groups.contains_key(key)) {
        let kept = memory.entry(key).or_default();
        kept.requested = true;
        kept.failed.poke(now);
    }

    let tasks: Vec<_> = groups
        .iter()
        .filter(|(key, group)| {
            let kept = memory.entry((*key).clone()).or_default();
            (scope == Scope::All || kept.requested) && due(kept, group, now)
        })
        .map(|(key, group)| summarised(daemon.git().clone(), group.folder.clone(), group.target.clone(), key.clone()))
        .collect();
    let read = run_bounded(tasks).await;
    for (key, found) in read {
        let (Some(kept), Some(group)) = (memory.get_mut(&key), groups.get(&key)) else { continue };
        match found {
            Ok(found) => {
                *kept = SyncedPullRequest {
                    read_at: Some(now),
                    updated_at: found.updated_at,
                    closed_at: found.closed_at,
                    ..SyncedPullRequest::default()
                };
                record(daemon, &group.target, &found.snapshot);
            }
            Err(why) => {
                // Asking again changes nothing of what cannot be read, so the ask is answered.
                if unreadable(&why) {
                    (kept.unreadable, kept.read_at, kept.requested) = (true, Some(now), false);
                }
                kept.failed.record_failure(now, FAILED_MS, SLOW_MS);
            }
        }
    }
}

async fn summarised(git: Git, folder: PathBuf, target: Target, key: Key) -> (Key, Result<Summary, String>) {
    (key, pulls::summary(&git, &folder, &target).await)
}

fn due(kept: &SyncedPullRequest, group: &Group, now: u64) -> bool {
    if kept.failed.waiting(now) {
        return false;
    }
    if kept.requested {
        return true;
    }
    let active: Vec<Option<PullRequestState>> =
        group.links.iter().filter(|(settled, _)| !settled).map(|(_, read)| *read).collect();
    if active.is_empty() {
        return false;
    }
    let since = |at: Option<u64>| at.map_or(u64::MAX, |at| now.saturating_sub(at));
    if kept.unreadable {
        return since(kept.read_at) >= SLOW_MS;
    }
    if active.contains(&None) {
        return true;
    }
    let ended = |read: &Option<PullRequestState>| match read {
        Some(PullRequestState::Merged) => true,
        Some(PullRequestState::Closed) => kept.closed_at.is_some_and(|at| now.saturating_sub(at) >= CLOSED_FINAL_MS),
        _ => false,
    };
    if active.iter().all(ended) {
        return false;
    }
    if active.contains(&Some(PullRequestState::Open)) {
        let quiet = kept.updated_at.is_some_and(|at| now.saturating_sub(at) >= QUIET_AFTER_MS);
        return !quiet || since(kept.read_at) >= QUIET_MS;
    }
    since(kept.read_at) >= SLOW_MS
}

/// Asking again soon does not change these: GitHub has no such pull request, or `gh` is not installed, or is not signed
/// in.
fn unreadable(why: &str) -> bool {
    let why = why.to_lowercase();
    ["could not resolve to a", "gh is not installed", "gh auth login"].iter().any(|sign| why.contains(sign))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Agents;
    use crate::store::Store;
    use crate::store::tests::TestDirectory;
    use crate::terminal::Terminals;
    use crate::test_agent::TestAgent;
    use lithium_protocol::{LinkSource, PullRequestLink, SendId};
    use std::ffi::OsStr;
    use std::os::unix::fs::PermissionsExt;

    /// Open until a file `gh.merged` is beside it, and from then on merged, at a time after any thread a test makes.
    const GH: &str = r#"#!/bin/sh
if [ -e "$0.merged" ]; then state=MERGED merged='"2999-01-01T00:00:00Z"'; else state=OPEN merged=null; fi
echo "{\"state\":\"$state\",\"title\":\"Add the greeting\",\"headRefName\":\"work\",\"baseRefName\":\"main\",\"isDraft\":false,\"updatedAt\":\"2026-11-28T09:30:00Z\",\"mergedAt\":$merged,\"closedAt\":$merged}"
"#;

    #[tokio::test(flavor = "multi_thread")]
    async fn a_look_records_a_merge_made_elsewhere_and_leaves_the_thread_active() {
        let directory = TestDirectory::new();
        let root = directory.beside("sync");
        std::fs::create_dir_all(root.join("bin")).unwrap();
        let root = std::fs::canonicalize(root).unwrap();
        let gh = root.join("bin/gh");
        std::fs::write(&gh, GH).unwrap();
        std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = format!("{}:{}", root.join("bin").display(), std::env::var("PATH").unwrap());
        let runs = Git::with_settings("/dev/null").with_variables(&[("PATH", OsStr::new(&path))]);
        let agents = Agents::new().register("test", |_, _| Box::new(TestAgent::default()));
        let store = Store::open(&directory.0).unwrap();
        let daemon = Daemon::open(store.clone(), agents, runs, Terminals::with_shell(["/bin/false"])).unwrap();
        let thread = daemon.start(SendId::new().unwrap(), None, root.to_str().unwrap(), None, None).await.unwrap();
        let read = |state, ended| PullRequestSnapshot {
            state,
            title: "Add the greeting".to_owned(),
            head_branch: "work".to_owned(),
            base_branch: "main".to_owned(),
            is_draft: false,
            ended,
        };
        let link = PullRequestLink {
            host: "github.com".to_owned(),
            repository: "owner/repo".to_owned(),
            number: 7,
            url: "https://github.com/owner/repo/pull/7".to_owned(),
            source: LinkSource::Agent,
            snapshot: Some(read(PullRequestState::Open, None)),
            watch: None,
            linked: None,
        };
        thread.pull_requests().link(link).unwrap();
        std::fs::write(root.join("bin/gh.merged"), "").unwrap();
        let mut memory = Memory::default();
        let settled = || thread.glance(|held| held.place.settled.is_some()).unwrap();

        look(&daemon, &mut memory, Scope::All, now()).await;

        let merged = read(PullRequestState::Merged, Some(32_472_144_000_000));
        assert_eq!((thread.pull_requests().links()[0].snapshot.clone(), settled()), (Some(merged), false));
    }
}
