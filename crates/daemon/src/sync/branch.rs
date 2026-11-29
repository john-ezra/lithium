//! The pull request of each thread's branch that nothing linked, found with nobody asking, as T3 Code finds one: the
//! open pull request whose head is the branch, of the repository the branch is pushed to, and else the one updated
//! last, asked of GitHub through the user's own `gh`. A thread's branch is the one its folder was last heard to stand
//! on, and is read afresh for a lookup the thread asks for. GitHub is not asked of a folder on no branch, of a branch
//! its primary remote does not have, or of a repository whose remote names no repository, and only an open pull
//! request is taken of the default branch.
//!
//! The threads looked at are those neither archived nor settled, and not started for a delegated task, taken
//! together where they share a folder and a branch. At every look, each minute, a branch is looked up whose last
//! lookup found an open pull request; every five minutes one whose last found one that is not open, or whose thread
//! keeps one; and of the branches that have none, at most four a look, those waiting longest first: each again only
//! after a twelfth of the time since its threads were last sent a message, and no sooner than half an hour or later
//! than a day, counted from when it was chosen, so that one that cannot be looked up waits as long. A lookup that
//! fails of a branch that had a pull request waits twenty seconds for its next, and twice as long after each further
//! failure, up to fifteen minutes.
//!
//! A thread's branch is looked up at once, whatever its turn and whichever thread it is, as one of its turns ends, as
//! it is made active again or unarchived, and, where the pull request it keeps is not merged, as it is settled or a
//! command of its agent's has `gh` merge or close one, since a settled thread is not looked at again.
//!
//! A thread keeps what the lookup found, as it stands, but for a pull request that ended before the thread was made,
//! which is one of an earlier use of the branch's name, unless the thread keeps it already. Where the lookup finds
//! none, or none the thread takes, a thread that works in no worktree of its own keeps a merged or closed one whose
//! head is still its branch, and any other thread keeps none. What was looked up and when is kept in memory alone.

use super::{READS_AT_ONCE, Scope};
use crate::daemon::Daemon;
use crate::git::Git;
use crate::git::actions::DEFAULT_BRANCHES;
use crate::github::{self, OfBranch, Target};
use crate::thread::Thread;
use nullcode_protocol::{Head, LinkSource, PullRequestLink, PullRequestState};
use std::cmp::Reverse;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::task::JoinSet;

/// How long a branch whose last lookup found no open pull request, but found one or has a thread that keeps one,
/// goes between lookups.
const NOT_OPEN_MS: u64 = 5 * 60_000;

/// How many branches that have no pull request are looked up at one look, and the bounds of how long each then waits
/// for its next, which is the time since its threads were last sent a message over [`IDLE_PART`].
const BARE_AT_ONCE: usize = 4;
const BARE_MIN_MS: u64 = 30 * 60_000;
const BARE_MAX_MS: u64 = 24 * 60 * 60_000;
const IDLE_PART: u64 = 12;

/// How long a branch whose lookup failed waits for its next, which doubles with each further failure, up to
/// [`FAILED_MAX_MS`].
const FAILED_MS: u64 = 20_000;
const FAILED_MAX_MS: u64 = 15 * 60_000;

/// A branch as the threads on it share one: their folder, and its name.
type Branch = (PathBuf, String);

/// What the daemon keeps in memory of each branch between its looks.
#[derive(Default)]
pub(crate) struct Memory(HashMap<Branch, Looked>);

#[derive(Default)]
struct Looked {
    /// When it was last looked up, or chosen to be.
    at: Option<u64>,
    /// Whether the last lookup that answered found a pull request, and then whether an open one.
    found: Option<bool>,
    /// After a lookup that failed, when the next may be made, and how long the wait for it was.
    failed: Option<(u64, u64)>,
}

/// A thread on a branch, with what its lookup is weighed against.
struct Member {
    thread: Arc<Thread>,
    kept: Option<PullRequestLink>,
    /// Whether it works in a worktree the daemon made for it.
    worktree: bool,
    made: Option<u64>,
}

#[derive(Default)]
struct Group {
    members: Vec<Member>,
    /// Whether a thread of it asked for the lookup.
    asked: bool,
    /// When a thread of it was last made or sent a message.
    active: u64,
}

