//! The user's own `git`, which the daemon runs to learn where a thread's folder stands, and to make a worktree for a
//! thread and remove it. It is found on the daemon's `PATH` and runs as the user's own tool would: in the daemon's environment, but
//! for the variables that would name another repository than the folder's or have Git write a trace of its workings,
//! with its arguments passed as a list and never through a shell. Settings given to Git in that environment are the
//! user's own, as his settings file is, and are kept, whatever a `git` is run for. What `git` prints is content: it
//! reaches the user in a refusal, without the password of any address in it, and nowhere else, never the daemon's
//! log.
//!
//! What Git may do for Null Code:
//!
//! - Making a worktree the user asked for is the user's own Git at work, as the user's own `git worktree add` would
//!   be, so what it may reach is the user's settings and environment to say, and the daemon's to leave as they are. A
//!   partial clone's worktree is made with what the clone lacks fetched from its remote, through whatever programs
//!   Git starts for the remote's transport, `ssh` among them, and a hook the making runs may reach a remote too.
//!   Every other `git` is the daemon's own doing, and reaches no remote: it is told it may use no transport at all,
//!   which Git since 2.6.1 holds to above every setting, the user's, the repository's, and one on a command line,
//!   and not to fetch what a partial clone lacks, which Git since 2.45 holds to by starting no fetch at all; each
//!   replaces whatever the daemon's environment said of it. [`Purpose::asked`] is where that line is drawn. A new
//!   branch starts from the commit the folder is at.
//! - A start, which may wait on a remote, and on another start's making of a worktree of the same repository, is held
//!   to one deadline, [`MAKING_LIMIT`] from when it began, so that a remote that never answers holds the user only
//!   that long: a wait for the other start is ended then, no `git` of the start is begun after it, and one running
//!   is ended at it.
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
//!   the user's own `git worktree add` does; only that does.
//! - A start that does not finish takes away what it made, within [`UNDO_LIMIT`], and only that, as it knew it before
//!   Git ran: the folder it made, known by its device and inode; Git's record of the worktree, found among the
//!   repository's records by the folder it names; and the branch, which no branch had before, only while it points
//!   where the start put it. A record Git began since the start ran it, which Git could have named for the start's, and
//!   in which it never finished naming the worktree, is said to be left, and left with the branch. Nothing in the
//!   worktree is followed to find any of them, and no hook runs as they are taken away. What Git fetched into the
//!   repository on the way is the repository's, as under the user's own `git`, and stays.
//! - Reading where a folder stands, which the daemon does by itself, runs nothing: no hook, no pager, no fsmonitor,
//!   and no filter, since neither command it runs converts a file's contents; it takes no lock it can do without, so
//!   it never writes the index; and a read that does not end in [`READ_LIMIT`] is ended.
//! - Counting what a worktree holds that no commit does, which the daemon does when a client asks whether deleting a
//!   thread could remove its worktree, is the user's plain `git status`, read as that is, but for the filters the
//!   repository sets up, which `git status` runs, as the user's own does, where it compares a file's contents.
//! - Removing a worktree, which the user asks for as he deletes its thread, is `git worktree remove --force`, of the
//!   daemon's own doing, ended if it is not done by [`REMOVAL_LIMIT`]: it removes the folder, whatever it holds, and
//!   Git's record of it, and leaves the branch. A worktree already gone counts as removed once Git has pruned its
//!   record. What Git says of a removal it refuses may name what is in the worktree, so the daemon says only that it
//!   refused.
//! - Reading what changed in a folder, which the daemon does when the user asks, is a read as that is, in which Git
//!   besides can start no program at all, nor on Linux a thread, so runs no filter, no program of the user's for
//!   diffs, and nothing in a submodule, and is bounded in time and in what it reads, as [`diff`] says.
//!   [`Purpose::Compare`] is where that is set up, in each `git`'s own process before it starts.
//! - Git speaks untranslated, whatever the user's language, as the daemon reads some of what it says.

mod diff;

use crate::child::group::{Groups, Kept, Written};
use crate::store::Worktree;
use nullcode_protocol::{Head, Uncommitted};
use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::process::Command;
use tokio::sync::watch;
use tokio::time::Instant;

/// The prefix of the branches the daemon names itself, each followed by a number. It has no slash, so that no one
/// branch can stand in the way of every number, as a branch `nullcode` would of every `nullcode/<number>`.
const BRANCHES: &str = "nullcode-";

/// The longest, in bytes, of a name the daemon gives a folder it makes for a worktree, well within any system's.
const FOLDER_NAME_LIMIT: usize = 64;

/// The variables that say which repository Git acts on: its Git directory, its work tree and where in it Git is, its
/// index, its objects, its refs and the namespace among them, the files of its own that say how deep its history goes,
/// and the file `git config` reads. Each is taken out of the environment of every `git` the daemon runs, so that the
/// repository is always the one the thread's folder is in, even for a daemon started where they are set, as inside a
/// Git hook. Git lists most of them as local to a repository; not all, so the list is the daemon's own.
///
/// Every other variable Git reads says how the user wants Git to behave, and is his, kept as his settings file is:
/// how to find a repository (`GIT_CEILING_DIRECTORIES`, `GIT_DISCOVERY_ACROSS_FILESYSTEM`), how to read objects
/// (`GIT_NO_REPLACE_OBJECTS`, `GIT_REPLACE_REF_BASE`), how to make a new repository, which the daemon never does,
/// and settings given in the environment (`GIT_CONFIG_COUNT`, `GIT_CONFIG_PARAMETERS`), which the daemon's own
/// outrank as they do his file's; but for those the daemon takes out besides, which [`PATHSPEC_VARIABLES`],
/// [`WORKINGS`], and [`ASKS_WITH`] name, and those it replaces.
const REPOSITORY_VARIABLES: [&str; 14] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_IMPLICIT_WORK_TREE",
    "GIT_PREFIX",
    "GIT_COMMON_DIR",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_QUARANTINE_PATH",
    "GIT_REFERENCE_BACKEND",
    "GIT_NAMESPACE",
    "GIT_SHALLOW_FILE",
    "GIT_GRAFT_FILE",
    "GIT_CONFIG",
];

/// The variables that say how Git reads a pathspec, which are for what the user types. Each is taken out of the
/// environment of every `git` the daemon runs, so that a pathspec the daemon writes is read as it wrote it.
const PATHSPEC_VARIABLES: [&str; 4] =
    ["GIT_LITERAL_PATHSPECS", "GIT_GLOB_PATHSPECS", "GIT_NOGLOB_PATHSPECS", "GIT_ICASE_PATHSPECS"];

/// The variables that have Git, or a program of Git's, write an account of its own workings, which goes to its stderr
/// or to a file: every one whose name begins with [`TRACES`], and these. Each is taken out of the environment of every
/// `git` the daemon runs, since the daemon reads what Git writes to stderr as words for the user, and a trace is not
/// that: it can hold whatever Git handled, an address's password among it.
const WORKINGS: [&str; 3] = ["GIT_CURL_VERBOSE", "GIT_TRANSPORT_HELPER_DEBUG", "GIT_TRANSLOOP_DEBUG"];

/// How the name of each of Git's traces begins.
const TRACES: &str = "GIT_TRACE";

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

/// The longest a start may take to make its worktree, from when it began, waiting for another start included, before
/// what Git is doing is ended and what the start made taken away: far longer than Git takes to fetch what a worktree
/// lacks over any working link, and short enough that a remote that never answers, which Git would wait on for ever,
/// leaves the user waiting only that long.
const MAKING_LIMIT: Duration = Duration::from_secs(10 * 60);

/// The longest taking away what a start made may take, from when it began, before what Git is doing is ended and the
/// start says what is left: far longer than deleting a branch takes, the second Git waits by default for another's
/// lock on the repository's packed branches included, and short enough that a taking away cut off by the daemon's
/// stopping ends well within the time the daemon has to stop.
const UNDO_LIMIT: Duration = Duration::from_secs(3);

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

/// The longest removing a worktree may take before what Git is doing is ended, as long as T3 Code gives it: far longer
/// than Git takes to remove a worktree on a working disk, and short enough that a filesystem that does not answer holds
/// the user's deletion only that long.
const REMOVAL_LIMIT: Duration = Duration::from_secs(5 * 60);

/// The most the daemon keeps of what a `git` says, its last lines, which are what it failed with: far more than Git
/// says of any failure, and little enough that a hook that says much more holds only that much of the daemon.
const SAID: usize = 64 * 1024;

/// Each `git` as the log names it, should its group outlive being ended.
const NAMED: &str = "a git the daemon ran";

