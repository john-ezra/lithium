//! The branches of a folder's repository, which the daemon lists for a thread yet to start as T3 Code's branch picker
//! lists them, reading what the repository holds and reaching no remote; and the move of a folder to another branch,
//! which the user asks for there, as T3 Code's picker checks one out: the user's own `git checkout`, which keeps what
//! the folder holds that no commit does, or refuses.

use super::{BRANCHES_PRINTED, Git, PRINTED, Purpose};
use lithium_protocol::Branch;
use std::cmp::Reverse;
use std::path::Path;

/// The remote whose branches T3 Code leaves out of its list where a local branch has the same name.
const ORIGIN: &str = "origin";

impl Git {
    /// The branches of the repository `folder` is in, in the order T3 Code lists them, as
    /// [`lithium_protocol::BranchList::Listed`] says. The error says, for the user, why Git cannot list them.
    pub(crate) async fn branches(&self, folder: &Path) -> Result<Vec<Branch>, String> {
        let _reading = self.reading.acquire().await.expect("the reads are never closed");
        let listing =
            ["for-each-ref", "--format=%(refname)%09%(committerdate:unix)%09%(symref)", "refs/heads", "refs/remotes"];
        let listed = self.run(folder, Purpose::Read, BRANCHES_PRINTED, listing).await?;
        let listed = listed.succeeded("Git cannot list the repository's branches")?;
        let remotes = self.remotes(folder).await;
        let on = self.run(folder, Purpose::Read, PRINTED, ["symbolic-ref", "--quiet", "--short", "HEAD"]).await?;
        let current = (on.code == Some(0)).then(|| on.value().to_owned());
        let primary = remotes.iter().find(|remote| *remote == ORIGIN).or(remotes.first());
        let default = match primary {
            Some(primary) => self.default_branch(folder, primary).await.map(|branch| (primary.clone(), branch)),
            None => None,
        };
        let (mut local, mut remote) = (Vec::new(), Vec::new());
        // A line a branch, which holds no tab and no line break, as Git refuses both in a branch's name.
        for line in listed.stdout.lines() {
            let mut fields = line.split('\t');
            let (Some(full), Some(date), Some("")) = (fields.next(), fields.next(), fields.next()) else { continue };
            let date: u64 = date.parse().unwrap_or(0);
            if let Some(name) = full.strip_prefix("refs/heads/") {
                let default = default.as_ref().is_some_and(|(_, branch)| branch == name);
                let current = current.as_deref() == Some(name);
                local.push((date, Branch { name: name.to_owned(), remote: None, current, default }));
            } else if let Some(name) = full.strip_prefix("refs/remotes/") {
                let of = remote_of(name, &remotes);
                let default = default.as_ref().is_some_and(|(primary, branch)| {
                    of == *primary && name.strip_prefix(of.as_str()) == Some(&format!("/{branch}"))
                });
                let branch = Branch { name: name.to_owned(), remote: Some(of), current: false, default };
                remote.push((date, branch));
            }
        }
        let newest_first = |(date, branch): &(u64, Branch)| (Reverse(*date), branch.name.clone());
        local.sort_by_key(newest_first);
        remote.sort_by_key(newest_first);
        let locals: Vec<String> = local.iter().map(|(_, branch)| branch.name.clone()).collect();
        let shadowed = |branch: &Branch| {
            branch.remote.as_deref() == Some(ORIGIN) && locals.iter().any(|local| local == branch.local_name())
        };
        let mut branches: Vec<Branch> = local.into_iter().chain(remote).map(|(_, branch)| branch).collect();
        branches.retain(|branch| !shadowed(branch));
        // Stable, so that the rest keep their order.
        branches.sort_by_key(|branch| match (branch.current, branch.default) {
            (true, _) => 0,
            (false, true) => 1,
            (false, false) => 2,
        });
        Ok(branches)
    }

