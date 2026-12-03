//! A link made once its pull request had already ended records work done, and does not settle the thread. A thread that
//! watches a pull request is not settled, since settling ends a watch.

use crate::daemon::Daemon;
use crate::store::Settling;
use lithium_protocol::{PullRequestLink, PullRequestState, Thread};
use std::collections::HashSet;

/// `claimed` says whether another thread links the pull request found on the thread's branch.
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
