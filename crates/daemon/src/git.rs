//! Every `git` runs with its arguments as a list, never through a shell. What `git` prints is content and never goes to
//! the daemon's log. A `git` the daemon runs unasked reaches no remote, but for the fetch of a branch's upstream;
//! [`Purpose::reaches`] draws that line.

pub(crate) mod actions;
mod branches;
pub(crate) mod checkout;
mod checkpoint;
mod copies;
pub(crate) use copies::PACK_LIMIT;
pub(crate) mod diff;
mod placeholder;
pub(crate) mod private_files;
mod upstream;

use crate::child::group::{CapturedOutput, Groups, OutputLimits};
use crate::store::Worktree;
use lithium_protocol::{ArchiveWorktree, Head, UncommittedCounts};
use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::process::Command;
use tokio::sync::watch;
use tokio::time::Instant;

/// No slash: a branch named `lithium` would block every `lithium/<number>`.
const BRANCHES: &str = "lithium-";

const FOLDER_NAME_LIMIT: usize = 64;

/// Removed from every `git`'s environment, so the repository is always the thread's folder's, even when the daemon was
/// started inside a Git hook.
const REPOSITORY_VARIABLES: [&str; 6] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
];

/// Removed from every `git`'s environment: an `ssh` before OpenSSH 8.4 runs it whatever `SSH_ASKPASS_REQUIRE` says, and
/// a program Git starts may run it itself.
const ASKS_WITH: &str = "SSH_ASKPASS";

/// On the command line, where they outrank every settings file and the environment, and reach every `git` a hook
/// starts. Tests pass them too, so nothing a test starts outlives it.
pub const SETTINGS: [&str; 3] = [
    // Would go on watching the worktree after `git` ends.
    "core.fsmonitor=false",
    // Git runs these by itself after some commands, in the background.
    "maintenance.auto=false",
    "gc.auto=0",
];

/// A client following hundreds of threads would otherwise start hundreds of `git` at once, past the descriptors the
/// daemon may open.
const READS_AT_ONCE: usize = 4;

const READ_LIMIT: Duration = Duration::from_secs(5);

const MAKING_LIMIT: Duration = Duration::from_secs(10 * 60);

const PRINTED: usize = 64 * 1024;

/// Some ten times the list of twenty-five thousand branches, which is a megabyte and a half.
const BRANCHES_PRINTED: usize = 16 * 1024 * 1024;

/// Some hundred thousand paths; a folder Git does not track lists as one.
const STATUS_PRINTED: usize = 16 * 1024 * 1024;

const REMOVAL_LIMIT: Duration = Duration::from_secs(5 * 60);

/// A commit's hooks may run a project's whole checks.
const ACTION_LIMIT: Duration = Duration::from_secs(10 * 60);

const SAID: usize = 64 * 1024;

const NAMED: &str = "a git the daemon ran";

/// So that no `git` waits on an answer no one is there to give. A credential helper or an agent holding the user's keys
/// still answers.
const ENVIRONMENT: [(&str, &str); 4] = [
    ("GIT_TERMINAL_PROMPT", "0"),
    // Empty outranks `core.askPass`, which would otherwise open a prompt on a machine no one is at.
    ("GIT_ASKPASS", ""),
    // Honored by `ssh` since OpenSSH 8.4.
    ("SSH_ASKPASS_REQUIRE", "never"),
    // Untranslated, because the daemon matches some of Git's words, as [`refused`] does its marks. Only the language of
    // messages, never how text is read.
    ("LANGUAGE", "C"),
];

const REACHES_NOTHING: [(&str, &str); 2] = [
    // An empty allow-list outranks every setting: no transport, so no remote, no `ssh`, and no credential helper.
    ("GIT_ALLOW_PROTOCOL", ""),
    // Git since 2.45 then starts no fetch at all; an older Git starts one that `GIT_ALLOW_PROTOCOL` refuses.
    ("GIT_NO_LAZY_FETCH", "1"),
];

#[derive(Clone, Copy, Debug)]
enum Purpose {
    Read,
    Find,
    Make,
    Undo,
    Compare(diff::Deadline),
    Remove,
    Draft,
    Act,
    Checkpoint(diff::Deadline),
    /// No time limit: ending a checkout part way would leave the folder half updated.
    Reach,
    Refresh,
}

impl Purpose {
    /// Only what the user asked for, and the fetch of a branch's upstream, may reach a remote; every other `git` must
    /// reach none.
    fn reaches(self) -> bool {
        matches!(self, Self::Find | Self::Make | Self::Reach | Self::Refresh)
    }
}

#[derive(Clone)]
pub struct Git {
    /// In place of the daemon's environment; `None` inherits it.
    environment: Option<Vec<(OsString, OsString)>>,
    /// Keyed by Git directory, and held while a branch is named or made, so that no two take one name.
    making: Arc<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>>,
    groups: Groups,
    undoing: Groups,
    starts: Arc<watch::Sender<usize>>,
    reading: Arc<tokio::sync::Semaphore>,
    read_limit: Duration,
    diff_limit: Duration,
    refreshes: Arc<upstream::Refreshes>,
}

impl Default for Git {
    fn default() -> Self {
        Self {
            environment: None,
            making: Arc::default(),
            groups: Groups::default(),
            undoing: Groups::default(),
            starts: Arc::default(),
            reading: Arc::new(tokio::sync::Semaphore::new(READS_AT_ONCE)),
            read_limit: READ_LIMIT,
            diff_limit: diff::DIFF_LIMIT,
            refreshes: Arc::default(),
        }
    }
}

pub(crate) struct InFlightStart(Arc<watch::Sender<usize>>);

impl Worktree {
    /// Git wrote the link before the daemon created the thread. Moving an older checkout here rewrites the
    /// link, but can preserve its creation time. A branch name alone cannot identify it after a rename.
    pub(crate) fn original_checkout(&self, made: Option<u64>) -> bool {
        let Some(made) = made else { return false };
        let Ok(link) = Path::new(&self.path).join(".git").symlink_metadata() else { return false };
        let Ok(written) = link.modified() else { return false };
        link.is_file()
            && written.duration_since(std::time::UNIX_EPOCH).is_ok_and(|age| age.as_millis() <= u128::from(made))
    }
}

/// Git can remove an entire ignored directory, even a second checkout with uncommitted work.
/// Look only at directory entries, without following symlinks or opening the files.
fn nested_checkout(root: &Path) -> io::Result<bool> {
    let mut folders = vec![root.to_owned()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder)? {
            let entry = entry?;
            if entry.file_name() == ".git" {
                if folder != root {
                    return Ok(true);
                }
            } else if entry.file_type()?.is_dir() {
                folders.push(entry.path());
            }
        }
    }
    Ok(false)
}

impl CreatedWorktree {
    pub(crate) fn commit(&self) -> &str {
        &self.made.commit
    }
}

impl InFlightStart {
    fn new(starts: &Arc<watch::Sender<usize>>) -> Self {
        starts.send_modify(|starts| *starts += 1);
        Self(starts.clone())
    }
}

impl Drop for InFlightStart {
    fn drop(&mut self) {
        self.0.send_modify(|starts| *starts -= 1);
    }
}

