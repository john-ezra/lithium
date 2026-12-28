//! Only [`Git::push`] and [`Git::pull`] reach a remote; every other `git` here reaches none. A draft is staged in an
//! index and object store of the daemon's own, so that reading it changes nothing of the repository.

use super::{CommandOutput, Git, PRINTED, Purpose, STATUS_PRINTED, checkpoint};
use crate::child::group::{CapturedOutput, OutputLimits, RunningGroup};
use lithium_protocol::{ChangedFile, GitStatus, ThreadId};
use std::collections::HashSet;
use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

const PATCH_PRINTED: usize = 1024 * 1024;

const PROGRAM_PRINTED: usize = 1024 * 1024;

/// Tried in order where the primary remote records no default branch, as for a repository made with `git init` and
/// pushed, never cloned.
pub(crate) const DEFAULT_BRANCHES: [&str; 2] = ["main", "master"];

/// `summary` and `patch` are empty unless asked for.
pub(crate) struct StagedChanges {
    pub(crate) files: Vec<ChangedFile>,
    pub(crate) summary: String,
    pub(crate) patch: String,
}

pub(crate) struct BranchState {
    pub(crate) status: GitStatus,
    pub(crate) head: Option<String>,
    pub(crate) remote: Option<String>,
    pub(crate) default_branch: Option<String>,
    pub(crate) remote_branch_exists: bool,
}

pub(crate) struct Range {
    pub(crate) commits: String,
    pub(crate) stat: String,
    pub(crate) patch: String,
}

pub(crate) enum PushOutcome {
    /// As `origin/feature`.
    Pushed {
        upstream: String,
    },
    UpToDate,
}

pub(crate) struct PullOutcome {
    pub(crate) moved: bool,
    pub(crate) branch: String,
    pub(crate) upstream: String,
}

impl Git {
    pub(crate) async fn action_status_info(&self, folder: &Path) -> Result<BranchState, String> {
        let (branch, drafted) = tokio::join!(self.branch_state_info(folder), self.draft(folder, None, false, false));
        let mut info = branch?;
        info.status.files = drafted?.map(|staged| staged.files).unwrap_or_default();
        Ok(info)
    }

    pub(crate) async fn branch_state(&self, folder: &Path) -> Result<GitStatus, String> {
        self.branch_state_info(folder).await.map(|info| info.status)
    }

    pub(crate) async fn branch_state_info(&self, folder: &Path) -> Result<BranchState, String> {
        let status = ["status", "--porcelain=v2", "--branch", "--untracked-files=no"];
        let status = self.run(folder, Purpose::Read, STATUS_PRINTED, status).await?;
        let status = status.succeeded("Git cannot say where the thread's folder stands")?;
        let mut read = GitStatus::default();
        let mut head = None;
        for line in status.stdout.lines() {
            if let Some(oid) = line.strip_prefix("# branch.oid ") {
                head = (oid != "(initial)").then(|| oid.to_owned());
            } else if let Some(branch) = line.strip_prefix("# branch.head ") {
                read.branch = (branch != "(detached)").then(|| branch.to_owned());
            } else if let Some(upstream) = line.strip_prefix("# branch.upstream ") {
                read.upstream = Some(upstream.to_owned());
            } else if let Some(counts) = line.strip_prefix("# branch.ab ") {
                let mut counts = counts.split(' ').map(|count| count.trim_start_matches(['+', '-']).parse().ok());
                (read.ahead, read.behind) =
                    (counts.next().flatten().unwrap_or(0), counts.next().flatten().unwrap_or(0));
            }
        }
        let Some(branch) = read.branch.clone() else {
            let remote = self.primary_remote(folder).await;
            read.primary_remote = remote.is_some();
            return Ok(BranchState { status: read, head, remote, default_branch: None, remote_branch_exists: false });
        };
        let merge_base_key = format!("branch.{branch}.gh-merge-base");
        let (remote, recorded) = tokio::join!(self.primary_remote(folder), self.setting(folder, &merge_base_key));
        read.primary_remote = remote.is_some();

        let mut patterns: Vec<String> = Vec::new();
        let mut push_unique = |reference: String| {
            if !patterns.contains(&reference) {
                patterns.push(reference);
            }
        };
        let remote_head = remote.as_deref().map(|remote| format!("refs/remotes/{remote}/HEAD"));
        let remote_branch = remote.as_deref().map(|remote| format!("refs/remotes/{remote}/{branch}"));
        if let Some(reference) = &remote_head {
            push_unique(reference.clone());
        }
        if let Some(reference) = &remote_branch {
            push_unique(reference.clone());
        }
        for candidate in
            recorded.as_deref().into_iter().chain(DEFAULT_BRANCHES).filter(|candidate| *candidate != branch)
        {
            if let Some(remote) = remote.as_deref() {
                push_unique(format!("refs/remotes/{remote}/{candidate}"));
            }
            push_unique(format!("refs/heads/{candidate}"));
        }

        let mut commits: HashSet<String> = HashSet::new();
        let mut default = None;
        if !patterns.is_empty() {
            const FORMAT: &str =
                "--format=%(refname)%09%(symref)%09%(if)%(*objecttype)%(then)%(*objecttype)%(else)%(objecttype)%(end)";
            let mut args = Vec::with_capacity(patterns.len() + 3);
            args.extend(["for-each-ref", FORMAT, "--"]);
            args.extend(patterns.iter().map(String::as_str));
            if let Ok(listed) = self.run(folder, Purpose::Read, STATUS_PRINTED, args).await
                && listed.code == Some(0)
            {
                let remote_prefix = remote.as_deref().map(|remote| format!("refs/remotes/{remote}/"));
                for line in listed.stdout.lines() {
                    let mut fields = line.splitn(3, '\t');
                    let (Some(refname), Some(symref), Some(kind)) = (fields.next(), fields.next(), fields.next())
                    else {
                        continue;
                    };
                    if kind != "commit" {
                        continue;
                    }
                    commits.insert(refname.to_owned());
                    if remote_head.as_deref() == Some(refname)
                        && !symref.is_empty()
                        && let Some(prefix) = remote_prefix.as_deref()
                        && let Some(name) = symref.strip_prefix(prefix)
                    {
                        default = Some(name.to_owned());
                        // `refs/remotes/<remote>/HEAD` resolved to a commit, so its target ref exists as a commit too.
                        commits.insert(symref.to_owned());
                    }
                }
            }
        }

        let remote_branch_exists = remote_branch.as_deref().is_some_and(|reference| commits.contains(reference));
        read.default_branch = match &default {
            Some(default) => branch == *default,
            None => DEFAULT_BRANCHES.contains(&branch.as_str()),
        };

        let against_base = if read.default_branch && read.upstream.is_some() {
            0
        } else {
            let candidates = recorded.as_deref().into_iter().chain(default.as_deref()).chain(DEFAULT_BRANCHES);
            let base = candidates.filter(|candidate| *candidate != branch).find_map(|candidate| {
                let tracking = remote.as_deref().map(|remote| format!("refs/remotes/{remote}/{candidate}"));
                tracking.into_iter().chain([format!("refs/heads/{candidate}")]).find(|r| commits.contains(r))
            });
            match base {
                Some(base) => {
                    let range = format!("{base}..HEAD");
                    let ahead =
                        self.run(folder, Purpose::Read, PRINTED, ["rev-list", "--count", "--end-of-options", &range]);
                    let ahead = ahead.await.ok().filter(|ran| ran.code == Some(0));
                    ahead.and_then(|ran| ran.value().parse().ok()).unwrap_or(0)
                }
                None => 0,
            }
        };
        if read.upstream.is_none() {
            read.ahead = against_base;
        }
        read.ahead_of_default = Some(if read.default_branch { 0 } else { against_base });
        Ok(BranchState { status: read, head, remote, default_branch: default, remote_branch_exists })
    }