/// What every `git` the daemon runs is given in its environment, in place of what the daemon's says of the same, so
/// that it never asks anything, by any route, and so never waits on an answer no one is there to give, writes no
/// trace, and speaks untranslated. What the user's own settings answer with, without asking, as a credential helper or an agent holding his
/// keys, still works.
const ENVIRONMENT: [(&str, &str); 7] = [
    // Not to ask for a user name or a password at a terminal, which it has none of.
    ("GIT_TERMINAL_PROMPT", "0"),
    // Nor to run a program to ask with, which could put a window on the screen of a machine no one is at. Set empty,
    // it outranks the program `core.askPass` names, and any [`ASKS_WITH`] names, which Git would otherwise run.
    ("GIT_ASKPASS", ""),
    // Nor to have `ssh` run one, for a passphrase, a password, or a host it does not know, since OpenSSH 8.4.
    ("SSH_ASKPASS_REQUIRE", "never"),
    // Nor to write any of the three traces the user's system or global settings may also turn on, which these
    // outrank, as [`WORKINGS`] says.
    ("GIT_TRACE2", "0"),
    ("GIT_TRACE2_PERF", "0"),
    ("GIT_TRACE2_EVENT", "0"),
    // Its words, and the system's it quotes, untranslated, as the daemon reads some of them: the marks [`refused`]
    // takes away, and what [`diff`] tells a refused thread by. Only the language of messages: never how text is read.
    ("LANGUAGE", "C"),
];

/// What every `git` the daemon runs of its own doing is given besides, in place of what the daemon's environment says
/// of the same, so that it reaches no remote.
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
    /// nothing the user or the repository set up and changes nothing, and is begun only before, and ended at, the
    /// instant the start's deadline is.
    Find(Instant),
    /// To make the worktree the user asked for, and its branch, begun only before, and ended at, the start's deadline.
    Make(Instant),
    /// To take away what a start made, which runs nothing the user or the repository set up and goes on while the
    /// daemon stops, until every start it cut off has, and is begun only before, and ended at, the instant the taking
    /// away's deadline is.
    Undo(Instant),
    /// To tell what changed in a folder, of the user's asking, which is a read as [`Self::Read`] is, but starts as
    /// [`diff::Comparing`] says, so that it can start no program, and is ended at its deadline.
    Compare(diff::Comparing),
    /// To remove a worktree the user asked to remove, which runs nothing the user or the repository set up, and is
    /// begun only before, and ended at, the instant the removal's deadline is.
    Remove(Instant),
}

impl Purpose {
    /// Whether the `git` is on the way to making the worktree the user asked for, and so the user's own Git, which may
    /// reach whatever the user's settings and environment let it, as the user's own `git worktree add` would; and not
    /// the daemon's own doing, which reaches no remote.
    fn asked(self) -> bool {
        matches!(self, Self::Find(_) | Self::Make(_))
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
    /// Held by each reading of the files Git does not track for a diff until it ends, which may be long after the diff
    /// gave up on it, for a filesystem that does not answer.
    reading_files: Arc<tokio::sync::Semaphore>,
    /// How long a read of where a folder stands, a diff, and a taking away of what a start made may each take:
    /// [`READ_LIMIT`], [`diff::DIFF_LIMIT`], and [`UNDO_LIMIT`], but for a test given [`Self::with_limit`].
    read_limit: Duration,
    diff_limit: Duration,
    undo_limit: Duration,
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
            reading_files: Arc::new(tokio::sync::Semaphore::new(READS_AT_ONCE)),
            read_limit: READ_LIMIT,
            diff_limit: diff::DIFF_LIMIT,
            undo_limit: UNDO_LIMIT,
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
    /// The folders that hold the worktree's and Git's record of it, innermost first, each to take away once it is
    /// empty: the repository's for its records, which Git makes, if it was not there before the start; and the
    /// daemon's for the repository's worktrees, whoever made it, since it is the daemon's own and nothing but those
    /// worktrees is ever in it.
    holders: Vec<PathBuf>,
    /// The names of the records Git kept of the repository's worktrees before the start ran it.
    records: Vec<OsString>,
}

/// A record Git keeps of a worktree, as it bears on a start's.
enum Record {
    /// The one that names the start's worktree, and so the start's own.
    Named(PathBuf),
    /// Those, one or more, in which Git has not finished naming a worktree, which it began after the start looked and
    /// could have named for the start's, as when it is killed between making the record's folder and naming the
    /// worktree in it, and of which one may be the start's.
    Begun(Vec<PathBuf>),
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

    /// This, with `limit` in place of the daemon's own limit on each read of where a folder stands, each diff, and
    /// each taking away of what a start made, for a test of what they do rather than of how long they may take: limits
    /// short enough for the user to wait out are short enough for a slow machine to pass, failing the test for that
    /// alone. A start's limit on making its worktree is long enough already.
    pub fn with_limit(self, limit: Duration) -> Self {
        Self { read_limit: limit, diff_limit: limit, undo_limit: limit, ..self }
    }

    /// This, with `variables` in the environment every `git` starts from besides, as though the daemon had been
    /// started where they are set.
    #[cfg(test)]
    fn given(mut self, variables: &[(&str, &OsStr)]) -> Self {
        let environment = self.environment.as_mut().expect("only a test's git, with an environment of its own");
        environment.extend(variables.iter().map(|(name, value)| (name.into(), value.into())));
        self
    }

    /// Runs no more `git` but to take away what a start made, ends every `git` running, waits for every start it cut
    /// off to take away what it made, and then ends the last of those too. It returns once every session has ended,
    /// which each ending bounds, as a limit of its own bounds the taking away.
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

    /// Makes a worktree of the repository `folder` is in, in a folder of its own under `worktrees`, on a new branch
    /// named `branch`, or `nullcode-` and the lowest number no branch has, from the commit `folder` is at. A thread
    /// started in a folder below the repository's top works in the same folder of the worktree. The error says, for
    /// the user, why there is none, in Git's own words where Git refused, and nothing is left made, or else it says
    /// what is. All of it, the wait for another making of the same repository included, is done by [`MAKING_LIMIT`]
    /// from its start, or else is ended then.
    pub(crate) async fn make_worktree(
        &self,
        folder: &Path,
        branch: Option<&str>,
        worktrees: &Path,
    ) -> Result<Made, String> {
        let starting = Starting::new(&self.starts);
        let until = Instant::now() + MAKING_LIMIT;
        let Found { repository, prefix, commit } = self.find(folder, until).await?;
        let making = self.making_of(&repository);
        let Ok(_making) = tokio::time::timeout_at(until, making.lock()).await else {
            return Err(format!(
                "another worktree was still being made in this repository after {}, so the daemon did not begin this \
                 one",
                minutes(MAKING_LIMIT)
            ));
        };
        let branches = ["for-each-ref", "--format=%(refname)", "refs/heads/"];
        let branches = self.run(folder, Purpose::Find(until), BRANCHES_PRINTED, branches).await?;
        let branches = branches.succeeded("Git cannot list the repository's branches")?;
        // A branch's name holds no line break, which Git refuses in one.
        let branches: Vec<&str> = branches.stdout.lines().filter_map(|line| line.strip_prefix("refs/heads/")).collect();
        let branch = match branch {
            Some(branch) => self.checked(folder, branch, &branches, until).await?,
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
        let holders = records.into_iter().chain([holder]).collect();
        let records = record_names(&real);
        let made = Making { repository: real, directory, identity, branch, commit, holders, records };
        let Some(path) = made.directory.to_str().map(str::to_owned) else {
            let why = "the daemon's state directory has a name that is not UTF-8".to_owned();
            return Err(self.take_away(&made, why).await);
        };
        let worktree = Worktree { path, branch: made.branch.clone(), repository };
        let working = if prefix.is_empty() { made.directory.clone() } else { made.directory.join(&prefix) };
        if let Err(refused) = self.make(folder, &worktree, &made, &prefix, &working, until).await {
            return Err(self.take_away(&made, refused).await);
        }
        let folder =
            working.to_str().expect("a folder in a UTF-8 folder, named in UTF-8, is named in UTF-8").to_owned();
        Ok(Made { folder, worktree, made, _starting: starting })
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
        let (until, repository) = (Instant::now() + REMOVAL_LIMIT, Path::new(&worktree.repository));
        let removing = ["worktree", "remove", "--force", "--", worktree.path.as_str()];
        let removed = self.run(repository, Purpose::Remove(until), PRINTED, removing).await?;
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
        let pruned = self.run(repository, Purpose::Remove(until), PRINTED, ["worktree", "prune"]).await?;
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

    /// Makes the branch `made` names, at its commit, and then `worktree` of the repository `folder` is in, checked out
    /// on it, by `until`, and checks that the folder a thread started from `prefix` would work in, `working`, is one
    /// of the worktree's. The error says, for the user, why not.
    async fn make(
        &self,
        folder: &Path,
        worktree: &Worktree,
        made: &Making,
        prefix: &str,
        working: &Path,
        until: Instant,
    ) -> Result<(), String> {
        let branched = ["branch", made.branch.as_str(), made.commit.as_str()];
        self.run(folder, Purpose::Make(until), PRINTED, branched).await?.succeeded("Git would not make the branch")?;
        let added = ["worktree", "add", "--quiet", worktree.path.as_str(), worktree.branch.as_str()];
        self.run(folder, Purpose::Make(until), PRINTED, added).await?.succeeded("Git would not make the worktree")?;
        let within =
            std::fs::canonicalize(working).is_ok_and(|real| real.starts_with(&made.directory) && real.is_dir());
        if within { Ok(()) } else { Err(format!("{prefix} is no folder of the worktree once it is made")) }
    }

    /// `why` a start failed, once the worktree it `made` is taken away, and what is left if not all of it can be.
    pub(crate) async fn undone(&self, made: &Made, why: String) -> String {
        self.take_away(&made.made, why).await
    }

    /// `why` a start failed, once what it `made` is taken away, with what is left of it, each named whole, if not all
    /// of it can be: the worktree's folder, if it is still the one the start made; then Git's record of the worktree,
    /// or what Git began of one, which is only said, since nothing in it says whose it is; then the folders that
    /// hold those, once they are empty, as [`Making`] says which; then the branch, if it still points where the start
    /// put it. The record and the branch each go only once all before them has, so that nothing left is Git's record
    /// of, or the branch of, a worktree that is gone. A `git` of it not done by [`UNDO_LIMIT`] from when it began is ended then, and what it
    /// was to take away is said to be left.
    async fn take_away(&self, made: &Making, why: String) -> String {
        let until = Instant::now() + self.undo_limit;
        let directory = made.directory.display();
        let record = record_of(&made.repository, &made.directory, &made.records);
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
            Ok(Some(Record::Named(record))) if left.is_empty() && std::fs::remove_dir_all(&record).is_ok() => {}
            Ok(Some(Record::Named(record))) => {
                left.push(format!("Git's record of the worktree at {}", record.display()))
            }
            Ok(Some(Record::Begun(begun))) => {
                let begun: Vec<String> = begun.iter().map(|record| record.display().to_string()).collect();
                let at = if let [one] = &begun[..] { one.clone() } else { format!("one of {}", listed(&begun)) };
                left.push(format!("what Git began of a record of a worktree at {at}"));
            }
            Err(()) => left.push(format!("whatever Git keeps of the worktree in {}", records.display())),
        }
        // Each goes only once nothing is in it, so that what another worktree of the repository needs stays.
        for holder in &made.holders {
            match std::fs::remove_dir(holder) {
                Err(error) if !matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::DirectoryNotEmpty) => {
                    left.push(format!("the empty folder at {}", holder.display()));
                }
                _ => {}
            }
        }
        if let Some(branch) = self.take_branch(made, left.is_empty(), until).await {
            left.push(branch);
        }
        match &left[..] {
            [] => why,
            [one] => format!("{why}, and {one} is left"),
            all => format!("{why}, and {} are left", listed(all)),
        }
    }

