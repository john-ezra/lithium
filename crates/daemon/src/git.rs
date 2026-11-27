//! The user's own `git`, which the daemon runs to learn where a thread's folder stands and to make a worktree for a
//! thread. It is found on the daemon's `PATH` and runs as the user's own tool would: in the daemon's environment, but
//! for the variables that would name another repository than the folder's, with its arguments passed as a list and
//! never through a shell. What `git` prints is content: it reaches the user in a refusal and nowhere else, never the
//! daemon's log.
//!
//! What Git may do for Null Code:
//!
//! - It reaches no remote. It is told it may use no transport at all, which Git since 2.6.1 holds to above every
//!   setting, the user's, the repository's, and one on a command line, and so is every `git` it starts in turn, as a
//!   hook's, which inherits it. A hook is the user's own program, which could undo that, or reach a remote by other
//!   means, as under the user's own `git`. Git is also told not to fetch what a partial clone lacks, so that a
//!   worktree that needs what the repository has not fetched is refused at once. A new branch starts from the commit
//!   the folder is at.
//! - It never asks the user anything: it is told not to, has nothing to read on its input, and has no terminal, as
//!   the leader of a session of its own.
//! - It starts nothing to go on in the background: no fsmonitor and no maintenance. Whatever is left in its session
//!   when it ends, as of a hook's, is ended as an adapter's process group is, and so is everything in it when the
//!   daemon stops, which then takes away whatever a start it cut off had made.
//! - Making a worktree is a checkout, which runs the hooks and filters the user or the repository set up for one, as
//!   the user's own `git worktree add` does; only that does.
//! - A start that does not finish takes away what it made, and only that, as it knew it before Git ran: the folder
//!   it made, known by its device and inode; Git's record of the worktree, found among the repository's records by
//!   the folder it names; and the branch, which no branch had before, only while it points where the start put it.
//!   Nothing in the worktree is followed to find any of them, and no hook runs as they are taken away.
//! - Reading where a folder stands, which the daemon does by itself, runs nothing: no hook, no pager, no fsmonitor,
//!   and no filter, since neither command it runs converts a file's contents; it takes no lock it can do without, so
//!   it never writes the index; and a read that does not end in [`READ_LIMIT`] is ended.
//! - Reading what changed in a folder, which the daemon does when the user asks, is a read as that is, in which Git
//!   besides can start no program at all, nor on Linux a thread, so runs no filter, no program of the user's for
//!   diffs, and nothing in a submodule, and is bounded in time and in what it reads, as [`diff`] says.
//! - Git speaks untranslated, whatever the user's language, as the daemon reads some of what it says.

mod diff;

use crate::child::group::Groups;
use crate::store::Worktree;
use nullcode_protocol::Head;
use std::collections::HashMap;
use std::ffi::OsStr;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::watch;

/// The prefix of the branches the daemon names itself, each followed by a number. It has no slash, so that no one
/// branch can stand in the way of every number, as a branch `nullcode` would of every `nullcode/<number>`.
const BRANCHES: &str = "nullcode-";

/// The longest, in bytes, of a name the daemon gives a folder it makes for a worktree, well within any system's.
const FOLDER_NAME_LIMIT: usize = 64;

/// The variables of Git's environment that are local to a repository, as `git rev-parse --local-env-vars` lists
/// them: which repository Git acts on and how it reads it. Each is taken out of the environment of every `git` the
/// daemon runs, so that the repository is always the one the thread's folder is in, even for a daemon started where
/// they are set, as inside a Git hook. The user's own settings for Git are kept.
const LOCAL_VARIABLES: [&str; 15] = [
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_CONFIG",
    "GIT_CONFIG_PARAMETERS",
    "GIT_CONFIG_COUNT",
    "GIT_OBJECT_DIRECTORY",
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_IMPLICIT_WORK_TREE",
    "GIT_GRAFT_FILE",
    "GIT_INDEX_FILE",
    "GIT_NO_REPLACE_OBJECTS",
    "GIT_REPLACE_REF_BASE",
    "GIT_PREFIX",
    "GIT_SHALLOW_FILE",
    "GIT_COMMON_DIR",
];

/// Settings every `git` the daemon runs is given on its command line, where they outrank the user's and the
/// repository's, and which reach every `git` it starts in turn, as a hook's.
const SETTINGS: [&str; 3] = [
    // Git's fsmonitor, a command or a daemon of Git's own, which would go on watching the worktree.
    "core.fsmonitor=false",
    // Maintenance and garbage collection, which Git runs by itself after some commands, in the background.
    "maintenance.auto=false",
    "gc.auto=0",
];

/// How many reads of where a folder stands run at once, however many threads ask, so that a client that follows the
/// list of hundreds of threads, each of which it asks of, starts a few `git` at a time rather than hundreds, and their
/// descriptors are kept within what the daemon may open.
const READS_AT_ONCE: usize = 4;

/// The longest a `git` run to read may take before it is ended: far longer than any read the daemon makes takes in a
/// repository on a working disk, and short enough that a read that would never end, as of a `HEAD` no one writes,
/// holds one of the [`READS_AT_ONCE`] only for a moment.
const READ_LIMIT: Duration = Duration::from_secs(5);

/// Each `git` as the log names it, should its group outlive being ended.
const NAMED: &str = "a git the daemon ran";