    pub(crate) async fn draft(
        &self,
        folder: &Path,
        files: Option<&[String]>,
        summary: bool,
        patch: bool,
    ) -> Result<Option<StagedChanges>, String> {
        let paths = ["rev-parse", "--path-format=absolute", "--git-path", "objects", "--git-path", "index"];
        let paths = self.run(folder, Purpose::Read, PRINTED, paths).await?;
        let paths = paths.succeeded("Git cannot find the repository's objects")?;
        let lines: Vec<&str> = paths.value().split('\n').collect();
        let (objects, repo_index) = if lines.len() == 2 {
            (lines[0].to_owned(), lines[1].to_owned())
        } else {
            // Repository path holds a line break; ask for each path on its own.
            let objects = self
                .run(folder, Purpose::Read, PRINTED, ["rev-parse", "--path-format=absolute", "--git-path", "objects"])
                .await?
                .succeeded("Git cannot find the repository's objects")?
                .value()
                .to_owned();
            let index = self
                .run(folder, Purpose::Read, PRINTED, ["rev-parse", "--path-format=absolute", "--git-path", "index"])
                .await?
                .succeeded("Git cannot find the repository's objects")?
                .value()
                .to_owned();
            (objects, index)
        };
        let scratch =
            Scratch::new().map_err(|error| format!("the daemon cannot make a folder to stage in: {error}"))?;
        let (index, own) = (scratch.0.join("index"), scratch.0.join("objects"));
        std::fs::create_dir(&own).map_err(|error| format!("the daemon cannot make a folder to stage in: {error}"))?;
        // The repository's own objects are read through the alternates, and every object staging writes goes to the
        // daemon's, which go with the folder.
        let given = [
            ("GIT_INDEX_FILE", index.as_os_str()),
            ("GIT_OBJECT_DIRECTORY", own.as_os_str()),
            ("GIT_ALTERNATE_OBJECT_DIRECTORIES", OsStr::new(&objects)),
        ];
        let run_index = async |args: Vec<&str>, context: &str| -> Result<CommandOutput, String> {
            let args: Vec<&str> = checkpoint::INDEX_SETTINGS.into_iter().chain(args).collect();
            ran(self.output_given(folder, Purpose::Draft, PRINTED, args, &given).await?).succeeded(context)
        };
        let reused = match checkpoint::reusable(Path::new(&repo_index), &index) {
            Some(stamp) => {
                run_index(vec!["read-tree", "--reset", "HEAD"], "").await.is_ok() && checkpoint::stamped(&index, stamp)
            }
            None => false,
        };
        if !reused {
            let _ = std::fs::remove_file(&index);
            let has_head =
                self.run(folder, Purpose::Read, PRINTED, ["rev-parse", "--verify", "--quiet", "HEAD"]).await?;
            let from = if has_head.code == Some(0) { vec!["read-tree", "HEAD"] } else { vec!["read-tree", "--empty"] };
            run_index(from, "Git cannot read the commit the folder is at").await?;
        }
        let mut adding = vec!["add", "-A", "--"];
        let specs = files.map(pathspecs).unwrap_or_default();
        match files {
            Some(_) => adding.extend(specs.iter().map(String::as_str)),
            None => adding.push(":/"),
        }
        run_index(adding, "Git cannot stage the changes").await?;
        let counted = vec!["-c", "diff.relative=false", "diff", "--cached", "--numstat", "-z", "--no-renames"];
        let counted = ran(self.output_given(folder, Purpose::Draft, STATUS_PRINTED, counted, &given).await?)
            .succeeded("Git cannot count the changes")?;
        let files = numstat(&counted.stdout);
        if files.is_empty() {
            return Ok(None);
        }
        let summary_text = if summary {
            let args = vec!["-c", "diff.relative=false", "diff", "--cached", "--name-status"];
            ran(self.output_given(folder, Purpose::Draft, STATUS_PRINTED, args, &given).await?)
                .succeeded("Git cannot list the changes")?
                .value()
                .to_owned()
        } else {
            String::new()
        };
        let mut staged = StagedChanges { files, summary: summary_text, patch: String::new() };
        if patch {
            let args = ["diff", "--no-color", "--no-ext-diff", "--no-textconv", "--cached", "--patch", "--minimal"];
            let args: Vec<&str> = ["-c", "diff.relative=false"].into_iter().chain(args).collect();
            staged.patch = cut(self.output_given(folder, Purpose::Draft, PATCH_PRINTED, args, &given).await?)?;
        }
        Ok(Some(staged))
    }

