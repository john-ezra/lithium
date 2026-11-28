//! The `git` of a thread's Git actions, as T3 Code runs them: what a commit would hold, read in an index and object
//! store of the daemon's own so that reading it changes nothing of the repository; the commit itself, and a new
//! branch for one; and the push and the pull. Only [`Git::push`] and [`Git::pull`] reach a remote, as the user's own
//! Git, under his settings; every other `git` here reaches none, as the daemon's own reads do.

use super::{Git, PRINTED, Purpose, Ran, STATUS_PRINTED};
use crate::child::group::{Kept, Written};
use nullcode_protocol::{ChangedFile, GitStatus};
use std::ffi::OsStr;
use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

/// The most the daemon reads of a patch it hands the user's provider to write from, past which the rest is left out
/// and the patch says so, as T3 Code bounds what it reads of one.
const PATCH_PRINTED: usize = 1024 * 1024;

/// The most the daemon reads of what a program a Git action asks of prints, which is a list or a few lines.
const PROGRAM_PRINTED: usize = 1024 * 1024;

/// The names a repository's default branch is taken to have, the first that is there, where its primary remote records
/// none, as a repository made with `git init` and pushed, never cloned, does not.
pub(crate) const DEFAULT_BRANCHES: [&str; 2] = ["main", "master"];

/// What a draft of a commit holds: its files with the lines each gains and loses, Git's list of them with how each
/// changes, and its patch, which is read only when asked for.
pub(crate) struct Staged {
    pub(crate) files: Vec<ChangedFile>,
    pub(crate) summary: String,
    pub(crate) patch: String,
}

/// What a range of commits holds, for the user's provider to write a pull request from.
pub(crate) struct Range {
    pub(crate) commits: String,
    pub(crate) stat: String,
    pub(crate) patch: String,
}

/// What a push came to.
pub(crate) enum Pushed {
    /// The branch went to `upstream`, as `origin/feature`.
    Pushed { upstream: String },
    /// The upstream had every commit already.
    UpToDate,
}

/// What a pull came to: whether the branch moved, and the upstream it came from.
pub(crate) struct Pulled {
    pub(crate) moved: bool,
    pub(crate) branch: String,
    pub(crate) upstream: String,
}

impl Git {
    /// Where `folder` stands in Git for its Git actions, read from what the repository holds now. The error says, for
    /// the user, why Git cannot say.
    pub(crate) async fn action_status(&self, folder: &Path) -> Result<GitStatus, String> {
        let mut read = self.branch_state(folder).await?;
        read.files = self.draft(folder, None, false).await?.map(|staged| staged.files).unwrap_or_default();
        Ok(read)
    }

    /// Where the folder's branch stands, as [`Self::action_status`] says, but for what a commit would hold.
    pub(crate) async fn branch_state(&self, folder: &Path) -> Result<GitStatus, String> {
        let status = ["status", "--porcelain=v2", "--branch", "--untracked-files=no"];
        let status = self.run(folder, Purpose::Read, STATUS_PRINTED, status).await?;
        let status = status.succeeded("Git cannot say where the thread's folder stands")?;
        let mut read = GitStatus::default();
        for line in status.stdout.lines() {
            if let Some(head) = line.strip_prefix("# branch.head ") {
                read.branch = (head != "(detached)").then(|| head.to_owned());
            } else if let Some(upstream) = line.strip_prefix("# branch.upstream ") {
                read.upstream = Some(upstream.to_owned());
            } else if let Some(counts) = line.strip_prefix("# branch.ab ") {
                let mut counts = counts.split(' ').map(|count| count.trim_start_matches(['+', '-']).parse().ok());
                (read.ahead, read.behind) =
                    (counts.next().flatten().unwrap_or(0), counts.next().flatten().unwrap_or(0));
            }
        }
        let remote = self.primary_remote(folder).await;
        read.primary_remote = remote.is_some();
        let Some(branch) = read.branch.clone() else { return Ok(read) };
        let default = match &remote {
            Some(remote) => self.default_branch(folder, remote).await,
            None => None,
        };
        read.default_branch = match &default {
            Some(default) => branch == *default,
            None => DEFAULT_BRANCHES.contains(&branch.as_str()),
        };
        let against_base = match self.comparison_base(folder, &branch, remote.as_deref(), default.as_deref()).await {
            Some(base) => {
                let range = format!("{base}..HEAD");
                let ahead =
                    self.run(folder, Purpose::Read, PRINTED, ["rev-list", "--count", "--end-of-options", &range]);
                let ahead = ahead.await.ok().filter(|ran| ran.code == Some(0));
                ahead.and_then(|ran| ran.value().parse().ok()).unwrap_or(0)
            }
            None => 0,
        };
        // A branch with no upstream is ahead by what it has that its base has not, as T3 Code counts it.
        if read.upstream.is_none() {
            read.ahead = against_base;
        }
        read.ahead_of_default = Some(if read.default_branch { 0 } else { against_base });
        Ok(read)
    }