/// What every `git` the daemon runs is given in its environment, besides the daemon's.
const ENVIRONMENT: [(&str, &str); 4] = [
    // No transport at all, and so no remote, no `ssh`, and no credential helper: an empty list of those allowed, which
    // replaces any the daemon was given and outranks every setting.
    ("GIT_ALLOW_PROTOCOL", ""),
    // Not to fetch what a partial clone lacks, which Git honors since 2.45 by starting no fetch at all, where an older
    // Git starts one that is refused its transport.
    ("GIT_NO_LAZY_FETCH", "1"),
    // Not to ask for a user name or a password, which it would only need for a remote.
    ("GIT_TERMINAL_PROMPT", "0"),
    // Its words, and the system's it quotes, untranslated, as the daemon reads some of them: the marks [`refused`]
    // takes away, and what [`diff`] tells a refused thread by. Only the language of messages: never how text is read.
    ("LANGUAGE", "C"),
];

/// What a `git` command is run for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Purpose {
    /// To read what Git says, which runs nothing the user or the repository set up, changes nothing, and is ended
    /// after [`READ_LIMIT`].
    Read,
    /// To make a worktree or a branch, as the user asked.
    Make,
    /// To take away what a start made, which runs nothing the user or the repository set up and goes on while the
    /// daemon stops, until every start it cut off has.
    Undo,
}

/// How the daemon runs `git`.
#[derive(Clone)]
pub struct Git {
    /// The one file `git` takes its settings from, in place of the user's and the system's, if not the usual ones.
    settings: Option<PathBuf>,
    /// For each repository, by its Git directory, what is held while a worktree of it is made, so that no two starts
    /// pick the same branch. Starts in different repositories wait on nothing of each other's.
    making: Arc<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>>,
    /// The sessions of every `git` run to read or to make, and of those run to undo.
    groups: Groups,
    undoing: Groups,
    /// How many starts are making a worktree, or else taking away what they made, which the daemon waits for as it
    /// stops.
    starts: Arc<watch::Sender<usize>>,
    /// Held by each read of where a folder stands while it runs.
    reading: Arc<tokio::sync::Semaphore>,
    /// Held by each reading of the files Git does not track for a diff until it ends, which may be long after the diff
    /// gave up on it, for a filesystem that does not answer.
    reading_files: Arc<tokio::sync::Semaphore>,
}

impl Default for Git {
    fn default() -> Self {
        Self {
            settings: None,
            making: Arc::default(),
            groups: Groups::default(),
            undoing: Groups::default(),
            starts: Arc::default(),
            reading: Arc::new(tokio::sync::Semaphore::new(READS_AT_ONCE)),
            reading_files: Arc::new(tokio::sync::Semaphore::new(READS_AT_ONCE)),
        }
    }
}

/// A start under way, from the moment it begins to make a worktree until it is done with it: kept or taken away.
pub(crate) struct Starting(Arc<watch::Sender<usize>>);

impl Made {
    /// The commit the worktree was made at, by its full id.
    pub(crate) fn commit(&self) -> &str {
        &self.made.commit
    }
}

impl Starting {
    fn new(starts: &Arc<watch::Sender<usize>>) -> Self {
        starts.send_modify(|starts| *starts += 1);
        Self(starts.clone())
    }
}

impl Drop for Starting {
    fn drop(&mut self) {
        self.0.send_modify(|starts| *starts -= 1);
    }
}

/// A worktree made for a thread, and where in it the thread works.
pub(crate) struct Made {
    /// The folder the thread works in: the worktree's own folder that is where the folder it was made from is in
    /// its repository.
    pub folder: String,
    pub worktree: Worktree,
    made: Making,
    /// Held until the start is done with the worktree.
    _starting: Starting,
}

/// What a start makes of a worktree, as it knows it before Git makes any of it, which is all it may take away.
struct Making {
    /// The repository's Git directory, its links resolved, among whose records Git keeps one of the worktree.
    repository: PathBuf,
    /// The folder the start made for the worktree, and its device and inode, by which a folder there is known to be
    /// that one.
    directory: PathBuf,
    identity: (u64, u64),
    /// The branch, which no branch had before, and the commit the start puts it at.
    branch: String,
    commit: String,
    /// The folders that hold the worktree's and Git's record of it that were not there before the start, innermost
    /// first, each to take away once it is empty again: the repository's for its records, which Git makes, and the
    /// daemon's for the repository's worktrees, which [`reserve`] makes.
    holders: Vec<PathBuf>,
}

/// Where a folder that a worktree is made from stands in its repository.
struct Found {
    /// The repository's Git directory, which all its worktrees share.
    repository: String,
    /// The folder's path below the repository's top, without a slash at either end, or empty at the top.
    prefix: String,
    /// The commit the folder is at.
    commit: String,
}