pub(crate) struct CreatedWorktree {
    /// May be below the worktree's top, where the folder the thread started in is below its repository's.
    pub folder: String,
    pub worktree: Worktree,
    made: WorktreeRollback,
    /// Held until the start is done with the worktree.
    _starting: InFlightStart,
}

/// All a failed start may take away: a folder and a branch that did not exist before it.
struct WorktreeRollback {
    /// The Git directory all its worktrees share.
    repository: PathBuf,
    directory: PathBuf,
    branch: String,
    commit: String,
}

struct Found {
    /// The Git directory all its worktrees share.
    repository: String,
    /// Below the repository's top, without a slash at either end; empty at the top.
    prefix: String,
    commit: String,
}

pub(crate) enum WorkTree {
    /// The work tree's top.
    Inside(String),
    Outside,
    /// In a repository, by the `.git` in the folder or above it, that no Git is installed to read.
    Unread,
    /// Git could not be run to its end, so nothing is known.
    Unsaid,
}

const NOT_INSTALLED: &str = "git is not installed, or not on the daemon's PATH";

struct CommandOutput {
    /// None when a signal ended it.
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

impl Git {
    pub fn installed() -> Self {
        Self::default()
    }

    pub fn with_settings(file: impl Into<PathBuf>) -> Self {
        let file = file.into().into_os_string();
        let mut environment = vec![("GIT_CONFIG_GLOBAL".into(), file.clone()), ("GIT_CONFIG_SYSTEM".into(), file)];
        // A system's Git may keep a settings file of its own beside the one `GIT_CONFIG_SYSTEM` names, as Apple's does,
        // naming a credential helper.
        environment.push(("GIT_CONFIG_NOSYSTEM".into(), "1".into()));
        // Nothing starts on Windows without `SystemRoot`.
        environment
            .extend(["PATH", "SystemRoot"].into_iter().filter_map(|name| Some((name.into(), std::env::var_os(name)?))));
        Self { environment: Some(environment), ..Self::default() }
    }

    /// For tests of what reads and diffs do: limits short enough for the user to wait out are short enough to fail a
    /// test on a slow machine alone.
    pub fn with_limit(self, limit: Duration) -> Self {
        Self { read_limit: limit, diff_limit: limit, ..self }
    }

    #[cfg(test)]
    pub(crate) fn with_variables(mut self, variables: &[(&str, &OsStr)]) -> Self {
        let environment = self.environment.as_mut().expect("only a test's git, with an environment of its own");
        environment.extend(variables.iter().map(|(name, value)| (name.into(), value.into())));
        self
    }

    pub async fn stop(&self) {
        self.groups.stop().await;
        let _ = self.starts.subscribe().wait_for(|starts| *starts == 0).await;
        self.undoing.stop().await;
    }

    pub fn kill_now(&self) {
        self.groups.kill_all();
        self.undoing.kill_all();
    }

    pub(crate) async fn head(&self, folder: &Path) -> Option<Head> {
        let _reading = self.reading.acquire().await.expect("the reads are never closed");
        let on = self.run(folder, Purpose::Read, PRINTED, ["symbolic-ref", "--quiet", "--short", "HEAD"]).await.ok()?;
        match on.code {
            Some(0) => Some(Head::Branch(on.value().to_owned())),
            // `symbolic-ref --quiet` exits 1 for a detached `HEAD`.
            Some(1) => {
                let at = self.run(folder, Purpose::Read, PRINTED, ["rev-parse", "--short", "HEAD"]).await.ok()?;
                (at.code == Some(0)).then(|| Head::Detached(at.value().to_owned()))
            }
            _ => None,
        }
    }

    pub(crate) async fn commit(&self, folder: &Path) -> Option<String> {
        let _reading = self.reading.acquire().await.expect("the reads are never closed");
        let at = ["rev-parse", "--verify", "--quiet", "HEAD^{commit}"];
        let at = self.run(folder, Purpose::Read, PRINTED, at).await.ok()?;
        (at.code == Some(0)).then(|| at.value().to_owned())
    }

    pub(crate) async fn work_tree(&self, folder: &Path) -> WorkTree {
        let _reading = self.reading.acquire().await.expect("the reads are never closed");
        let asked = ["rev-parse", "--is-inside-work-tree", "--show-toplevel"];
        match self.run(folder, Purpose::Read, PRINTED, asked).await {
            Ok(said) if said.code != Some(0) => WorkTree::Outside,
            Ok(said) => match said.stdout.split_once('\n') {
                Some(("true", top)) => WorkTree::Inside(top.strip_suffix('\n').unwrap_or(top).to_owned()),
                _ => WorkTree::Outside,
            },
            // A repository that no Git is there to read is not a folder outside one.
            Err(why) if [NOT_INSTALLED, placeholder::NOT_INSTALLED].contains(&why.as_str()) => {
                if in_repository(folder) { WorkTree::Unread } else { WorkTree::Outside }
            }
            Err(_) => WorkTree::Unsaid,
        }
    }

    /// Reject nested worktrees of unrelated repositories outside the project.
    pub(crate) fn source_checkout(&self, root: &Path, folder: &Path) -> Result<bool, String> {
        let marker = folder.join(".git");
        let meta = marker.symlink_metadata().map_err(|e| e.to_string())?;
        let unavailable = || format!("Git could not verify the checkout in {}.", folder.display());
        if meta.is_dir() {
            return Ok(self.recorded_top(folder).ok_or_else(unavailable)? == folder);
        }
        if !meta.is_file() {
            return Ok(false);
        }
        if let Some(reason) = self.only_placeholder(root, Purpose::Read) {
            return Err(reason.to_owned());
        }
        let resolve = |path: &Path| -> Result<Option<PathBuf>, String> {
            let args = [OsStr::new("rev-parse"), OsStr::new("--resolve-git-dir"), path.as_os_str()];
            let output = self.command(root, Purpose::Read, args).as_std_mut().output().map_err(|_| unavailable())?;
            if !output.status.success() {
                return Ok(None);
            }
            let path = String::from_utf8(output.stdout).map_err(|_| unavailable())?;
            Ok(lithium_protocol::canonical(path.strip_suffix('\n').ok_or_else(unavailable)?).ok())
        };
        let Some(directory) = resolve(&marker)? else { return Ok(false) };
        if folder != root
            && !directory.starts_with(root)
            && !resolve(&root.join(".git"))?.is_some_and(|metadata| directory.starts_with(metadata.join("modules")))
        {
            return Ok(false);
        }
        // A submodule records core.worktree. A linked worktree records the path to its own
        // .git file. A copied pointer must not grant access to either checkout.
        Ok(self.recorded_top(&directory).as_deref() == Some(folder)
            || std::fs::read_to_string(directory.join("gitdir"))
                .and_then(|back| lithium_protocol::canonical(directory.join(back.trim_end_matches('\n'))))
                .is_ok_and(|back| back == marker))
    }

