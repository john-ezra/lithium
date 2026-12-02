//! The user's own `git`, which the daemon runs to learn where a thread's folder stands, and to make a worktree for a
//! thread and remove it. It is found on the daemon's `PATH` and runs as the user's own tool would: in the daemon's
//! environment, but for the variables that would name another repository than the folder's, with its arguments passed
//! as a list and never through a shell. Settings given to Git in that environment are the user's own, as his settings
//! file is, and are kept, whatever a `git` is run for. What `git` prints is content: it reaches the user in a refusal,
//! without the password of any address in it, and nowhere else, never the daemon's log.
//!
//! What Git may do for Lithium:
//!
//! - Making a worktree the user asked for is the user's own Git at work, as the user's own `git worktree add` would
//!   be, so what it may reach is the user's settings and environment to say, and the daemon's to leave as they are. A
//!   partial clone's worktree is made with what the clone lacks fetched from its remote, through whatever programs
//!   Git starts for the remote's transport, `ssh` among them, and a hook the making runs may reach a remote too.
//!   Every other `git` is the daemon's own doing, and, but for the fetch of a branch's upstream below, reaches no
//!   remote: it is told it may use no transport at all, which Git since 2.6.1 holds to above every setting, the
//!   user's, the repository's, and one on a command line, and not to fetch what a partial clone lacks, which Git
//!   since 2.45 holds to by starting no fetch at all; each replaces whatever the daemon's environment said of it.
//!   [`Purpose::reaches`] is where that line is drawn. A new branch starts from the commit of the branch the user
//!   chose as its base, or else the commit the folder is at.
//! - Each `git` of a start, which may wait on a remote, is ended after [`MAKING_LIMIT`], so that a remote that never
//!   answers holds the user only that long. A start waits for another start's making of a worktree of the same
//!   repository for as long as that takes.
//! - Neither Git nor `ssh` asks the user anything, by any route, whatever a `git` is run for: Git is told not to
//!   prompt at a terminal, and to run no program to ask with, neither its own nor `ssh`'s, whatever the user's
//!   settings or environment name, and is given no program of `ssh`'s to ask with for anything it starts to find; it
//!   has nothing to read on its input; and it has no terminal, as the leader of a session of its own. A helper the
//!   user set to give Git a password, as a credential helper, is his own program and does as it does for his own
//!   `git`, and so does an agent holding his keys; what Git needed to ask for and could not, it says at once in its
//!   refusal.
//! - It starts nothing to go on in the background: no fsmonitor and no maintenance. Whatever is left in its session
//!   when it ends, as of a hook's, is ended as an adapter's process group is, and so is everything in it when the
//!   daemon stops, which then takes away whatever a start it cut off had made. A `git` is done once its session has
//!   ended, or been given up on, with what it wrote by then, whatever still holds its output open, as a program it
//!   started that left the session, or one that outlived being killed. Of what it prints the daemon reads only so
//!   much, as [`PRINTED`] says, and ends it past that; of what it says, it keeps the last [`SAID`].
//! - Making a worktree is a checkout, which runs the hooks and filters the user or the repository set up for one, as
//!   the user's own `git worktree add` does; a diff runs the filters too, as the user's own `git diff` does.
//! - A start that does not finish takes away the worktree and the branch it made, as `git worktree remove --force`
//!   and `git branch -D` take them, with no hook run, and says what Git could not take away is left. What Git fetched
//!   into the repository on the way is the repository's, as under the user's own `git`, and stays.
//! - Reading where a folder stands, which the daemon does by itself, runs nothing: no hook, no pager, no fsmonitor,
//!   and no filter, since neither command it runs converts a file's contents; it takes no lock it can do without, so
//!   it never writes the index; and a read that does not end in [`READ_LIMIT`] is ended.
//! - Counting what a worktree holds that no commit does, which the daemon does when a client asks whether deleting a
//!   thread could remove its worktree, is the user's plain `git status`, read as that is, but for the filters the
//!   repository sets up, which `git status` runs, as the user's own does, where it compares a file's contents.
//! - Removing a worktree, which the user asks for as he deletes its thread, is `git worktree remove --force`, of the
//!   daemon's own doing, each `git` of it ended if it is not done by [`REMOVAL_LIMIT`]: it removes the folder, whatever
//!   it holds, and Git's record of it, and leaves the branch. A worktree already gone counts as removed once Git has
//!   pruned its record. What Git says of a removal it refuses may name what is in the worktree, so the daemon says
//!   only that it refused.
//! - Reading what changed in a folder, which the daemon does when the user asks, is a read as that is, which runs no
//!   program of the user's for diffs and nothing in a submodule, and is bounded in time and in what it reads, as
//!   [`diff`] says.
//! - The Git actions of a thread, which the user asks for one at a time, are [`actions`]: a commit, a new branch for
//!   one, and the reads that say what a commit would hold, which run in the folder and reach no remote; and a push
//!   and a pull, which are the user's own Git reaching the remote his settings name, as his own `git push` and
//!   `git pull` would. Those two are the only `git` of an action that reaches anything.
//! - The branches of a folder's repository, which the daemon lists when a client asks, for a thread yet to start, are
//!   [`branches`]': a read as where a folder stands is, which reaches no remote. Moving the folder to another branch,
//!   which the user asks for there, is the user's own `git checkout`, as his own would be: it runs the hooks he set up
//!   for one, fetches what a partial clone lacks of the branch, as his own would, and is given as long as it takes.
//!   It, a push, and a pull are [`Purpose::Reach`]'s.
//! - Keeping a branch's upstream current, which the daemon does by itself where a client asks how a thread's folder
//!   stands for its Git actions, is [`upstream`]'s: a fetch from the remote the branch's upstream is on, as the
//!   user's settings name it, which no one asked for by name, so that it runs no hook, is ended at
//!   [`upstream::FETCH_LIMIT`], and neither holds up nor fails the read that started it. A repository with no such
//!   remote is fetched from nowhere.
//! - A thread's checkpoints, which the daemon makes by itself as each turn begins and ends, and restores when the user
//!   rewinds a thread with its files, and lets go of as it is deleted, are [`checkpoint`]'s: commits of the folder's
//!   files, under refs of the daemon's own, made through an index of their own so that the user's is left as it was,
//!   which run no hook and reach no remote, and each `git` of which is ended at its deadline.
//! - Git speaks untranslated, whatever the user's language, as the daemon reads some of what it says.