/// What a `git` command ended with.
struct Ran {
    /// Its exit status's code, which a command ended by a signal has none of.
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

/// What a `git` command run within [`Bounds`] ended with.
struct Printed {
    code: Option<i32>,
    /// What it printed, as it printed it, up to the bounds.
    stdout: Vec<u8>,
    /// The first [`ERRORS_KEPT`] bytes of what it said of its failures.
    stderr: String,
    /// Whether it printed more than the bounds hold, and so was ended.
    cut: bool,
}

/// How much of what a `git` prints the daemon keeps of what it says of its failures, far more than any it fails
/// with, so that a `git` that says much more holds only that much of the daemon's memory.
const ERRORS_KEPT: usize = 64 * 1024;

/// How long a `git` may run and how much it may print before it is ended.
#[derive(Clone, Copy)]
struct Bounds {
    deadline: Option<Deadline>,
    printed: usize,
}

/// When a `git` is ended, as a limit that began earlier, and that limit, which is what the user is told of.
#[derive(Clone, Copy)]
struct Deadline {
    at: tokio::time::Instant,
    limit: Duration,
}

impl Deadline {
    fn after(limit: Duration) -> Self {
        Self { at: tokio::time::Instant::now() + limit, limit }
    }
}

/// What `from` gives, to its end or to the first `most` bytes, and whether it had more than that, which is left
/// unread but for one byte.
async fn read_up_to(from: &mut (impl tokio::io::AsyncRead + Unpin), most: usize) -> io::Result<(Vec<u8>, bool)> {
    let mut kept = Vec::new();
    let past = u64::try_from(most).map_or(u64::MAX, |most| most.saturating_add(1));
    from.take(past).read_to_end(&mut kept).await?;
    let more = kept.len() > most;
    kept.truncate(most);
    Ok((kept, more))
}

impl Git {
    /// The `git` on the daemon's `PATH`, with the user's own settings.
    pub fn installed() -> Self {
        Self::default()
    }

    /// The `git` on the daemon's `PATH`, taking its settings from `file` alone, for a test that must neither read nor
    /// depend on the user's or the system's.
    pub fn with_settings(file: impl Into<PathBuf>) -> Self {
        Self { settings: Some(file.into()), ..Self::default() }
    }

    /// Runs no more `git` but to take away what a start made, ends every `git` running, waits for every start it cut
    /// off to take away what it made, and then ends the last of those too. It returns once every session has ended,
    /// which each ending bounds, as does the undoing, which runs `git` only to delete a branch.
    pub async fn stop(&self) {
        self.groups.stop().await;
        let _ = self.starts.subscribe().wait_for(|starts| *starts == 0).await;
        self.undoing.stop().await;
    }

    /// Kills every process in the session of every `git` running, at once, for a daemon that cannot wait any longer.
    pub fn kill_now(&self) {
        self.groups.kill_all();
        self.undoing.kill_all();
    }

    /// Where `folder` stands in Git now: on a branch, or at a commit and on none; or `None` for a folder in no
    /// repository, or when `git` cannot say, as when it is not installed or its settings cannot be read.
    pub(crate) async fn head(&self, folder: &Path) -> Option<Head> {
        let _reading = self.reading.acquire().await.expect("the reads are never closed");
        let on = self.run(folder, Purpose::Read, ["symbolic-ref", "--quiet", "--short", "HEAD"]).await.ok()?;
        match on.code {
            Some(0) => Some(Head::Branch(on.value().to_owned())),
            // Not a branch: a commit.
            Some(1) => {
                let at = self.run(folder, Purpose::Read, ["rev-parse", "--short", "HEAD"]).await.ok()?;
                (at.code == Some(0)).then(|| Head::Detached(at.value().to_owned()))
            }
            _ => None,
        }
    }

    /// The commit `folder` is at, by its full id, or `None` for a folder in no repository or one with no commit yet,
    /// or when `git` cannot say.
    pub(crate) async fn commit(&self, folder: &Path) -> Option<String> {
        let _reading = self.reading.acquire().await.expect("the reads are never closed");
        let at = self.run(folder, Purpose::Read, ["rev-parse", "--verify", "--quiet", "HEAD^{commit}"]).await.ok()?;
        (at.code == Some(0)).then(|| at.value().to_owned())
    }

    /// Makes a worktree of the repository `folder` is in, in a folder of its own under `worktrees`, on a new branch
    /// named `branch`, or `nullcode-` and the lowest number no branch has, from the commit `folder` is at. A thread
    /// started in a folder below the repository's top works in the same folder of the worktree. The error says, for
    /// the user, why there is none, in Git's own words where Git refused, and nothing is left made, or else it says
    /// what is.
    pub(crate) async fn make_worktree(
        &self,
        folder: &Path,
        branch: Option<&str>,
        worktrees: &Path,
    ) -> Result<Made, String> {
        let starting = Starting::new(&self.starts);
        let Found { repository, prefix, commit } = self.find(folder).await?;
        let making = self
            .making
            .lock()
            .expect("the locks are only ever looked up")
            .entry(repository.clone())
            .or_default()
            .clone();
        let _making = making.lock().await;
        let branches = self.run(folder, Purpose::Read, ["for-each-ref", "--format=%(refname)", "refs/heads/"]).await?;
        let branches = branches.succeeded("Git cannot list the repository's branches")?;
        // A branch's name holds no line break, which Git refuses in one.
        let branches: Vec<&str> = branches.stdout.lines().filter_map(|line| line.strip_prefix("refs/heads/")).collect();
        let branch = match branch {
            Some(branch) => self.checked(folder, branch, &branches).await?,
            None => unused_branch(&branches),
        };

        let cannot = |error: io::Error| format!("the daemon cannot find the repository's Git directory: {error}");
        let real = std::fs::canonicalize(&repository).map_err(cannot)?;
        let records = real.join("worktrees");
        let records = std::fs::symlink_metadata(&records)
            .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
            .then_some(records);
        let Reserved { directory, identity, holder } = reserve(
            worktrees,
            &folder_name(&repository_name(&repository), "repository"),
            &folder_name(&branch, "worktree"),
        )?;
        let holders = records.into_iter().chain(holder).collect();
        let made = Making { repository: real, directory, identity, branch, commit, holders };
        let Some(path) = made.directory.to_str().map(str::to_owned) else {
            let why = "the daemon's state directory has a name that is not UTF-8".to_owned();
            return Err(self.take_away(&made, why).await);
        };
        let worktree = Worktree { path, branch: made.branch.clone(), repository };
        let working = if prefix.is_empty() { made.directory.clone() } else { made.directory.join(&prefix) };
        if let Err(refused) = self.make(folder, &worktree, &made, &prefix, &working).await {
            return Err(self.take_away(&made, refused).await);
        }
        let folder =
            working.to_str().expect("a folder in a UTF-8 folder, named in UTF-8, is named in UTF-8").to_owned();
        Ok(Made { folder, worktree, made, _starting: starting })
    }

