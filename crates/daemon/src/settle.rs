//! Settling a thread by itself once its pull requests have ended, as T3 Code settles one on a merge or a close, and
//! tells the user nothing of it: the thread moves among the settled ones, as it does when the user settles it.
//!
//! A thread's pull requests are those linked to it, or, of a thread that links none, the one found on its branch,
//! unless another thread links that one, an archived thread included. A link made once its pull request had already
//! ended records work done, and is not among them. They settle the thread once every one of them has been read and
//! none is open, and the last of them to end, merged or closed unmerged, ended no earlier than the thread was made
//! and was last sent a message. So a pull request that ended before work on the thread was taken up again never
//! settles it, and neither does one whose end no read has told of.
//!
//! No thread is settled by itself that is pinned or archived, that works, asks, or holds a message that waits, whose
//! terminal runs a program, that watches a pull request, since settling ends a watch, that waits on a task it
//! delegated, or that its user has made active again since its last message.

use crate::daemon::Daemon;
use crate::store::Settling;
use nullcode_protocol::{PullRequestLink, PullRequestState, Thread};
use std::collections::HashSet;

/// Whether the pull requests of `thread`, whose file keeps `settling`, have ended so as to settle it by itself, as
/// this module says, as far as the thread and its pull requests tell: `claimed` says whether another thread links
/// the pull request found on its branch.
pub(crate) fn ended(thread: &Thread, settling: Settling, claimed: impl Fn(&PullRequestLink) -> bool) -> bool {
    let waits = thread.watched().next().is_some() || thread.tasks.iter().any(|task| task.ended.is_none());
    if !thread.place.is_active() || settling.taken_back || waits {
        return false;
    }
    let Some(since) = settling.since() else { return false };
    let awaited = |link: &&PullRequestLink| match (&link.snapshot, link.linked) {
        (Some(read), Some(linked)) if read.state != PullRequestState::Open => read.ended.is_some_and(|at| at >= linked),
        _ => true,
    };
    let theirs: Vec<&PullRequestLink> = match thread.pull_requests.as_slice() {
        [] => thread.branch_pull_request.iter().filter(|found| !claimed(found)).collect(),
        linked => linked.iter().filter(awaited).collect(),
    };
    // When each ended, if every one has: one whose end no read told of counts as the first to end.
    let ends: Option<Vec<Option<u64>>> = (theirs.iter())
        .map(|link| link.snapshot.as_ref().filter(|read| read.state != PullRequestState::Open).map(|read| read.ended))
        .collect();
    ends.and_then(|ends| ends.into_iter().max().flatten()).is_some_and(|last| last >= since)
}

/// Settles, at `now`, each of the daemon's threads whose pull requests have ended so as to settle it by itself.
pub(crate) fn sweep(daemon: &Daemon, now: u64) {
    let threads = daemon.threads();
    let linked: HashSet<(String, String, u64)> = (threads.iter())
        .flat_map(|thread| thread.pull_requests())
        .map(|link| (link.host, link.repository, link.number))
        .collect();
    for thread in &threads {
        thread.settle_when_ended(now, |found| {
            linked.contains(&(found.host.clone(), found.repository.clone(), found.number))
        });
    }
}
