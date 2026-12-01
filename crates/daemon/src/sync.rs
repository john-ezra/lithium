//! The pull requests linked to threads, kept as GitHub has them with nobody asking, as T3 Code's sync of them does.
//! Every minute the daemon looks at each pull request a thread that is not archived links, and reads those that are
//! due, through the user's own `gh`, each once for every thread that links it: at every look one that a thread not
//! settled links and that is open and changed in the last half hour, or was never read; every five minutes an open
//! one that has been quiet for longer; every fifteen one that closed in the last day; and never one that merged, or
//! that closed longer ago, or that only settled threads link. One whose read fails waits a minute for its next, and
//! twice as long after each further failure, up to fifteen minutes; one GitHub does not have, or that cannot be read
//! at all, for want of `gh` or of its being signed in, is tried again every fifteen.
//!
//! A pull request is read at once, whatever its turn, where something says it changed: a thread links it unread; a
//! command the agent ran in a shell had the user's `gh` merge or close one, which rereads the thread's pull requests
//! last read open or closed as the command ends and again as its turn does, since a merge set to happen by itself
//! returns before it has; a thread is settled, which rereads its own the same once, since a settled thread's are not
//! looked at again; and the Git view's lookup of a branch finds its pull request standing otherwise than its last
//! lookup did.
//!
//! When a pull request last changed and when it closed are kept in memory alone, so a daemon newly started reads each
//! open or closed one once to learn them.
//!
//! Each look also finds the pull request of a thread's branch that nothing linked, as [`branch`] says, and then
//! settles each thread whose pull requests have ended, as [`crate::settle`] says, so that a thread is settled within
//! a look of the read that told of the end, or of the end of the turn that was running when it came.

mod branch;

use crate::daemon::Daemon;
use crate::git::Git;
use crate::github::Target;
use crate::github::pulls::{self, Summary};
use crate::thread::Thread;
use crate::watch::{closes_any, now, target_of};
use lithium_protocol::{PullRequestLink, PullRequestSnapshot, PullRequestState, ThreadEvent, ThreadId};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;
use tokio::sync::Notify;
use tokio::sync::broadcast::{self, error::RecvError};
use tokio::task::JoinSet;

/// How often every linked pull request is looked at.
const SWEEP: Duration = Duration::from_secs(60);

/// How long a pull request that nothing makes due sooner goes between reads: one that closed within
/// [`CLOSED_FINAL_MS`], and one that could not be read at all.
const SLOW_MS: u64 = 15 * 60_000;

/// How long an open pull request must have gone unchanged to count as quiet, and how long a quiet one goes between
/// reads.
const QUIET_AFTER_MS: u64 = 30 * 60_000;
const QUIET_MS: u64 = 5 * 60_000;

/// How long after it closed a pull request is still read, as one that is reopened usually is soon.
const CLOSED_FINAL_MS: u64 = 24 * 60 * 60_000;

/// How long a pull request whose read failed waits for its next, which doubles with each further failure, up to
/// [`SLOW_MS`].
const FAILED_MS: u64 = 60_000;

/// How many pull requests are read at once, each by a `gh` of its own.
const READS_AT_ONCE: usize = 25;

/// How many pull requests the Git view's lookups are remembered of.
const LOOKUPS_KEPT: usize = 2048;

/// A pull request, by its host, its repository, and its number, as a link names one.
type Key = (String, String, u64);

/// What asks for linked pull requests to be read at once, rather than in their turn.
#[derive(Default)]
pub(crate) struct Syncing {
    asked: Mutex<Asked>,
    /// Told of each ask, which the look after it answers.
    waking: Notify,
}

#[derive(Default)]
struct Asked {
    /// The pull requests to read at the next look.
    wanted: HashSet<Key>,
    /// How the Git view's lookup of a branch last found each pull request: its state, and whether it is a draft.
    looked_up: HashMap<Key, (PullRequestState, bool)>,
    /// The threads whose branch is to be looked up at the next look.
    branches: HashSet<ThreadId>,
}

impl Syncing {
    /// Has the pull request `number` of `repository` on `host` read at once, for every thread that links it.
    pub(crate) fn request(&self, host: &str, repository: &str, number: u64) {
        self.asked().wanted.insert((host.to_owned(), repository.to_owned(), number));
        self.waking.notify_one();
    }

    /// Has the branch of `thread` looked up at once for its pull request, and each thread settled that then is to be.
    fn request_branch(&self, thread: ThreadId) {
        self.asked().branches.insert(thread);
        self.waking.notify_one();
    }

    /// Has each pull request `thread` links that was last read open or closed read at once, and its branch looked up
    /// where the pull request found on it was.
    fn request_unmerged(&self, thread: &Thread) {
        let unmerged =
            |link: &PullRequestLink| link.snapshot.as_ref().is_some_and(|read| read.state != PullRequestState::Merged);
        for link in thread.pull_requests().into_iter().filter(unmerged) {
            self.request(&link.host, &link.repository, link.number);
        }
        if thread.read(|held| held.branch_pull_request.as_ref().is_some_and(unmerged)) == Some(true) {
            self.request_branch(thread.id());
        }
    }