    /// A snapshot cannot treat a failed or truncated listing as permission to send ignored files.
    /// Called on a blocking thread while walking the directory.
    pub(crate) fn source_files(&self, folder: &Path) -> Result<Option<Vec<(String, bool)>>, String> {
        if !in_repository(folder) {
            return Ok(None);
        }
        if let Some(reason) = self.only_placeholder(folder, Purpose::Read) {
            return Err(reason.to_owned());
        }
        let args = ["ls-files", "-t", "-z", "--cached", "--others", "--exclude-standard"];
        let listing = self.command(folder, Purpose::Read, args).as_std_mut().output().map_err(|e| e.to_string())?;
        if !listing.status.success() {
            return Err(format!("Git could not check ignored files in {}.", folder.display()));
        }
        let names = String::from_utf8(listing.stdout).map_err(|_| "A file name is not valid UTF-8.")?;
        let paths = names.split_terminator('\0').map(|record| {
            let (tag, path) = record.split_once(' ').ok_or("Git returned an incomplete file listing.")?;
            Ok::<_, String>((path.to_owned(), tag != "?"))
        });
        Ok(Some(paths.collect::<Result<_, _>>()?))
    }

    pub(crate) async fn unignored(&self, folder: &Path, most: usize) -> Option<Vec<String>> {
        let _reading = self.reading.acquire().await.expect("the reads are never closed");
        let listing = ["ls-files", "-z", "--cached", "--others", "--exclude-standard"];
        let listed = self.output(folder, Purpose::Read, most, listing).await.ok()?;
        if !listed.cut && !listed.status.success() {
            return None;
        }
        let listed = String::from_utf8_lossy(&listed.stdout);
        // A listing cut short ends in part of a path.
        let whole =
            if listed.ends_with('\0') { &listed[..] } else { listed.rsplit_once('\0').map_or("", |(whole, _)| whole) };
        Some(whole.split('\0').filter(|path| !path.is_empty()).map(str::to_owned).collect())
    }

    pub(crate) async fn make_worktree(
        &self,
        folder: &Path,
        branch: Option<&str>,
        base: Option<&str>,
        worktrees: &Path,
        reserved: &[PathBuf],
    ) -> Result<CreatedWorktree, String> {
        let starting = InFlightStart::new(&self.starts);
        // Else read as an option; Git refuses every other name it would not give a branch.
        if branch.into_iter().chain(base).any(|name| name.starts_with('-')) {
            return Err("a branch's name cannot start with -".to_owned());
        }
        let Found { repository, prefix, commit } = self.find(folder, base).await?;
        let making = self.making_of(&repository);
        let _making = making.lock().await;
        let branch = match branch {
            Some(branch) => branch.to_owned(),
            None => {
                let branches = ["for-each-ref", "--format=%(refname)", "refs/heads/"];
                let branches = self.run(folder, Purpose::Find, BRANCHES_PRINTED, branches).await?;
                let branches = branches.succeeded("Git cannot list the repository's branches")?;
                // A branch's name holds no line break, which Git refuses in one.
                let branches: Vec<&str> =
                    branches.stdout.lines().filter_map(|line| line.strip_prefix("refs/heads/")).collect();
                unused_branch(&branches)
            }
        };

        let directory = unused_folder(
            worktrees,
            &folder_name(&repository_name(&repository), "repository"),
            &folder_name(&branch, "worktree"),
            reserved,
        )?;
        let Some(path) = directory.to_str().map(str::to_owned) else {
            return Err("the folder the daemon makes worktrees in has a name that is not UTF-8".to_owned());
        };
        let made = WorktreeRollback { repository: PathBuf::from(&repository), directory, branch, commit };
        let worktree = Worktree { path, branch: made.branch.clone(), repository };
        let working = if prefix.is_empty() {
            made.directory.clone()
        } else {
            made.directory.join(&prefix).components().collect()
        };
        let branched = ["branch", made.branch.as_str(), made.commit.as_str()];
        self.run(folder, Purpose::Make, PRINTED, branched).await?.succeeded("Git would not make the branch")?;
        if let Some(base) = base {
            self.track_remote(folder, &made.branch, base).await;
        }
        let added = ["worktree", "add", "--quiet", worktree.path.as_str(), worktree.branch.as_str()];
        let added = self.run(folder, Purpose::Make, PRINTED, added).await;
        if let Err(refused) = added.and_then(|added| added.succeeded("Git would not make the worktree")) {
            return Err(self.take_away(&made, refused).await);
        }
        let folder =
            working.to_str().expect("a folder in a UTF-8 folder, named in UTF-8, is named in UTF-8").to_owned();
        Ok(CreatedWorktree { folder, worktree, made, _starting: starting })
    }

    pub(crate) async fn rename_branch(&self, folder: &Path, old: &str, wanted: &str) -> Result<String, String> {
        if old == wanted {
            return Ok(wanted.to_owned());
        }
        let repository = ["rev-parse", "--path-format=absolute", "--git-common-dir"];
        let repository = self.run(folder, Purpose::Read, PRINTED, repository).await?;
        let repository = repository.succeeded("Git cannot find the folder's repository")?.value().to_owned();
        let making = self.making_of(&repository);
        let _making = making.lock().await;
        let branches = ["for-each-ref", "--format=%(refname:strip=2)", "refs/heads/"];
        let branches = self.run(folder, Purpose::Read, BRANCHES_PRINTED, branches).await?;
        let branches = branches.succeeded("Git cannot list the repository's branches")?;
        let branches: Vec<&str> = branches.stdout.lines().filter(|line| !line.is_empty()).collect();
        let Some(target) = available_branch(wanted, &branches) else {
            return Err(format!("Could not find an available branch name for '{wanted}'."));
        };
        let renaming = ["branch", "-m", "--", old, target.as_str()];
        self.run(folder, Purpose::Act, PRINTED, renaming).await?.succeeded("git branch rename failed")?;
        Ok(target)
    }

    pub(crate) async fn uncommitted(&self, worktree: &Path) -> Option<UncommittedCounts> {
        let _reading = self.reading.acquire().await.expect("the reads are never closed");
        let args = ["status", "--porcelain", "--untracked-files=normal", "--ignore-submodules=none"];
        let status = self.run(worktree, Purpose::Read, STATUS_PRINTED, args).await.ok()?;
        // Git can warn about an unreadable folder and still exit successfully.
        if status.code != Some(0) || (!status.stderr.is_empty() && status.stdout.is_empty()) {
            return None;
        }
        // A path per line, quoted where its name holds a line break, and one Git does not track marked `??`.
        let (untracked, changed): (Vec<&str>, Vec<&str>) =
            status.stdout.lines().partition(|line| line.starts_with("??"));
        Some(UncommittedCounts { changed: changed.len() as u64, untracked: untracked.len() as u64 })
    }

    #[cfg(unix)]
    pub(crate) async fn uncommitted_files(&self, folder: &Path) -> Option<usize> {
        let status = ["status", "--porcelain", "--untracked-files=all"];
        let status = self.run(folder, Purpose::Read, STATUS_PRINTED, status).await.ok()?;
        (status.code == Some(0)).then(|| status.stdout.lines().count())
    }