    /// Runs the repository's hooks, as the user's own `git commit` does. `None` where there was nothing to commit.
    pub(crate) async fn commit_changes(
        &self,
        folder: &Path,
        subject: &str,
        body: &str,
        files: Option<&[String]>,
    ) -> Result<Option<String>, String> {
        let specs = files.map(pathspecs);
        if specs.is_none() {
            // Staging everything marks each unmerged file resolved, conflict markers and all.
            let conflicted = self.unresolved_conflicts(folder).await?;
            if !conflicted.is_empty() {
                let conflicted = conflicted.join(", ");
                return Err(format!(
                    "Cannot commit with unresolved merge conflicts in {conflicted}. Resolve them, then commit."
                ));
            }
        }
        let mut adding = vec!["add", "-A", "--"];
        match &specs {
            Some(specs) => adding.extend(specs.iter().map(String::as_str)),
            None => adding.push(":/"),
        }
        self.run(folder, Purpose::Act, PRINTED, adding).await?.succeeded("Git would not stage the changes")?;
        let staged = ["-c", "diff.relative=false", "diff", "--cached", "--quiet", "--no-ext-diff", "--no-textconv"];
        let mut staged = staged.to_vec();
        if let Some(specs) = &specs {
            staged.push("--");
            staged.extend(specs.iter().map(String::as_str));
        }
        if self.run(folder, Purpose::Read, PRINTED, staged).await?.code == Some(0) {
            return Ok(None);
        }
        let mut committing = vec!["commit", "-m", subject];
        if !body.trim().is_empty() {
            committing.extend(["-m", body.trim()]);
        }
        if let Some(specs) = &specs {
            committing.extend(["--only", "--"]);
            committing.extend(specs.iter().map(String::as_str));
        }
        // A hook may print as much as it likes, which is the user's to read in his own terminal, not the daemon's.
        let committed = self.output(folder, Purpose::Act, PRINTED, committing).await?;
        ran(committed).succeeded("Git would not commit")?;
        self.file_index.invalidate(folder);
        let head = self.run(folder, Purpose::Read, PRINTED, ["rev-parse", "HEAD"]).await?;
        Ok(Some(head.succeeded("Git cannot say which commit it made")?.value().to_owned()))
    }

    /// Only files with both an opening and a closing marker count, since a lone `=======` may be the file's own, as a
    /// heading's underline.
    async fn unresolved_conflicts(&self, folder: &Path) -> Result<Vec<String>, String> {
        let unmerged = ["-c", "diff.relative=false", "diff", "--name-only", "--diff-filter=U", "-z"];
        let unmerged = self.run(folder, Purpose::Draft, STATUS_PRINTED, unmerged).await?;
        let unmerged = unmerged.succeeded("Git cannot list the unmerged files")?.stdout;
        let unmerged: Vec<String> = unmerged.split('\0').filter(|file| !file.is_empty()).map(str::to_owned).collect();
        if unmerged.is_empty() {
            return Ok(Vec::new());
        }
        let specs = pathspecs(&unmerged);
        let checking = ["-c", "diff.relative=false", "diff", "--check", "--no-color", "--"];
        let checking = checking.into_iter().chain(specs.iter().map(String::as_str));
        let reports = ran(self.output(folder, Purpose::Draft, STATUS_PRINTED, checking).await?).stdout;
        let mut conflicted = Vec::new();
        let mut empty_tree = None;
        for (file, spec) in unmerged.iter().zip(&specs) {
            let marked: Vec<usize> = reports
                .lines()
                .filter_map(|report| report.strip_prefix(file.as_str())?.strip_prefix(':'))
                .filter_map(|report| report.strip_suffix(": leftover conflict marker")?.parse::<usize>().ok())
                .filter_map(|line| line.checked_sub(1))
                .collect();
            if marked.is_empty() {
                continue;
            }
            if empty_tree.is_none() {
                let hashed = self.run(folder, Purpose::Read, PRINTED, ["hash-object", "-t", "tree", "/dev/null"]);
                empty_tree = Some(hashed.await?.succeeded("Git cannot name the empty tree")?.value().to_owned());
            }
            let empty_tree = empty_tree.as_deref().unwrap_or_default();
            // Git numbers the lines it reports as its filters give them, which a diff of the file from nothing prints.
            // Read in full so that a large resolved file can still be committed.
            let whole = ["-c", "diff.relative=false", "diff", "--no-color", "--no-ext-diff", "--no-textconv", "--text"];
            let whole = whole.into_iter().chain([empty_tree, "--", spec]);
            let whole = self.run(folder, Purpose::Draft, usize::MAX, whole).await?;
            let whole = whole.succeeded("Git cannot read a conflicted file")?.stdout;
            let lines: Vec<&str> = whole
                .lines()
                .skip_while(|line| !line.starts_with("@@"))
                .skip(1)
                .filter_map(|line| line.strip_prefix('+'))
                .collect();
            let reported =
                |marker: char| marked.iter().any(|&line| lines.get(line).is_some_and(|line| line.starts_with(marker)));
            if reported('<') && reported('>') {
                conflicted.push(file.clone());
            }
        }
        Ok(conflicted)
    }