    /// Moves `folder` to the branch `branch`, as T3 Code's picker checks one out: a branch of the repository's own; a
    /// remote branch, as `origin/feature`, by the branch of its own that tracks it, or else a new one of its name
    /// without the remote's that tracks it; or, with `create`, a new branch of that name at the commit the folder is
    /// at. Git keeps what the folder holds that no commit does, or refuses the move and changes nothing. The error says,
    /// for the user, why it did not move, in Git's words where Git refused.
    pub(crate) async fn switch(&self, folder: &Path, branch: &str, create: bool) -> Result<(), String> {
        // Else read as an option.
        if branch.starts_with('-') {
            return Err("a branch's name cannot start with -".to_owned());
        }
        if create {
            return self.switch_to_new(folder, branch).await;
        }
        let remote = format!("refs/remotes/{branch}");
        let checkout =
            match (self.is_ref(folder, &format!("refs/heads/{branch}")).await, self.is_ref(folder, &remote).await) {
                (false, true) => match self.tracking(folder, &remote).await {
                    Some(tracking) => vec!["checkout".to_owned(), tracking],
                    None => {
                        let local = remote_branch(branch, &self.remotes(folder).await).to_owned();
                        vec!["checkout".to_owned(), "--track".to_owned(), "-b".to_owned(), local, remote]
                    }
                },
                _ => vec!["checkout".to_owned(), branch.to_owned()],
            };
        // A name that is also a path's is the branch's, and a checkout of no branch never one of paths that would put
        // back what the folder holds.
        let checkout = checkout.into_iter().chain(["--".to_owned()]);
        let checked_out = self.run(folder, Purpose::Reach, PRINTED, checkout).await?;
        checked_out.succeeded(&format!("Git would not switch to {branch}"))?;
        Ok(())
    }

    /// The names of the repository's remotes, in Git's order, or none where Git cannot say.
    async fn remotes(&self, folder: &Path) -> Vec<String> {
        let remotes = self.run(folder, Purpose::Read, PRINTED, ["remote"]).await;
        let remotes = remotes.ok().filter(|remotes| remotes.code == Some(0)).map(|remotes| remotes.stdout);
        remotes.unwrap_or_default().lines().filter(|remote| !remote.is_empty()).map(str::to_owned).collect()
    }

    /// Whether the repository has the ref named in full `reference`.
    async fn is_ref(&self, folder: &Path, reference: &str) -> bool {
        let shown = self.run(folder, Purpose::Read, PRINTED, ["show-ref", "--verify", "--quiet", reference]).await;
        shown.is_ok_and(|shown| shown.code == Some(0))
    }

    /// The branch of the repository's own whose upstream is the remote branch named in full `remote`, if one is.
    async fn tracking(&self, folder: &Path, remote: &str) -> Option<String> {
        let listing = ["for-each-ref", "--format=%(refname:lstrip=2)%09%(upstream)", "refs/heads"];
        let listed = self.run(folder, Purpose::Read, BRANCHES_PRINTED, listing).await.ok()?;
        let listed = (listed.code == Some(0)).then_some(listed.stdout)?;
        let found = listed.lines().filter_map(|line| line.split_once('\t')).find(|(_, upstream)| *upstream == remote);
        found.map(|(branch, _)| branch.to_owned())
    }
}

/// The remote of the remote branch `name`, as `origin/feature`: the longest of `remotes` it begins with, then a slash
/// and more, as T3 Code finds it, or else what is before its first slash.
fn remote_of(name: &str, remotes: &[String]) -> String {
    let starts = |remote: &&String| {
        name.strip_prefix(remote.as_str()).is_some_and(|rest| rest.len() > 1 && rest.starts_with('/'))
    };
    match remotes.iter().filter(starts).max_by_key(|remote| remote.len()) {
        Some(remote) => remote.clone(),
        None => name.split_once('/').map_or(name, |(remote, _)| remote).to_owned(),
    }
}

/// The name of the branch of the repository's own the remote branch `name` is checked out as: its name without its
/// remote's.
fn remote_branch<'a>(name: &'a str, remotes: &[String]) -> &'a str {
    let remote = remote_of(name, remotes);
    name.strip_prefix(remote.as_str())
        .and_then(|rest| rest.strip_prefix('/'))
        .filter(|rest| !rest.is_empty())
        .unwrap_or(name)
}