    pub(crate) async fn remove_on_archive(&self, worktree: &Worktree, made: Option<u64>) -> ArchiveWorktree {
        let path = Path::new(&worktree.path);
        if !worktree.original_checkout(made) {
            return ArchiveWorktree::Unverified;
        }
        let repository = self.repository_of(worktree).await;
        let Some(registration) = self.worktree_registration(path).await else { return ArchiveWorktree::Unverified };
        if registration.parent() != Some(&repository.join("worktrees")) {
            return ArchiveWorktree::Unverified;
        }
        match self.head(path).await {
            Some(Head::Detached(_)) => return ArchiveWorktree::NoBranch,
            Some(Head::Branch(_)) if self.commit(path).await.is_some() => {}
            _ => return ArchiveWorktree::Unverified,
        }
        match self.uncommitted(path).await {
            None => return ArchiveWorktree::Unverified,
            Some(counts) if counts != UncommittedCounts::default() => return ArchiveWorktree::Uncommitted,
            Some(_) => {}
        }
        if let Err(why) = self.check_archive_files(path).await {
            return why;
        }
        // Git checks again at removal. Even without --force it otherwise honors status.showUntrackedFiles=no.
        let args = ["-c", "status.showUntrackedFiles=normal", "worktree", "remove", "--", &worktree.path];
        match self.run(&repository, Purpose::Remove, PRINTED, args).await {
            Ok(removed) if removed.code == Some(0) => ArchiveWorktree::Removed,
            _ => ArchiveWorktree::GitRefused,
        }
    }

    async fn check_archive_files(&self, path: &Path) -> Result<(), ArchiveWorktree> {
        let _reading = self.reading.acquire().await.expect("the reads are never closed");
        // Both status and an unforced removal trust assume-unchanged and skip-worktree. Only H denotes
        // an ordinary tracked file with neither flag. A nul keeps a name with a newline in one entry.
        let index = self.run(path, Purpose::Read, STATUS_PRINTED, ["ls-files", "-v", "-z"]).await;
        let index = index.map_err(|_| ArchiveWorktree::Unverified)?;
        if index.code != Some(0) || !index.stderr.is_empty() {
            return Err(ArchiveWorktree::Unverified);
        }
        if index.stdout.split_terminator('\0').any(|entry| !entry.starts_with("H ")) {
            return Err(ArchiveWorktree::UncheckedFiles);
        }
        let root = path.to_owned();
        match tokio::task::spawn_blocking(move || nested_checkout(&root)).await {
            Ok(Ok(false)) => Ok(()),
            Ok(Ok(true)) => Err(ArchiveWorktree::NestedCheckout),
            _ => Err(ArchiveWorktree::Unverified),
        }
    }

    async fn remove_checkout(&self, repository: &Path, path: &str) -> Result<CommandOutput, String> {
        self.run(repository, Purpose::Remove, PRINTED, ["worktree", "remove", "--force", "--", path]).await
    }

    /// Uninstall has no authority to prune any other worktree's record if this one is gone.
    #[cfg(unix)]
    pub(crate) async fn remove_linked_checkout(&self, path: &Path) -> Result<(), String> {
        let name = path.to_str().ok_or("the worktree's path is not UTF-8")?;
        let removed = self.remove_checkout(path, name).await?;
        if removed.code == Some(0) { Ok(()) } else { Err("Git would not remove the worktree".to_owned()) }
    }

    /// Git keeps a repository and each of its worktrees by the other's absolute path, so a repository that has moved
    /// has lost them, and they it. Asked in the moved repository, at `folder` or above it, Git links them again, and
    /// changes nothing where no link is broken.
    pub(crate) async fn repair_worktrees(&self, folder: &Path) -> Result<(), String> {
        let repaired = self.run(folder, Purpose::Act, PRINTED, ["worktree", "repair"]).await?;
        repaired.succeeded("Git would not repair the repository's worktrees").map(drop)
    }

    /// Where the worktree's repository is: as recorded when it was made or, once that has moved, as Git says in the
    /// worktree.
    async fn repository_of(&self, worktree: &Worktree) -> PathBuf {
        let recorded = PathBuf::from(&worktree.repository);
        if recorded.is_dir() {
            return recorded;
        }
        let asked = ["rev-parse", "--path-format=absolute", "--git-common-dir"];
        match self.run(Path::new(&worktree.path), Purpose::Read, PRINTED, asked).await {
            Ok(said) if said.code == Some(0) && Path::new(said.value()).is_absolute() => PathBuf::from(said.value()),
            _ => recorded,
        }
    }

    pub(crate) async fn remove_worktree(&self, worktree: &Worktree, made: Option<u64>) -> Result<(), String> {
        if !worktree.original_checkout(made)
            && !std::fs::symlink_metadata(&worktree.path).is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
        {
            return Err("Lithium could not verify that it made this worktree.".to_owned());
        }
        let repository = &self.repository_of(worktree).await;
        let removed = self.remove_checkout(repository, &worktree.path).await?;
        if removed.code == Some(0) {
            return Ok(());
        }
        // How Git says so of a record it no longer has, and, in some versions, of one whose folder is gone.
        let gone = ["is not a working tree", "cannot remove working tree"]
            .iter()
            .any(|said| removed.stderr.contains(said))
            && std::fs::symlink_metadata(&worktree.path).is_err_and(|error| error.kind() == io::ErrorKind::NotFound);
        if !gone {
            return Err("Git would not remove the worktree".to_owned());
        }
        let pruned = self.run(repository, Purpose::Remove, PRINTED, ["worktree", "prune"]).await?;
        match pruned.code {
            Some(0) => Ok(()),
            _ => Err("Git would not forget the worktree, whose folder is gone".to_owned()),
        }
    }

    fn making_of(&self, repository: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut making = self.making.lock().expect("the locks are only ever looked up");
        making.entry(repository.to_owned()).or_default().clone()
    }

    pub(crate) async fn undone(&self, made: &CreatedWorktree, why: String) -> String {
        self.take_away(&made.made, why).await
    }

    async fn take_away(&self, made: &WorktreeRollback, why: String) -> String {
        let repository = made.repository.as_path();
        let mut left = Vec::new();
        // A making Windows killed at once leaves the worktree locked, which a second `--force` overrides.
        let forced: &[&str] = if cfg!(windows) { &["--force", "--force"] } else { &["--force"] };
        let worktree = ["worktree", "remove"].iter().chain(forced).map(OsStr::new).chain([made.directory.as_os_str()]);
        let removed = self.run(repository, Purpose::Undo, PRINTED, worktree).await;
        if !removed.is_ok_and(|removed| removed.code == Some(0)) && std::fs::symlink_metadata(&made.directory).is_ok() {
            left.push(format!("the worktree at {}", made.directory.display()));
        }
        let deleted = self.run(repository, Purpose::Undo, PRINTED, ["branch", "-D", "--", &made.branch]).await;
        if !deleted.is_ok_and(|deleted| deleted.code == Some(0)) {
            left.push(format!("the branch {}", made.branch));
        }
        match &left[..] {
            [] => why,
            [one] => format!("{why}, and {one} is left"),
            all => format!("{why}, and {} are left", all.join(" and ")),
        }
    }

    async fn track_remote(&self, folder: &Path, branch: &str, base: &str) {
        let named = ["rev-parse", "--verify", "--quiet", "--symbolic-full-name", "--end-of-options", base];
        let Ok(named) = self.run(folder, Purpose::Find, PRINTED, named).await else { return };
        let full = named.value();
        if named.code != Some(0) || !full.starts_with("refs/remotes/") || full.contains('\n') {
            return;
        }
        let tracking = format!("--set-upstream-to={full}");
        let _ = self.run(folder, Purpose::Make, PRINTED, ["branch", tracking.as_str(), "--", branch]).await;
    }