    pub(crate) async fn branch_names(&self, folder: &Path) -> Result<Vec<String>, String> {
        let branches = ["for-each-ref", "--format=%(refname:short)", "refs/heads/"];
        let branches = self.run(folder, Purpose::Read, super::BRANCHES_PRINTED, branches).await?;
        let branches = branches.succeeded("Git cannot list the repository's branches")?;
        Ok(branches.stdout.lines().map(str::to_owned).collect())
    }

    pub(crate) async fn switch_to_new(&self, folder: &Path, name: &str) -> Result<(), String> {
        let switching = ["switch", "--quiet", "-c", name];
        self.run(folder, Purpose::Act, PRINTED, switching).await?.succeeded("Git would not make the branch")?;
        self.file_index.invalidate(folder);
        Ok(())
    }

    pub(crate) async fn primary_remote(&self, folder: &Path) -> Option<String> {
        let remotes = self.run(folder, Purpose::Read, PRINTED, ["remote"]).await.ok()?;
        let remotes: Vec<&str> = remotes.stdout.lines().filter(|remote| !remote.is_empty()).collect();
        let primary = if remotes.contains(&"origin") { Some("origin") } else { remotes.first().copied() };
        primary.map(str::to_owned)
    }

    pub(crate) async fn repository(&self, folder: &Path) -> Option<String> {
        repository_of(&self.primary_url(folder).await?)
    }

    pub(super) async fn primary_url(&self, folder: &Path) -> Option<String> {
        if !super::in_repository(folder) && !folder.join("HEAD").is_file() {
            return None;
        }
        let asked = ["config", "--show-scope", "-z", "--get-regexp", r"^remote\..*\.url$"];
        let read = self.run(folder, Purpose::Read, PRINTED, asked).await.ok()?;
        if read.code == Some(0) {
            let (in_repo, url) = primary_remote_url(&read.stdout);
            if in_repo {
                return url;
            }
            // Fallback only when remote URLs come solely from outside local/worktree config (e.g. includeIf/global).
            let remote = self.primary_remote(folder).await?;
            return self.setting(folder, &format!("remote.{remote}.url")).await;
        }
        None
    }

    pub(crate) async fn default_branch(&self, folder: &Path, remote: &str) -> Option<String> {
        let head = format!("refs/remotes/{remote}/HEAD");
        let head = ["rev-parse", "--verify", "--quiet", "--symbolic-full-name", &head];
        let head = self.run(folder, Purpose::Read, PRINTED, head).await.ok().filter(|ran| ran.code == Some(0))?;
        head.value().strip_prefix(&format!("refs/remotes/{remote}/")).map(str::to_owned)
    }

    pub(crate) async fn has(&self, folder: &Path, reference: &str) -> bool {
        let at = format!("{reference}^{{commit}}");
        let at =
            self.run(folder, Purpose::Read, PRINTED, ["rev-parse", "--verify", "--quiet", "--end-of-options", &at]);
        at.await.is_ok_and(|ran| ran.code == Some(0))
    }

    pub(crate) async fn setting(&self, folder: &Path, key: &str) -> Option<String> {
        let set = self.run(folder, Purpose::Read, PRINTED, ["config", "--get", key]).await.ok()?;
        (set.code == Some(0)).then(|| set.value().to_owned()).filter(|value| !value.is_empty())
    }

    pub(crate) async fn recent_subjects(&self, folder: &Path) -> Vec<String> {
        let log = ["log", "-n", "20", "--no-merges", "--no-show-signature", "--pretty=format:%s"];
        let log = self.run(folder, Purpose::Read, PRINTED, log).await;
        let lines = log.ok().filter(|ran| ran.code == Some(0)).map(|ran| ran.stdout).unwrap_or_default();
        lines.lines().map(str::trim).filter(|line| !line.is_empty()).map(str::to_owned).collect()
    }

    /// Prove the relationship from Git's records before running any command in a proposed checkout.
    pub(crate) async fn owns_checkout(&self, home: &Path, folder: &Path) -> bool {
        let common = ["rev-parse", "--path-format=absolute", "--git-common-dir"];
        let Ok(common) = self.run(home, Purpose::Read, PRINTED, common).await else { return false };
        if common.code != Some(0) || !Path::new(common.value()).is_absolute() {
            return false;
        }
        let common = Path::new(common.value());
        let dot_git = folder.join(".git");
        if dot_git == common {
            return true;
        }
        // Linked worktrees and initialized submodules point into the owning repository. A copied
        // pointer is insufficient: Git must also name this exact folder as a checkout.
        if !dot_git.symlink_metadata().is_ok_and(|meta| meta.is_file()) {
            return false;
        }
        let resolve = [OsStr::new("rev-parse"), OsStr::new("--resolve-git-dir"), dot_git.as_os_str()];
        let Ok(git) = self.run(home, Purpose::Read, PRINTED, resolve).await else { return false };
        if git.code != Some(0) {
            return false;
        }
        let Ok(directory) = lithium_protocol::canonical(git.value()) else { return false };
        if directory != common
            && !directory.starts_with(common.join("worktrees"))
            && !directory.starts_with(common.join("modules"))
        {
            return false;
        }
        // Git lists a submodule's main checkout by its Git directory. Its core.worktree gives the actual root.
        if self.top(&directory).await.as_deref() == Some(folder) {
            return true;
        }
        self.lists_worktree(&directory, folder).await
    }

    /// Where Git keeps a linked checkout's index and HEAD. A copied `.git` file alone does not count.
    #[cfg(unix)]
    pub(crate) async fn worktree_registration(&self, folder: &Path) -> Option<PathBuf> {
        let directories = ["rev-parse", "--path-format=absolute", "--git-common-dir", "--absolute-git-dir"];
        let read = self.run(folder, Purpose::Read, PRINTED, directories).await.ok()?;
        let (common, directory) = read.value().split_once('\n')?;
        let directory = Path::new(directory);
        if read.code != Some(0) || directory.parent()? != Path::new(common).join("worktrees") {
            return None;
        }
        self.lists_worktree(directory, folder).await.then(|| directory.to_owned())
    }