    /// What the branch `branch` is measured against, as T3 Code finds it: the first of the base recorded for it, the
    /// primary remote's default branch, as last fetched, and [`DEFAULT_BRANCHES`], that is another branch than
    /// `branch`, as the primary remote last had it where it has it and else as the repository has it; or `None` for
    /// none.
    async fn comparison_base(
        &self,
        folder: &Path,
        branch: &str,
        remote: Option<&str>,
        default: Option<&str>,
    ) -> Option<String> {
        let mut recorded = Vec::new();
        for key in ["t3-merge-base", "gh-merge-base"] {
            recorded.extend(self.setting(folder, &format!("branch.{branch}.{key}")).await);
        }
        let candidates = recorded.iter().map(String::as_str).chain(default).chain(DEFAULT_BRANCHES);
        for candidate in candidates.filter(|candidate| *candidate != branch) {
            let tracking = remote.map(|remote| format!("refs/remotes/{remote}/{candidate}"));
            for reference in tracking.into_iter().chain([format!("refs/heads/{candidate}")]) {
                if self.has(folder, &reference).await {
                    return Some(reference);
                }
            }
        }
        None
    }

    /// What a commit of `files`, or of everything, would hold now, staged in an index and object store of the daemon's
    /// own beside the repository's, with its patch where `patch` is asked for, or `None` where it would hold nothing.
    pub(crate) async fn draft(
        &self,
        folder: &Path,
        files: Option<&[String]>,
        patch: bool,
    ) -> Result<Option<Staged>, String> {
        let objects = ["rev-parse", "--path-format=absolute", "--git-path", "objects"];
        let objects = self.run(folder, Purpose::Read, PRINTED, objects).await?;
        let objects = objects.succeeded("Git cannot find the repository's objects")?.value().to_owned();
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
        let has_head = self.run(folder, Purpose::Read, PRINTED, ["rev-parse", "--verify", "--quiet", "HEAD"]).await?;
        let from = if has_head.code == Some(0) { vec!["read-tree", "HEAD"] } else { vec!["read-tree", "--empty"] };
        ran(self.output_given(folder, Purpose::Draft, PRINTED, from, &given).await?)
            .succeeded("Git cannot read the commit the folder is at")?;
        let mut adding = vec!["add", "-A", "--"];
        let specs = files.map(pathspecs).unwrap_or_default();
        match files {
            Some(_) => adding.extend(specs.iter().map(String::as_str)),
            None => adding.push(":/"),
        }
        ran(self.output_given(folder, Purpose::Draft, PRINTED, adding, &given).await?)
            .succeeded("Git cannot stage the changes")?;
        let counted = vec!["-c", "diff.relative=false", "diff", "--cached", "--numstat", "-z", "--no-renames"];
        let counted = ran(self.output_given(folder, Purpose::Draft, STATUS_PRINTED, counted, &given).await?)
            .succeeded("Git cannot count the changes")?;
        let files = numstat(&counted.stdout);
        if files.is_empty() {
            return Ok(None);
        }
        let summary = vec!["-c", "diff.relative=false", "diff", "--cached", "--name-status"];
        let summary = ran(self.output_given(folder, Purpose::Draft, STATUS_PRINTED, summary, &given).await?)
            .succeeded("Git cannot list the changes")?;
        let mut staged = Staged { files, summary: summary.value().to_owned(), patch: String::new() };
        if patch {
            let args = ["diff", "--no-color", "--no-ext-diff", "--no-textconv", "--cached", "--patch", "--minimal"];
            let args: Vec<&str> = ["-c", "diff.relative=false"].into_iter().chain(args).collect();
            staged.patch = cut(self.output_given(folder, Purpose::Draft, PATCH_PRINTED, args, &given).await?)?;
        }
        Ok(Some(staged))
    }