    /// Makes the branch `made` names, at its commit, and then `worktree` of the repository `folder` is in, checked out
    /// on it, and checks that the folder a thread started from `prefix` would work in, `working`, is one of the
    /// worktree's. The error says, for the user, why not.
    async fn make(
        &self,
        folder: &Path,
        worktree: &Worktree,
        made: &Making,
        prefix: &str,
        working: &Path,
    ) -> Result<(), String> {
        let branched = self.run(folder, Purpose::Make, ["branch", made.branch.as_str(), made.commit.as_str()]).await;
        branched?.succeeded("Git would not make the branch")?;
        let added = ["worktree", "add", "--quiet", worktree.path.as_str(), worktree.branch.as_str()];
        let added = self.run(folder, Purpose::Make, added).await?;
        if added.code != Some(0) {
            let partial = if self.is_partial(folder).await { FETCH_FIRST } else { "" };
            return Err(added.refused("Git would not make the worktree") + partial);
        }
        let within =
            std::fs::canonicalize(working).is_ok_and(|real| real.starts_with(&made.directory) && real.is_dir());
        if within { Ok(()) } else { Err(format!("{prefix} is no folder of the worktree once it is made")) }
    }

    /// `why` a start failed, once the worktree it `made` is taken away, and what is left if not all of it can be.
    pub(crate) async fn undone(&self, made: &Made, why: String) -> String {
        self.take_away(&made.made, why).await
    }