    async fn lists_worktree(&self, directory: &Path, folder: &Path) -> bool {
        let list = ["worktree", "list", "--porcelain", "-z"];
        let Ok(listed) = self.run(directory, Purpose::Read, PRINTED, list).await else { return false };
        listed.code == Some(0)
            && listed
                .stdout
                .split('\0')
                .filter_map(|entry| entry.strip_prefix("worktree "))
                .any(|path| Path::new(path) == folder)
    }

    pub(crate) async fn top(&self, folder: &Path) -> Option<PathBuf> {
        let top = self.run(folder, Purpose::Read, PRINTED, ["rev-parse", "--show-toplevel"]).await.ok()?;
        (top.code == Some(0)).then(|| PathBuf::from(top.value()))
    }

    pub(crate) async fn range(&self, folder: &Path, base: &str) -> Result<Range, String> {
        let (commits, changes) = (format!("{base}..HEAD"), format!("{base}...HEAD"));
        let log = ["log", "--oneline", "--no-color", "--no-decorate", "--no-show-signature", "--end-of-options"];
        let log = log.into_iter().chain([commits.as_str()]);
        let commits = cut(self.output(folder, Purpose::Draft, PATCH_PRINTED, log).await?)?;
        let stat = ["-c", "diff.relative=false", "diff", "--stat", "--no-color", "--end-of-options", &changes];
        let stat = cut(self.output(folder, Purpose::Draft, PATCH_PRINTED, stat).await?)?;
        let patch =
            ["diff", "--no-color", "--no-ext-diff", "--no-textconv", "--patch", "--minimal", "--end-of-options"];
        let patch = ["-c", "diff.relative=false"].into_iter().chain(patch).chain([changes.as_str()]);
        let patch = cut(self.output(folder, Purpose::Draft, PATCH_PRINTED, patch).await?)?;
        Ok(Range { commits, stat, patch })
    }

    /// Where the branch takes a new upstream, the one it tracked before is recorded as its pull request base under
    /// `gh-merge-base`, the setting `gh` reads.
    pub(crate) async fn push(&self, folder: &Path, branch: &str) -> Result<PushOutcome, String> {
        let info = self.branch_state_info(folder).await?;
        let status = info.status;
        let remote = self.setting(folder, &format!("branch.{branch}.remote")).await;
        let merge = self.setting(folder, &format!("branch.{branch}.merge")).await;
        let merge = merge.as_deref().and_then(|merge| merge.strip_prefix("refs/heads/")).map(str::to_owned);
        let (remote, target, base) = match (status.upstream.is_some(), remote, merge) {
            (true, Some(remote), Some(merge)) if remote != "." && branch == merge => {
                if status.ahead == 0 && status.behind == 0 && self.pushes_only_to_fetch_url(folder, &remote).await {
                    return Ok(PushOutcome::UpToDate);
                }
                (remote, merge, None)
            }
            (_, remote, merge) => {
                let Some(primary) = info.remote else {
                    return Err("Cannot push because no git remote is configured for this repository.".to_owned());
                };
                let base = merge.filter(|merge| branch != merge || remote.as_deref() == Some("."));
                let remote = remote.filter(|remote| remote != ".").unwrap_or(primary);
                if self.contains_head(folder, &format!("refs/remotes/{remote}/{branch}")).await
                    && self.pushes_only_to_fetch_url(folder, &remote).await
                {
                    return Ok(PushOutcome::UpToDate);
                }
                (remote, branch.to_owned(), base)
            }
        };
        if let Some(base) = base
            && self.setting(folder, &format!("branch.{branch}.gh-merge-base")).await.is_none()
        {
            let recording = ["config", &format!("branch.{branch}.gh-merge-base"), &base];
            self.run(folder, Purpose::Act, PRINTED, recording)
                .await?
                .succeeded("Git would not record the branch's base")?;
        }
        let destination = format!("HEAD:refs/heads/{target}");
        let mut pushing = vec!["push"];
        if target == branch {
            pushing.push("--set-upstream");
        }
        pushing.extend(["--", remote.as_str(), destination.as_str()]);
        let pushed = self.output(folder, Purpose::Reach, PRINTED, pushing).await?;
        ran(pushed).succeeded("Git would not push")?;
        Ok(PushOutcome::Pushed { upstream: format!("{remote}/{target}") })
    }

    /// A fetch reads the remote's first URL, where a push writes to each of its push URLs, or else each of its URLs, so
    /// a fetched branch shows the remote has every commit only when the two agree.
    async fn pushes_only_to_fetch_url(&self, folder: &Path, remote: &str) -> bool {
        let fetched = self.run(folder, Purpose::Read, PRINTED, ["remote", "get-url", "--", remote]).await;
        let pushed = self.run(folder, Purpose::Read, PRINTED, ["remote", "get-url", "--push", "--all", "--", remote]);
        let (Ok(fetched), Ok(pushed)) = (fetched, pushed.await) else { return false };
        // Compared as printed, so that a URL keeps any space in it, and a fetch URL of more than one line is refused.
        let one_line = fetched.stdout.strip_suffix('\n').is_some_and(|url| !url.contains('\n'));
        fetched.code == Some(0) && pushed.code == Some(0) && one_line && pushed.stdout == fetched.stdout
    }

    async fn contains_head(&self, folder: &Path, reference: &str) -> bool {
        if !self.has(folder, reference).await {
            return false;
        }
        let contains = ["merge-base", "--is-ancestor", "HEAD", reference];
        self.run(folder, Purpose::Read, PRINTED, contains).await.is_ok_and(|ran| ran.code == Some(0))
    }