pub(crate) mod actions;
mod branches;
mod checkpoint;
mod diff;
mod upstream;

use crate::child::group::{Groups, Kept, Written};
use crate::store::Worktree;
use lithium_protocol::{Head, Uncommitted};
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

/// The prefix of the branches the daemon names itself, each followed by a number. It has no slash, so that no one
/// branch can stand in the way of every number, as a branch `lithium` would of every `lithium/<number>`.
const BRANCHES: &str = "lithium-";

/// The longest, in bytes, of a name the daemon gives a folder it makes for a worktree, well within any system's.
const FOLDER_NAME_LIMIT: usize = 64;

/// The variables that say which repository Git acts on: its Git directory, its work tree, its index, and its objects.
/// Each is taken out of the environment of every `git` the daemon runs, so that the repository is always the one the
/// thread's folder is in, even for a daemon started where they are set, as inside a Git hook. Every other variable Git
/// reads is the user's, kept as his settings file is, but for [`ASKS_WITH`] and those the daemon replaces.
const REPOSITORY_VARIABLES: [&str; 6] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
];

/// The program `ssh` asks with, which an `ssh` before OpenSSH 8.4 runs whatever [`ENVIRONMENT`] says, and which a
/// program Git starts may run itself. It is taken out of the environment of every `git` the daemon runs, so that
/// nothing Git starts finds a program to ask with.
const ASKS_WITH: &str = "SSH_ASKPASS";