    async fn find(&self, folder: &Path, base: Option<&str>) -> Result<Found, String> {
        let finding = Purpose::Find;
        // Each asked on its own, so that a path with a line break in it is read whole.
        let repository = ["rev-parse", "--path-format=absolute", "--git-common-dir"];
        let repository = self.run(folder, finding, PRINTED, repository).await?;
        let repository = repository.succeeded("Git cannot find the folder's repository")?.value().to_owned();
        // A Git before 2.31, which knows no `--path-format`, says it back rather than a path.
        if !Path::new(&repository).is_absolute() {
            return Err("the daemon needs Git 2.31 or later to make a worktree".to_owned());
        }
        let prefix = self.run(folder, finding, PRINTED, ["rev-parse", "--show-prefix"]).await?;
        let prefix =
            prefix.succeeded("Git cannot find the folder's repository")?.value().trim_end_matches('/').to_owned();
        let at = format!("{}^{{commit}}", base.unwrap_or("HEAD"));
        let commit = ["rev-parse", "--verify", "--quiet", "--end-of-options", at.as_str()];
        let commit = self.run(folder, finding, PRINTED, commit).await?;
        let commit = match (commit.code, base) {
            (Some(0), _) => commit.value().to_owned(),
            (Some(1), None) => {
                return Err("the repository has no commit yet, so a worktree would have nothing to start from".into());
            }
            (Some(1), Some(base)) => {
                return Err(format!("the repository has no branch {base} to start a worktree from"));
            }
            (_, None) => return Err(commit.refused("Git cannot tell which commit the folder is at")),
            (_, Some(base)) => return Err(commit.refused(&format!("Git cannot tell which commit {base} is at"))),
        };
        if !prefix.is_empty() {
            // Named from the top and taken as written; says nothing of a folder the commit lacks, and fails only where
            // Git cannot read the commit's folders.
            let listed = ["ls-tree", "--full-tree", "-z", &commit, "--", &format!(":(literal){prefix}")];
            let listed = self.run(folder, finding, PRINTED, listed).await?;
            let cannot = format!("{prefix} cannot be read in the commit the worktree would start from");
            let listed = listed.succeeded(&cannot)?;
            // Each entry is its mode, type, and object, then a tab and its path, and ends in a nul.
            let entry = listed.stdout.split('\0').find_map(|entry| entry.split_once('\t'));
            if !entry.is_some_and(|(about, path)| path == prefix && about.split(' ').nth(1) == Some("tree")) {
                return Err(format!(
                    "{prefix} is not a folder in the commit the worktree would start from, so it would not have it"
                ));
            }
        }
        Ok(Found { repository, prefix, commit })
    }

    async fn run(
        &self,
        folder: &Path,
        purpose: Purpose,
        printed: usize,
        args: impl IntoIterator<Item = impl AsRef<OsStr>>,
    ) -> Result<CommandOutput, String> {
        let written = self.output(folder, purpose, printed, args).await?;
        if written.cut {
            return Err("Git printed more than the daemon reads of it, so the daemon ended it".to_owned());
        }
        let text = |bytes: Vec<u8>| String::from_utf8_lossy(&bytes).into_owned();
        Ok(CommandOutput { code: written.status.code(), stdout: text(written.stdout), stderr: text(written.stderr) })
    }

    async fn output(
        &self,
        folder: &Path,
        purpose: Purpose,
        printed: usize,
        args: impl IntoIterator<Item = impl AsRef<OsStr>>,
    ) -> Result<CapturedOutput, String> {
        self.output_given(folder, purpose, printed, args, &[]).await
    }

    async fn output_given(
        &self,
        folder: &Path,
        purpose: Purpose,
        printed: usize,
        args: impl IntoIterator<Item = impl AsRef<OsStr>>,
        given: &[(&str, &OsStr)],
    ) -> Result<CapturedOutput, String> {
        self.output_fed(folder, purpose, printed, args, given, None).await
    }

    async fn output_fed(
        &self,
        folder: &Path,
        purpose: Purpose,
        printed: usize,
        args: impl IntoIterator<Item = impl AsRef<OsStr>>,
        given: &[(&str, &OsStr)],
        input: Option<std::fs::File>,
    ) -> Result<CapturedOutput, String> {
        if let Some(why) = self.only_placeholder(folder, purpose) {
            return Err(why.to_owned());
        }
        let groups = if matches!(purpose, Purpose::Undo) { &self.undoing } else { &self.groups };
        let cannot = |error: io::Error| match error.kind() {
            io::ErrorKind::NotFound if !folder.is_dir() => format!("{} is not there", folder.display()),
            io::ErrorKind::NotFound => NOT_INSTALLED.to_owned(),
            _ => format!("git cannot be run: {error}"),
        };
        let overran = || match purpose {
            Purpose::Read => {
                format!("Git did not answer within {} seconds, so the daemon ended it", self.read_limit.as_secs())
            }
            Purpose::Compare(deadline) | Purpose::Checkpoint(deadline) => {
                format!("Git did not answer within {} seconds, so the daemon ended it", deadline.limit.as_secs())
            }
            Purpose::Undo => format!("Git had not taken away what the start made after {}", minutes(MAKING_LIMIT)),
            Purpose::Remove => {
                format!("Git had not removed the worktree after {}, so the daemon ended it", minutes(REMOVAL_LIMIT))
            }
            Purpose::Find | Purpose::Make => format!(
                "Git had not made the worktree after {}, so the daemon stopped making it",
                minutes(MAKING_LIMIT)
            ),
            Purpose::Draft | Purpose::Act | Purpose::Reach => {
                format!("Git had not finished after {}, so the daemon ended it", minutes(ACTION_LIMIT))
            }
            Purpose::Refresh => {
                format!("Git had not fetched after {}, so the daemon ended it", minutes(upstream::FETCH_LIMIT))
            }
        };
        let deadline = match purpose {
            Purpose::Read => Some(Instant::now() + self.read_limit),
            Purpose::Find | Purpose::Make | Purpose::Undo => Some(Instant::now() + MAKING_LIMIT),
            Purpose::Remove => Some(Instant::now() + REMOVAL_LIMIT),
            Purpose::Compare(deadline) | Purpose::Checkpoint(deadline) => Some(deadline.at),
            Purpose::Draft | Purpose::Act => Some(Instant::now() + ACTION_LIMIT),
            Purpose::Refresh => Some(Instant::now() + upstream::FETCH_LIMIT),
            Purpose::Reach => None,
        };
        if deadline.is_some_and(|deadline| deadline <= Instant::now()) {
            return Err(overran());
        }
        let mut command = self.command(folder, purpose, args);
        command.envs(given.iter().copied());
        if let Some(input) = input {
            command.stdin(input);
        }
        let git = groups.start_session(NAMED, &mut command).map_err(cannot)?;
        let ended = AtomicBool::new(false);
        let limit = async {
            match deadline {
                Some(deadline) => tokio::time::sleep_until(deadline).await,
                None => std::future::pending().await,
            }
            ended.store(true, Ordering::Relaxed);
        };
        let written = git.output_when(limit, OutputLimits { stdout: printed, stderr: SAID }).await;
        if ended.load(Ordering::Relaxed) {
            return Err(overran());
        }
        written.map_err(cannot)
    }