    /// `why` a start failed, once what it `made` is taken away, with what is left of it, each named whole, if not all
    /// of it can be: the worktree's folder, if it is still the one the start made; then Git's record of the worktree;
    /// then the branch, if it still points where the start put it. Each goes only once all before it has, so that
    /// nothing left is Git's record of, or the branch of, a worktree that is gone.
    async fn take_away(&self, made: &Making, why: String) -> String {
        let directory = made.directory.display();
        let record = record_of(&made.repository, &made.directory);
        let mut left = Vec::new();
        match std::fs::symlink_metadata(&made.directory) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Ok(found) if !found.is_dir() || (found.dev(), found.ino()) != made.identity => {
                left.push(format!("the worktree at {directory}, which is no longer the folder the daemon made"));
            }
            Ok(_) if std::fs::remove_dir_all(&made.directory).is_ok() => {}
            _ => left.push(format!("the worktree at {directory}")),
        }
        let records = made.repository.join("worktrees");
        match record {
            Ok(None) => {}
            Ok(Some(record)) if left.is_empty() && std::fs::remove_dir_all(&record).is_ok() => {}
            Ok(Some(record)) => left.push(format!("Git's record of the worktree at {}", record.display())),
            Err(()) => left.push(format!("whatever Git keeps of the worktree in {}", records.display())),
        }
        if left.is_empty() {
            for holder in &made.holders {
                match std::fs::remove_dir(holder) {
                    // Not the start's alone once something else is in it, as another start's worktree.
                    Err(error)
                        if !matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::DirectoryNotEmpty) =>
                    {
                        left.push(format!("the empty folder at {}", holder.display()));
                    }
                    _ => {}
                }
            }
        }
        if let Some(branch) = self.take_branch(made, left.is_empty()).await {
            left.push(branch);
        }
        match &left[..] {
            [] => why,
            [one] => format!("{why}, and {one} is left"),
            [first, second] => format!("{why}, and {first} and {second} are left"),
            [all @ .., last] => format!("{why}, and {}, and {last} are left", all.join(", ")),
        }
    }

    /// Takes away the branch a start `made`, if `may` and it still points at the commit the start put it at, with no
    /// hook to say otherwise; and says what is left of it, if anything, for the user.
    async fn take_branch(&self, made: &Making, may: bool) -> Option<String> {
        let (reference, repository) = (format!("refs/heads/{}", made.branch), made.repository.as_path());
        if may {
            let deleted = self.run(repository, Purpose::Undo, ["update-ref", "-d", &reference, &made.commit]).await;
            if deleted.is_ok_and(|deleted| deleted.code == Some(0)) {
                return None;
            }
        }
        match self.run(repository, Purpose::Undo, ["rev-parse", "--verify", "--quiet", &reference]).await {
            // No such branch: Git never made it.
            Ok(at) if at.code == Some(1) => None,
            Ok(at) if at.code == Some(0) && at.value() != made.commit => {
                Some(format!("the branch {}, which points at another commit than the daemon made it at", made.branch))
            }
            _ => Some(format!("the branch {}", made.branch)),
        }
    }

    /// Where `folder` stands in its repository, for a worktree to be made from it. The error says, for the user, why
    /// one cannot be.
    async fn find(&self, folder: &Path) -> Result<Found, String> {
        // Each asked on its own, so that a path with a line break in it is read whole.
        let repository = ["rev-parse", "--path-format=absolute", "--git-common-dir"];
        let repository = self.run(folder, Purpose::Read, repository).await?;
        let repository = repository.succeeded("Git cannot find the folder's repository")?.value().to_owned();
        // A Git before 2.31, which knows no `--path-format`, says it back rather than a path.
        if !Path::new(&repository).is_absolute() {
            return Err("the daemon needs Git 2.31 or later to make a worktree".to_owned());
        }
        let prefix = self.run(folder, Purpose::Read, ["rev-parse", "--show-prefix"]).await?;
        let prefix =
            prefix.succeeded("Git cannot find the folder's repository")?.value().trim_end_matches('/').to_owned();
        let commit = self.run(folder, Purpose::Read, ["rev-parse", "--verify", "--quiet", "HEAD^{commit}"]).await?;
        let commit = match commit.code {
            Some(0) => commit.value().to_owned(),
            Some(1) => {
                return Err("the repository has no commit yet, so a worktree would have nothing to start from".into());
            }
            _ => return Err(commit.refused("Git cannot tell which commit the folder is at")),
        };
        if !prefix.is_empty() {
            let kind = self.run(folder, Purpose::Read, ["cat-file", "-t", &format!("{commit}:{prefix}")]).await?;
            if kind.code != Some(0) || kind.value() != "tree" {
                return Err(match kind.code != Some(0) && self.is_partial(folder).await {
                    false => format!(
                        "{prefix} is not a folder in the commit the worktree would start from, so it would not have it"
                    ),
                    true => format!("{prefix} cannot be read in the commit the worktree would start from{FETCH_FIRST}"),
                });
            }
        }
        Ok(Found { repository, prefix, commit })
    }

    /// Whether the repository `folder` is in may lack what a partial clone has yet to fetch, as [`promised`] tells.
    async fn is_partial(&self, folder: &Path) -> bool {
        let own = self.run(folder, Purpose::Read, OWN_OBJECTS).await.ok().filter(|own| own.code == Some(0));
        let counted =
            self.run(folder, Purpose::Read, COUNTED_OBJECTS).await.ok().filter(|counted| counted.code == Some(0));
        promised(own.as_ref().map(Ran::value), counted.as_ref().map(|counted| counted.stdout.as_str()))
    }

    /// `branch`, if Git takes it as the name of a new branch, which no branch among `branches` has.
    async fn checked(&self, folder: &Path, branch: &str, branches: &[&str]) -> Result<String, String> {
        if branch == "@" {
            return Err("Git reads @ as the commit the folder is at, so it cannot name a branch".to_owned());
        }
        let named = self.run(folder, Purpose::Read, ["check-ref-format", "--branch", branch]).await?;
        let named = named.succeeded(&format!("Git would not name a branch {branch}"))?;
        // Git reads a name such as `@{-1}` as another branch's.
        if named.value() != branch {
            return Err(format!("Git reads {branch} as the name of another branch"));
        }
        if branches.contains(&branch) {
            return Err(format!("the repository has a branch named {branch} already"));
        }
        Ok(branch.to_owned())
    }

    /// Runs `git` in `folder` for `purpose` with `args`, in a session of its own, to its end and the end of its
    /// session, within [`READ_LIMIT`] for a read. The error says, for the user, why it could not run.
    async fn run(
        &self,
        folder: &Path,
        purpose: Purpose,
        args: impl IntoIterator<Item = impl AsRef<OsStr>>,
    ) -> Result<Ran, String> {
        let deadline = (purpose == Purpose::Read).then(|| Deadline::after(READ_LIMIT));
        let command = self.command(folder, purpose, args);
        let printed = self.run_within(folder, purpose, command, Bounds { deadline, printed: usize::MAX }).await?;
        let Printed { code, stdout, stderr, .. } = printed;
        Ok(Ran { code, stdout: String::from_utf8_lossy(&stdout).into_owned(), stderr })
    }

    /// Runs `command`, a `git` to run in `folder` for `purpose`, as [`Self::run`] does, but within `bounds`: it is
    /// ended once it has printed more than they hold, and what it printed is kept only up to them. The error says, for
    /// the user, why it could not run, or why it was ended before its deadline.
    async fn run_within(
        &self,
        folder: &Path,
        purpose: Purpose,
        mut command: Command,
        bounds: Bounds,
    ) -> Result<Printed, String> {
        let groups = if purpose == Purpose::Undo { &self.undoing } else { &self.groups };
        let cannot = |error: io::Error| match error.kind() {
            _ if error.raw_os_error() == Some(diff::UNBOUND) => diff::UNBOUND_SAID.to_owned(),
            io::ErrorKind::NotFound if !folder.is_dir() => format!("{} is not there", folder.display()),
            io::ErrorKind::NotFound => "git is not installed, or not on the daemon's PATH".to_owned(),
            _ => format!("git cannot be run: {error}"),
        };
        let mut child = groups.start_session(NAMED, &mut command).map_err(cannot)?;
        let (mut out, mut err) = (child.stdout.take().expect("piped"), child.stderr.take().expect("piped"));
        let full = tokio::sync::Notify::new();
        let stdout = async {
            let read = read_up_to(&mut out, bounds.printed).await;
            if read.as_ref().is_ok_and(|(_, cut)| *cut) {
                full.notify_one();
            }
            read
        };
        // Read to its end, so that the `git` is never held up saying more than is kept.
        let stderr = async {
            let (kept, more) = read_up_to(&mut err, ERRORS_KEPT).await?;
            if more {
                tokio::io::copy(&mut err, &mut tokio::io::sink()).await?;
            }
            Ok(kept)
        };
        let read = async { tokio::try_join!(stdout, stderr) };
        let overran = AtomicBool::new(false);
        let limit = async {
            let deadline = async {
                match bounds.deadline {
                    Some(deadline) => tokio::time::sleep_until(deadline.at).await,
                    None => std::future::pending().await,
                }
                overran.store(true, Ordering::Relaxed);
            };
            tokio::select! {
                () = deadline => {}
                () = full.notified() => {}
            }
        };
        let (read, status) = tokio::join!(read, groups.clone().end_when(child, limit));
        if overran.load(Ordering::Relaxed) {
            let limit = bounds.deadline.expect("only a deadline is overrun").limit;
            return Err(format!("Git did not answer within {} seconds, so the daemon ended it", limit.as_secs()));
        }
        let ((stdout, cut), stderr) = read.map_err(cannot)?;
        let status = status.map_err(cannot)?;
        Ok(Printed { code: status.code(), stdout, stderr: String::from_utf8_lossy(&stderr).into_owned(), cut })
    }

    /// `git`, to run in `folder` for `purpose` with `args`, in the daemon's environment but for the variables local
    /// to a repository, and as this module says Git may run for Null Code.
    fn command(&self, folder: &Path, purpose: Purpose, args: impl IntoIterator<Item = impl AsRef<OsStr>>) -> Command {
        let mut command = self.command_unplaced(purpose, args);
        // Started in the folder, rather than told of it, as Git also looks at the folder it was started in.
        command.current_dir(folder);
        command
    }

    /// `git`, as [`Self::command`] has it, but for a caller that says itself where it starts.
    fn command_unplaced(&self, purpose: Purpose, args: impl IntoIterator<Item = impl AsRef<OsStr>>) -> Command {
        let mut command = Command::new("git");
        if purpose == Purpose::Read {
            command.arg("--no-pager");
        }
        for setting in SETTINGS {
            command.arg("-c").arg(setting);
        }
        if purpose != Purpose::Make {
            // No folder is named so, so no hook is found to run.
            command.arg("-c").arg("core.hooksPath=/dev/null");
        }
        if purpose == Purpose::Read {
            command.env("GIT_OPTIONAL_LOCKS", "0");
        }
        command.args(args);
        command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        for variable in LOCAL_VARIABLES {
            command.env_remove(variable);
        }
        command.envs(ENVIRONMENT);
        if let Some(settings) = &self.settings {
            command.env("GIT_CONFIG_GLOBAL", settings).env("GIT_CONFIG_SYSTEM", settings);
        }
        command
    }
}