/// Looks, at `now`, at the branches the daemon's threads stand on, looks up each within `scope` that is due, as this
/// module says, and has each thread keep what its lookup found.
pub(crate) async fn look(daemon: &Daemon, memory: &mut Memory, scope: Scope, now: u64) {
    let asked = std::mem::take(&mut daemon.syncing().asked().branches);
    // A turn may leave its thread's folder on a branch it made, which the thread has yet to hear of.
    for thread in asked.iter().filter_map(|id| daemon.thread(*id)) {
        let head = daemon.git().head(Path::new(&thread.folder())).await;
        thread.set_head(head);
    }
    let mut groups: HashMap<Branch, Group> = HashMap::new();
    for thread in daemon.threads() {
        let read = thread.read(|held| {
            let Some(Head::Branch(branch)) = &held.head else { return None };
            let swept = held.place.settled.is_none() && held.delegated_from.is_none();
            let looked_at = held.place.archived.is_none() && (swept || asked.contains(&held.id));
            looked_at.then(|| (branch.clone(), held.branch_pull_request.clone(), held.worktree))
        });
        let Some(Some((branch, kept, worktree))) = read else { continue };
        let settling = thread.settling();
        let group = groups.entry((PathBuf::from(thread.folder()), branch)).or_default();
        group.asked |= asked.contains(&thread.id());
        group.active = group.active.max(settling.since().unwrap_or(0));
        group.members.push(Member { thread, kept, worktree, made: settling.made });
    }
    memory.0.retain(|branch, _| groups.contains_key(branch));

    let since = |at: Option<u64>| at.map_or(u64::MAX, |at| now.saturating_sub(at));
    let mut chosen: Vec<&Branch> = Vec::new();
    let mut bare: Vec<(Option<u64>, Reverse<u64>, &Branch)> = Vec::new();
    for (branch, group) in &groups {
        let looked = memory.0.entry(branch.clone()).or_default();
        if group.asked {
            // An ask looks at once; a failure after it waits longer than the last, not from the start.
            looked.failed = looked.failed.map(|(_, wait)| (now, wait));
            chosen.push(branch);
            continue;
        }
        if scope != Scope::All || looked.failed.is_some_and(|(retry_at, _)| retry_at > now) {
            continue;
        }
        let kept = group.members.iter().any(|member| member.kept.is_some());
        match looked.found {
            Some(true) => chosen.push(branch),
            Some(false) if since(looked.at) >= NOT_OPEN_MS => chosen.push(branch),
            None if kept && since(looked.at) >= NOT_OPEN_MS => chosen.push(branch),
            None if !kept => {
                let wait = (now.saturating_sub(group.active) / IDLE_PART).clamp(BARE_MIN_MS, BARE_MAX_MS);
                if since(looked.at) >= wait {
                    bare.push((looked.at, Reverse(group.active), branch));
                }
            }
            _ => {}
        }
    }
    bare.sort();
    chosen.extend(bare.into_iter().take(BARE_AT_ONCE).map(|(_, _, branch)| branch));

    let mut lookups = JoinSet::new();
    let mut looked_up: Vec<(Branch, Result<Option<OfBranch>, String>)> = Vec::new();
    for branch in chosen {
        // Before the lookup, so that one that keeps failing holds no place in every look.
        memory.0.entry(branch.clone()).or_default().at = Some(now);
        if lookups.len() == READS_AT_ONCE {
            looked_up.extend(lookups.join_next().await.and_then(Result::ok));
        }
        let (git, branch) = (daemon.git().clone(), branch.clone());
        lookups.spawn(async move {
            let found = pull_request_of(&git, &branch.0, &branch.1).await;
            (branch, found)
        });
    }
    while let Some(ended) = lookups.join_next().await {
        looked_up.extend(ended.ok());
    }
    for (branch, found) in looked_up {
        let (Some(looked), Some(group)) = (memory.0.get_mut(&branch), groups.get(&branch)) else { continue };
        let found = match found {
            Ok(found) => found,
            Err(_) => {
                let wait = looked.failed.map_or(FAILED_MS, |(_, wait)| (wait * 2).min(FAILED_MAX_MS));
                looked.failed = Some((now + wait, wait));
                continue;
            }
        };
        looked.failed = None;
        looked.found = found.as_ref().map(|found| found.state == PullRequestState::Open);
        if let Some(found) = &found {
            daemon.syncing().looked_up(&found.url, found.state, found.is_draft);
        }
        let found = found.and_then(|found| Some((link_of(&found, &branch.1)?, found.ended)));
        for member in &group.members {
            member.thread.find_pull_request(kept_by(member, found.as_ref(), &branch.1));
        }
    }
}

/// The pull request the thread `member` keeps of its branch, `branch`, once a lookup found `found`, with when it
/// ended, or none, as this module says.
fn kept_by(member: &Member, found: Option<&(PullRequestLink, Option<u64>)>, branch: &str) -> Option<PullRequestLink> {
    let theirs = found.filter(|(link, ended)| {
        let earlier = ended.zip(member.made).is_some_and(|(ended, made)| ended < made);
        let kept = member.kept.as_ref().is_some_and(|kept| kept.names(&link.host, &link.repository, link.number));
        !earlier || kept
    });
    let ended_here = |kept: &&PullRequestLink| {
        let read = kept.snapshot.as_ref();
        !member.worktree && read.is_some_and(|read| read.head_branch == branch && read.state != PullRequestState::Open)
    };
    theirs.map(|(link, _)| link.clone()).or_else(|| member.kept.as_ref().filter(ended_here).cloned())
}