/// Settings every `git` the daemon runs is given on its command line, where they outrank the repository's and the
/// user's, those given in the environment among them, and which reach every `git` it starts in turn, as a hook's. A
/// test gives them to every `git` it runs itself too, so that none starts anything that outlives the test.
pub const SETTINGS: [&str; 3] = [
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

/// The longest each `git` of a start may take before it is ended and what the start made taken away: far longer than
/// Git takes to fetch what a worktree lacks over any working link, and short enough that a remote that never answers,
/// which Git would wait on for ever, leaves the user waiting only that long.
const MAKING_LIMIT: Duration = Duration::from_secs(10 * 60);

/// The most the daemon reads of what a `git` prints, but for the list of a repository's branches: a value, as a path,
/// a branch's name, or a commit, or a folder's one entry in a commit, or nothing, which each is far shorter than. A
/// `git` that prints more, as a hook may in a checkout, is ended and refused.
const PRINTED: usize = 64 * 1024;

/// The most the daemon reads of the list of a repository's branches: some ten times the list of twenty-five thousand,
/// which is a megabyte and a half.
const BRANCHES_PRINTED: usize = 16 * 1024 * 1024;

/// The most the daemon reads of what `git status` lists of a worktree: some hundred thousand paths, which a folder Git
/// does not track lists as one.
const STATUS_PRINTED: usize = 16 * 1024 * 1024;

/// The longest each `git` of removing a worktree may take before it is ended, as long as T3 Code gives it: far longer
/// than Git takes to remove a worktree on a working disk, and short enough that a filesystem that does not answer holds
/// the user's deletion only that long.
const REMOVAL_LIMIT: Duration = Duration::from_secs(5 * 60);

/// The longest each `git` of a Git action but a push or a pull may take before it is ended, as long as T3 Code gives a
/// commit, whose hooks may run a project's whole checks.
const ACTION_LIMIT: Duration = Duration::from_secs(10 * 60);

/// The most the daemon keeps of what a `git` says, its last lines, which are what it failed with: far more than Git
/// says of any failure, and little enough that a hook that says much more holds only that much of the daemon.
const SAID: usize = 64 * 1024;

/// Each `git` as the log names it, should its group outlive being ended.
const NAMED: &str = "a git the daemon ran";

/// What every `git` the daemon runs is given in its environment, in place of what the daemon's says of the same, so
/// that it never asks anything, by any route, and so never waits on an answer no one is there to give, and speaks
/// untranslated. What the user's own settings answer with, without asking, as a credential helper or an agent holding his
/// keys, still works.
const ENVIRONMENT: [(&str, &str); 4] = [
    // Not to ask for a user name or a password at a terminal, which it has none of.
    ("GIT_TERMINAL_PROMPT", "0"),
    // Nor to run a program to ask with, which could put a window on the screen of a machine no one is at. Set empty,
    // it outranks the program `core.askPass` names, and any [`ASKS_WITH`] names, which Git would otherwise run.
    ("GIT_ASKPASS", ""),
    // Nor to have `ssh` run one, for a passphrase, a password, or a host it does not know, since OpenSSH 8.4.
    ("SSH_ASKPASS_REQUIRE", "never"),
    // Its words untranslated, as the daemon reads some of them: the marks [`refused`] takes away. Only the language of
    // messages: never how text is read.
    ("LANGUAGE", "C"),
];

/// What every `git` the daemon runs of its own doing, but the fetch of a branch's upstream, is given besides, in place
/// of what the daemon's environment says of the same, so that it reaches no remote.
const REACHES_NOTHING: [(&str, &str); 2] = [
    // No transport at all, and so no remote, no `ssh`, and no credential helper: an empty list of those allowed, which
    // outranks every setting.
    ("GIT_ALLOW_PROTOCOL", ""),
    // Not to fetch what a partial clone lacks, which Git honors since 2.45 by starting no fetch at all, where an older
    // Git starts one that is refused its transport.
    ("GIT_NO_LAZY_FETCH", "1"),
];

/// What a `git` command is run for, which decides all of how it runs.
#[derive(Clone, Copy, Debug)]
enum Purpose {
    /// To read where a folder stands, of the daemon's own doing, which runs nothing the user or the repository set
    /// up, changes nothing, and is ended after [`READ_LIMIT`].
    Read,
    /// To find, on the way to making the worktree the user asked for, what it is to be made from and on, which runs
    /// nothing the user or the repository set up and changes nothing, and is ended after [`MAKING_LIMIT`].
    Find,
    /// To make the worktree the user asked for, and its branch, ended after [`MAKING_LIMIT`].
    Make,
    /// To take away what a start made, which runs nothing the user or the repository set up, goes on while the
    /// daemon stops until every start it cut off has, and is ended after [`MAKING_LIMIT`], as a making is.
    Undo,
    /// To tell what changed in a folder, of the user's asking, which is a read as [`Self::Read`] is, but is ended at
    /// the diff's deadline.
    Compare(diff::Deadline),
    /// To remove a worktree the user asked to remove, which runs nothing the user or the repository set up, and is
    /// ended after [`REMOVAL_LIMIT`].
    Remove,
    /// To read what a commit would hold, staging it in an index and object store of the daemon's own beside the
    /// repository's, so that nothing of the repository changes: it runs nothing the user or the repository set up,
    /// but for the filters a staging runs, and is ended after [`ACTION_LIMIT`].
    Draft,
    /// To change the repository as a Git action the user asked for does locally, a commit or a new branch: it runs
    /// the hooks the user or the repository set up, as the user's own `git commit` does, reaches no remote, and is
    /// ended after [`ACTION_LIMIT`].
    Act,
    /// To make, read, restore, or let go of a thread's checkpoint, which runs nothing the user or the repository set
    /// up, but for the filters a staging or a restore runs, reaches no remote, and is ended at its deadline.
    Checkpoint(diff::Deadline),
    /// To push, to pull, or to move a folder to another branch, as the user asked: the user's own Git, which reaches
    /// the remote his settings name, runs the hooks they set up, and is given as long as it takes, as T3 Code gives
    /// it, since ending a checkout part way through would leave the folder half updated.
    Reach,
    /// To fetch a branch's upstream, of the daemon's own doing: it reaches the remote the user's settings name, runs
    /// nothing the user or the repository set up, and is ended after [`upstream::FETCH_LIMIT`].
    Refresh,
}

impl Purpose {
    /// Whether the `git` may reach whatever the user's settings and environment let it: one on the way to making
    /// the worktree the user asked for, as the user's own `git worktree add` would, a push or a pull the user asked
    /// for, and the fetch of a branch's upstream; and not any other of the daemon's own doing, which reaches no
    /// remote.
    fn reaches(self) -> bool {
        matches!(self, Self::Find | Self::Make | Self::Reach | Self::Refresh)
    }
}

/// How the daemon runs `git`.
#[derive(Clone)]
pub struct Git {
    /// The environment every `git` starts from, in place of the daemon's, if not the daemon's.
    environment: Option<Vec<(OsString, OsString)>>,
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
    /// How long a read of where a folder stands and a diff may each take: [`READ_LIMIT`] and [`diff::DIFF_LIMIT`], but
    /// for a test given [`Self::with_limit`].
    read_limit: Duration,
    diff_limit: Duration,
    /// The fetches of branches' upstreams, under way and lately ended.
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

/// What a start makes of a worktree, which is all it may take away.
struct Making {
    /// The repository's Git directory, which all its worktrees share.
    repository: PathBuf,
    /// The folder of the worktree, which no folder had before.
    directory: PathBuf,
    /// The branch, which no branch had before, and the commit the start puts it at.
    branch: String,
    commit: String,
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

/// Whether a folder is inside a Git work tree, as [`Git::work_tree`] finds.
pub(crate) enum WorkTree {
    /// Inside the work tree whose top this is.
    Inside(String),
    Outside,
    /// Git could not be run to its end, so nothing is known.
    Unsaid,
}

/// Why a `git` could not be run where there is none to run, in words for the user.
const NOT_INSTALLED: &str = "git is not installed, or not on the daemon's PATH";

/// What a `git` command ended with.
struct Ran {
    /// Its exit status's code, which a command ended by a signal has none of.
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

impl Git {
    /// The `git` on the daemon's `PATH`, with the user's own settings.
    pub fn installed() -> Self {
        Self::default()
    }

    /// The `git` on the daemon's `PATH`, taking its settings from `file` alone, and from no file of the system's, and
    /// given nothing of the daemon's environment but that `PATH`, for a test, whose result then depends neither on the
    /// user's or the system's settings for Git, nor on what the shell that runs it sets, and which asks no credential
    /// helper but one the test names.
    pub fn with_settings(file: impl Into<PathBuf>) -> Self {
        let file = file.into().into_os_string();
        let mut environment = vec![("GIT_CONFIG_GLOBAL".into(), file.clone()), ("GIT_CONFIG_SYSTEM".into(), file)];
        // Read no settings file of the system's, of which a system's Git may keep one of its own beside the one
        // `GIT_CONFIG_SYSTEM` names, as Apple's does, which names a credential helper.
        environment.push(("GIT_CONFIG_NOSYSTEM".into(), "1".into()));
        environment.extend(std::env::var_os("PATH").map(|path| ("PATH".into(), path)));
        Self { environment: Some(environment), ..Self::default() }
    }

    /// This, with `limit` in place of the daemon's own limit on each read of where a folder stands and each diff, for a
    /// test of what they do rather than of how long they may take: limits
    /// short enough for the user to wait out are short enough for a slow machine to pass, failing the test for that
    /// alone. A start's limit on making its worktree is long enough already.
    pub fn with_limit(self, limit: Duration) -> Self {
        Self { read_limit: limit, diff_limit: limit, ..self }
    }

    /// This, with `variables` in the environment every `git` starts from besides, as though the daemon had been
    /// started where they are set.
    #[cfg(test)]
    pub(crate) fn given(mut self, variables: &[(&str, &OsStr)]) -> Self {
        let environment = self.environment.as_mut().expect("only a test's git, with an environment of its own");
        environment.extend(variables.iter().map(|(name, value)| (name.into(), value.into())));
        self
    }

    /// Runs no more `git` but to take away what a start made, ends every `git` running, waits for every start it cut
    /// off to take away what it made, and then ends the last of those too. It returns once every session has ended.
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
        let on = self.run(folder, Purpose::Read, PRINTED, ["symbolic-ref", "--quiet", "--short", "HEAD"]).await.ok()?;
        match on.code {
            Some(0) => Some(Head::Branch(on.value().to_owned())),
            // Not a branch: a commit.
            Some(1) => {
                let at = self.run(folder, Purpose::Read, PRINTED, ["rev-parse", "--short", "HEAD"]).await.ok()?;
                (at.code == Some(0)).then(|| Head::Detached(at.value().to_owned()))
            }
            _ => None,
        }
    }

    /// The commit `folder` is at, by its full id, or `None` for a folder in no repository or one with no commit yet,
    /// or when `git` cannot say.
    pub(crate) async fn commit(&self, folder: &Path) -> Option<String> {
        let _reading = self.reading.acquire().await.expect("the reads are never closed");
        let at = ["rev-parse", "--verify", "--quiet", "HEAD^{commit}"];
        let at = self.run(folder, Purpose::Read, PRINTED, at).await.ok()?;
        (at.code == Some(0)).then(|| at.value().to_owned())
    }

    /// Whether `folder` is inside a Git work tree, and the top of the one it is inside, as T3 Code asks of its home:
    /// a folder Git refuses to say it of is inside none, as is any folder where `git` is not installed.
    pub(crate) async fn work_tree(&self, folder: &Path) -> WorkTree {
        let _reading = self.reading.acquire().await.expect("the reads are never closed");
        let asked = ["rev-parse", "--is-inside-work-tree", "--show-toplevel"];
        match self.run(folder, Purpose::Read, PRINTED, asked).await {
            Ok(said) if said.code != Some(0) => WorkTree::Outside,
            Ok(said) => match said.stdout.split_once('\n') {
                Some(("true", top)) => WorkTree::Inside(top.strip_suffix('\n').unwrap_or(top).to_owned()),
                _ => WorkTree::Outside,
            },
            Err(why) if why == NOT_INSTALLED => WorkTree::Outside,
            Err(_) => WorkTree::Unsaid,
        }
    }

    /// The files under `folder` that Git does not ignore, tracked or not, by their paths from it, as many as `most`
    /// bytes of their paths hold; or `None` for a folder in no repository, or when `git` cannot say.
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

    /// Makes a worktree of the repository `folder` is in, in a folder of its own under `worktrees`, on a new branch
    /// named `branch`, or `lithium-` and the lowest number no branch has, from the commit `base` names, or else the
    /// commit `folder` is at. A new branch from a remote branch tracks it, as T3 Code has one. A thread started in a
    /// folder below the repository's top works in the same folder of the worktree. The error says, for the user, why
    /// there is none, in Git's own words where Git refused, and nothing is left made, or else it says what is.
    pub(crate) async fn make_worktree(
        &self,
        folder: &Path,
        branch: Option<&str>,
        base: Option<&str>,
        worktrees: &Path,
    ) -> Result<Made, String> {
        let starting = Starting::new(&self.starts);
        // Else read as an option; Git refuses every other name it would not give a branch as it makes it.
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
        )?;
        let Some(path) = directory.to_str().map(str::to_owned) else {
            return Err("the folder the daemon makes worktrees in has a name that is not UTF-8".to_owned());
        };
        let made = Making { repository: PathBuf::from(&repository), directory, branch, commit };
        let worktree = Worktree { path, branch: made.branch.clone(), repository };
        let working = if prefix.is_empty() { made.directory.clone() } else { made.directory.join(&prefix) };
        // Only a branch Git made for the start is the start's to take away.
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
        Ok(Made { folder, worktree, made, _starting: starting })
    }

    /// Renames the branch `old`, of the repository `folder` is in, to `wanted`, or, where a branch has that name or
    /// is in its way, to the first of `wanted` and a number after it that none is, as T3 Code finds one, and returns
    /// the name it took. Held while another branch of the repository is named or made, so that no two take one name.
    /// The error says, for the user, why it was not renamed, in Git's words where Git refused.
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

    /// What the worktree whose top folder is `worktree` holds that no commit does, as the user's plain `git status`
    /// lists it, or `None` where Git cannot say.
    pub(crate) async fn uncommitted(&self, worktree: &Path) -> Option<Uncommitted> {
        let _reading = self.reading.acquire().await.expect("the reads are never closed");
        let status = self.run(worktree, Purpose::Read, STATUS_PRINTED, ["status", "--porcelain"]).await.ok()?;
        if status.code != Some(0) {
            return None;
        }
        // A path per line, quoted where its name holds a line break, and one Git does not track marked `??`.
        let (untracked, changed): (Vec<&str>, Vec<&str>) =
            status.stdout.lines().partition(|line| line.starts_with("??"));
        Some(Uncommitted { changed: changed.len() as u64, untracked: untracked.len() as u64 })
    }

    /// Removes `worktree`, whatever it holds, and Git's record of it, leaving its branch, by [`REMOVAL_LIMIT`] from
    /// when it began, or else ends it then. One already gone counts as removed once Git has pruned its record. The
    /// error says, for the user, why it was not removed.
    pub(crate) async fn remove_worktree(&self, worktree: &Worktree) -> Result<(), String> {
        let repository = Path::new(&worktree.repository);
        let removing = ["worktree", "remove", "--force", "--", worktree.path.as_str()];
        let removed = self.run(repository, Purpose::Remove, PRINTED, removing).await?;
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

    /// What is held while a worktree of the repository whose Git directory is `repository`, as Git names it, is made.
    fn making_of(&self, repository: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut making = self.making.lock().expect("the locks are only ever looked up");
        making.entry(repository.to_owned()).or_default().clone()
    }

    /// `why` a start failed, once the worktree it `made` is taken away, and what is left if not all of it can be.
    pub(crate) async fn undone(&self, made: &Made, why: String) -> String {
        self.take_away(&made.made, why).await
    }

    /// `why` a start failed, once the worktree and the branch it `made` are taken away, as `git worktree remove --force`
    /// and `git branch -D` take them, with what Git could not take away and is still there.
    async fn take_away(&self, made: &Making, why: String) -> String {
        let repository = made.repository.as_path();
        let mut left = Vec::new();
        let worktree =
            [OsStr::new("worktree"), OsStr::new("remove"), OsStr::new("--force"), made.directory.as_os_str()];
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

    /// Has the new `branch` track `base`, where that is a remote branch, as T3 Code's new branch from one does, so
    /// that a push and a pull request of it go as T3 Code's would. A branch that cannot is left as it is, tracking
    /// nothing, as T3 Code leaves one.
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

    /// Where `folder` stands in its repository, for a worktree to be made from it, from the commit `base` names, or
    /// else the folder's. The error says, for the user, why one cannot be.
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
            // The folder's entry in the commit, named from the top and taken as written, which says nothing of a
            // folder the commit does not have and fails only where Git cannot read the commit's folders.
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

    /// Runs `git` in `folder` for `purpose` with `args`, as [`output`](Self::output) does, and refuses it if it printed
    /// more than `printed` bytes.
    async fn run(
        &self,
        folder: &Path,
        purpose: Purpose,
        printed: usize,
        args: impl IntoIterator<Item = impl AsRef<OsStr>>,
    ) -> Result<Ran, String> {
        let written = self.output(folder, purpose, printed, args).await?;
        if written.cut {
            return Err("Git printed more than the daemon reads of it, so the daemon ended it".to_owned());
        }
        let text = |bytes: Vec<u8>| String::from_utf8_lossy(&bytes).into_owned();
        Ok(Ran { code: written.status.code(), stdout: text(written.stdout), stderr: text(written.stderr) })
    }

    /// Runs `git` in `folder` for `purpose` with `args`, as [`command`](Self::command) has it, in a session of its own,
    /// to its end and the end of its session, with what it wrote by then, of which it reads no more than `printed`
    /// bytes of what it prints, ending it past that, and the last [`SAID`] of what it says. The error says, for the user, why it could not run, or why it was ended at its deadline.
    async fn output(
        &self,
        folder: &Path,
        purpose: Purpose,
        printed: usize,
        args: impl IntoIterator<Item = impl AsRef<OsStr>>,
    ) -> Result<Written, String> {
        self.output_given(folder, purpose, printed, args, &[]).await
    }

    /// Runs `git` as [`output`](Self::output) does, with `given` in its environment besides.
    async fn output_given(
        &self,
        folder: &Path,
        purpose: Purpose,
        printed: usize,
        args: impl IntoIterator<Item = impl AsRef<OsStr>>,
        given: &[(&str, &OsStr)],
    ) -> Result<Written, String> {
        self.output_fed(folder, purpose, printed, args, given, None).await
    }

    /// Runs `git` as [`output_given`](Self::output_given) does, reading `input`, if given, in place of nothing.
    async fn output_fed(
        &self,
        folder: &Path,
        purpose: Purpose,
        printed: usize,
        args: impl IntoIterator<Item = impl AsRef<OsStr>>,
        given: &[(&str, &OsStr)],
        input: Option<std::fs::File>,
    ) -> Result<Written, String> {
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
        let written = git.output_when(limit, Kept { stdout: printed, stderr: SAID }).await;
        if ended.load(Ordering::Relaxed) {
            return Err(overran());
        }
        written.map_err(cannot)
    }

    /// The top folder of the repository whose Git directory is `directory`, where Git's records of a Git directory
    /// kept apart from its folder, as a submodule's is, name one; else `None`. It is read at once, for the daemon as it
    /// starts, rather than awaited, and so without the limit a read is given: Git reads only the directory's settings.
    pub(crate) fn recorded_top(&self, directory: &Path) -> Option<PathBuf> {
        let mut command = self.command(directory, Purpose::Read, ["rev-parse", "--show-toplevel"]);
        let read = command.as_std_mut().output().ok().filter(|read| read.status.success())?;
        let top = String::from_utf8(read.stdout).ok()?;
        top.strip_suffix('\n').filter(|top| !top.is_empty()).map(PathBuf::from)
    }

    /// `git`, to run in `folder` for `purpose` with `args`, in the daemon's environment but for the variables that
    /// name a repository or a program to ask with, and as this
    /// module says Git may run for Lithium.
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

/// Why a command that said `stderr` failed, for the user: `context`, then what Git said, without the words that mark
/// how serious it is, without the hints, which name commands the user is not running, and without the name and
/// password of any address that has a password, whatever printed it. Each line Git wrote is a statement of its own,
/// set off from the next by a semicolon, but for one Git ended itself, as a line that introduces a list does with a
/// colon.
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

/// Appends `line` to `into` without the name and password of any address in it that has a password: of each run of
/// it between spaces and slashes that, but for the quotes or brackets it opens with, holds an `@` with a host after
/// it and a colon before it, all before its last `@`. That is the part before the host of an address, with or without
/// a scheme, written as Git and curl write one, and a name without a password, as `git@` in an address of `ssh`'s, is
/// left as it is.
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

/// `limit`, a whole number of minutes, in words.
fn minutes(limit: Duration) -> String {
    format!("{} minutes", limit.as_secs() / 60)
}

const _: () = assert!(MAKING_LIMIT.as_secs().is_multiple_of(60), "the user is told the limit in minutes");
const _: () = assert!(REMOVAL_LIMIT.as_secs().is_multiple_of(60), "the user is told the limit in minutes");

/// `lithium-` and the lowest number that makes a name no branch among `branches` has, nor could be made beside them:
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

/// `wanted`, or, where a branch among `branches` has it or is under it, it and the lowest number to 100 after it that
/// none does, as T3 Code finds a name for a branch it renames; with a slash a hyphen where a branch has the name of a
/// folder of it, and the names compared whatever their case, as a filesystem that ignores case would.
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

/// A path for a worktree in the folder `repository` of `worktrees`, named `name`, or `name` and the lowest number from
/// 2 that nothing there has, for `git worktree add` to make: named with every link in `worktrees` resolved, which is
/// made if it is not there.
fn unused_folder(worktrees: &Path, repository: &str, name: &str) -> Result<PathBuf, String> {
    let cannot = |error: io::Error| format!("the daemon cannot make a folder for the worktree: {error}");
    std::fs::create_dir_all(worktrees).map_err(cannot)?;
    let parent = std::fs::canonicalize(worktrees).map_err(cannot)?.join(repository);
    let named = |number| match number {
        1 => parent.join(name),
        number => parent.join(format!("{name}-{number}")),
    };
    Ok((1..).map(named).find(|path| std::fs::symlink_metadata(path).is_err()).expect("there is a number nothing has"))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::store::tests::TestDirectory;

    /// A name the daemon picks is one Git can make beside every branch there is: no branch's, and neither the folder
    /// of one nor in the folder of one.
    #[test]
    fn the_daemon_names_a_branch_by_the_lowest_number_git_can_make_beside_the_branches_there_are() {
        assert_eq!(unused_branch(&[]), "lithium-1");
        assert_eq!(unused_branch(&["main", "lithium-1", "lithium-3"]), "lithium-2");
        assert_eq!(unused_branch(&["lithium-1/old", "lithium-2"]), "lithium-3");
        assert_eq!(unused_branch(&["lithium", "lithium/1", "lithium-10"]), "lithium-1");
    }

    #[test]
    fn a_repository_is_named_by_its_folder_or_by_its_bare_git_directory() {
        assert_eq!(repository_name("/home/someone/project/.git"), "project");
        assert_eq!(repository_name("/srv/git/site.git"), "site");
        assert_eq!(repository_name("/srv/git/plain"), "plain");
        assert_eq!(repository_name("/.git"), "repository");
    }

    /// A folder made for a worktree is named for its repository or its branch, readably, but is always one folder of
    /// its own in the folder it is made in, and short enough for any system's names: never `.` or `..`, never hidden,
    /// never read as an option, never empty, with no slash or control character in it, and, made from a branch's
    /// name, one Git names its record of a worktree by as it is.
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

    /// The whole environment of a `git` a test runs itself: the test's `PATH`, settings read from no file, and an empty
    /// list of credential helpers, given after every file, so that no helper a file named is asked.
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

    /// Runs `git` in `folder` with `args`, reading no one's settings, given the daemon's [`SETTINGS`], and given
    /// nothing of the test's environment but its `PATH`, which must succeed.
    pub(crate) fn git(folder: &Path, args: &[&str]) -> String {
        let mut command = std::process::Command::new("git");
        command.current_dir(folder).args(SETTINGS.iter().flat_map(|setting| ["-c", setting]));
        command.args(args).env_clear().envs(isolated());
        let output = command.output().expect("git runs");
        assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).unwrap().trim_end().to_owned()
    }

    /// A run returns once Git's group has ended, with what Git wrote, and never waits for its pipes to close: a
    /// program Git started that left its group, and holds them open, is not waited on.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_run_returns_once_gits_group_has_ended_though_a_program_that_left_it_holds_its_pipes() {
        let directory = TestDirectory::new();
        std::fs::create_dir_all(&directory.0).unwrap();
        let folder = std::fs::canonicalize(&directory.0).unwrap();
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

    /// Longer than anything a test waits for takes on a loaded machine, so that only a hang reaches it.
    pub(super) const HUNG: Duration = Duration::from_secs(60);

    /// Returns once `done`, checked every few milliseconds, or panics, saying `what` never came, after [`HUNG`].
    async fn until(what: &str, done: impl Fn() -> bool) {
        let hung = std::time::Instant::now() + HUNG;
        while !done() {
            assert!(std::time::Instant::now() < hung, "{what} never came");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// Has `by` pass at once on the runtime's clock, which goes on from there as before.
    async fn time_passes(by: Duration) {
        tokio::time::pause();
        tokio::time::advance(by).await;
        tokio::time::resume();
    }

    /// A repository named `name` in `beside`, on the branch `main`, with one commit, that serves partial clones.
    fn origin(beside: &Path, name: &str) -> PathBuf {
        let origin = beside.join(name);
        std::fs::create_dir_all(&origin).unwrap();
        let origin = std::fs::canonicalize(origin).unwrap();
        git(&origin, &["init", "--quiet", "--initial-branch=main"]);
        std::fs::write(origin.join("README.md"), "A project\n").unwrap();
        git(&origin, &["add", "README.md"]);
        git(&origin, &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "-q", "-m", "First"]);
        git(&origin, &["config", "uploadpack.allowFilter", "true"]);
        origin
    }

    /// A clone named `name` in `beside` of `origin`, made without the contents of any file and with none checked out,
    /// so that a checkout has Git fetch them, from a remote that writes its process id to `answering` when asked, whole
    /// or not at all, and then waits for the test's folder, `beside`, to go, which it does only once the test has ended.
    fn partial_clone_never_answered(beside: &Path, origin: &Path, name: &str, answering: &Path) -> PathBuf {
        let url = format!("file://{}", origin.display());
        git(beside, &["clone", "--quiet", "--filter=blob:none", "--no-checkout", &url, name]);
        let clone = beside.join(name);
        let waits = beside.join(format!("{name}-waits.sh"));
        let script = format!(
            "#!/bin/sh\necho $$ > '{0}.part' && mv '{0}.part' '{0}'\nwhile [ -d '{1}' ]; do sleep 0.05; done\n",
            answering.display(),
            beside.display()
        );
        std::fs::write(&waits, script).unwrap();
        std::fs::set_permissions(&waits, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        git(&clone, &["config", "remote.origin.uploadpack", waits.to_str().unwrap()]);
        clone
    }

    /// Whether nothing a start made in `repository` is left: no worktree's folder in `worktrees`, no branch but
    /// `main`, and no worktree but the repository's own.
    fn nothing_left(repository: &Path, worktrees: &Path) {
        let folders = std::fs::read_dir(worktrees).into_iter().flatten();
        let made = folders.map(|folder| std::fs::read_dir(folder.unwrap().path()).unwrap().count()).sum::<usize>();
        assert_eq!(made, 0, "the worktree's folder is left");
        assert_eq!(git(repository, &["for-each-ref", "--format=%(refname)", "refs/heads/"]), "refs/heads/main");
        assert_eq!(git(repository, &["worktree", "list", "--porcelain"]).matches("worktree ").count(), 1);
    }

    /// A `git` of a start that does not end, as of a making whose remote never answers, is ended after
    /// [`MAKING_LIMIT`], with all Git started for it, the remote's side included, and the start takes away what it made.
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
            async move { git_runs.make_worktree(&partial, None, None, &worktrees).await.err() }
        });
        until("the remote's being asked", || answering.exists()).await;
        time_passes(MAKING_LIMIT).await;
        let reason = tokio::time::timeout(HUNG, making).await.expect("the making was never ended").unwrap();

        let reason = reason.expect("the worktree was made");
        assert_eq!(reason, "Git had not made the worktree after 10 minutes, so the daemon stopped making it");
        let pid: libc::pid_t = std::fs::read_to_string(&answering).unwrap().trim().parse().unwrap();
        // SAFETY: a signal of 0 is never sent; kill only checks that the process is there to take one.
        until("the end of the remote's side of the fetch", || unsafe { libc::kill(pid, 0) } != 0).await;
        nothing_left(&partial, &worktrees);
    }

    /// Answers whatever is asked at an address on this machine's loopback with `answer`, an HTTP response, until it is
    /// dropped; and the address.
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

    /// No `git` the daemon runs can ask anything, by any route: a making whose remote asks for a name and a password,
    /// where the repository's settings and the daemon's environment each name a program to ask with, Git's and
    /// `ssh`'s, runs none of them, nor gives the one `ssh` would run to a helper that runs it itself, and is refused at
    /// once, in Git's words.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_making_whose_remote_asks_for_a_password_runs_no_program_to_ask_with_and_is_refused_in_gits_words() {
        let directory = TestDirectory::new();
        let beside = &directory.0;
        let url = format!("file://{}", origin(beside, "origin").display());
        git(beside, &["clone", "--quiet", "--filter=blob:none", "--no-checkout", &url, "partial"]);
        let partial = beside.join("partial");
        let (asks, asked) = (beside.join("asks.sh"), beside.join("asked"));
        std::fs::write(&asks, format!("#!/bin/sh\necho \"$*\" >> '{}'\necho secret\n", asked.display())).unwrap();
        std::fs::set_permissions(&asks, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        git(&partial, &["config", "core.askPass", asks.to_str().unwrap()]);
        let helper = beside.join("helper.sh");
        std::fs::write(&helper, "#!/bin/sh\nif [ -n \"$SSH_ASKPASS\" ]; then \"$SSH_ASKPASS\" helper; fi\n").unwrap();
        std::fs::set_permissions(&helper, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        git(&partial, &["config", "credential.helper", helper.to_str().unwrap()]);
        let unauthorized = "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"x\"\r\n\
                            Content-Length: 0\r\nConnection: close\r\n\r\n";
        let (answers, address) = answering(unauthorized).await;
        git(&partial, &["config", "remote.origin.url", &format!("http://{address}/x.git")]);
        let program = asks.as_os_str();
        let given = [("GIT_ASKPASS", program), ("SSH_ASKPASS", program), ("SSH_ASKPASS_REQUIRE", OsStr::new("force"))];
        let git_runs = Git::with_settings("/dev/null").given(&given);
        let worktrees = beside.join("worktrees");

        let made = tokio::time::timeout(HUNG, git_runs.make_worktree(&partial, None, None, &worktrees)).await;

        answers.abort();
        let reason = made.expect("the making waited for an answer").err().expect("the worktree was made");
        assert!(reason.starts_with("Git would not make the worktree: "), "{reason}");
        assert!(reason.contains("terminal prompts disabled"), "{reason}");
        assert_eq!(std::fs::read_to_string(&asked).ok(), None, "a program was run to ask");
        nothing_left(&partial, &worktrees);
    }

    /// A refusal carries no address's password, whatever printed it, Git or a program Git ran, and in whichever form
    /// an address takes; and changes nothing else, an address with a name and no password, and an `@` that is in no
    /// address, among them.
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
            let ran = Ran { code: Some(128), stdout: String::new(), stderr: format!("{said}\n") };

            assert_eq!(ran.refused("Git would not"), format!("Git would not: {read}"));
        }
    }

    /// A `git` that prints more than the daemon reads of its answer is ended and refused, saying so, rather than
    /// answering with what it printed first, which would read as a whole answer.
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