impl Ran {
    /// What the command printed, one value, without the line break that ends it, and with any other it holds.
    fn value(&self) -> &str {
        self.stdout.strip_suffix('\n').unwrap_or(&self.stdout)
    }

    /// The command, if it succeeded; else why not, for the user: `context`, then what Git said.
    fn succeeded(self, context: &str) -> Result<Self, String> {
        if self.code == Some(0) { Ok(self) } else { Err(self.refused(context)) }
    }

    /// Why the command failed, for the user, as [`refused`] says.
    fn refused(&self, context: &str) -> String {
        refused(&self.stderr, context)
    }
}

/// What `git` is given to print where the repository keeps its objects.
const OWN_OBJECTS: [&str; 4] = ["rev-parse", "--path-format=absolute", "--git-path", "objects"];

/// What `git` is given to print, among other counts, where the stores of objects a repository borrows from are.
const COUNTED_OBJECTS: [&str; 4] = ["-c", "core.quotePath=false", "count-objects", "-v"];

/// What is said of a worktree Git would not make, or of a folder it could not read for one, in a repository that may
/// lack what a partial clone has yet to fetch.
const FETCH_FIRST: &str =
    "; the repository is a partial clone, or borrows objects from one, so fetch what the worktree needs with Git first";

/// Whether a repository may lack what a partial clone has yet to fetch: whether its own store of objects, at `own`,
/// as [`OWN_OBJECTS`] prints it, or a store it borrows from, as [`COUNTED_OBJECTS`] prints them in `counted`, holds
/// objects a remote promised the rest of, as Git marks a partial clone's. A store whose name Git quotes, for a quote,
/// a backslash, or a control character in it, is passed over.
fn promised(own: Option<&str>, counted: Option<&str>) -> bool {
    let borrowed = counted.into_iter().flat_map(str::lines).filter_map(|line| line.strip_prefix("alternate: "));
    let mut stores = own.into_iter().chain(borrowed.filter(|store| !store.starts_with('"')));
    stores.any(|store| {
        std::fs::read_dir(Path::new(store).join("pack"))
            .is_ok_and(|packs| packs.flatten().any(|pack| pack.file_name().as_encoded_bytes().ends_with(b".promisor")))
    })
}