/// The pull request `found`, of the branch `branch`, as a thread keeps the one found on its branch.
fn link_of(found: &OfBranch, branch: &str) -> Option<PullRequestLink> {
    let target = Target::parse(&found.url)?;
    Some(PullRequestLink {
        repository: target.repository(),
        host: target.host,
        number: target.number,
        url: target.url,
        source: LinkSource::Branch,
        snapshot: Some(found.snapshot(branch)),
        watch: None,
        linked: None,
    })
}

/// The pull request of the branch `branch` of the repository `folder` is in, as this module says one is asked for,
/// or why GitHub did not say.
async fn pull_request_of(git: &Git, folder: &Path, branch: &str) -> Result<Option<OfBranch>, String> {
    let Some(remote) = git.primary_remote(folder).await else { return Ok(None) };
    let tracks = git.setting(folder, &format!("branch.{branch}.merge")).await.is_some();
    if !tracks && !git.has(folder, &format!("refs/remotes/{remote}/{branch}")).await {
        return Ok(None);
    }
    if github::pushed_to(git, folder, branch).await.is_none() {
        return Ok(None);
    }
    let Some(found) = github::branch_pull_request(git, folder, branch).await? else { return Ok(None) };
    let default = match git.default_branch(folder, &remote).await {
        Some(default) => default == branch,
        None => DEFAULT_BRANCHES.contains(&branch),
    };
    Ok(Some(found).filter(|found| !default || found.state == PullRequestState::Open))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Agents;
    use crate::git::tests::git;
    use crate::store::Store;
    use crate::store::tests::TestDirectory;
    use crate::terminal::Terminals;
    use crate::test_agent::TestAgent;
    use crate::watch::now;
    use nullcode_protocol::{PullRequestStanding, SendId};
    use std::ffi::OsStr;
    use std::os::unix::fs::PermissionsExt;

    /// Stands in for `gh`: the branch `work` has one pull request, open, or, while a file `gh.earlier` is beside it,
    /// merged long before any thread a test makes.
    const GH: &str = r#"#!/bin/sh
if [ -e "$0.earlier" ]; then state=MERGED ended='"2001-01-01T00:00:00Z"'; else state=OPEN ended=null; fi
echo "[{\"url\":\"https://github.com/Owner/Repo/pull/7\",\"state\":\"$state\",\"isDraft\":false,\"headRefOid\":\"abc\",\"baseRefName\":\"main\",\"updatedAt\":\"2026-11-28T09:30:00Z\",\"title\":\"Add the greeting\",\"mergedAt\":$ended,\"closedAt\":$ended,\"headRefName\":\"work\",\"isCrossRepository\":false}]"
"#;

    /// A thread on a branch its remote has keeps the pull request GitHub has of that branch, though nothing linked
    /// it, but not one that merged before the thread was made, which an earlier use of the branch's name opened.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_thread_keeps_its_branchs_pull_request_but_not_one_of_an_earlier_use_of_the_name() {
        let directory = TestDirectory::new();
        let root = directory.beside("branch");
        std::fs::create_dir_all(root.join("bin")).unwrap();
        let root = std::fs::canonicalize(root).unwrap();
        let (clone, bin) = (root.join("clone"), root.join("bin"));
        git(&root, &["init", "--quiet", "--initial-branch=work", clone.to_str().unwrap()]);
        git(&clone, &["config", "user.name", "Test"]);
        git(&clone, &["config", "user.email", "test@example.com"]);
        git(&clone, &["commit", "--quiet", "--allow-empty", "-m", "First"]);
        git(&clone, &["remote", "add", "origin", "https://github.com/Owner/Repo.git"]);
        git(&clone, &["update-ref", "refs/remotes/origin/work", "HEAD"]);
        std::fs::write(bin.join("gh"), GH).unwrap();
        std::fs::set_permissions(bin.join("gh"), std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
        let runs = Git::with_settings("/dev/null").given(&[("PATH", OsStr::new(&path))]);
        let agents = Agents::new().register("test", |_, _| Box::new(TestAgent::default()));
        let store = Store::open(&directory.0).unwrap();
        let daemon = Daemon::open(store, agents, runs, Terminals::with_shell(["/bin/false"])).unwrap();
        let thread = daemon.start(SendId::new().unwrap(), None, clone.to_str().unwrap(), None, None).await.unwrap();
        thread.set_head(Some(Head::Branch("work".to_owned())));
        let kept = || {
            let found = thread.read(|held| held.branch_pull_request.clone()).unwrap();
            found.map(|found| (found.number, found.standing()))
        };

        std::fs::write(bin.join("gh.earlier"), "").unwrap();
        look(&daemon, &mut Memory::default(), Scope::All, now()).await;
        assert_eq!(kept(), None);

        std::fs::remove_file(bin.join("gh.earlier")).unwrap();
        look(&daemon, &mut Memory::default(), Scope::All, now()).await;
        assert_eq!(kept(), Some((7, Some(PullRequestStanding::Open))));
    }
}