    /// Commits `files`, or everything, with `subject` and `body`, running the repository's hooks as the user's own
    /// `git commit` does, and says the commit's id, or `None` where there was nothing to commit.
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
        let head = self.run(folder, Purpose::Read, PRINTED, ["rev-parse", "HEAD"]).await?;
        Ok(Some(head.succeeded("Git cannot say which commit it made")?.value().to_owned()))
    }

    /// The unmerged files that still hold a merge's conflict markers, as T3 Code tells them: those in which Git reports
    /// both an opening and a closing marker, since a lone `=======` may be the file's own, as a heading's underline.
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
            // Git numbers the lines it reports as its filters give them, which a diff of the file from nothing prints;
            // it is read in full, as T3 Code reads it, so that a large resolved file can still be committed.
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

    /// Every local branch's name.
    pub(crate) async fn branch_names(&self, folder: &Path) -> Result<Vec<String>, String> {
        let branches = ["for-each-ref", "--format=%(refname:short)", "refs/heads/"];
        let branches = self.run(folder, Purpose::Read, super::BRANCHES_PRINTED, branches).await?;
        let branches = branches.succeeded("Git cannot list the repository's branches")?;
        Ok(branches.stdout.lines().map(str::to_owned).collect())
    }

    /// Makes the branch `name` at the commit the folder is at, and moves the folder to it, keeping what it holds.
    pub(crate) async fn switch_to_new(&self, folder: &Path, name: &str) -> Result<(), String> {
        let switching = ["switch", "--quiet", "-c", name];
        self.run(folder, Purpose::Act, PRINTED, switching).await?.succeeded("Git would not make the branch")?;
        Ok(())
    }

    /// The remote a branch with no upstream is pushed to: `origin` if there is one, and else the first remote.
    pub(crate) async fn primary_remote(&self, folder: &Path) -> Option<String> {
        let remotes = self.run(folder, Purpose::Read, PRINTED, ["remote"]).await.ok()?;
        let remotes: Vec<&str> = remotes.stdout.lines().filter(|remote| !remote.is_empty()).collect();
        let primary = if remotes.contains(&"origin") { Some("origin") } else { remotes.first().copied() };
        primary.map(str::to_owned)
    }

    /// The repository the folder is a clone of, as [`nullcode_protocol::ProjectRepository`] names it, from the address
    /// of its primary remote, if it has one that is not a path on this machine.
    pub(crate) async fn repository(&self, folder: &Path) -> Option<String> {
        let remote = self.primary_remote(folder).await?;
        repository_of(&self.setting(folder, &format!("remote.{remote}.url")).await?)
    }

    /// The default branch of `remote`, as its `HEAD` was last fetched, if Git knows it.
    pub(crate) async fn default_branch(&self, folder: &Path, remote: &str) -> Option<String> {
        let head = format!("refs/remotes/{remote}/HEAD");
        let head = ["rev-parse", "--verify", "--quiet", "--symbolic-full-name", &head];
        let head = self.run(folder, Purpose::Read, PRINTED, head).await.ok().filter(|ran| ran.code == Some(0))?;
        head.value().strip_prefix(&format!("refs/remotes/{remote}/")).map(str::to_owned)
    }

    /// Whether `reference` names a commit the repository has.
    pub(crate) async fn has(&self, folder: &Path, reference: &str) -> bool {
        let at = format!("{reference}^{{commit}}");
        let at =
            self.run(folder, Purpose::Read, PRINTED, ["rev-parse", "--verify", "--quiet", "--end-of-options", &at]);
        at.await.is_ok_and(|ran| ran.code == Some(0))
    }

    /// The setting `key`, if the repository or the user sets it.
    pub(crate) async fn setting(&self, folder: &Path, key: &str) -> Option<String> {
        let set = self.run(folder, Purpose::Read, PRINTED, ["config", "--get", key]).await.ok()?;
        (set.code == Some(0)).then(|| set.value().to_owned()).filter(|value| !value.is_empty())
    }

    /// The subjects of the last twenty commits but merges, newest first, which show the repository's style.
    pub(crate) async fn recent_subjects(&self, folder: &Path) -> Vec<String> {
        let log = ["log", "-n", "20", "--no-merges", "--no-show-signature", "--pretty=format:%s"];
        let log = self.run(folder, Purpose::Read, PRINTED, log).await;
        let lines = log.ok().filter(|ran| ran.code == Some(0)).map(|ran| ran.stdout).unwrap_or_default();
        lines.lines().map(str::trim).filter(|line| !line.is_empty()).map(str::to_owned).collect()
    }

    /// The top folder of the repository `folder` is in.
    pub(crate) async fn top(&self, folder: &Path) -> Option<PathBuf> {
        let top = self.run(folder, Purpose::Read, PRINTED, ["rev-parse", "--show-toplevel"]).await.ok()?;
        (top.code == Some(0)).then(|| PathBuf::from(top.value()))
    }

    /// What the commits from `base` to the folder's commit hold.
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

    /// Pushes the folder's branch, `branch`, as T3 Code does: to its upstream where that is a branch of the same
    /// name, and otherwise to the primary remote, or the upstream's, under its own name, which then becomes its
    /// upstream, keeping the branch it tracked before as its base for a pull request, under the setting `gh` reads one
    /// from; or says the remote has every commit already.
    pub(crate) async fn push(&self, folder: &Path, branch: &str) -> Result<Pushed, String> {
        let status = self.branch_state(folder).await?;
        let remote = self.setting(folder, &format!("branch.{branch}.remote")).await;
        let merge = self.setting(folder, &format!("branch.{branch}.merge")).await;
        let merge = merge.as_deref().and_then(|merge| merge.strip_prefix("refs/heads/")).map(str::to_owned);
        let (remote, target, base) = match (status.upstream.is_some(), remote, merge) {
            (true, Some(remote), Some(merge)) if remote != "." && branch == merge => {
                if status.ahead == 0 && status.behind == 0 && self.pushes_only_to_fetch_url(folder, &remote).await {
                    return Ok(Pushed::UpToDate);
                }
                (remote, merge, None)
            }
            (_, remote, merge) => {
                let Some(primary) = self.primary_remote(folder).await else {
                    return Err("Cannot push because no git remote is configured for this repository.".to_owned());
                };
                let base = merge.filter(|merge| branch != merge || remote.as_deref() == Some("."));
                let remote = remote.filter(|remote| remote != ".").unwrap_or(primary);
                if self.contains_head(folder, &format!("refs/remotes/{remote}/{branch}")).await
                    && self.pushes_only_to_fetch_url(folder, &remote).await
                {
                    return Ok(Pushed::UpToDate);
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
        Ok(Pushed::Pushed { upstream: format!("{remote}/{target}") })
    }

    /// Whether a push to `remote` goes only to the place it is fetched from, which a branch fetched from it can only
    /// then say has every commit already: a fetch reads the remote's first URL, where a push writes to each of its push
    /// URLs, or else to each of its URLs.
    async fn pushes_only_to_fetch_url(&self, folder: &Path, remote: &str) -> bool {
        let fetched = self.run(folder, Purpose::Read, PRINTED, ["remote", "get-url", "--", remote]).await;
        let pushed = self.run(folder, Purpose::Read, PRINTED, ["remote", "get-url", "--push", "--all", "--", remote]);
        let (Ok(fetched), Ok(pushed)) = (fetched, pushed.await) else { return false };
        // Compared as printed, so that a URL keeps any space in it, and a fetch URL of more than one line is refused.
        let one_line = fetched.stdout.strip_suffix('\n').is_some_and(|url| !url.contains('\n'));
        fetched.code == Some(0) && pushed.code == Some(0) && one_line && pushed.stdout == fetched.stdout
    }

    /// Whether `reference` names a commit that has the folder's.
    async fn contains_head(&self, folder: &Path, reference: &str) -> bool {
        if !self.has(folder, reference).await {
            return false;
        }
        let contains = ["merge-base", "--is-ancestor", "HEAD", reference];
        self.run(folder, Purpose::Read, PRINTED, contains).await.is_ok_and(|ran| ran.code == Some(0))
    }

    /// Fast-forwards the folder's branch to its upstream, as `git pull --ff-only` does.
    pub(crate) async fn pull(&self, folder: &Path) -> Result<Pulled, String> {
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
        Ok(Pulled { moved: before != after, branch, upstream })
    }
}

impl Git {
    /// Runs `program`, a program of the user's own that a Git action asks of, as `gh` or `codex`, found on the daemon's
    /// `PATH`, in `folder`, in the daemon's environment as `git` is, but for the variables that name another
    /// repository, with `given` besides, with `input` on its standard input, or nothing, in a session of its own among
    /// those the daemon ends as it stops, until it ends or `limit` has passed, keeping the first [`PROGRAM_PRINTED`]
    /// bytes of what it prints and the end of what it says. The error says, for the user, why it could not run or was ended.
    pub(crate) async fn program(
        &self,
        program: &'static str,
        folder: &Path,
        args: impl IntoIterator<Item = impl AsRef<OsStr>>,
        input: Option<std::fs::File>,
        given: &[(&str, &OsStr)],
        limit: Duration,
    ) -> Result<Written, String> {
        self.program_keeping(program, folder, args, input, given, limit, PROGRAM_PRINTED).await
    }

    /// Runs `program` as [`Self::program`] does, keeping the first `kept` bytes of what it prints.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn program_keeping(
        &self,
        program: &'static str,
        folder: &Path,
        args: impl IntoIterator<Item = impl AsRef<OsStr>>,
        input: Option<std::fs::File>,
        given: &[(&str, &OsStr)],
        limit: Duration,
        kept: usize,
    ) -> Result<Written, String> {
        let mut command = tokio::process::Command::new(program);
        if let Some(environment) = &self.environment {
            command.env_clear().envs(environment.iter().map(|(name, value)| (name, value)));
        }
        command.current_dir(folder).args(args);
        for variable in super::REPOSITORY_VARIABLES.iter().chain(&[super::ASKS_WITH]) {
            command.env_remove(variable);
        }
        command.envs(super::ENVIRONMENT).envs(given.iter().copied());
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
        let written = started.output_when(limit, Kept { stdout: kept, stderr: super::SAID }).await;
        if ended.load(Ordering::Relaxed) {
            return Err(format!("{program} did not finish within {seconds} seconds, so the daemon ended it"));
        }
        written.map_err(|error| format!("{program} cannot be run: {error}"))
    }
}

/// `files`, paths from the top of the repository, each as a pathspec Git takes as written, from the top.
fn pathspecs(files: &[String]) -> Vec<String> {
    files.iter().map(|file| format!(":(top,literal){file}")).collect()
}

/// What `git diff --numstat -z` lists: each file, and the lines it adds and takes away, which a binary file shows as
/// `-`, counted as none.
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

/// The repository a remote's address `url` names, as `host/path` in lowercase: from `scheme://user@host/path`, or
/// Git's `user@host:path`, without the user, a trailing `.git`, or slashes at either end. An address that is a path on
/// this machine names none, as one such path names unrelated repositories on two machines.
fn repository_of(url: &str) -> Option<String> {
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

/// A finished `git`, read as [`Git::run`] reads one, though it printed more than was kept.
pub(super) fn ran(written: Written) -> Ran {
    let text = |bytes: Vec<u8>| String::from_utf8_lossy(&bytes).into_owned();
    Ran { code: written.status.code(), stdout: text(written.stdout), stderr: text(written.stderr) }
}

/// What a `git` that reads printed, with a mark where the daemon stopped reading it.
fn cut(written: Written) -> Result<String, String> {
    let was_cut = written.cut;
    let read = ran(written);
    if !was_cut {
        return Ok(read.succeeded("Git cannot read the changes")?.stdout);
    }
    Ok(format!("{}\n\n[truncated]", read.stdout))
}

/// A folder of the daemon's own, private to the user, which goes when this is dropped.
pub(crate) struct Scratch(pub(crate) PathBuf);

impl Scratch {
    pub(crate) fn new() -> io::Result<Self> {
        static MADE: AtomicU64 = AtomicU64::new(0);
        loop {
            let made = MADE.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!("nullcode-{}-{made}", std::process::id()));
            match std::fs::DirBuilder::new().mode(0o700).create(&path) {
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

    /// Committing everything in the middle of a merge whose conflicts are unresolved records nothing and leaves the
    /// conflicts as they were, where staging the files would take their markers as the resolution.
    #[tokio::test(flavor = "multi_thread")]
    async fn committing_everything_refuses_a_merge_whose_conflicts_still_hold_their_markers() {
        let directory = TestDirectory::new();
        let folder = directory.beside("merging");
        std::fs::create_dir_all(&folder).unwrap();
        let folder = std::fs::canonicalize(folder).unwrap();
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

    /// A pushed branch a commit ahead of `main` has that commit to put in a pull request in a repository made with
    /// `git init` and pushed, whose remote records no default branch, as T3 Code counts it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_pushed_branch_counts_its_commits_ahead_of_main_where_the_remote_names_no_default_branch() {
        let directory = TestDirectory::new();
        let root = directory.beside("pushed");
        std::fs::create_dir_all(root.join("folder")).unwrap();
        let root = std::fs::canonicalize(root).unwrap();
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
}