/// Why a command failed, for the user: `context`, then what Git said of it, `stderr`, without the words that mark how
/// serious it is and without the hints, which name commands the user is not running. Each line Git wrote is a
/// statement of its own, set off from the next by a semicolon, but for one Git ended itself, as a line that introduces
/// a list does with a colon.
fn refused(stderr: &str, context: &str) -> String {
    let said: Vec<&str> = stderr
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with("hint:"))
        .map(|line| ["fatal: ", "error: ", "warning: "].iter().find_map(|mark| line.strip_prefix(mark)).unwrap_or(line))
        .collect();
    let mut joined = String::new();
    for line in said {
        if !joined.is_empty() {
            joined += if joined.ends_with(['.', ':', ';', '!', '?']) { " " } else { "; " };
        }
        joined += line;
    }
    match joined.is_empty() {
        true => context.to_owned(),
        false => format!("{context}: {joined}"),
    }
}

/// `nullcode-` and the lowest number that makes a name no branch among `branches` has, nor could be made beside them:
/// a name cannot be both a branch's and the folder of another's, as `a` and `a/b` would be.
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

/// The name of the repository whose Git directory is `repository`: the folder it is in for a `.git`, and else its own
/// name without the `.git` a bare repository's ends in.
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

/// A name made from `name` for a folder of its own, or `otherwise` where that leaves nothing: readable, with each
/// slash and control character a hyphen, without the dots or hyphens it starts with, so that it is never `.` or `..`,
/// never hidden, and never read as an option, and no longer than [`FOLDER_NAME_LIMIT`].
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

/// Git's record of the worktree whose folder is `directory`, among the records of the repository whose Git directory
/// is `repository`, both with their links resolved: the one whose `gitdir` names the worktree's `.git`, by a path of
/// its own or one from the record, as Git writes either. Nothing in the worktree is read. The error is a repository
/// whose records cannot be read.
fn record_of(repository: &Path, directory: &Path) -> Result<Option<PathBuf>, ()> {
    let records = match std::fs::read_dir(repository.join("worktrees")) {
        Ok(records) => records,
        // Where Git keeps no records, as when something else is there, it has none of this worktree.
        Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => {
            return Ok(None);
        }
        Err(_) => return Err(()),
    };
    let named = directory.join(".git");
    for record in records {
        let record = record.map_err(drop)?.path();
        let Ok(names) = std::fs::read_to_string(record.join("gitdir")) else { continue };
        if lexically(&record.join(names.strip_suffix('\n').unwrap_or(&names))) == named {
            return Ok(Some(record));
        }
    }
    Ok(None)
}

/// `path` with each `.` taken out and each `..` taking out the name before it, as the kernel reads them in a path
/// that holds no link.
fn lexically(path: &Path) -> PathBuf {
    let mut read = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => drop(read.pop()),
            component => read.push(component),
        }
    }
    read
}

/// A folder made for a worktree, with its device and inode, and the folder that holds it if that was made for it.
struct Reserved {
    directory: PathBuf,
    identity: (u64, u64),
    holder: Option<PathBuf>,
}

/// A new, empty folder for a worktree in the folder `repository` of `worktrees`, named `name`, or `name` and the lowest
/// number from 2 that no folder there has; named with every link resolved, with its device and inode, and with the
/// folder `repository` if this made it. Each folder in `worktrees` is made here and reached through no link, so the
/// worktree's folder is in `worktrees` whatever has been put there.
fn reserve(worktrees: &Path, repository: &str, name: &str) -> Result<Reserved, String> {
    let cannot = |error: io::Error| format!("the daemon cannot make a folder for the worktree: {error}");
    std::fs::create_dir_all(worktrees).map_err(cannot)?;
    let parent = std::fs::canonicalize(worktrees).map_err(cannot)?.join(repository);
    loop {
        let made = match std::fs::create_dir(&parent) {
            Ok(()) => Some(parent.clone()),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => None,
            Err(error) => return Err(cannot(error)),
        };
        if std::fs::symlink_metadata(&parent).map_err(cannot)?.file_type().is_symlink() {
            return Err(format!(
                "{} is a link, and the daemon makes a worktree only in a folder of its own",
                parent.display()
            ));
        }
        match reserve_in(&parent, name) {
            // Taken away, empty, by a start in another repository of the same name as this looked: made again.
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            reserved => {
                let (directory, identity) = reserved.map_err(cannot)?;
                return Ok(Reserved { directory, identity, holder: made });
            }
        }
    }
}