    /// Run at once as the daemon starts, without a read's limit: Git reads only the directory's settings.
    pub(crate) fn recorded_top(&self, directory: &Path) -> Option<PathBuf> {
        if self.only_placeholder(directory, Purpose::Read).is_some() {
            return None;
        }
        let mut command = self.command(directory, Purpose::Read, ["rev-parse", "--show-toplevel"]);
        let read = command.as_std_mut().output().ok().filter(|read| read.status.success())?;
        let top = String::from_utf8(read.stdout).ok()?;
        top.strip_suffix('\n').filter(|top| !top.is_empty()).map(PathBuf::from)
    }

    /// Why no `git` is to be started: only Apple's placeholder is there to run. Git is needed where a repository is,
    /// and for what the user asked that starts outside one, which is to clone. There macOS is left to offer the tools.
    fn only_placeholder(&self, folder: &Path, purpose: Purpose) -> Option<&'static str> {
        let path = match &self.environment {
            Some(environment) => environment.iter().rfind(|(name, _)| name == "PATH").map(|(_, path)| path.clone()),
            None => std::env::var_os("PATH"),
        };
        if !placeholder::stands_alone(path.as_deref()) {
            return None;
        }
        if matches!(purpose, Purpose::Reach) || in_repository(folder) {
            placeholder::offer();
        }
        Some(placeholder::NOT_INSTALLED)
    }

    fn command(&self, folder: &Path, purpose: Purpose, args: impl IntoIterator<Item = impl AsRef<OsStr>>) -> Command {
        let reads = matches!(purpose, Purpose::Read | Purpose::Find | Purpose::Compare(_) | Purpose::Draft);
        let mut command = Command::new("git");
        if let Some(environment) = &self.environment {
            command.env_clear().envs(environment.iter().map(|(name, value)| (name, value)));
        }
        // Started in the folder, rather than told of it, as Git also looks at the folder it was started in.
        command.current_dir(folder);
        if reads {
            command.arg("--no-pager");
        }
        for setting in SETTINGS {
            command.arg("-c").arg(setting);
        }
        if !matches!(purpose, Purpose::Make | Purpose::Act | Purpose::Reach) {
            // No folder is named so, so no hook is found to run.
            command.arg("-c").arg("core.hooksPath=/dev/null");
        }
        if reads {
            command.env("GIT_OPTIONAL_LOCKS", "0");
        }
        command.args(args);
        command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        for variable in REPOSITORY_VARIABLES.iter().chain(&[ASKS_WITH]) {
            command.env_remove(variable);
        }
        command.envs(ENVIRONMENT);
        if !purpose.reaches() {
            command.envs(REACHES_NOTHING);
        }
        command
    }
}

/// Without asking Git, which finds a repository by the `.git` in the folder or above it.
fn in_repository(folder: &Path) -> bool {
    folder.ancestors().any(|above| above.join(".git").exists())
}

impl CommandOutput {
    fn value(&self) -> &str {
        self.stdout.strip_suffix('\n').unwrap_or(&self.stdout)
    }

    fn succeeded(self, context: &str) -> Result<Self, String> {
        if self.code == Some(0) { Ok(self) } else { Err(self.refused(context)) }
    }

    fn refused(&self, context: &str) -> String {
        refused(&self.stderr, context)
    }
}

/// Git's hints are dropped: they name commands the user is not running.
fn refused(stderr: &str, context: &str) -> String {
    let said =
        stderr.lines().map(str::trim).filter(|line| !line.is_empty() && !line.starts_with("hint:")).map(|line| {
            ["fatal: ", "error: ", "warning: "].iter().find_map(|mark| line.strip_prefix(mark)).unwrap_or(line)
        });
    let mut joined = String::new();
    for line in said {
        if !joined.is_empty() {
            joined += if joined.ends_with(['.', ':', ';', '!', '?']) { " " } else { "; " };
        }
        without_passwords(line, &mut joined);
    }
    match joined.is_empty() {
        true => context.to_owned(),
        false => format!("{context}: {joined}"),
    }
}

/// Only a word with a colon before its last `@` holds a password; a name without one, as `git@` in an `ssh` address, is
/// left.
fn without_passwords(line: &str, into: &mut String) {
    for word in line.split_inclusive(|char: char| char.is_whitespace() || char == '/') {
        let opened = word.len() - word.trim_start_matches(['\'', '"', '`', '(', '<', '[']).len();
        let (opening, address) = word.split_at(opened);
        match address.rsplit_once('@') {
            Some((before, host)) if before.contains(':') && !host.trim_end_matches(['/', ' ']).is_empty() => {
                into.push_str(opening);
                into.push_str(host);
            }
            _ => into.push_str(word),
        }
    }
}

fn minutes(limit: Duration) -> String {
    format!("{} minutes", limit.as_secs() / 60)
}

const _: () = assert!(MAKING_LIMIT.as_secs().is_multiple_of(60), "the user is told the limit in minutes");
const _: () = assert!(REMOVAL_LIMIT.as_secs().is_multiple_of(60), "the user is told the limit in minutes");

/// A name cannot be both a branch's and the folder of another's, as `a` and `a/b` would be.
fn unused_branch(branches: &[&str]) -> String {
    let collides = |name: &str, branch: &str| {
        let below = |above: &str, below: &str| below.strip_prefix(above).is_some_and(|rest| rest.starts_with('/'));
        name == branch || below(name, branch) || below(branch, name)
    };
    (1..)
        .map(|number| format!("{BRANCHES}{number}"))
        .find(|name| !branches.iter().any(|branch| collides(name, branch)))
        .expect("there is a number no branch has")
}

/// Names compare whatever their case, as on a filesystem that ignores case.
fn available_branch(wanted: &str, branches: &[&str]) -> Option<String> {
    let branches: HashSet<String> = branches.iter().map(|branch| branch.to_lowercase()).collect();
    let mut blocked = branches.clone();
    for branch in &branches {
        let parts: Vec<&str> = branch.split('/').collect();
        blocked.extend((1..parts.len()).map(|end| parts[..end].join("/")));
    }
    let parts: Vec<&str> = wanted.split('/').collect();
    let under_a_branch = (1..parts.len()).any(|end| branches.contains(&parts[..end].join("/").to_lowercase()));
    let wanted = if under_a_branch { parts.join("-") } else { wanted.to_owned() };
    std::iter::once(wanted.clone())
        .chain((1..=100).map(|number| format!("{wanted}-{number}")))
        .find(|name| !blocked.contains(&name.to_lowercase()))
}

fn repository_name(repository: &str) -> String {
    let path = Path::new(repository);
    let name = match path.file_name() {
        Some(name) if name == ".git" => path.parent().and_then(Path::file_name),
        name => name,
    };
    let name = name.map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    match name.strip_suffix(".git").unwrap_or(&name) {
        "" => "repository".to_owned(),
        name => name.to_owned(),
    }
}

/// Without the dots or hyphens it starts with, so it is never `.` or `..`, never hidden, and never read as an option.
fn folder_name(name: &str, otherwise: &str) -> String {
    let readable: String = name.chars().map(|char| if char == '/' || char.is_control() { '-' } else { char }).collect();
    let readable = readable.trim_start_matches(['.', '-']);
    let mut end = readable.len().min(FOLDER_NAME_LIMIT);
    while !readable.is_char_boundary(end) {
        end -= 1;
    }
    match &readable[..end] {
        "" => otherwise.to_owned(),
        name => name.to_owned(),
    }
}