    /// Takes that a lookup of a branch found the pull request at `url` in `state`, a draft or not, and has it read at
    /// once where the last lookup of it found otherwise, a first lookup counting as after one that found it open and
    /// no draft, as T3 Code's lookups count.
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

    fn asked(&self) -> std::sync::MutexGuard<'_, Asked> {
        self.asked.lock().expect("what was asked is consistent")
    }
}

/// Has every thread that links the pull request `target` names keep it as `snapshot`, a read of it now, so that a
/// link reads as GitHub last said wherever the daemon heard it.
pub(crate) fn record(daemon: &Daemon, target: &Target, snapshot: &PullRequestSnapshot) {
    for thread in daemon.threads() {
        thread.pull_request_read(&target.host, &target.repository(), target.number, snapshot);
    }
}

/// Has the pull requests `thread` links read at once, and its branch looked up, at each moment of the thread's that
/// says one changed, as this module and [`branch`] say, until the thread is gone. Must be called inside a Tokio
/// runtime.
pub(crate) fn follow(thread: &Arc<Thread>, syncing: &Arc<Syncing>) {
    if let Some(events) = thread.events() {
        tokio::spawn(followed(Arc::downgrade(thread), events, syncing.clone()));
    }
}

async fn followed(thread: Weak<Thread>, mut events: broadcast::Receiver<ThreadEvent>, syncing: Arc<Syncing>) {
    // Whether a command of the turn under way had `gh` merge or close a pull request.
    let mut closing = false;
    loop {
        let event = match events.recv().await {
            Ok(event) => event,
            Err(RecvError::Lagged(_)) => continue,
            Err(RecvError::Closed) => return,
        };
        let Some(thread) = thread.upgrade() else { return };
        match event {
            ThreadEvent::PullRequestLinked { link } if link.snapshot.is_none() => {
                syncing.request(&link.host, &link.repository, link.number);
            }
            ThreadEvent::ItemCompleted { item, .. } | ThreadEvent::ItemFailed { item, .. }
                if thread.command(item).is_some_and(|command| closes_any(&command)) =>
            {
                closing = true;
                syncing.request_unmerged(&thread);
            }
            ThreadEvent::TurnCompleted { .. } => {
                if std::mem::take(&mut closing) {
                    syncing.request_unmerged(&thread);
                }
                syncing.request_branch(thread.id());
            }
            ThreadEvent::Settled { .. } => syncing.request_unmerged(&thread),
            ThreadEvent::Unsettled | ThreadEvent::Unarchived => syncing.request_branch(thread.id()),
            _ => {}
        }
    }
}

/// What the daemon keeps in memory between its looks, of each linked pull request and of each thread's branch.
#[derive(Default)]
pub(crate) struct Memory {
    links: HashMap<Key, Kept>,
    branches: branch::Memory,
}

#[derive(Default)]
struct Kept {
    /// Whether it is to be read whatever its turn, which a read that answers, or finds none to read, ends.
    requested: bool,
    /// When it was last read, or found to be none that can be.
    read_at: Option<u64>,
    /// Whether that was finding that GitHub has none such, or that nothing here can read one.
    unreadable: bool,
    /// After a read that failed, when the next may be made, and how long the wait for it was.
    failed: Option<(u64, u64)>,
    /// When GitHub said it last changed, and when it closed.
    updated_at: Option<u64>,
    closed_at: Option<u64>,
}

/// A pull request with the links to it of the threads that are not archived.
struct Group {
    target: Target,
    /// The folder of the first thread that links it, which it is read from.
    folder: PathBuf,
    /// For each link, whether its thread is settled, and how it last read the pull request.
    links: Vec<(bool, Option<PullRequestState>)>,
}

/// Which pull requests a look reads of those that are due: all of them, or only those asked for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Scope {
    All,
    Requested,
}

/// Looks at every linked pull request and every thread's branch every [`SWEEP`], and at those asked for as they are,
/// from now on.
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

/// Looks, at `now`, at the pull requests the daemon's threads link and at the branches they stand on, reads each
/// within `scope` that is due, as this module and [`branch`] say, has every thread keep what was found, and then
/// settles each thread whose pull requests have ended, as [`crate::settle`] says.
pub(crate) async fn look(daemon: &Daemon, memory: &mut Memory, scope: Scope, now: u64) {
    tokio::join!(
        read_links(daemon, &mut memory.links, scope, now),
        branch::look(daemon, &mut memory.branches, scope, now),
    );
    crate::settle::sweep(daemon, now);
}

