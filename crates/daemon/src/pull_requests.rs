//! What is done to a pull request, by the same steps whether an agent's tool asks it or the user does from the
//! interface: each through the user's own `gh` in the thread's folder.

use crate::daemon::Daemon;
use crate::git::Git;
use crate::github::Target;
use crate::github::pulls::{self, Rerun};
use crate::github::watch::read;
use crate::sync;
use crate::thread::Thread;
use crate::watch::{self, WatchRead};
use lithium_protocol::{
    At, Diff, LinkSource, MergeMethod, PullRequestAct, PullRequestActOutcome, PullRequestDetail, PullRequestLink,
    PullRequestState,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// What it reads of the pull request's state goes to every thread that links it, as the agent's own reads do, and
/// where those threads took it.
pub(crate) async fn detail(
    daemon: Arc<Daemon>,
    folder: String,
    host: String,
    repository: String,
    number: u64,
) -> Result<(PullRequestDetail, At), String> {
    let target = Target::of(&host, &repository, number).ok_or_else(|| unnamed(&repository))?;
    let detail = pulls::detail(daemon.git(), Path::new(&folder), &target).await?;
    let at = sync::record(&daemon, &target, &detail.snapshot);
    Ok((detail.shown(), at))
}

/// A page of its diff, and the next page where there is more.
pub(crate) async fn changes(
    git: Git,
    folder: String,
    host: String,
    repository: String,
    number: u64,
    page: Option<u32>,
) -> Result<(Diff, Option<u32>), String> {
    let target = Target::of(&host, &repository, number).ok_or_else(|| unnamed(&repository))?;
    pulls::changes(&git, Path::new(&folder), &target, page).await
}

pub(crate) fn unnamed(repository: &str) -> String {
    format!("{repository} names no repository on GitHub.")
}

/// Refused once its head has moved from `expected`. Gives how it stands after, which is open still where GitHub holds
/// the merge, as a merge queue does, and where the threads that link it took that.
pub(crate) async fn merge(
    daemon: &Daemon,
    folder: &Path,
    target: &Target,
    expected: &str,
    method: MergeMethod,
    auto: bool,
) -> Result<(PullRequestState, At), String> {
    let git = daemon.git();
    let head = pulls::pinned_head(git, folder, target, expected).await?;
    pulls::merge(git, folder, target, &head, method, auto).await?;
    let (_, snapshot) = pulls::head_and_snapshot(git, folder, target).await?;
    let at = sync::record(daemon, target, &snapshot);
    Ok((snapshot.state, at))
}

/// Replies on a review thread, or without one comments on the pull request; then, given `resolved`, resolves the review
/// thread or opens it again.
pub(crate) async fn respond(
    daemon: &Daemon,
    folder: &Path,
    target: &Target,
    review_thread: Option<&str>,
    body: Option<&str>,
    resolved: Option<bool>,
) -> Result<(), String> {
    let git = daemon.git();
    if let Some(body) = body {
        match review_thread {
            Some(thread) => pulls::reply(git, folder, target, thread, body).await?,
            None => pulls::comment(git, folder, target, body).await?,
        }
    }
    if let (Some(thread), Some(resolved)) = (review_thread, resolved) {
        pulls::resolve(git, folder, target, thread, resolved).await.map_err(|why| match body {
            None => why,
            // Sent again with the body, the call would post the reply twice.
            Some(_) => format!("The reply was posted, but setting resolved failed: {why} Retry without body."),
        })?;
    }
    Ok(())
}

#[derive(Default)]
pub(crate) struct Update {
    pub(crate) base: Option<String>,
    pub(crate) title: Option<String>,
    pub(crate) body: Option<String>,
    pub(crate) ready: Option<bool>,
    pub(crate) open: Option<bool>,
    pub(crate) add_labels: Vec<String>,
    pub(crate) remove_labels: Vec<String>,
    pub(crate) request_reviewers: Vec<String>,
}

pub(crate) async fn update(daemon: &Daemon, folder: &Path, target: &Target, update: &Update) -> Result<(), String> {
    let git = daemon.git();
    let mut edits = vec!["edit"];
    if let Some(base) = &update.base {
        edits.extend(["--base", base.trim()]);
    }
    if let Some(title) = &update.title {
        edits.extend(["--title", title.trim()]);
    }
    if update.body.is_some() {
        edits.extend(["--body-file", "-"]);
    }
    for (flag, names) in [
        ("--add-label", &update.add_labels),
        ("--remove-label", &update.remove_labels),
        ("--add-reviewer", &update.request_reviewers),
    ] {
        for name in names {
            edits.extend([flag, name.trim()]);
        }
    }
    if edits.len() > 1 {
        pulls::edit(git, folder, target, &edits, update.body.as_deref()).await?;
    }
    if let Some(ready) = update.ready {
        let args: &[&str] = if ready { &["ready"] } else { &["ready", "--undo"] };
        pulls::edit(git, folder, target, args, None).await?;
    }
    if let Some(open) = update.open {
        pulls::edit(git, folder, target, &[if open { "reopen" } else { "close" }], None).await?;
    }
    daemon.syncing().request(&target.host, &target.repository(), target.number);
    Ok(())
}

/// Its failed checks, or the one `check` names.
pub(crate) async fn rerun(
    daemon: &Daemon,
    folder: &Path,
    target: &Target,
    check: Option<&str>,
) -> Result<Vec<Rerun>, String> {
    let git = daemon.git();
    let checks = pulls::chosen_checks(git, folder, target, check).await?;
    let reruns = pulls::rerun(git, folder, target, checks).await?;
    if reruns.iter().any(|check| check.rerun) {
        daemon.syncing().recheck(&target.host, &target.repository(), target.number);
    }
    Ok(reruns)
}

pub(crate) struct WatchOutcome {
    pub(crate) was_watching: bool,
    pub(crate) watching: bool,
    /// Set when it had merged or closed already, so that no watch began.
    pub(crate) ended: Option<PullRequestState>,
    /// As the watch's first read found them.
    pub(crate) checks: Option<&'static str>,
}

pub(crate) enum NotWatched {
    /// A delegated thread's parent owns the pull request.
    FromChild,
    /// The thread could not keep it, in words for whoever asked.
    NotKept(&'static str),
}

/// This and [`unwatch`] serve the agents' tools and the user alike. `until_merged`, when given, says how long the watch
/// holds its thread working; a new watch otherwise holds it until checks finish.
pub(crate) async fn watch(
    daemon: &Daemon,
    thread: &Thread,
    target: &Target,
    until_merged: Option<bool>,
) -> Result<WatchOutcome, NotWatched> {
    if thread.delegated_from().is_some() {
        return Err(NotWatched::FromChild);
    }
    let (host, repository, number) = (target.host.clone(), target.repository(), target.number);
    let link = |thread: &Thread| {
        thread.pull_requests().links().into_iter().find(|link| link.names(&host, &repository, number))
    };
    let before = link(thread);
    let was_watching = before.as_ref().is_some_and(|link| link.watching().is_some());
    let ended = |state| WatchOutcome { was_watching, watching: false, ended: Some(state), checks: None };
    // Only a merged one ends here: one read closed may have been reopened.
    if before
        .as_ref()
        .and_then(|link| link.snapshot.as_ref())
        .is_some_and(|read| read.state == PullRequestState::Merged)
    {
        return Ok(ended(PullRequestState::Merged));
    }
    if was_watching {
        if let Some(until_merged) = until_merged {
            thread
                .pull_requests()
                .change_watch(&host, &repository, number, |watch| watch.until_merged = until_merged)
                .map_err(NotWatched::NotKept)?;
        }
        return Ok(WatchOutcome { was_watching, watching: true, ended: None, checks: None });
    }
    // A failed read is left to the watch's next look.
    let folder = PathBuf::from(thread.folder());
    let read = read(daemon.git(), &folder, target).await.ok();
    if let Some(read) = read.as_ref().filter(|read| read.snapshot.state != PullRequestState::Open) {
        return Ok(ended(read.snapshot.state));
    }
    let checks = read.as_ref().and_then(|read| pulls::checks_state(&read.checks));
    let now = watch::now();
    let begun = watch::begin(
        before.as_ref().and_then(|link| link.watch.as_deref()),
        now,
        thread.latest_item(),
        until_merged.unwrap_or(false),
        read.as_ref().map(|_| checks == Some("pending")),
    );
    let snapshot = read.as_ref().map(|read| read.snapshot.clone());
    thread.pull_requests().watch(agent_link(target), begun.clone(), snapshot).map_err(NotWatched::NotKept)?;
    // The watch's first read, so that checks finishing before the next look are news.
    if let Some(read) = &read {
        let (watch, news) = watch::weigh(&begun, read, number, &target.url, now);
        thread.pull_requests().read_watches(vec![WatchRead {
            host: host.clone(),
            repository: repository.clone(),
            number,
            started: now,
            watch,
            snapshot: None,
            news,
        }]);
    }
    let watching = link(thread).is_some_and(|link| link.watching().is_some());
    Ok(WatchOutcome { was_watching, watching, ended: None, checks })
}

/// Says whether the thread watched it.
pub(crate) fn unwatch(thread: &Thread, target: &Target) -> Result<bool, &'static str> {
    thread.pull_requests().change_watch(&target.host, &target.repository(), target.number, |watch| watch.ended = true)
}

pub(crate) fn agent_link(target: &Target) -> PullRequestLink {
    PullRequestLink {
        host: target.host.clone(),
        repository: target.repository(),
        number: target.number,
        url: target.url.clone(),
        source: LinkSource::Agent,
        snapshot: None,
        watch: None,
        linked: None,
    }
}

/// What the user asks from the interface, and where it changed a thread before it was done: a merge in each thread
/// that links the pull request, a watch in its own. What else it asks is GitHub's, which the threads hear of later. A
/// failure is in words for the user.
pub(crate) async fn act(
    daemon: &Daemon,
    thread: &Thread,
    target: &Target,
    act: PullRequestAct,
) -> Result<(PullRequestActOutcome, At), String> {
    fn done<T>(_: T) -> (PullRequestActOutcome, At) {
        (PullRequestActOutcome::Done, At::default())
    }
    let folder = PathBuf::from(thread.folder());
    let folder = folder.as_path();
    match act {
        PullRequestAct::Merge { method, head } => {
            let (state, at) = merge(daemon, folder, target, &head, method, false).await?;
            Ok((PullRequestActOutcome::Merged { state }, at))
        }
        PullRequestAct::Comment { body } => respond(daemon, folder, target, None, Some(&body), None).await.map(done),
        PullRequestAct::Reply { discussion, body } => {
            respond(daemon, folder, target, Some(&discussion), Some(&body), None).await.map(done)
        }
        PullRequestAct::Resolve { discussion, resolved } => {
            respond(daemon, folder, target, Some(&discussion), None, Some(resolved)).await.map(done)
        }
        PullRequestAct::Ready { ready } => {
            update(daemon, folder, target, &Update { ready: Some(ready), ..Update::default() }).await.map(done)
        }
        PullRequestAct::Open { open } => {
            update(daemon, folder, target, &Update { open: Some(open), ..Update::default() }).await.map(done)
        }
        PullRequestAct::Rerun => {
            let reruns = rerun(daemon, folder, target, None).await?;
            let checks = reruns.into_iter().map(Rerun::shown).collect();
            Ok((PullRequestActOutcome::Reran { checks }, At::default()))
        }
        PullRequestAct::Watch { watching: false } => {
            unwatch(thread, target).map(|_| (PullRequestActOutcome::Done, thread.at())).map_err(str::to_owned)
        }
        PullRequestAct::Watch { watching: true } => match watch(daemon, thread, target, None).await {
            Ok(WatchOutcome { ended: Some(state), .. }) => {
                let state = if state == PullRequestState::Merged { "merged" } else { "closed" };
                Err(format!("It has {state}, so there is nothing to watch."))
            }
            Ok(_) => Ok((PullRequestActOutcome::Done, thread.at())),
            Err(NotWatched::FromChild) => {
                Err("A subagent's thread cannot watch pull requests; its parent's watches them.".to_owned())
            }
            Err(NotWatched::NotKept(why)) => Err(why.to_owned()),
        },
    }
}