fn unused_folder(worktrees: &Path, repository: &str, name: &str, reserved: &[PathBuf]) -> Result<PathBuf, String> {
    let cannot = |error: io::Error| format!("the daemon cannot make a folder for the worktree: {error}");
    std::fs::create_dir_all(worktrees).map_err(cannot)?;
    let parent = lithium_protocol::canonical(worktrees).map_err(cannot)?.join(repository);
    let named = |number| match number {
        1 => parent.join(name),
        number => parent.join(format!("{name}-{number}")),
    };
    let free = |path: &PathBuf| {
        std::fs::symlink_metadata(path).is_err() && !reserved.iter().any(|folder| folder.starts_with(path))
    };
    Ok((1..).map(named).find(free).expect("there is a number nothing has"))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::store::tests::TestDirectory;

    #[test]
    fn the_daemon_names_a_branch_by_the_lowest_number_git_can_make_beside_the_branches_there_are() {
        assert_eq!(unused_branch(&[]), "lithium-1");
        assert_eq!(unused_branch(&["main", "lithium-1", "lithium-3"]), "lithium-2");
        assert_eq!(unused_branch(&["lithium-1/old", "lithium-2"]), "lithium-3");
        assert_eq!(unused_branch(&["lithium", "lithium/1", "lithium-10"]), "lithium-1");
    }

    #[test]
    fn a_worktrees_folder_is_named_readably_and_is_always_one_folder_of_its_own() {
        let cases = [
            ("feat/login", "feat-login"),
            ("..", "worktree"),
            (".", "worktree"),
            ("", "worktree"),
            ("...", "worktree"),
            (".hidden", "hidden"),
            ("-x", "x"),
            ("--", "worktree"),
            ("-.-a", "a"),
            ("line\nbreak", "line-break"),
            ("a/../b", "a-..-b"),
        ];
        for (name, expected) in cases {
            assert_eq!(folder_name(name, "worktree"), expected, "{name:?}");
        }
        assert_eq!(folder_name(&"a".repeat(300), "worktree"), "a".repeat(64));
        assert_eq!(folder_name(&"\u{e9}".repeat(40), "worktree"), "\u{e9}".repeat(32));
        assert_eq!(folder_name(&format!("a{}", "\u{e9}".repeat(40)), "worktree"), format!("a{}", "\u{e9}".repeat(31)));
    }

    /// The empty `credential.helper`, given after every file, clears the list, so no helper a file named is asked.
    pub(super) fn isolated() -> Vec<(&'static str, OsString)> {
        let mut environment: Vec<(&str, OsString)> =
            vec![("GIT_CONFIG_GLOBAL", "/dev/null".into()), ("GIT_CONFIG_SYSTEM", "/dev/null".into())];
        environment.push(("GIT_CONFIG_NOSYSTEM", "1".into()));
        let helpers =
            [("GIT_CONFIG_COUNT", "1"), ("GIT_CONFIG_KEY_0", "credential.helper"), ("GIT_CONFIG_VALUE_0", "")];
        environment.extend(helpers.map(|(name, value)| (name, value.into())));
        environment.extend(std::env::var_os("PATH").map(|path| ("PATH", path)));
        environment
    }

    pub(crate) fn git(folder: &Path, args: &[&str]) -> String {
        let mut command = std::process::Command::new("git");
        command.current_dir(folder).args(SETTINGS.iter().flat_map(|setting| ["-c", setting]));
        command.args(args).env_clear().envs(isolated());
        let output = command.output().expect("git runs");
        assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).unwrap().trim_end().to_owned()
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_run_returns_once_gits_group_has_ended_though_a_program_that_left_it_holds_its_pipes() {
        let directory = TestDirectory::new();
        std::fs::create_dir_all(&directory.0).unwrap();
        let folder = lithium_protocol::canonical(&directory.0).unwrap();
        let (held, holds) = (folder.join("held"), folder.join("holds.sh"));
        // The program leaves the group, says so, whole, once it has, and ends once the test's folder is gone.
        let leaves = concat!(
            r#"setpgrp(0, 0) or die; open(my $held, ">", "$ARGV[0].part") or die; print $held $$; close $held; "#,
            r#"rename("$ARGV[0].part", $ARGV[0]) or die; sleep 1 while -d $ARGV[1]"#
        );
        let (held_name, folder_name) = (held.display(), folder.display());
        let script = format!(
            "#!/bin/sh\nperl -e '{leaves}' '{held_name}' '{folder_name}' &\n\
             while [ ! -e '{held_name}' ]; do sleep 0.01; done\necho said; echo also >&2\n"
        );
        std::fs::write(&holds, script).unwrap();
        std::fs::set_permissions(&holds, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let alias = format!("alias.hold=!{}", holds.display());
        let git_runs = Git::with_settings("/dev/null");

        let ran = git_runs.run(&folder, Purpose::Read, PRINTED, ["-c", &alias, "hold"]);
        let ran = tokio::time::timeout(Duration::from_secs(60), ran).await;

        let left: libc::pid_t = std::fs::read_to_string(&held).unwrap().parse().unwrap();
        // SAFETY: kill takes integers, and the group is the one the test's program made for itself.
        unsafe { libc::kill(-left, libc::SIGKILL) };
        let ran = ran.expect("the run waited on the program that left Git's group").unwrap();
        assert_eq!((ran.code, ran.stdout.as_str(), ran.stderr.as_str()), (Some(0), "said\n", "also\n"));
    }

    pub(super) const HUNG: Duration = Duration::from_secs(60);

    async fn until(what: &str, done: impl Fn() -> bool) {
        let hung = std::time::Instant::now() + HUNG;
        while !done() {
            assert!(std::time::Instant::now() < hung, "{what} never came");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    async fn time_passes(by: Duration) {
        tokio::time::pause();
        tokio::time::advance(by).await;
        tokio::time::resume();
    }

    fn origin(beside: &Path, name: &str) -> PathBuf {
        let origin = beside.join(name);
        std::fs::create_dir_all(&origin).unwrap();
        let origin = lithium_protocol::canonical(origin).unwrap();
        git(&origin, &["init", "--quiet", "--initial-branch=main"]);
        std::fs::write(origin.join("README.md"), "A project\n").unwrap();
        git(&origin, &["add", "README.md"]);
        git(&origin, &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "-q", "-m", "First"]);
        git(&origin, &["config", "uploadpack.allowFilter", "true"]);
        origin
    }

    /// A checkout fetches from a remote that writes its process id to `answering`, whole or not at all, and then waits
    /// until `beside` is gone.
    fn partial_clone_never_answered(beside: &Path, origin: &Path, name: &str, answering: &Path) -> PathBuf {
        let url = format!("file://{}", origin.display());
        git(beside, &["clone", "--quiet", "--filter=blob:none", "--no-checkout", &url, name]);
        let clone = beside.join(name);
        let waits = beside.join(format!("{name}-waits.sh"));
        let script = format!(
            "#!/bin/sh\n{2}echo $(pid $$) > '{0}.part' && mv '{0}.part' '{0}'\nwhile [ -d '{1}' ]; do sleep 0.05; done\n",
            answering.display(),
            beside.display(),
            lithium_testing::NAMING,
        );
        std::fs::write(&waits, script).unwrap();
        lithium_testing::runnable(&waits);
        git(&clone, &["config", "remote.origin.uploadpack", &lithium_testing::slashed(waits.to_str().unwrap())]);
        clone
    }

    fn nothing_left(repository: &Path, worktrees: &Path) {
        let folders = std::fs::read_dir(worktrees).into_iter().flatten();
        let made = folders.map(|folder| std::fs::read_dir(folder.unwrap().path()).unwrap().count()).sum::<usize>();
        assert_eq!(made, 0, "the worktree's folder is left");
        assert_eq!(git(repository, &["for-each-ref", "--format=%(refname)", "refs/heads/"]), "refs/heads/main");
        assert_eq!(git(repository, &["worktree", "list", "--porcelain"]).matches("worktree ").count(), 1);
    }

    #[tokio::test]
    async fn a_making_whose_remote_never_answers_is_ended_at_its_limit() {
        let directory = TestDirectory::new();
        let beside = &directory.0;
        let answering = beside.join("answering");
        let partial = partial_clone_never_answered(beside, &origin(beside, "origin"), "partial", &answering);
        let git_runs = Git::with_settings("/dev/null");
        let worktrees = beside.join("worktrees");

        let making = tokio::spawn({
            let (git_runs, partial, worktrees) = (git_runs.clone(), partial.clone(), worktrees.clone());
            async move { git_runs.make_worktree(&partial, None, None, &worktrees, &[]).await.err() }
        });
        until("the remote's being asked", || answering.exists()).await;
        time_passes(MAKING_LIMIT).await;
        let reason = tokio::time::timeout(HUNG, making).await.expect("the making was never ended").unwrap();

        let reason = reason.expect("the worktree was made");
        assert_eq!(reason, "Git had not made the worktree after 10 minutes, so the daemon stopped making it");
        let pid: u32 = std::fs::read_to_string(&answering).unwrap().trim().parse().unwrap();
        until("the end of the remote's side of the fetch", || !lithium_testing::running(pid)).await;
        nothing_left(&partial, &worktrees);
    }

    async fn answering(answer: &'static str) -> (tokio::task::JoinHandle<()>, String) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let answers = tokio::spawn(async move {
            let mut answering = tokio::task::JoinSet::new();
            while let Ok((mut asked, _)) = listener.accept().await {
                answering.spawn(async move {
                    let mut read = Vec::new();
                    while !read.windows(4).any(|end| end == b"\r\n\r\n") {
                        let mut chunk = [0; 1024];
                        match asked.read(&mut chunk).await {
                            Ok(got @ 1..) => read.extend_from_slice(&chunk[..got]),
                            _ => return,
                        }
                    }
                    let _ = asked.write_all(answer.as_bytes()).await;
                });
            }
        });
        (answers, address)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_making_whose_remote_asks_for_a_password_runs_no_program_to_ask_with_and_is_refused_in_gits_words() {
        let directory = TestDirectory::new();
        let beside = &directory.0;
        let url = format!("file://{}", origin(beside, "origin").display());
        git(beside, &["clone", "--quiet", "--filter=blob:none", "--no-checkout", &url, "partial"]);
        let partial = beside.join("partial");
        let (asks, asked) = (beside.join("asks.sh"), beside.join("asked"));
        std::fs::write(&asks, format!("#!/bin/sh\necho \"$*\" >> '{}'\necho secret\n", asked.display())).unwrap();
        lithium_testing::runnable(&asks);
        git(&partial, &["config", "core.askPass", &lithium_testing::slashed(asks.to_str().unwrap())]);
        let helper = beside.join("helper.sh");
        std::fs::write(&helper, "#!/bin/sh\nif [ -n \"$SSH_ASKPASS\" ]; then \"$SSH_ASKPASS\" helper; fi\n").unwrap();
        lithium_testing::runnable(&helper);
        git(&partial, &["config", "credential.helper", &lithium_testing::slashed(helper.to_str().unwrap())]);
        let unauthorized = "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"x\"\r\n\
                            Content-Length: 0\r\nConnection: close\r\n\r\n";
        let (answers, address) = answering(unauthorized).await;
        git(&partial, &["config", "remote.origin.url", &format!("http://{address}/x.git")]);
        let program = asks.as_os_str();
        let given = [("GIT_ASKPASS", program), ("SSH_ASKPASS", program), ("SSH_ASKPASS_REQUIRE", OsStr::new("force"))];
        let git_runs = Git::with_settings("/dev/null").with_variables(&given);
        let worktrees = beside.join("worktrees");

        let made = tokio::time::timeout(HUNG, git_runs.make_worktree(&partial, None, None, &worktrees, &[])).await;

        answers.abort();
        let reason = made.expect("the making waited for an answer").err().expect("the worktree was made");
        assert!(reason.starts_with("Git would not make the worktree: "), "{reason}");
        assert!(reason.contains("terminal prompts disabled"), "{reason}");
        assert_eq!(std::fs::read_to_string(&asked).ok(), None, "a program was run to ask");
        nothing_left(&partial, &worktrees);
    }

    #[test]
    fn a_refusal_carries_no_password_in_an_address_and_changes_nothing_else() {
        let cases = [
            (
                "fatal: Invalid proxy URL 'bogus://pu:PMARK@127.0.0.1:9': unsupported proxy scheme 'bogus'",
                "Invalid proxy URL 'bogus://127.0.0.1:9': unsupported proxy scheme 'bogus'",
            ),
            (
                "fatal: unable to look up someone:MARKER@127.0.0.1:9 (port 9418) (Name or service not known)",
                "unable to look up 127.0.0.1:9 (port 9418) (Name or service not known)",
            ),
            (
                "22:17:34.659648 run-command.c:673       trace: run_command: git remote-http \
                 http://someone:MARKER@127.0.0.1:9/x.git http://someone:MARKER@127.0.0.1:9/x.git",
                "22:17:34.659648 run-command.c:673       trace: run_command: git remote-http http://127.0.0.1:9/x.git \
                 http://127.0.0.1:9/x.git",
            ),
            (
                "fatal: unable to access 'https://name:pa:s@s@[::1]:8080/x.git/'",
                "unable to access 'https://[::1]:8080/x.git/'",
            ),
            (
                "fatal: unable to access 'http://someone@127.0.0.1/x.git/'",
                "unable to access 'http://someone@127.0.0.1/x.git/'",
            ),
            (
                "fatal: 'git@example.com:project.git' does not appear to be a git repository",
                "'git@example.com:project.git' does not appear to be a git repository",
            ),
            ("error: HEAD@{1} is not test@example.com: a:b@", "HEAD@{1} is not test@example.com: a:b@"),
        ];
        for (said, read) in cases {
            let ran = CommandOutput { code: Some(128), stdout: String::new(), stderr: format!("{said}\n") };

            assert_eq!(ran.refused("Git would not"), format!("Git would not: {read}"));
        }
    }

    #[tokio::test]
    async fn a_git_that_prints_more_than_the_daemon_reads_is_ended_and_refused() {
        let directory = TestDirectory::new();
        std::fs::create_dir_all(&directory.0).unwrap();
        let prints = format!("alias.prints=!head -c {} /dev/zero", 4 * 1024 * 1024);

        let ran =
            Git::with_settings("/dev/null").run(&directory.0, Purpose::Read, PRINTED, ["-c", &prints, "prints"]).await;

        let said = "Git printed more than the daemon reads of it, so the daemon ended it";
        assert_eq!(ran.err().as_deref(), Some(said));
    }
}
