use super::{READS_AT_ONCE, Scope};
use crate::daemon::Daemon;
use crate::git::Git;
use crate::git::actions::DEFAULT_BRANCHES;
use crate::github::{self, OfBranch, Target};
use crate::thread::Thread;
use lithium_protocol::{Head, LinkSource, PullRequestLink, PullRequestState};
use std::cmp::Reverse;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::task::JoinSet;

const NOT_OPEN_MS: u64 = 5 * 60_000;

/// A branch with no pull request waits the time since its threads were last sent a message over [`IDLE_PART`], within
/// `BARE_MIN_MS` and `BARE_MAX_MS`.
const BARE_AT_ONCE: usize = 4;
const BARE_MIN_MS: u64 = 30 * 60_000;
const BARE_MAX_MS: u64 = 24 * 60 * 60_000;
const IDLE_PART: u64 = 12;

const FAILED_MS: u64 = 20_000;
const FAILED_MAX_MS: u64 = 15 * 60_000;

/// The threads' folder, and the branch's name.
type Branch = (PathBuf, String);

#[derive(Default)]
pub(crate) struct Memory(HashMap<Branch, BranchLookup>);

#[derive(Default)]
struct BranchLookup {
    /// Set when the branch is chosen, before its lookup.
    at: Option<u64>,
    /// Some when the last lookup that answered found a pull request, holding whether it is open.
    found: Option<bool>,
    /// When the next lookup may be made, and how long the wait for it was.
    failed: Option<(u64, u64)>,
}

struct Member {
    thread: Arc<Thread>,
    kept: Option<PullRequestLink>,
    worktree: bool,
    made: Option<u64>,
}

#[derive(Default)]
struct Group {
    members: Vec<Member>,
    asked: bool,
    active: u64,
}

pub(crate) async fn look(daemon: &Daemon, memory: &mut Memory, scope: Scope, now: u64) {
    let asked = std::mem::take(&mut daemon.syncing().asked().branches);
    // A turn may leave its thread's folder on a branch it made, which the thread has yet to hear of.
    for thread in asked.iter().filter_map(|id| daemon.thread(*id)) {
        daemon.refresh_head(&thread).await;
    }
    let mut groups: HashMap<Branch, Group> = HashMap::new();
    for thread in daemon.threads() {
        let read = thread.glance(|held| {
            let Some(Head::Branch(branch)) = &held.head else { return None };
            let swept = held.place.settled.is_none() && held.delegated_from.is_none();
            let looked_at = held.place.archived.is_none() && (swept || asked.contains(&held.id));
            looked_at.then(|| (branch.clone(), held.branch_pull_request.clone(), held.worktree))
        });
        let Some(Some((branch, kept, worktree))) = read else { continue };
        let activity = thread.activity();
        let group = groups.entry((PathBuf::from(thread.folder()), branch)).or_default();
        group.asked |= asked.contains(&thread.id());
        group.active = group.active.max(activity.latest().unwrap_or(0));
        group.members.push(Member { thread, kept, worktree, made: activity.made });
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
        looked.found = found.as_ref().map(|found| found.snapshot.state == PullRequestState::Open);
        if let Some(found) = &found {
            daemon.syncing().looked_up(&found.url, found.snapshot.state, found.snapshot.is_draft);
        }
        let found = found.and_then(link_of);
        for member in &group.members {
            member.thread.pull_requests().find(kept_by(member, found.as_ref(), &branch.1));
        }
    }
}

/// A pull request that ended before the thread was made is of an earlier use of the branch's name, and is not taken
/// unless the thread keeps it already. Finding none it takes, a thread in no worktree of its own keeps a merged or
/// closed one whose head is still its branch.
fn kept_by(member: &Member, found: Option<&PullRequestLink>, branch: &str) -> Option<PullRequestLink> {
    let theirs = found.filter(|link| {
        let ended = link.snapshot.as_ref().and_then(|read| read.ended);
        let earlier = ended.zip(member.made).is_some_and(|(ended, made)| ended < made);
        let kept = member.kept.as_ref().is_some_and(|kept| kept.names(&link.host, &link.repository, link.number));
        !earlier || kept
    });
    let ended_here = |kept: &&PullRequestLink| {
        let read = kept.snapshot.as_ref();
        !member.worktree && read.is_some_and(|read| read.head_branch == branch && read.state != PullRequestState::Open)
    };
    theirs.cloned().or_else(|| member.kept.as_ref().filter(ended_here).cloned())
}

fn link_of(found: OfBranch) -> Option<PullRequestLink> {
    let target = Target::parse(&found.url)?;
    Some(PullRequestLink {
        repository: target.repository(),
        host: target.host,
        number: target.number,
        url: target.url,
        source: LinkSource::Branch,
        snapshot: Some(found.snapshot),
        watch: None,
        linked: None,
    })
}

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
    Ok(Some(found).filter(|found| !default || found.snapshot.state == PullRequestState::Open))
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
    use lithium_protocol::{PullRequestStanding, SendId};
    use std::ffi::OsStr;
    use std::os::unix::fs::PermissionsExt;

    /// The branch `work` has one pull request, open, or, while a file `gh.earlier` is beside it, merged long before any
    /// thread a test makes.
    const GH: &str = r#"#!/bin/sh
if [ -e "$0.earlier" ]; then state=MERGED ended='"2001-01-01T00:00:00Z"'; else state=OPEN ended=null; fi
echo "[{\"url\":\"https://github.com/Owner/Repo/pull/7\",\"state\":\"$state\",\"isDraft\":false,\"headRefOid\":\"abc\",\"baseRefName\":\"main\",\"updatedAt\":\"2026-11-28T09:30:00Z\",\"title\":\"Add the greeting\",\"additions\":42,\"deletions\":1,\"mergedAt\":$ended,\"closedAt\":$ended,\"headRefName\":\"work\",\"isCrossRepository\":false}]"
"#;

    #[tokio::test(flavor = "multi_thread")]
    async fn a_thread_follows_its_branchs_pull_request_but_not_one_of_an_earlier_use_of_the_name() {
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
        let runs = Git::with_settings("/dev/null").with_variables(&[("PATH", OsStr::new(&path))]);
        let agents = Agents::new().register("test", |_, _| Box::new(TestAgent::default()));
        let store = Store::open(&directory.0).unwrap();
        let daemon = Daemon::open(store, agents, runs, Terminals::with_shell(["/bin/false"])).unwrap();
        let thread = daemon.start(SendId::new().unwrap(), None, clone.to_str().unwrap(), None, None).await.unwrap();
        thread.set_head(Some(Head::Branch("work".to_owned())));
        let kept = || {
            let found = thread.glance(|held| held.branch_pull_request.clone()).unwrap();
            found.map(|found| (found.number, found.standing()))
        };

        std::fs::write(bin.join("gh.earlier"), "").unwrap();
        look(&daemon, &mut Memory::default(), Scope::All, now()).await;
        assert_eq!(kept(), None);

        std::fs::remove_file(bin.join("gh.earlier")).unwrap();
        look(&daemon, &mut Memory::default(), Scope::All, now()).await;
        assert_eq!(kept(), Some((7, Some(PullRequestStanding::Open))));

        let shown = || thread.glance(|held| held.shown_pull_requests()[0].snapshot.clone().unwrap()).unwrap();
        let target = Target::parse("https://github.com/Owner/Repo/pull/7").unwrap();
        let mut newer = shown();
        let lines = Some(lithium_protocol::Lines { added: 74, removed: 6 });
        newer.lines = lines;
        crate::sync::record(&daemon, &target, &newer);
        assert_eq!(shown().lines, lines);
    }
}