    /// Takes away the branch a start `made`, if `may` and it still points at the commit the start put it at, with no
    /// hook to say otherwise; and says what is left of it, if anything, for the user.
    async fn take_branch(&self, made: &Making, may: bool, until: Instant) -> Option<String> {
        let (reference, repository) = (format!("refs/heads/{}", made.branch), made.repository.as_path());
        if may {
            let deleted = self
                .run(repository, Purpose::Undo(until), PRINTED, ["update-ref", "-d", &reference, &made.commit])
                .await;
            if deleted.is_ok_and(|deleted| deleted.code == Some(0)) {
                return None;
            }
        }
        match self
            .run(repository, Purpose::Undo(until), PRINTED, ["rev-parse", "--verify", "--quiet", &reference])
            .await
        {
            // No such branch: Git never made it.
            Ok(at) if at.code == Some(1) => None,
            Ok(at) if at.code == Some(0) && at.value() != made.commit => {
                Some(format!("the branch {}, which points at another commit than the daemon made it at", made.branch))
            }
            _ => Some(format!("the branch {}", made.branch)),
        }
    }

    /// Where `folder` stands in its repository, for a worktree to be made from it by `until`. The error says, for the
    /// user, why one cannot be.
    async fn find(&self, folder: &Path, until: Instant) -> Result<Found, String> {
        let finding = Purpose::Find(until);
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
        let commit = self.run(folder, finding, PRINTED, ["rev-parse", "--verify", "--quiet", "HEAD^{commit}"]).await?;
        let commit = match commit.code {
            Some(0) => commit.value().to_owned(),
            Some(1) => {
                return Err("the repository has no commit yet, so a worktree would have nothing to start from".into());
            }
            _ => return Err(commit.refused("Git cannot tell which commit the folder is at")),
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

    /// `branch`, if Git takes it as the name of a new branch, which no branch among `branches` has, as found by
    /// `until`.
    async fn checked(&self, folder: &Path, branch: &str, branches: &[&str], until: Instant) -> Result<String, String> {
        if branch == "@" {
            return Err("Git reads @ as the commit the folder is at, so it cannot name a branch".to_owned());
        }
        let named = self.run(folder, Purpose::Find(until), PRINTED, ["check-ref-format", "--branch", branch]).await?;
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

    /// Runs `git` in `folder` for `purpose` with `args`, as [`output`](Self::output) does, given no settings of the
    /// caller's own; and refuses it if it printed more than `printed` bytes.
    async fn run(
        &self,
        folder: &Path,
        purpose: Purpose,
        printed: usize,
        args: impl IntoIterator<Item = impl AsRef<OsStr>>,
    ) -> Result<Ran, String> {
        let written = self.output(folder, purpose, printed, &[], args).await?;
        if written.cut {
            return Err("Git printed more than the daemon reads of it, so the daemon ended it".to_owned());
        }
        let text = |bytes: Vec<u8>| String::from_utf8_lossy(&bytes).into_owned();
        Ok(Ran { code: written.status.code(), stdout: text(written.stdout), stderr: text(written.stderr) })
    }

    /// Runs `git` in `folder` for `purpose` with `args`, given `settings` as [`command_given`](Self::command_given)
    /// gives them, in a session of its own, to its end and the end of its session, with what it wrote by then, of which
    /// it reads no more than `printed` bytes of what it prints, ending it past that, and the last [`SAID`] of what it
    /// says. The error says, for the user, why it could not run, or why it was ended at its deadline.
    async fn output(
        &self,
        folder: &Path,
        purpose: Purpose,
        printed: usize,
        settings: &[(&OsStr, &OsStr)],
        args: impl IntoIterator<Item = impl AsRef<OsStr>>,
    ) -> Result<Written, String> {
        let groups = if matches!(purpose, Purpose::Undo(_)) { &self.undoing } else { &self.groups };
        let cannot = |error: io::Error| match error.kind() {
            _ if error.raw_os_error() == Some(diff::UNBOUND) => diff::UNBOUND_SAID.to_owned(),
            io::ErrorKind::NotFound if !folder.is_dir() => format!("{} is not there", folder.display()),
            io::ErrorKind::NotFound => "git is not installed, or not on the daemon's PATH".to_owned(),
            _ => format!("git cannot be run: {error}"),
        };
        let overran = || match purpose {
            Purpose::Read => {
                format!("Git did not answer within {} seconds, so the daemon ended it", self.read_limit.as_secs())
            }
            Purpose::Compare(comparing) => {
                format!(
                    "Git did not answer within {} seconds, so the daemon ended it",
                    comparing.deadline.limit.as_secs()
                )
            }
            Purpose::Undo(_) => {
                format!("Git had not taken away what the start made after {} seconds", self.undo_limit.as_secs())
            }
            Purpose::Remove(_) => {
                format!("Git had not removed the worktree after {}, so the daemon ended it", minutes(REMOVAL_LIMIT))
            }
            // True whether a `git` was ended at the deadline or none was running.
            Purpose::Find(_) | Purpose::Make(_) => format!(
                "Git had not made the worktree after {}, so the daemon stopped making it",
                minutes(MAKING_LIMIT)
            ),
        };
        let deadline = match purpose {
            Purpose::Read => Instant::now() + self.read_limit,
            Purpose::Find(until) | Purpose::Make(until) | Purpose::Undo(until) | Purpose::Remove(until) => until,
            Purpose::Compare(comparing) => comparing.deadline.at,
        };
        if deadline <= Instant::now() {
            return Err(match purpose {
                // No `git` was begun, so none was ended.
                Purpose::Compare(comparing) => format!(
                    "the {} seconds a diff is given ran out before the daemon could run Git for it",
                    comparing.deadline.limit.as_secs()
                ),
                _ => overran(),
            });
        }
        let mut command = self.command_given(folder, purpose, settings, args);
        let child = groups.start_session(NAMED, &mut command).map_err(cannot)?;
        let ended = AtomicBool::new(false);
        let limit = async {
            tokio::time::sleep_until(deadline).await;
            ended.store(true, Ordering::Relaxed);
        };
        let written = groups.clone().output_when(child, limit, Kept { stdout: printed, stderr: SAID }).await;
        if ended.load(Ordering::Relaxed) {
            return Err(overran());
        }
        written.map_err(cannot)
    }

    /// `git`, to run in `folder` for `purpose` with `args`, in the daemon's environment but for the variables that
    /// name a repository, say how to read a pathspec, turn on a trace, or name a program to ask with, and as this
    /// module says Git may run for Null Code; given `settings` of the caller's own besides, each a name and a value,
    /// which outrank every other of the same name but the daemon's own, and leave all others as they are, the user's
    /// given in the environment among them. Each is given on the command line, which Git reads after every other way
    /// it takes settings, with its value in the environment, so that its name may hold `=`, as a filter's may. The
    /// values are so in the environment of every program Git starts, as a hook or a filter, which may read them, so
    /// nothing secret is given through it. A caller that set `GIT_CONFIG_COUNT` or `GIT_CONFIG_PARAMETERS` itself would
    /// drop the user's settings given there, and be outranked by those it did not drop.
    fn command_given(
        &self,
        folder: &Path,
        purpose: Purpose,
        settings: &[(&OsStr, &OsStr)],
        args: impl IntoIterator<Item = impl AsRef<OsStr>>,
    ) -> Command {
        let reads = matches!(purpose, Purpose::Read | Purpose::Find(_) | Purpose::Compare(_));
        let mut command = Command::new("git");
        if let Some(environment) = &self.environment {
            command.env_clear().envs(environment.iter().map(|(name, value)| (name, value)));
        }
        let mut held = false;
        if let Purpose::Compare(comparing) = purpose {
            // SAFETY: the closure runs in the forked child, where it makes system calls alone, as `Comparing::set_up`
            // says.
            unsafe {
                command.pre_exec(move || comparing.set_up());
            }
            held = comparing.within.is_some();
        }
        if !held {
            // Started in the folder, rather than told of it, as Git also looks at the folder it was started in.
            command.current_dir(folder);
        }
        if reads {
            command.arg("--no-pager");
        }
        for (number, (name, value)) in settings.iter().enumerate() {
            let variable = format!("NULLCODE_GIT_SETTING_{number}");
            let mut given = OsString::from("--config-env=");
            given.extend([name, OsStr::new("="), OsStr::new(&variable)]);
            command.arg(given).env(variable, value);
        }
        for setting in SETTINGS {
            command.arg("-c").arg(setting);
        }
        if matches!(purpose, Purpose::Compare(_)) {
            for setting in diff::SINGLE_THREADED {
                command.arg("-c").arg(setting);
            }
        }
        if !matches!(purpose, Purpose::Make(_)) {
            // No folder is named so, so no hook is found to run.
            command.arg("-c").arg("core.hooksPath=/dev/null");
        }
        if reads {
            command.env("GIT_OPTIONAL_LOCKS", "0");
        }
        command.args(args);
        command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        for variable in REPOSITORY_VARIABLES.iter().chain(&PATHSPEC_VARIABLES).chain(&WORKINGS).chain(&[ASKS_WITH]) {
            command.env_remove(variable);
        }
        if held {
            command.envs(diff::HELD_REPOSITORY);
        }
        let inherited: Vec<OsString> = match &self.environment {
            Some(environment) => environment.iter().map(|(name, _)| name.clone()).collect(),
            None => std::env::vars_os().map(|(name, _)| name).collect(),
        };
        for trace in inherited.iter().filter(|name| name.as_encoded_bytes().starts_with(TRACES.as_bytes())) {
            command.env_remove(trace);
        }
        command.envs(ENVIRONMENT);
        if !purpose.asked() {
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

/// `items`, two or more, as a list in words: `a and b`, or `a, b, and c`.
fn listed(items: &[String]) -> String {
    match items {
        [first, second] => format!("{first} and {second}"),
        [all @ .., last] => format!("{}, and {last}", all.join(", ")),
        [] => String::new(),
    }
}

/// `limit`, a whole number of minutes, in words.
fn minutes(limit: Duration) -> String {
    format!("{} minutes", limit.as_secs() / 60)
}

const _: () = assert!(MAKING_LIMIT.as_secs().is_multiple_of(60), "the user is told the limit in minutes");
const _: () = assert!(REMOVAL_LIMIT.as_secs().is_multiple_of(60), "the user is told the limit in minutes");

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
/// never hidden, and never read as an option, and no longer than [`FOLDER_NAME_LIMIT`]. Made from a branch's name,
/// which Git has taken, it is also one Git names its record of a worktree in the folder by as it is, since it does not
/// end in `.lock`, the one thing cutting it short can bring about that Git would change.
fn folder_name(name: &str, otherwise: &str) -> String {
    let readable: String = name.chars().map(|char| if char == '/' || char.is_control() { '-' } else { char }).collect();
    let readable = readable.trim_start_matches(['.', '-']);
    let mut end = readable.len().min(FOLDER_NAME_LIMIT);
    while !readable.is_char_boundary(end) {
        end -= 1;
    }
    match readable[..end].trim_end_matches(".lock") {
        "" => otherwise.to_owned(),
        name => name.to_owned(),
    }
}

/// The names of the records Git keeps of the worktrees of the repository whose Git directory is `repository`, as far
/// as they can be read.
fn record_names(repository: &Path) -> Vec<OsString> {
    let records = std::fs::read_dir(repository.join("worktrees")).into_iter().flatten();
    records.filter_map(|record| Some(record.ok()?.file_name())).collect()
}

/// Git's record of the worktree whose folder is `directory`, among the records of the repository whose Git directory
/// is `repository`, both with their links resolved: the one whose `gitdir` names the worktree's `.git`, by a path of
/// its own or one from the record, as Git writes either; or else those in which Git has not finished naming one, that
/// are not among `known`, the records there were before Git ran, and that Git could have named for this worktree.
/// Nothing in the worktree is read. The error is a repository whose records cannot be read.
fn record_of(repository: &Path, directory: &Path, known: &[OsString]) -> Result<Option<Record>, ()> {
    let records = match std::fs::read_dir(repository.join("worktrees")) {
        Ok(records) => records,
        // Where Git keeps no records, as when something else is there, it has none of this worktree.
        Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => {
            return Ok(None);
        }
        Err(_) => return Err(()),
    };
    let named = directory.join(".git");
    let folder = directory.file_name().unwrap_or_default();
    let mut begun = Vec::new();
    for record in records {
        let record = record.map_err(drop)?;
        let (name, record) = (record.file_name(), record.path());
        match std::fs::read(record.join("gitdir")) {
            // Git writes the path whole, with a line break after it, once it has named the worktree.
            Ok(names) if names.ends_with(b"\n") => {
                let path = OsStr::from_bytes(&names[..names.len() - 1]);
                if lexically(&record.join(path)) == named {
                    return Ok(Some(Record::Named(record)));
                }
            }
            _ if !known.contains(&name) && could_name(&name, folder) => begun.push(record),
            _ => {}
        }
    }
    begun.sort();
    Ok((!begun.is_empty()).then_some(Record::Begun(begun)))
}

/// Whether Git could have named its record of a worktree whose folder is named `folder` so: by the folder's name, or
/// that and the number from 1 Git adds when a record has that name already.
fn could_name(record: &OsStr, folder: &OsStr) -> bool {
    let number = record.as_bytes().strip_prefix(folder.as_bytes());
    number.is_some_and(|number| number.is_empty() || number[0] != b'0' && number.iter().all(u8::is_ascii_digit))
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

/// A folder made for a worktree, with its device and inode, and the folder that holds it.
struct Reserved {
    directory: PathBuf,
    identity: (u64, u64),
    holder: PathBuf,
}

/// A new, empty folder for a worktree in the folder `repository` of `worktrees`, named `name`, or `name` and the lowest
/// number from 2 that no folder there has; named with every link resolved, with its device and inode, and with the
/// folder `repository`. Each folder in `worktrees` is made here and reached through no link, so the worktree's folder
/// is in `worktrees` whatever has been put there. A folder `repository` that is empty when this fails, made here or
/// not, is taken away, as a start that makes nothing leaves nothing.
fn reserve(worktrees: &Path, repository: &str, name: &str) -> Result<Reserved, String> {
    let cannot = |error: io::Error| format!("the daemon cannot make a folder for the worktree: {error}");
    std::fs::create_dir_all(worktrees).map_err(cannot)?;
    let parent = std::fs::canonicalize(worktrees).map_err(cannot)?.join(repository);
    loop {
        if let Err(error) = std::fs::create_dir(&parent)
            && error.kind() != io::ErrorKind::AlreadyExists
        {
            return Err(cannot(error));
        }
        if std::fs::symlink_metadata(&parent).map_err(cannot)?.file_type().is_symlink() {
            return Err(format!(
                "{} is a link, and the daemon makes a worktree only in a folder of its own",
                parent.display()
            ));
        }
        match reserve_in(&parent, name) {
            // Taken away, empty, by a start in another repository of the same name as this looked: made again.
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                let _ = std::fs::remove_dir(&parent);
                return Err(cannot(error));
            }
            Ok((directory, identity)) => return Ok(Reserved { directory, identity, holder: parent }),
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

    /// Each variable Git itself lists as local to a repository is either taken out of `git`'s environment or kept as
    /// the user's, so a Git that lists another fails this, rather than the daemon's leaving it in unweighed.
    #[tokio::test]
    async fn each_variable_git_lists_as_local_to_a_repository_is_taken_out_or_kept_as_the_users() {
        let directory = TestDirectory::new();
        std::fs::create_dir_all(&directory.0).unwrap();
        let users = ["GIT_CONFIG_COUNT", "GIT_CONFIG_PARAMETERS", "GIT_NO_REPLACE_OBJECTS", "GIT_REPLACE_REF_BASE"];

        let listed = Git::with_settings("/dev/null")
            .run(&directory.0, Purpose::Read, PRINTED, ["rev-parse", "--local-env-vars"])
            .await;

        let listed = listed.unwrap();
        let unweighed: Vec<&str> = listed
            .stdout
            .lines()
            .filter(|name| !REPOSITORY_VARIABLES.contains(name) && !users.contains(name))
            .collect();
        assert_eq!(unweighed, [""; 0]);
    }

    /// How the user wants Git to read objects is his to say, as his own `git worktree add` would honour it: a worktree
    /// is checked out without the replacements the repository has where the daemon's environment says to use none, or
    /// to look for them elsewhere.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_making_reads_objects_as_the_environment_says_the_user_wants_them_read() {
        let directory = TestDirectory::new();
        let repository = origin(&directory.0, "project");
        let replacement = directory.0.join("replacement");
        std::fs::write(&replacement, "Replaced\n").unwrap();
        let replacement = git(&repository, &["hash-object", "-w", replacement.to_str().unwrap()]);
        let readme = git(&repository, &["rev-parse", "HEAD:README.md"]);
        git(&repository, &["replace", &readme, &replacement]);
        let read = [("GIT_NO_REPLACE_OBJECTS", "1"), ("GIT_REPLACE_REF_BASE", "refs/elsewhere/")];

        for (number, (variable, value)) in read.into_iter().enumerate() {
            let git_runs = Git::with_settings("/dev/null").given(&[(variable, OsStr::new(value))]);
            let worktrees = directory.0.join(format!("worktrees-{number}"));
            let made = git_runs.make_worktree(&repository, None, &worktrees).await;

            let made = made.unwrap_or_else(|reason| panic!("{variable}: {reason}"));
            let checked_out = std::fs::read_to_string(Path::new(&made.folder).join("README.md")).unwrap();
            assert_eq!(checked_out, "A project\n", "{variable}");
        }
    }

    /// Every `git` the daemon runs is told never to ask anything, to write no trace, and to start nothing in the
    /// background. One of the daemon's own doing, a read of where a folder stands or the taking away of what a start
    /// made, is told besides to reach no remote, in place of what the daemon's environment says of it; one on the way
    /// to making the worktree the user asked for is told nothing of what it may reach, which is the user's to say. A
    /// read, and finding what a worktree is to be made from, are also told to run no hook and no pager and to take no
    /// optional lock, and taking away what a start made to run no hook. Of the daemon's environment each is given all
    /// but the variables that name a repository, say how to read a pathspec, or turn on a trace: nothing else is taken
    /// out, so the user's own settings for Git, such as who they are, the transports they allow it, or settings given
    /// in the environment, are kept, but for those the daemon replaces.
    #[test]
    fn git_never_asks_or_starts_anything_a_read_runs_nothing_and_only_a_making_may_reach_a_remote() {
        let all = ["-c", "core.fsmonitor=false", "-c", "maintenance.auto=false", "-c", "gc.auto=0"];
        let read = [&["--no-pager"][..], &all, &["-c", "core.hooksPath=/dev/null", "status"]].concat();
        let make = [&all[..], &["status"]].concat();
        let undo = [&all[..], &["-c", "core.hooksPath=/dev/null", "status"]].concat();
        let traces = ["GIT_TRACE", "GIT_TRACE_PACKET", "GIT_TRACE2", "GIT_TRACE2_EVENT", "GIT_TRACE_SOMETHING_NEW"];
        let users = [("GIT_AUTHOR_NAME", "Someone"), ("GIT_ALLOW_PROTOCOL", "file"), ("GIT_CONFIG_COUNT", "0")];
        let taken =
            REPOSITORY_VARIABLES.iter().chain(&PATHSPEC_VARIABLES).chain(&WORKINGS).chain(&[ASKS_WITH]).chain(&traces);
        let daemons: Vec<(OsString, OsString)> = taken
            .map(|name| (name.into(), "set".into()))
            .chain(users.iter().map(|(name, value)| (name.into(), value.into())))
            .collect();
        let asks = [
            ("GIT_TERMINAL_PROMPT", "0"),
            ("GIT_ASKPASS", ""),
            ("SSH_ASKPASS_REQUIRE", "never"),
            ("GIT_TRACE2", "0"),
            ("GIT_TRACE2_PERF", "0"),
            ("GIT_TRACE2_EVENT", "0"),
            ("LANGUAGE", "C"),
            users[0],
            users[2],
        ];
        let reaches = [("GIT_ALLOW_PROTOCOL", ""), ("GIT_NO_LAZY_FETCH", "1")];
        let locks = [("GIT_OPTIONAL_LOCKS", "0")];
        let until = Instant::now();
        let comparing = diff::tests::comparing();
        let threads = ["-c", "core.preloadIndex=false", "-c", "index.threads=1"];
        let compare = [&["--no-pager"][..], &all, &threads, &["-c", "core.hooksPath=/dev/null", "status"]].concat();
        let purposes = [
            (Purpose::Read, read.clone(), [&asks[..], &reaches, &locks].concat()),
            (Purpose::Compare(comparing), compare, [&asks[..], &reaches, &locks].concat()),
            (Purpose::Find(until), read, [&asks[..], &locks, &users[1..2]].concat()),
            (Purpose::Make(until), make, [&asks[..], &users[1..2]].concat()),
            (Purpose::Undo(until), undo, [&asks[..], &reaches].concat()),
        ];
        for (purpose, args, set) in purposes {
            let git_runs = Git { environment: Some(daemons.clone()), ..Git::default() };
            let command = git_runs.command_given(Path::new("/"), purpose, &[], ["status"]);
            let command = command.as_std();

            let given: Vec<&OsStr> = command.get_args().collect();
            // From an environment of its own, all it is given is all it has.
            let mut has: Vec<(&OsStr, &OsStr)> =
                command.get_envs().filter_map(|(name, value)| Some((name, value?))).collect();
            let mut set: Vec<(&OsStr, &OsStr)> =
                set.iter().map(|(name, value)| (OsStr::new(*name), OsStr::new(*value))).collect();
            has.sort();
            set.sort();
            assert_eq!(given, args.iter().map(OsStr::new).collect::<Vec<_>>(), "{purpose:?}");
            assert_eq!(has, set, "{purpose:?}");
        }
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
        // Git would name its record of a worktree in a folder that ends so without the `.lock`.
        assert_eq!(folder_name(&format!("{}.lock-more", "a".repeat(59)), "worktree"), "a".repeat(59));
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

    /// A settings file of a test's own, in `folder`, holding `settings`, after an empty credential helper, which empties
    /// the list of helpers of whatever a settings file read before named, so that no `git` a test starts asks one.
    fn own_settings(folder: &Path, settings: &str) -> PathBuf {
        std::fs::create_dir_all(folder).unwrap();
        let file = folder.join("settings");
        std::fs::write(&file, format!("[credential]\n\thelper =\n{settings}")).unwrap();
        file
    }

    /// The settings files a `git` that `command` starts in `folder` reads, by their paths, and the credential helpers
    /// it would ask, once the empty one that empties the list before it is taken into account.
    async fn settings_read(mut command: Command, folder: &Path) -> (Vec<PathBuf>, Vec<String>) {
        let listed = command.args(["config", "--list", "--show-origin", "--show-scope"]).output().await.unwrap();
        assert!(listed.status.success(), "{}", String::from_utf8_lossy(&listed.stderr));
        let (mut files, mut helpers) = (Vec::new(), Vec::new());
        for line in String::from_utf8(listed.stdout).unwrap().lines() {
            let [_, origin, setting] = line.splitn(3, '\t').collect::<Vec<_>>()[..] else { panic!("{line}") };
            if let Some(file) = origin.strip_prefix("file:") {
                files.push(folder.join(file));
            }
            match setting.strip_prefix("credential.helper=") {
                Some("") => helpers.clear(),
                Some(helper) => helpers.push(helper.to_owned()),
                None => {}
            }
        }
        (files, helpers)
    }

    /// No `git` a test starts reads a settings file but the test's own, on any system, as one a system's Git keeps of
    /// its own beside the system's, or asks a credential helper the test did not name: neither one the daemon runs
    /// for it, nor one it runs itself.
    #[tokio::test]
    async fn a_tests_git_reads_no_settings_but_the_tests_own_and_asks_no_helper() {
        let directory = TestDirectory::new();
        let repository = origin(&directory.0, "project");
        let settings = own_settings(&directory.0, "");
        let daemons =
            Git::with_settings(&settings).command_given(&repository, Purpose::Read, &[], std::iter::empty::<&str>());
        let mut own = Command::new("git");
        own.current_dir(&repository).envs(isolated());

        for command in [daemons, own] {
            let (files, helpers) = settings_read(command, &repository).await;

            let outside: Vec<&PathBuf> = files.iter().filter(|file| !file.starts_with(&directory.0)).collect();
            assert_eq!(outside, Vec::<&PathBuf>::new(), "a settings file outside the test's was read");
            assert_eq!(helpers, [""; 0]);
        }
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
    pub(super) fn git(folder: &Path, args: &[&str]) -> String {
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

    /// What `git_runs` holds while a worktree of the repository `folder` is in is made, found as a start finds it.
    async fn held_while_making(git_runs: &Git, folder: &Path) -> Arc<tokio::sync::Mutex<()>> {
        let found =
            git_runs.find(folder, Instant::now() + MAKING_LIMIT).await.unwrap_or_else(|reason| panic!("{reason}"));
        git_runs.making_of(&found.repository)
    }

    /// Whether nothing a start made in `repository` is left: no folder in `worktrees`, no branch but `main`, and no
    /// worktree but the repository's own.
    fn nothing_left(repository: &Path, worktrees: &Path) {
        assert_eq!(std::fs::read_dir(worktrees).map_or(0, Iterator::count), 0, "the worktree's folder is left");
        assert_eq!(git(repository, &["for-each-ref", "--format=%(refname)", "refs/heads/"]), "refs/heads/main");
        assert_eq!(git(repository, &["worktree", "list", "--porcelain"]).matches("worktree ").count(), 1);
    }

    /// A whole start is held to one deadline, [`MAKING_LIMIT`] from when it began: the time it waits for another
    /// making of the same repository counts, so a making whose remote never answers is ended once the two together
    /// reach the limit, though neither does alone, with all Git started for it, the remote's side included, and the
    /// start takes away what it made.
    #[tokio::test]
    async fn one_deadline_holds_a_whole_start_its_wait_for_another_making_included() {
        let directory = TestDirectory::new();
        let beside = &directory.0;
        let answering = beside.join("answering");
        let partial = partial_clone_never_answered(beside, &origin(beside, "origin"), "partial", &answering);
        let git_runs = Git::with_settings("/dev/null");
        let worktrees = beside.join("worktrees");
        let another = held_while_making(&git_runs, &partial).await;
        let held = another.lock().await;

        let making = tokio::spawn({
            let (git_runs, partial, worktrees) = (git_runs.clone(), partial.clone(), worktrees.clone());
            async move { git_runs.make_worktree(&partial, None, &worktrees).await.err() }
        });
        until("the start's wait for the other making", || Arc::strong_count(&another) == 3).await;
        time_passes(MAKING_LIMIT / 2).await;
        drop(held);
        until("the remote's being asked", || answering.exists()).await;
        time_passes(MAKING_LIMIT / 2).await;
        let reason = tokio::time::timeout(HUNG, making).await.expect("the making was never ended").unwrap();

        let reason = reason.expect("the worktree was made");
        assert_eq!(reason, "Git had not made the worktree after 10 minutes, so the daemon stopped making it");
        let pid: libc::pid_t = std::fs::read_to_string(&answering).unwrap().trim().parse().unwrap();
        // SAFETY: a signal of 0 is never sent; kill only checks that the process is there to take one.
        until("the end of the remote's side of the fetch", || unsafe { libc::kill(pid, 0) } != 0).await;
        nothing_left(&partial, &worktrees);
    }

    /// A start whose deadline passes while another worktree of the same repository is still being made is refused
    /// then, saying so, and begins nothing: no `git` runs for it after its deadline, and it makes nothing.
    #[tokio::test]
    async fn a_start_still_waiting_for_another_making_at_its_deadline_is_refused_then_and_begins_nothing() {
        let directory = TestDirectory::new();
        let repository = origin(&directory.0, "project");
        let git_runs = Git::with_settings("/dev/null");
        let worktrees = directory.0.join("worktrees");
        let another = held_while_making(&git_runs, &repository).await;
        let _held = another.lock().await;

        let making = tokio::spawn({
            let (git_runs, repository, worktrees) = (git_runs.clone(), repository.clone(), worktrees.clone());
            async move { git_runs.make_worktree(&repository, None, &worktrees).await.err() }
        });
        until("the start's wait for the other making", || Arc::strong_count(&another) == 3).await;
        time_passes(MAKING_LIMIT).await;
        let reason = tokio::time::timeout(HUNG, making).await.expect("the start waited past its deadline").unwrap();

        let said = "another worktree was still being made in this repository after 10 minutes, so the daemon did not \
                    begin this one";
        assert_eq!(reason.as_deref(), Some(said));
        nothing_left(&repository, &worktrees);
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

        let made = tokio::time::timeout(HUNG, git_runs.make_worktree(&partial, None, &worktrees)).await;

        answers.abort();
        let reason = made.expect("the making waited for an answer").err().expect("the worktree was made");
        assert!(reason.starts_with("Git would not make the worktree: "), "{reason}");
        assert!(reason.contains("terminal prompts disabled"), "{reason}");
        assert_eq!(std::fs::read_to_string(&asked).ok(), None, "a program was run to ask");
        nothing_left(&partial, &worktrees);
    }

    /// A clone named `name` in `beside` of `origin`, made without the contents of any file and with none checked out,
    /// so that a checkout has Git fetch them, from a remote that marks in `asked` that it was asked and then answers.
    fn partial_clone(beside: &Path, origin: &Path, name: &str, asked: &Path) -> PathBuf {
        let url = format!("file://{}", origin.display());
        git(beside, &["clone", "--quiet", "--filter=blob:none", "--no-checkout", &url, name]);
        let clone = beside.join(name);
        let answers = beside.join(format!("{name}-answers.sh"));
        let script = format!("#!/bin/sh\necho {name} >> '{}'\nexec git-upload-pack \"$@\"\n", asked.display());
        std::fs::write(&answers, script).unwrap();
        std::fs::set_permissions(&answers, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        git(&clone, &["config", "remote.origin.uploadpack", answers.to_str().unwrap()]);
        clone
    }

    /// The settings the user gives Git in the environment, in either of the two ways Git reads them, are the user's
    /// own, as his settings file is: a making the user asked for honours them, as his own `git worktree add` would,
    /// so where they forbid the transport a partial clone's remote is reached by, it gets no worktree, in Git's words,
    /// and the remote is never asked.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_making_honours_the_settings_the_user_gives_git_in_the_environment() {
        let directory = TestDirectory::new();
        let beside = &directory.0;
        let (origin, asked) = (origin(beside, "origin"), beside.join("asked"));
        let forbidding = [
            [("GIT_CONFIG_COUNT", "1"), ("GIT_CONFIG_KEY_0", "protocol.file.allow"), ("GIT_CONFIG_VALUE_0", "never")]
                .to_vec(),
            [("GIT_CONFIG_PARAMETERS", "'protocol.file.allow'='never'")].to_vec(),
        ];
        for (number, given) in forbidding.iter().enumerate() {
            let partial = partial_clone(beside, &origin, &format!("partial-{number}"), &asked);
            let given: Vec<(&str, &OsStr)> = given.iter().map(|(name, value)| (*name, OsStr::new(value))).collect();
            let worktrees = beside.join("worktrees");

            let made = Git::with_settings("/dev/null").given(&given).make_worktree(&partial, None, &worktrees).await;

            let reason = made.err().expect("the worktree was made");
            assert!(reason.starts_with("Git would not make the worktree: "), "{reason}");
            assert!(reason.contains("transport 'file' not allowed"), "{reason}");
            nothing_left(&partial, &worktrees);
        }
        assert_eq!(std::fs::read_to_string(&asked).ok(), None, "a remote was asked");
    }

    /// The daemon's own settings for a `git` of its own doing outrank the user's given in the environment, in either
    /// of the two ways Git reads them, as they do his settings file: one that takes away a branch runs no hook the
    /// user's settings name, and one that reads where a folder stands reaches no remote, whatever transports they
    /// allow.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_daemons_own_settings_outrank_the_users_given_in_the_environment() {
        let directory = TestDirectory::new();
        let beside = &directory.0;
        let (asked, ran) = (beside.join("asked"), beside.join("ran"));
        let partial = partial_clone(beside, &origin(beside, "origin"), "partial", &asked);
        git(&partial, &["branch", "taken"]);
        let hooks = beside.join("hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        let hook = hooks.join("reference-transaction");
        std::fs::write(&hook, format!("#!/bin/sh\necho hook >> '{}'\n", ran.display())).unwrap();
        std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let hooks = hooks.to_str().unwrap();
        let counted = [
            ("GIT_CONFIG_COUNT", "2"),
            ("GIT_CONFIG_KEY_0", "core.hooksPath"),
            ("GIT_CONFIG_VALUE_0", hooks),
            ("GIT_CONFIG_KEY_1", "protocol.allow"),
            ("GIT_CONFIG_VALUE_1", "always"),
        ];
        let listed = format!("'core.hooksPath'='{hooks}' 'protocol.allow'='always'");
        for given in [counted.to_vec(), [("GIT_CONFIG_PARAMETERS", listed.as_str())].to_vec()] {
            let given: Vec<(&str, &OsStr)> = given.iter().map(|(name, value)| (*name, OsStr::new(value))).collect();
            let git_runs = Git::with_settings("/dev/null").given(&given);

            let read =
                git_runs.run(&partial, Purpose::Read, PRINTED, ["cat-file", "-p", "HEAD:README.md"]).await.unwrap();
            let undoing = Purpose::Undo(Instant::now() + UNDO_LIMIT);
            let taken = git_runs.run(&partial, undoing, PRINTED, ["update-ref", "-d", "refs/heads/taken"]).await;
            git(&partial, &["branch", "taken"]);

            assert_ne!(read.code, Some(0), "the read had what the clone lacks");
            assert_eq!(taken.unwrap().code, Some(0));
        }
        assert_eq!(std::fs::read_to_string(&asked).ok(), None, "the remote was asked");
        assert_eq!(std::fs::read_to_string(&ran).ok(), None, "a hook ran");
    }

    /// A caller's own settings outrank the user's of the same name given in the environment, in either way Git reads
    /// them, and drop none of his others, though a name holds `=`, as a filter's may.
    #[tokio::test]
    async fn a_callers_own_settings_outrank_the_users_given_in_the_environment_and_drop_none_of_his_others() {
        let directory = TestDirectory::new();
        let repository = origin(&directory.0, "project");
        let given = [
            ("GIT_CONFIG_COUNT", "1"),
            ("GIT_CONFIG_KEY_0", "user.counted"),
            ("GIT_CONFIG_VALUE_0", "kept"),
            ("GIT_CONFIG_PARAMETERS", "'filter.a=b.clean'='theirs' 'user.listed'='kept'"),
        ];
        let given: Vec<(&str, &OsStr)> = given.iter().map(|(name, value)| (*name, OsStr::new(value))).collect();
        let git_runs = Git::with_settings("/dev/null").given(&given);
        let own = [(OsStr::new("filter.a=b.clean"), OsStr::new("ours"))];

        let mut values = Vec::new();
        for name in ["filter.a=b.clean", "user.counted", "user.listed"] {
            let mut command = git_runs.command_given(&repository, Purpose::Read, &own, ["config", "--get", name]);
            let read = command.output().await.unwrap();
            values.push(String::from_utf8(read.stdout).unwrap());
        }

        assert_eq!(values, ["ours\n", "kept\n", "kept\n"]);
    }

    /// The daemon's own pathspecs are read as it writes them, however the daemon's environment says to read the
    /// user's: a start from a folder below the repository's top makes its worktree whichever way that says.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_start_from_a_folder_below_the_top_is_made_however_the_environment_says_to_read_pathspecs() {
        let directory = TestDirectory::new();
        let repository = origin(&directory.0, "project");
        std::fs::create_dir_all(repository.join("src")).unwrap();
        std::fs::write(repository.join("src/lib.rs"), "fn main() {}\n").unwrap();
        git(&repository, &["add", "src"]);
        git(&repository, &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "-q", "-m", "Src"]);
        let worktrees = directory.0.join("worktrees");
        let read = ["GIT_LITERAL_PATHSPECS", "GIT_GLOB_PATHSPECS", "GIT_NOGLOB_PATHSPECS", "GIT_ICASE_PATHSPECS"];

        for (number, variable) in read.into_iter().enumerate() {
            let git_runs = Git::with_settings("/dev/null").given(&[(variable, OsStr::new("1"))]);
            let made = git_runs.make_worktree(&repository.join("src"), None, &worktrees).await;

            let made = made.unwrap_or_else(|reason| panic!("{variable}: {reason}"));
            let folder = worktrees.join(format!("project/nullcode-{}/src", number + 1));
            assert_eq!(made.folder, std::fs::canonicalize(folder).unwrap().to_str().unwrap(), "{variable}");
        }
    }

    /// What a start in `repository` made of a worktree of it, as the start knew it before Git ran: a folder for it in
    /// `worktrees` named `nullcode-1`, and the branch `nullcode-1` at the commit the repository is at; and where Git
    /// keeps the repository's records of its worktrees.
    fn made_in(repository: &Path, worktrees: &Path) -> (Making, PathBuf) {
        let commit = git(repository, &["rev-parse", "HEAD"]);
        let real = std::fs::canonicalize(repository.join(".git")).unwrap();
        let reserved = reserve(worktrees, "project", "nullcode-1").unwrap();
        let made = Making {
            records: record_names(&real),
            repository: real.clone(),
            directory: reserved.directory,
            identity: reserved.identity,
            branch: "nullcode-1".to_owned(),
            commit: commit.clone(),
            holders: vec![reserved.holder],
        };
        git(repository, &["branch", "nullcode-1", &commit]);
        (made, real.join("worktrees"))
    }

    /// Puts in `records` a record of a worktree named `name` that Git began and did not finish, as it leaves one when
    /// it is killed part way: one it has not yet named the worktree in, or, if `naming`, one it was naming it in.
    fn begun(records: &Path, name: &str, naming: Option<&str>) {
        std::fs::create_dir_all(records.join(name)).unwrap();
        std::fs::write(records.join(name).join("locked"), "initializing").unwrap();
        if let Some(naming) = naming {
            std::fs::write(records.join(name).join("gitdir"), naming).unwrap();
        }
    }

    /// A start that does not finish says, as what is left, a record of a worktree Git began since the start ran it
    /// and did not finish naming the worktree in, as Git leaves when it is killed part way, and which it could have
    /// named for the start's, by the start's folder; which says too little for the start to know it for its own and
    /// take it away, so the branch is left with it. It says nothing of any other unfinished record, there before or
    /// named for another folder, and the folder it made to hold its worktree's goes.
    #[tokio::test]
    async fn a_start_says_what_git_began_of_a_record_it_could_have_named_for_the_start_is_left() {
        let directory = TestDirectory::new();
        let (repository, worktrees) = (origin(&directory.0, "project"), directory.0.join("worktrees"));
        let records = std::fs::canonicalize(repository.join(".git")).unwrap().join("worktrees");
        begun(&records, "old", None);
        let (made, records) = made_in(&repository, &worktrees);
        // Begun and not yet written to.
        begun(&records, "nullcode-1", Some(""));
        begun(&records, "elsewhere", None);
        begun(&records, "nullcode-10", None);

        let reason = Git::with_settings("/dev/null").take_away(&made, "Git would not make the worktree".into()).await;

        let left = format!(
            "Git would not make the worktree, and what Git began of a record of a worktree at {} and the branch \
             nullcode-1 are left",
            records.join("nullcode-1").display()
        );
        assert_eq!(reason, left);
        assert_eq!(record_names(records.parent().unwrap()).len(), 4, "a record is gone");
        assert!(!worktrees.join("project").exists(), "the folder made to hold the worktree's is left");
    }

    /// A start that does not finish takes no unfinished record for its own that Git could not have named for it, as
    /// one of the user's own `git worktree add` caught part way in another terminal: it says nothing of one, and takes
    /// away its branch.
    #[tokio::test]
    async fn a_start_takes_no_record_git_could_not_have_named_for_it_for_its_own() {
        let directory = TestDirectory::new();
        let (repository, worktrees) = (origin(&directory.0, "project"), directory.0.join("worktrees"));
        let (made, records) = made_in(&repository, &worktrees);
        begun(&records, "elsewhere", None);
        begun(&records, "nullcode-10", None);

        let reason = Git::with_settings("/dev/null").take_away(&made, "Git would not make the worktree".into()).await;

        assert_eq!(reason, "Git would not make the worktree");
        assert_eq!(git(&repository, &["for-each-ref", "refs/heads/nullcode-1"]), "");
        assert_eq!(record_names(records.parent().unwrap()).len(), 2, "a record is gone");
    }

    /// Where Git could have named more than one unfinished record for a start's, a start that does not finish says
    /// that what it began is one of them.
    #[tokio::test]
    async fn a_start_says_what_git_began_is_one_of_the_records_it_could_have_named_for_the_start() {
        let directory = TestDirectory::new();
        let (repository, worktrees) = (origin(&directory.0, "project"), directory.0.join("worktrees"));
        let (made, records) = made_in(&repository, &worktrees);
        // Begun and written to only part way.
        begun(&records, "nullcode-1", Some("/tm"));
        begun(&records, "nullcode-12", None);

        let reason = Git::with_settings("/dev/null").take_away(&made, "Git would not make the worktree".into()).await;

        let left = format!(
            "Git would not make the worktree, and what Git began of a record of a worktree at one of {} and {} and \
             the branch nullcode-1 are left",
            records.join("nullcode-1").display(),
            records.join("nullcode-12").display()
        );
        assert_eq!(reason, left);
    }

    /// Every file in `folder` and below, by its path, with what it holds.
    fn snapshot(folder: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        let mut files = Vec::new();
        let mut folders = vec![folder.to_owned()];
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(&folder).unwrap() {
                let path = entry.unwrap().path();
                match std::fs::symlink_metadata(&path).unwrap().is_dir() {
                    true => folders.push(path),
                    false => files.push((path.clone(), std::fs::read(&path).unwrap_or_default())),
                }
            }
        }
        files.sort();
        files
    }

    /// Every `git` the daemon runs acts on the repository the thread's folder is in, whichever repository, index,
    /// objects, refs, or namespace the daemon's environment names: with each variable that says one pointed at a second
    /// repository, a read says where the first stands, a worktree is made of the first and its branch in it, and
    /// nothing of the second changes.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_git_the_daemon_runs_acts_on_the_folders_repository_whichever_the_environment_names() {
        let directory = TestDirectory::new();
        let (first, second) = (origin(&directory.0, "first"), origin(&directory.0, "second"));
        git(&first, &["switch", "--quiet", "--create", "first"]);
        git(&second, &["switch", "--quiet", "--create", "second"]);
        let other = second.join(".git");
        let named = |path: &str| other.join(path).into_os_string();
        let pointing = [
            ("GIT_DIR", other.clone().into_os_string()),
            ("GIT_WORK_TREE", second.clone().into_os_string()),
            ("GIT_COMMON_DIR", other.clone().into_os_string()),
            ("GIT_INDEX_FILE", named("index")),
            ("GIT_OBJECT_DIRECTORY", named("objects")),
            ("GIT_ALTERNATE_OBJECT_DIRECTORIES", named("objects")),
            ("GIT_REFERENCE_BACKEND", format!("files://{}", other.display()).into()),
            ("GIT_NAMESPACE", "second".into()),
            ("GIT_QUARANTINE_PATH", named("objects")),
            ("GIT_SHALLOW_FILE", named("shallow")),
            ("GIT_GRAFT_FILE", named("info/grafts")),
            ("GIT_CONFIG", named("config")),
            ("GIT_PREFIX", second.clone().into_os_string()),
            ("GIT_IMPLICIT_WORK_TREE", "0".into()),
        ];
        let before = snapshot(&second);
        let repository = format!("{}", std::fs::canonicalize(first.join(".git")).unwrap().display());

        for (number, (variable, value)) in pointing.iter().enumerate() {
            let git_runs = Git::with_settings("/dev/null").given(&[(variable, value)]);
            let head = git_runs.head(&first).await;
            let made = git_runs.make_worktree(&first, None, &directory.0.join(format!("worktrees-{number}"))).await;

            assert_eq!(head, Some(Head::Branch("first".to_owned())), "{variable}");
            let made = made.unwrap_or_else(|reason| panic!("{variable}: {reason}"));
            assert_eq!(std::fs::canonicalize(&made.worktree.repository).unwrap().display().to_string(), repository);
            let branch = format!("refs/heads/{}", made.worktree.branch);
            assert_eq!(git(&first, &["for-each-ref", "--format=%(refname)", &branch]), branch, "{variable}");
            assert!(snapshot(&second) == before, "{variable}: the second repository changed");
        }
        let mut names: Vec<&str> = pointing.iter().map(|(name, _)| *name).collect();
        let mut taken = REPOSITORY_VARIABLES.to_vec();
        names.sort();
        taken.sort();
        assert_eq!(names, taken, "a variable taken out is not tried here");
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

    /// A refusal holds Git's words for the user and none of Git's account of its own workings, wherever the daemon's
    /// environment or the user's settings turn one on: it reads as it would with none.
    #[tokio::test]
    async fn a_refusal_holds_no_trace_of_gits_wherever_one_is_turned_on() {
        let directory = TestDirectory::new();
        let (folder, worktrees) = (directory.0.join("no repository"), directory.0.join("worktrees"));
        std::fs::create_dir_all(&folder).unwrap();
        let traced =
            own_settings(&directory.0, "[trace2]\n\tnormalTarget = true\n\tperfTarget = true\n\teventTarget = true\n");
        let untraced = Git::with_settings("/dev/null").make_worktree(&folder, None, &worktrees).await.err();
        let turned_on = ["GIT_TRACE", "GIT_TRACE_SETUP", "GIT_TRACE_PERFORMANCE", "GIT_TRACE2", "GIT_TRACE2_PERF"]
            .map(|variable| Git::with_settings("/dev/null").given(&[(variable, OsStr::new("1"))]))
            .into_iter()
            .chain([Git::with_settings(&traced)]);

        for git_runs in turned_on {
            let refused = git_runs.make_worktree(&folder, None, &worktrees).await.err();

            assert_eq!(refused, untraced);
        }
        assert!(untraced.is_some_and(|refused| refused.starts_with("Git cannot find the folder's repository: ")));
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

    /// Taking away what a start made is held to a limit of its own: a `git` of it that waits, as on settings the user
    /// keeps in a named pipe no one writes to, is ended at the limit, and the start says what is left of what it made.
    #[tokio::test]
    async fn taking_away_what_a_start_made_ends_at_its_limit_and_says_what_is_left() {
        let directory = TestDirectory::new();
        let repository = origin(&directory.0, "project");
        let waits = directory.0.join("waits");
        let named = std::ffi::CString::new(waits.to_str().unwrap()).unwrap();
        // SAFETY: the name is a nul-ended path that lives across the call.
        assert_eq!(unsafe { libc::mkfifo(named.as_ptr(), 0o600) }, 0);
        let settings = own_settings(&directory.0, &format!("[include]\n\tpath = {}\n", waits.display()));
        let (made, _) = made_in(&repository, &directory.0.join("worktrees"));
        let git_runs = Git::with_settings(&settings);
        let (opened, done) = (std::sync::mpsc::channel(), std::sync::mpsc::channel::<()>());
        let writer = std::thread::spawn(move || {
            // Opened once Git opens it to read, which it then waits on, as nothing is written.
            let held = std::fs::OpenOptions::new().write(true).open(&waits).unwrap();
            opened.0.send(()).unwrap();
            let _ = done.1.recv();
            drop(held);
        });

        let taking =
            tokio::spawn(async move { git_runs.take_away(&made, "Git would not make the worktree".into()).await });
        let reading = tokio::task::spawn_blocking(move || opened.1.recv_timeout(HUNG));
        reading.await.unwrap().expect("no git of the taking away read the user's settings");
        time_passes(UNDO_LIMIT).await;
        let reason = tokio::time::timeout(HUNG, taking).await;

        done.0.send(()).unwrap();
        writer.join().unwrap();
        let reason = reason.expect("the taking away was never ended").unwrap();
        assert_eq!(reason, "Git would not make the worktree, and the branch nullcode-1 is left");
    }

    /// No `git` of a making is started once the making's deadline has passed, not even looked for, and the start is
    /// refused in words as true of that as of a `git` ended at the deadline.
    #[tokio::test]
    async fn no_git_of_a_making_starts_once_its_deadline_has_passed() {
        let directory = TestDirectory::new();
        let git_runs = Git::with_settings("/dev/null");
        let passed = Instant::now();

        for purpose in [Purpose::Find(passed), Purpose::Make(passed)] {
            let ran = git_runs.run(&directory.0.join("not there"), purpose, PRINTED, ["status"]).await;

            let said = "Git had not made the worktree after 10 minutes, so the daemon stopped making it";
            assert_eq!(ran.err().as_deref(), Some(said), "{purpose:?}");
        }
    }
}