/// Reads each linked pull request within `scope` that is due at `now`, and has every thread that links one keep
/// what its read found.
async fn read_links(daemon: &Daemon, memory: &mut HashMap<Key, Kept>, scope: Scope, now: u64) {
    let mut groups: HashMap<Key, Group> = HashMap::new();
    for thread in daemon.threads() {
        let Some((place, links)) = thread.read(|held| (held.place, held.pull_requests.clone())) else { continue };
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
        // An ask reads at once; a failure after it waits longer than the last, not from the start.
        kept.failed = kept.failed.map(|(_, wait)| (now, wait));
    }

    let mut reads = JoinSet::new();
    let mut read: Vec<(Key, Result<Summary, String>)> = Vec::new();
    for (key, group) in &groups {
        let kept = memory.entry(key.clone()).or_default();
        if !(scope == Scope::All || kept.requested) || !due(kept, group, now) {
            continue;
        }
        if reads.len() == READS_AT_ONCE {
            read.extend(reads.join_next().await.and_then(Result::ok));
        }
        reads.spawn(summarised(daemon.git().clone(), group.folder.clone(), group.target.clone(), key.clone()));
    }
    while let Some(ended) = reads.join_next().await {
        read.extend(ended.ok());
    }
    for (key, found) in read {
        let (Some(kept), Some(group)) = (memory.get_mut(&key), groups.get(&key)) else { continue };
        match found {
            Ok(found) => {
                *kept = Kept {
                    read_at: Some(now),
                    updated_at: found.updated_at,
                    closed_at: found.closed_at,
                    ..Kept::default()
                };
                record(daemon, &group.target, &found.snapshot);
            }
            Err(why) => {
                // Asking again changes nothing of what cannot be read, so the ask is answered.
                if unreadable(&why) {
                    (kept.unreadable, kept.read_at, kept.requested) = (true, Some(now), false);
                }
                let wait = kept.failed.map_or(FAILED_MS, |(_, wait)| (wait * 2).min(SLOW_MS));
                kept.failed = Some((now + wait, wait));
            }
        }
    }
}

async fn summarised(git: Git, folder: PathBuf, target: Target, key: Key) -> (Key, Result<Summary, String>) {
    (key, pulls::summary(&git, &folder, &target).await)
}

/// Whether the pull request `group` holds the links of, of which `kept` is remembered, is to be read at `now`, as T3
/// Code's sync finds one due.
fn due(kept: &Kept, group: &Group, now: u64) -> bool {
    if kept.failed.is_some_and(|(retry_at, _)| retry_at > now) {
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

/// Whether a read failed for there being none to read, which asking again soon does not change: GitHub has no such
/// pull request, or `gh` is not installed, or is not signed in.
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
    use lithium_protocol::{LinkSource, Organize, PullRequestLink, SendId};
    use std::ffi::OsStr;
    use std::os::unix::fs::PermissionsExt;

    /// Stands in for `gh`: the pull request it tells of is open until a file `gh.merged` is beside it, and from then
    /// on merged, at a time after any thread a test makes.
    const GH: &str = r#"#!/bin/sh
if [ -e "$0.merged" ]; then state=MERGED merged='"2999-01-01T00:00:00Z"'; else state=OPEN merged=null; fi
echo "{\"state\":\"$state\",\"title\":\"Add the greeting\",\"headRefName\":\"work\",\"baseRefName\":\"main\",\"isDraft\":false,\"updatedAt\":\"2026-11-28T09:30:00Z\",\"mergedAt\":$merged,\"closedAt\":$merged}"
"#;

    /// A pull request that merges on GitHub by no doing of the daemon's reads as merged on the thread that links it
    /// after the daemon's next look, with nobody asking, and that look settles the thread, as T3 Code settles one
    /// whose pull request merged after it was last worked on. A thread its user then makes active again is settled
    /// by no later look, and its file says so to a daemon started afterwards.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_look_records_a_merge_made_elsewhere_and_settles_the_thread_unless_its_user_took_it_back() {
        let directory = TestDirectory::new();
        let root = directory.beside("sync");
        std::fs::create_dir_all(root.join("bin")).unwrap();
        let root = std::fs::canonicalize(root).unwrap();
        let gh = root.join("bin/gh");
        std::fs::write(&gh, GH).unwrap();
        std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = format!("{}:{}", root.join("bin").display(), std::env::var("PATH").unwrap());
        let runs = Git::with_settings("/dev/null").given(&[("PATH", OsStr::new(&path))]);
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
        thread.link_pull_request(link).unwrap();
        std::fs::write(root.join("bin/gh.merged"), "").unwrap();
        let mut memory = Memory::default();
        let settled = || thread.read(|held| held.place.settled.is_some()).unwrap();

        look(&daemon, &mut memory, Scope::All, now()).await;

        let merged = read(PullRequestState::Merged, Some(32_472_144_000_000));
        assert_eq!((thread.pull_requests()[0].snapshot.clone(), settled()), (Some(merged), true));

        thread.organize(Organize::Unsettle).unwrap();
        look(&daemon, &mut memory, Scope::All, now()).await;

        let kept = store.load(thread.id()).unwrap();
        assert_eq!((settled(), kept.thread.place.settled, kept.settling.taken_back), (false, None, true));
    }
}
