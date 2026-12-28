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
use lithium_protocol::{
    At, ItemKind, PullRequestLink, PullRequestSnapshot, PullRequestState, Thread as Snapshot, ThreadEvent, ThreadId,
};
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
    /// Notified as a turn ends in a thread that watches a pull request, so that [`crate::watch`] tells at once the news
    /// that came during it.
    pub(crate) watcher_free: Notify,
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
    thread.watch(move |held, event| {
        if let Some(seen) = ResyncCause::of(held, event) {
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
    /// A command of the turn under way had `gh` merge or close a pull request.
    ClosingCommand,
    TurnEnded,
    Settled,
    Resumed,
}

impl ResyncCause {
    fn of(thread: &Snapshot, event: &ThreadEvent) -> Option<Self> {
        Some(match event {
            ThreadEvent::PullRequestLinked { link } if link.snapshot.is_none() => Self::Linked(link.clone()),
            ThreadEvent::ItemCompleted { item, .. } | ThreadEvent::ItemFailed { item, .. } => {
                // Evaluated while the thread is already awake under its lock so `followed` never wakes a rested thread.
                let call = thread.items.iter().rev().find(|held| held.id == *item)?;
                let closes = call.kind == ItemKind::ToolCall && crate::thread::command_of(call).is_some_and(closes_any);
                closes.then_some(Self::ClosingCommand)?
            }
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
            ResyncCause::ClosingCommand => {
                closing = true;
                syncing.request_unmerged(&thread);
            }
            ResyncCause::TurnEnded => {
                if std::mem::take(&mut closing) {
                    syncing.request_unmerged(&thread);
                }
                syncing.request_branch(thread.id());
                // A user who stops a turn is not met with another at once: the next sweep tells the news.
                let watches = thread.glance(|held| {
                    let stopped = held.items.last().is_some_and(|item| item.kind == ItemKind::Interruption);
                    !stopped && held.pull_requests.iter().any(|link| link.watching().is_some())
                });
                if watches == Some(true) {
                    syncing.watcher_free.notify_one();
                }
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
struct SyncedPullRequest {
    requested: bool,
    read_at: Option<u64>,
    /// Whether GitHub has no such pull request, or nothing here can read one.
    unreadable: bool,
    /// When the next read may be made, and how long the wait for it was.
    failed: Option<(u64, u64)>,
    updated_at: Option<u64>,
    closed_at: Option<u64>,
}

struct Group {
    target: Target,
    folders: Vec<PathBuf>,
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
                folders: Vec::new(),
                links: Vec::new(),
            });
            let folder = PathBuf::from(thread.folder());
            if !group.folders.contains(&folder) {
                group.folders.push(folder);
            }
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
        reads.spawn(summarised(daemon.git().clone(), group.folders.clone(), group.target.clone(), key.clone()));
    }
    while let Some(ended) = reads.join_next().await {
        read.extend(ended.ok());
    }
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
                let wait = kept.failed.map_or(FAILED_MS, |(_, wait)| (wait * 2).min(SLOW_MS));
                kept.failed = Some((now + wait, wait));
            }
        }
    }
}

async fn summarised(git: Git, folders: Vec<PathBuf>, target: Target, key: Key) -> (Key, Result<Summary, String>) {
    let result = match target.folder_for_link(&git, folders).await {
        Ok(folder) => pulls::summary(&git, &folder, &target).await,
        Err(why) => Err(why),
    };
    (key, result)
}

fn due(kept: &SyncedPullRequest, group: &Group, now: u64) -> bool {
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

    /// Open until a file `gh.merged` is beside it, and from then on merged, at a time after any thread a test makes.
    const GH: &str = r#"#!/bin/sh
if [ -e "$0.merged" ]; then state=MERGED merged='"2999-01-01T00:00:00Z"'; else state=OPEN merged=null; fi
echo "{\"state\":\"$state\",\"title\":\"Add the greeting\",\"headRefName\":\"work\",\"baseRefName\":\"main\",\"isDraft\":false,\"additions\":37,\"deletions\":8,\"updatedAt\":\"2026-11-28T09:30:00Z\",\"mergedAt\":$merged,\"closedAt\":$merged}"
"#;

    #[tokio::test(flavor = "multi_thread")]
    async fn a_look_records_a_merge_made_elsewhere_and_leaves_the_thread_active() {
        let directory = TestDirectory::new();
        let root = directory.beside("sync");
        std::fs::create_dir_all(root.join("bin")).unwrap();
        let root = lithium_protocol::canonical(root).unwrap();
        lithium_testing::program(&root.join("bin"), "gh", GH);
        let path = lithium_testing::path_with(&root.join("bin"));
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
            lines: None,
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

        let mut merged = read(PullRequestState::Merged, Some(32_472_144_000_000));
        merged.lines = Some(lithium_protocol::Lines { added: 37, removed: 8 });
        assert_eq!((thread.pull_requests().links()[0].snapshot.clone(), settled()), (Some(merged), false));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_closing_command_requests_resync_without_waking_rested_threads_for_other_items() {
        use crate::account::Account;
        use crate::agent::{Agent, ItemInput, Turn, TurnFuture, TurnStart};
        use crate::store::Origin;
        use crate::thread::{ListSender, SentMessage};

        struct Merging;
        impl Agent for Merging {
            fn run_turn<'a>(&'a mut self, _start: TurnStart<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
                Box::pin(async move {
                    let call = turn.start_item(ItemKind::ToolCall, "Bash");
                    turn.give_input(&call, ItemInput::Command("gh pr merge 7".to_owned())).await;
                    turn.complete(call);
                    let reply = turn.start_item(ItemKind::AssistantText, "Merged");
                    turn.complete(reply);
                    Ok(())
                })
            }
        }

        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let stored = store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap();
        let thread =
            Arc::new(Thread::start(stored, store.clone(), Box::new(Merging), ListSender::new(64), Account::new(false)));
        let link = PullRequestLink {
            host: "github.com".to_owned(),
            repository: "owner/repo".to_owned(),
            number: 7,
            url: "https://github.com/owner/repo/pull/7".to_owned(),
            source: LinkSource::Agent,
            snapshot: Some(PullRequestSnapshot {
                state: PullRequestState::Open,
                title: "Add feature".to_owned(),
                head_branch: "work".to_owned(),
                base_branch: "main".to_owned(),
                is_draft: false,
                lines: None,
                ended: None,
            }),
            watch: None,
            linked: None,
        };
        thread.pull_requests().link(link).unwrap();
        let syncing = Arc::new(SyncQueue::default());
        follow(&thread, &syncing);

        thread.send(SentMessage::typed("Merge")).unwrap();
        let key = ("github.com".to_owned(), "owner/repo".to_owned(), 7);
        let requested = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if syncing.asked().wanted.contains(&key) {
                    return true;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await;
        assert_eq!(requested, Ok(true));
        thread.stop().await;
        store.close();
    }
}