/// A new, empty folder in `parent`, named `name`, or `name` and the lowest number from 2 that no folder there has,
/// with its device and inode.
fn reserve_in(parent: &Path, name: &str) -> io::Result<(PathBuf, (u64, u64))> {
    for number in 1.. {
        let path = match number {
            1 => parent.join(name),
            number => parent.join(format!("{name}-{number}")),
        };
        match std::fs::create_dir(&path) {
            Ok(()) => {
                return match std::fs::symlink_metadata(&path) {
                    Ok(made) => Ok((path, (made.dev(), made.ino()))),
                    Err(error) => {
                        let _ = std::fs::remove_dir(&path);
                        Err(error)
                    }
                };
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    unreachable!("there is a number no folder has")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::tests::TestDirectory;

    /// A name the daemon picks is one Git can make beside every branch there is: no branch's, and neither the folder
    /// of one nor in the folder of one.
    #[test]
    fn the_daemon_names_a_branch_by_the_lowest_number_git_can_make_beside_the_branches_there_are() {
        assert_eq!(unused_branch(&[]), "nullcode-1");
        assert_eq!(unused_branch(&["main", "nullcode-1", "nullcode-3"]), "nullcode-2");
        assert_eq!(unused_branch(&["nullcode-1/old", "nullcode-2"]), "nullcode-3");
        assert_eq!(unused_branch(&["nullcode", "nullcode/1", "nullcode-10"]), "nullcode-1");
    }

    #[test]
    fn a_repository_is_named_by_its_folder_or_by_its_bare_git_directory() {
        assert_eq!(repository_name("/home/someone/project/.git"), "project");
        assert_eq!(repository_name("/srv/git/site.git"), "site");
        assert_eq!(repository_name("/srv/git/plain"), "plain");
        assert_eq!(repository_name("/.git"), "repository");
    }

    /// The variables taken out of `git`'s environment are the ones Git itself lists as local to a repository, so a
    /// Git that lists another fails this, rather than the daemon's leaving it in.
    #[tokio::test]
    async fn the_variables_taken_out_of_gits_environment_are_those_git_lists_as_local_to_a_repository() {
        let directory = TestDirectory::new();
        std::fs::create_dir_all(&directory.0).unwrap();

        let listed =
            Git::with_settings("/dev/null").run(&directory.0, Purpose::Read, ["rev-parse", "--local-env-vars"]).await;

        let mut listed: Vec<String> = listed.unwrap().stdout.lines().map(str::to_owned).collect();
        let mut taken = LOCAL_VARIABLES.map(str::to_owned).to_vec();
        listed.sort();
        taken.sort();
        assert_eq!(taken, listed);
    }

    /// Every `git` the daemon runs is told never to contact a remote, never to ask anything, and to start nothing in
    /// the background; a read of where a folder stands is also told to run no hook and no pager and to take no
    /// optional lock, and taking away what a start made to run no hook. Of the daemon's environment it is given all but the variables local to a repository: nothing
    /// else is taken out, so the user's own settings for Git, such as who they are, or a trace, are kept.
    #[test]
    fn git_is_told_never_to_fetch_ask_or_start_anything_and_a_read_besides_to_run_nothing() {
        let all = ["-c", "core.fsmonitor=false", "-c", "maintenance.auto=false", "-c", "gc.auto=0"];
        let read = [&["--no-pager"][..], &all, &["-c", "core.hooksPath=/dev/null", "status"]].concat();
        let make = [&all[..], &["status"]].concat();
        let undo = [&all[..], &["-c", "core.hooksPath=/dev/null", "status"]].concat();
        let set =
            [("GIT_ALLOW_PROTOCOL", ""), ("GIT_NO_LAZY_FETCH", "1"), ("GIT_TERMINAL_PROMPT", "0"), ("LANGUAGE", "C")];
        let read_set = [&set[..], &[("GIT_OPTIONAL_LOCKS", "0")]].concat();
        let purposes =
            [(Purpose::Read, read, read_set), (Purpose::Make, make, set.to_vec()), (Purpose::Undo, undo, set.to_vec())];
        for (purpose, args, set) in purposes {
            let command = Git::installed().command(Path::new("/"), purpose, ["status"]);
            let command = command.as_std();

            let given: Vec<&OsStr> = command.get_args().collect();
            let mut taken: Vec<&OsStr> =
                command.get_envs().filter(|(_, value)| value.is_none()).map(|(name, _)| name).collect();
            let mut changed: Vec<(&OsStr, &OsStr)> =
                command.get_envs().filter_map(|(name, value)| Some((name, value?))).collect();
            let mut local: Vec<&OsStr> = LOCAL_VARIABLES.iter().map(OsStr::new).collect();
            let mut set: Vec<(&OsStr, &OsStr)> =
                set.iter().map(|(name, value)| (OsStr::new(*name), OsStr::new(*value))).collect();
            taken.sort();
            local.sort();
            changed.sort();
            set.sort();
            assert_eq!(given, args.iter().map(OsStr::new).collect::<Vec<_>>(), "{purpose:?}");
            assert_eq!(taken, local, "{purpose:?}");
            assert_eq!(changed, set, "{purpose:?}");
        }
    }

    /// A folder made for a worktree is named for its repository or its branch, readably, but is always one folder of
    /// its own in the folder it is made in, and short enough for any system's names: never `.` or `..`, never hidden,
    /// never read as an option, never empty, and with no slash or control character in it.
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

    /// A folder in no repository is no failure: Git has nothing to say of it.
    #[tokio::test]
    async fn git_says_nothing_of_a_folder_in_no_repository() {
        let directory = TestDirectory::new();
        std::fs::create_dir_all(&directory.0).unwrap();

        assert_eq!(Git::with_settings("/dev/null").head(&directory.0).await, None);
    }
}