    pub(crate) async fn pull(&self, folder: &Path) -> Result<PullOutcome, String> {
        let status = self.branch_state(folder).await?;
        let Some(branch) = status.branch else { return Err("Cannot pull from detached HEAD.".to_owned()) };
        let Some(upstream) = status.upstream else {
            return Err("Current branch has no upstream configured. Push with upstream first.".to_owned());
        };
        let before = self.run(folder, Purpose::Read, PRINTED, ["rev-parse", "HEAD"]).await?.value().to_owned();
        // What a fast-forward changed is not read, so a large one fails nothing Git did.
        let pulled =
            self.output(folder, Purpose::Reach, PRINTED, ["pull", "--ff-only", "--no-stat", "--quiet"]).await?;
        ran(pulled).succeeded("git pull failed")?;
        let after = self.run(folder, Purpose::Read, PRINTED, ["rev-parse", "HEAD"]).await?.value().to_owned();
        if before != after {
            self.file_index.invalidate(folder);
        }
        Ok(PullOutcome { moved: before != after, branch, upstream })
    }
}

impl Git {
    /// A program of the user's, run in a repository, as `gh` is: with the daemon's environment, bar what would point
    /// Git at another repository.
    pub(crate) fn own_program(&self, program: impl AsRef<OsStr>) -> tokio::process::Command {
        let mut command = tokio::process::Command::new(program);
        if let Some(environment) = &self.environment {
            command.env_clear().envs(environment.iter().map(|(name, value)| (name, value)));
        }
        for variable in super::REPOSITORY_VARIABLES {
            command.env_remove(variable);
        }
        command
    }

    /// In a session of its own, ended as the daemon stops, as Git's own are, or, of a thread, with the thread's others
    /// by [`Self::end_all_of`].
    pub(crate) fn start_own(
        &self,
        thread: Option<ThreadId>,
        named: &'static str,
        command: &mut tokio::process::Command,
    ) -> io::Result<RunningGroup> {
        self.groups.start_session_of(thread, named, command)
    }

    pub(crate) async fn end_all_of(&self, thread: ThreadId) {
        self.groups.end_all_of(thread).await;
    }

    pub(crate) async fn program(
        &self,
        program: &'static str,
        folder: &Path,
        args: impl IntoIterator<Item = impl AsRef<OsStr>>,
        input: Option<std::fs::File>,
        configure: impl FnOnce(&mut tokio::process::Command),
        limit: Duration,
    ) -> Result<CapturedOutput, String> {
        self.program_keeping(program, folder, args, input, configure, limit, PROGRAM_PRINTED).await
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn program_keeping(
        &self,
        program: &'static str,
        folder: &Path,
        args: impl IntoIterator<Item = impl AsRef<OsStr>>,
        input: Option<std::fs::File>,
        configure: impl FnOnce(&mut tokio::process::Command),
        limit: Duration,
        kept: usize,
    ) -> Result<CapturedOutput, String> {
        let own = self.environment.iter().flatten().rev().find(|(name, _)| name == "PATH");
        let mut command =
            self.own_program(lithium_protocol::program_named(program, own.map(|(_, path)| path.as_os_str())));
        command.current_dir(folder).args(args);
        command.env_remove(super::ASKS_WITH).envs(super::ENVIRONMENT);
        configure(&mut command);
        let input = input.map_or_else(Stdio::null, Stdio::from);
        command.stdin(input).stdout(Stdio::piped()).stderr(Stdio::piped());
        let started = self.groups.start_session(program, &mut command).map_err(|error| match error.kind() {
            io::ErrorKind::NotFound => format!("{program} is not installed, or not on the daemon's PATH"),
            _ => format!("{program} cannot be run: {error}"),
        })?;
        let (ended, seconds) = (AtomicBool::new(false), limit.as_secs());
        let limit = async {
            tokio::time::sleep(limit).await;
            ended.store(true, Ordering::Relaxed);
        };
        let written = started.output_when(limit, OutputLimits { stdout: kept, stderr: super::SAID }).await;
        if ended.load(Ordering::Relaxed) {
            return Err(format!("{program} did not finish within {seconds} seconds, so the daemon ended it"));
        }
        written.map_err(|error| format!("{program} cannot be run: {error}"))
    }
}

/// `files` are paths from the repository's top, taken literally.
fn pathspecs(files: &[String]) -> Vec<String> {
    files.iter().map(|file| format!(":(top,literal){file}")).collect()
}

/// A binary file shows `-`, counted as none.
fn numstat(listed: &str) -> Vec<ChangedFile> {
    listed
        .split('\0')
        .filter_map(|entry| {
            let mut fields = entry.splitn(3, '\t');
            let (insertions, deletions, path) = (fields.next()?, fields.next()?, fields.next()?);
            let count = |field: &str| field.parse().unwrap_or(0);
            (!path.is_empty()).then(|| ChangedFile {
                path: path.to_owned(),
                insertions: count(insertions),
                deletions: count(deletions),
            })
        })
        .collect()
}

/// Parses `git config --show-scope -z --get-regexp '^remote\..*\.url$'`. Keeps the last URL per remote, prefers
/// `origin` then the alphabetically first remote (matching `git remote`), and notes whether any entry came from local
/// or worktree config so a non-repository folder never reads a global remote.
fn primary_remote_url(listed: &str) -> (bool, Option<String>) {
    let mut in_repo = false;
    let mut remotes: Vec<(&str, &str)> = Vec::new();
    let mut fields = listed.split('\0');
    while let (Some(scope), Some(entry)) = (fields.next(), fields.next()) {
        if matches!(scope, "local" | "worktree") {
            in_repo = true;
        }
        let Some((key, value)) = entry.split_once('\n') else { continue };
        let Some(name) = key.strip_prefix("remote.").and_then(|rest| rest.strip_suffix(".url")) else { continue };
        if name.is_empty() {
            continue;
        }
        if let Some((_, held)) = remotes.iter_mut().find(|(held, _)| *held == name) {
            *held = value;
        } else {
            remotes.push((name, value));
        }
    }
    let chosen =
        remotes.iter().find(|(name, _)| *name == "origin").or_else(|| remotes.iter().min_by_key(|(name, _)| *name));
    let url = chosen.map(|(_, url)| *url).filter(|url| !url.is_empty()).map(str::to_owned);
    (in_repo, url)
}

/// As `host/path` in lowercase, without the user, a trailing `.git`, or slashes at either end. An address that is a
/// path on this machine names none, since one such path names unrelated repositories on two machines.
pub(super) fn repository_of(url: &str) -> Option<String> {
    let url = url.trim();
    let (host, path) = match url.split_once("://") {
        Some((scheme, _)) if scheme.eq_ignore_ascii_case("file") => return None,
        Some((_, rest)) => rest.split_once('/')?,
        // Git takes `host:path` as a remote only where the colon comes before any slash.
        None => match (url.find(':'), url.find('/')) {
            (Some(colon), slash) if slash.is_none_or(|slash| colon < slash) => (&url[..colon], &url[colon + 1..]),
            _ => return None,
        },
    };
    let host = host.rsplit_once('@').map_or(host, |(_, host)| host);
    let path = path.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path).trim_end_matches('/');
    (!host.is_empty() && !path.is_empty()).then(|| format!("{host}/{path}").to_lowercase())
}

pub(super) fn ran(written: CapturedOutput) -> CommandOutput {
    let text = |bytes: Vec<u8>| String::from_utf8_lossy(&bytes).into_owned();
    CommandOutput { code: written.status.code(), stdout: text(written.stdout), stderr: text(written.stderr) }
}

fn cut(written: CapturedOutput) -> Result<String, String> {
    let was_cut = written.cut;
    let read = ran(written);
    if !was_cut {
        return Ok(read.succeeded("Git cannot read the changes")?.stdout);
    }
    Ok(format!("{}\n\n[truncated]", read.stdout))
}

pub(crate) struct Scratch(pub(crate) PathBuf);

impl Scratch {
    pub(crate) fn new() -> io::Result<Self> {
        static MADE: AtomicU64 = AtomicU64::new(0);
        loop {
            let made = MADE.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!("lithium-{}-{made}", std::process::id()));
            match lithium_protocol::private_folder().create(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{git, isolated};
    use super::*;
    use crate::store::tests::TestDirectory;

    #[tokio::test(flavor = "multi_thread")]
    async fn committing_everything_refuses_a_merge_whose_conflicts_still_hold_their_markers() {
        let directory = TestDirectory::new();
        let folder = directory.beside("merging");
        std::fs::create_dir_all(&folder).unwrap();
        let folder = lithium_protocol::canonical(folder).unwrap();
        git(&folder, &["init", "--quiet", "--initial-branch=main"]);
        git(&folder, &["config", "user.name", "Test"]);
        git(&folder, &["config", "user.email", "test@example.com"]);
        std::fs::write(folder.join("notes.txt"), "First\n").unwrap();
        git(&folder, &["add", "notes.txt"]);
        git(&folder, &["commit", "--quiet", "-m", "First"]);
        git(&folder, &["switch", "--quiet", "-c", "other"]);
        std::fs::write(folder.join("notes.txt"), "Theirs\n").unwrap();
        git(&folder, &["commit", "--quiet", "-am", "Theirs"]);
        git(&folder, &["switch", "--quiet", "main"]);
        std::fs::write(folder.join("notes.txt"), "Ours\n").unwrap();
        git(&folder, &["commit", "--quiet", "-am", "Ours"]);
        let merging = std::process::Command::new("git")
            .current_dir(&folder)
            .args(["merge", "--quiet", "other"])
            .env_clear()
            .envs(isolated())
            .output()
            .unwrap();
        assert!(!merging.status.success(), "the merge had no conflict");
        let before = git(&folder, &["rev-parse", "HEAD"]);

        let committed = Git::with_settings("/dev/null").commit_changes(&folder, "Merge", "", None).await;

        assert!(committed.is_err(), "{committed:?}");
        assert_eq!(git(&folder, &["rev-parse", "HEAD"]), before);
        assert_eq!(git(&folder, &["diff", "--name-only", "--diff-filter=U"]), "notes.txt");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_pushed_branch_counts_its_commits_ahead_of_main_where_the_remote_names_no_default_branch() {
        let directory = TestDirectory::new();
        let root = directory.beside("pushed");
        std::fs::create_dir_all(root.join("folder")).unwrap();
        let root = lithium_protocol::canonical(root).unwrap();
        let (remote, folder) = (root.join("remote.git"), root.join("folder"));
        git(&root, &["init", "--quiet", "--bare", "--initial-branch=main", remote.to_str().unwrap()]);
        git(&folder, &["init", "--quiet", "--initial-branch=main"]);
        git(&folder, &["config", "user.name", "Test"]);
        git(&folder, &["config", "user.email", "test@example.com"]);
        std::fs::write(folder.join("README.md"), "A project\n").unwrap();
        git(&folder, &["add", "README.md"]);
        git(&folder, &["commit", "--quiet", "-m", "First"]);
        git(&folder, &["remote", "add", "origin", remote.to_str().unwrap()]);
        git(&folder, &["push", "--quiet", "-u", "origin", "main"]);
        git(&folder, &["switch", "--quiet", "-c", "feature"]);
        std::fs::write(folder.join("a.txt"), "Hello\n").unwrap();
        git(&folder, &["add", "a.txt"]);
        git(&folder, &["commit", "--quiet", "-m", "Greet"]);
        git(&folder, &["push", "--quiet", "-u", "origin", "feature"]);

        let status = Git::with_settings("/dev/null").branch_state(&folder).await.unwrap();

        assert_eq!((status.default_branch, status.ahead, status.ahead_of_default), (false, 0, Some(1)));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn draft_detects_same_second_same_size_edits_isolates_selected_files_and_handles_unborn_repos() {
        let directory = TestDirectory::new();
        let unborn = directory.beside("unborn");
        std::fs::create_dir_all(&unborn).unwrap();
        let unborn = lithium_protocol::canonical(unborn).unwrap();
        git(&unborn, &["init", "--quiet", "--initial-branch=main"]);
        std::fs::write(unborn.join("first.txt"), "hello\n").unwrap();
        git(&unborn, &["add", "first.txt"]);
        let git_runs = Git::with_settings("/dev/null");
        let staged = git_runs.draft(&unborn, None, false, false).await.unwrap().unwrap();
        assert_eq!(staged.files.len(), 1);
        assert_eq!(staged.files[0].path, "first.txt");
        assert!(staged.summary.is_empty());

        git(&unborn, &["config", "user.name", "Test"]);
        git(&unborn, &["config", "user.email", "test@example.com"]);
        std::fs::write(unborn.join("other.txt"), "alpha\n").unwrap();
        git(&unborn, &["add", "."]);
        git(&unborn, &["commit", "--quiet", "-m", "First"]);
        // Same-second, same-byte-length overwrite right after commit: stat-cache reuse must still re-hash it.
        std::fs::write(unborn.join("first.txt"), "world\n").unwrap();
        // Stage an unrelated edit in the user's index; selective draft must ignore it.
        std::fs::write(unborn.join("other.txt"), "omega\n").unwrap();
        git(&unborn, &["add", "other.txt"]);

        let selected = git_runs.draft(&unborn, Some(&["first.txt".to_owned()]), true, false).await.unwrap().unwrap();
        let paths: Vec<&str> = selected.files.iter().map(|file| file.path.as_str()).collect();
        assert_eq!(paths, ["first.txt"]);
        assert!(selected.summary.contains("first.txt"), "{}", selected.summary);
        assert!(selected.patch.is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn primary_url_handles_dotted_remote_names_last_value_wins_and_non_repositories() {
        let parsed = primary_remote_url(concat!(
            "global\0remote.origin.url\nhttps://global.example/a/b.git\0",
            "local\0remote.my.remote.url\nhttps://example.com/first/one.git\0",
            "local\0remote.my.remote.url\nhttps://example.com/first/two.git\0",
            "local\0remote.origin.url\nhttps://example.com/org/repo.git\0",
        ));
        assert_eq!(parsed, (true, Some("https://example.com/org/repo.git".to_owned())));
        assert_eq!(
            primary_remote_url("global\0remote.origin.url\nhttps://global.example/a/b.git\0"),
            (false, Some("https://global.example/a/b.git".to_owned())),
        );
        // Without `origin`, alphabetical remote order matches `git remote` even when `upstream` appears first.
        assert_eq!(
            primary_remote_url(concat!(
                "local\0remote.upstream.url\nhttps://example.com/org/upstream.git\0",
                "local\0remote.fork.url\nhttps://example.com/org/fork.git\0",
            )),
            (true, Some("https://example.com/org/fork.git".to_owned())),
        );

        let directory = TestDirectory::new();
        let plain = directory.beside("plain");
        let repo = directory.beside("repo");
        let multi = directory.beside("multi");
        std::fs::create_dir_all(&plain).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::create_dir_all(&multi).unwrap();
        let (plain, repo, multi) = (
            lithium_protocol::canonical(plain).unwrap(),
            lithium_protocol::canonical(repo).unwrap(),
            lithium_protocol::canonical(multi).unwrap(),
        );
        git(&repo, &["init", "--quiet", "--initial-branch=main"]);
        git(&repo, &["remote", "add", "my.dot.remote", "https://github.com/owner/dotted.git"]);
        git(&multi, &["init", "--quiet", "--initial-branch=main"]);
        git(&multi, &["remote", "add", "upstream", "https://github.com/owner/upstream.git"]);
        git(&multi, &["remote", "add", "fork", "https://github.com/owner/fork.git"]);

        let git_runs = Git::with_settings("/dev/null");
        assert_eq!(git_runs.primary_url(&plain).await, None);
        assert_eq!(git_runs.primary_url(&repo).await.as_deref(), Some("https://github.com/owner/dotted.git"));
        assert_eq!(git_runs.primary_remote(&multi).await.as_deref(), Some("fork"));
        assert_eq!(git_runs.primary_url(&multi).await.as_deref(), Some("https://github.com/owner/fork.git"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn branch_state_resolves_custom_default_branch_and_remote_branch_existence() {
        let directory = TestDirectory::new();
        let folder = directory.beside("custom-default");
        std::fs::create_dir_all(&folder).unwrap();
        let folder = lithium_protocol::canonical(folder).unwrap();
        git(&folder, &["init", "--quiet", "--initial-branch=develop"]);
        git(&folder, &["config", "user.name", "Test"]);
        git(&folder, &["config", "user.email", "test@example.com"]);
        std::fs::write(folder.join("a.txt"), "one\n").unwrap();
        git(&folder, &["add", "."]);
        git(&folder, &["commit", "--quiet", "-m", "Base"]);
        git(&folder, &["remote", "add", "origin", "https://github.com/owner/repo.git"]);
        git(&folder, &["update-ref", "refs/remotes/origin/develop", "HEAD"]);
        git(&folder, &["symbolic-ref", "refs/remotes/origin/HEAD", "refs/remotes/origin/develop"]);
        git(&folder, &["switch", "--quiet", "-c", "feature"]);
        std::fs::write(folder.join("a.txt"), "two\n").unwrap();
        git(&folder, &["commit", "--quiet", "-am", "Change"]);
        git(&folder, &["update-ref", "refs/remotes/origin/feature", "HEAD"]);

        let info = Git::with_settings("/dev/null").branch_state_info(&folder).await.unwrap();

        assert_eq!(info.default_branch.as_deref(), Some("develop"));
        assert_eq!(info.status.ahead_of_default, Some(1));
        assert_eq!(info.status.ahead, 1);
        assert!(info.remote_branch_exists);
        assert_eq!(info.head.as_deref(), Some(git(&folder, &["rev-parse", "HEAD"]).as_str()));
    }
}
