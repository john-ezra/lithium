//! The user's own `git`, which the daemon runs to learn where a thread's folder stands and to make a worktree for a
//! thread. It is found on the daemon's `PATH` and runs as the user's own tool would: in the daemon's environment, but
//! for the variables that would name another repository than the folder's, with its arguments passed as a list and
//! never through a shell. What `git` prints is content: it reaches the user in a refusal and nowhere else, never the
//! daemon's log.
//!
//! What Git may do for Null Code:
//!
//! - It never contacts a remote. Every transport is refused it, whatever its version, and it is told not to fetch
//!   what a partial clone lacks, so a worktree that needs what the repository has not fetched is refused instead.
//!   A new branch starts from the commit the folder is at.
//! - It never asks the user anything: it is told not to, has nothing to read on its input, and has no terminal, as
//!   the leader of a session of its own.
//! - It starts nothing to go on in the background: no fsmonitor and no maintenance. Whatever is left in its session
//!   when it ends, as of a hook's, is ended as an adapter's process group is, and so is everything in it when the
//!   daemon stops, which then takes away whatever a start it cut off had made.
//! - Making a worktree is a checkout, which runs the hooks and filters the user or the repository set up for one, as
//!   the user's own `git worktree add` does; only that does.
//! - Reading where a folder stands, which the daemon does by itself, runs nothing: no hook, no pager, no fsmonitor,
//!   and no filter, since neither command it runs converts a file's contents; and it takes no lock it can do without,
//!   so it never writes the index.

use crate::child::group::Groups;
use crate::store::Worktree;
use nullcode_protocol::Head;
use std::collections::HashMap;
use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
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
const SETTINGS: [&str; 4] = [
    // No transport at all, which any Git since 2.12 honors, and so no remote, no `ssh`, and no credential helper.
    "protocol.allow=never",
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

/// Each `git` as the log names it, should its group outlive being ended.
const NAMED: &str = "a git the daemon ran";

/// What every `git` the daemon runs is given in its environment, besides the daemon's.
const ENVIRONMENT: [(&str, &str); 2] = [
    // Not to fetch what a partial clone lacks, which Git honors since 2.45, and an older Git is refused by the
    // transports it is refused, so that a checkout that needs it fails, rather than wait on a remote.
    ("GIT_NO_LAZY_FETCH", "1"),
    // Not to ask for a user name or a password, which it would only need for a remote.
    ("GIT_TERMINAL_PROMPT", "0"),
];

/// What a `git` command is run for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Purpose {
    /// To read what Git says, which runs nothing the user or the repository set up and changes nothing.
    Read,
    /// To make a worktree or a branch, as the user asked.
    Make,
    /// To take away what a start made, which goes on while the daemon stops, until every start it cut off has.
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
        }
    }
}

/// A start under way, from the moment it begins to make a worktree until it is done with it: kept or taken away.
pub(crate) struct Starting(Arc<watch::Sender<usize>>);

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
    /// Held until the start is done with the worktree.
    _starting: Starting,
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

        let parent = worktrees.join(folder_name(&repository_name(&repository), "repository"));
        let directory = reserve(&parent, &folder_name(&branch, "worktree"))?;
        let path = directory.to_str().ok_or("the daemon's state directory has a name that is not UTF-8")?.to_owned();
        // Made before the worktree, so that a worktree Git fails to make leaves a branch known to be the daemon's.
        let made = self.run(folder, Purpose::Make, ["branch", branch.as_str(), commit.as_str()]).await;
        if let Err(refused) = made.and_then(|made| made.succeeded("Git would not make the branch")) {
            let _ = std::fs::remove_dir(&directory);
            return Err(refused);
        }
        let worktree = Worktree { path, branch, repository };
        let added = ["worktree", "add", "--quiet", worktree.path.as_str(), worktree.branch.as_str()];
        let refused = match self.run(folder, Purpose::Make, added).await {
            Err(refused) => Some(refused),
            Ok(added) if added.code == Some(0) => None,
            Ok(added) => Some(added.refused("Git would not make the worktree") + &self.partial(folder).await),
        };
        let working = if prefix.is_empty() { directory.clone() } else { directory.join(&prefix) };
        let refused = refused.or_else(|| {
            let within =
                std::fs::canonicalize(&working).is_ok_and(|real| real.starts_with(&directory) && real.is_dir());
            (!within).then(|| format!("{prefix} is no folder of the worktree once it is made"))
        });
        if let Some(refused) = refused {
            return Err(self.undone(folder, &worktree, refused).await);
        }
        let folder =
            working.to_str().expect("a folder in a UTF-8 folder, named in UTF-8, is named in UTF-8").to_owned();
        Ok(Made { folder, worktree, _starting: starting })
    }

    /// `why` a start failed, once the worktree `made` from `folder` is taken away, and what is left if it cannot be.
    pub(crate) async fn undone(&self, folder: &Path, made: &Worktree, why: String) -> String {
        match self.unmake(folder, made).await {
            Ok(()) => why,
            Err(left) => format!("{why}, and {left}"),
        }
    }

    /// Takes away the worktree `made` from `folder`, the folder it was made from, and its branch, when what was to
    /// use them failed to start: the worktree's folder and all in it, then Git's record of it, and then the branch,
    /// which Git deletes only once no worktree has it. Only the start that made them has used them, so all of them
    /// are the start's to take away, whatever its checkout put in the worktree. The error says, for the user, what is
    /// left, and where.
    async fn unmake(&self, folder: &Path, made: &Worktree) -> Result<(), String> {
        let all =
            || format!("the worktree at {}, Git's record of it, and the branch {} are left", made.path, made.branch);
        let path = Path::new(&made.path);
        let record = record_of(path, Path::new(&made.repository)).map_err(|()| all())?;
        match std::fs::remove_dir_all(path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(all()),
            _ => {}
        }
        if let Some(record) = record {
            match std::fs::remove_dir_all(&record) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => {
                    return Err(format!(
                        "Git's record of the worktree, at {}, and the branch {} are left",
                        record.display(),
                        made.branch
                    ));
                }
                _ => {}
            }
        }
        let deleted = self.run(folder, Purpose::Undo, ["branch", "-D", made.branch.as_str()]).await;
        if !deleted.is_ok_and(|deleted| deleted.code == Some(0)) {
            return Err(format!("the branch {} is left", made.branch));
        }
        Ok(())
    }

    /// Where `folder` stands in its repository, for a worktree to be made from it. The error says, for the user, why
    /// one cannot be.
    async fn find(&self, folder: &Path) -> Result<Found, String> {
        // Each asked on its own, so that a path with a line break in it is read whole.
        let repository = ["rev-parse", "--path-format=absolute", "--git-common-dir"];
        let repository = self.run(folder, Purpose::Read, repository).await?;
        let repository = repository.succeeded("Git cannot find the folder's repository")?.value().to_owned();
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
                return Err(format!(
                    "{prefix} is not a folder in the commit the worktree would start from, so it would not have it"
                ));
            }
        }
        Ok(Found { repository, prefix, commit })
    }

    /// What to say of a worktree of the repository `folder` is in that Git would not make, if the repository is a
    /// partial clone, which may lack what a checkout needs: one that names a remote it may fetch from as a
    /// promisor, as Git marks one since 2.21, or that names such a remote for the whole repository, as before.
    async fn partial(&self, folder: &Path) -> String {
        let promisors = ["config", "--type=bool", "--get-regexp", r"^remote\..*\.promisor$"];
        let promisors = self.run(folder, Purpose::Read, promisors).await;
        let promises = promisors.is_ok_and(|promisors| promisors.stdout.lines().any(|line| line.ends_with(" true")));
        let named = self.run(folder, Purpose::Read, ["config", "--get", "extensions.partialClone"]).await;
        if promises || named.is_ok_and(|named| named.code == Some(0)) {
            "; the repository is a partial clone, so fetch what the worktree needs with Git first".to_owned()
        } else {
            String::new()
        }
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
    /// session. The error says, for the user, why it could not run.
    async fn run(
        &self,
        folder: &Path,
        purpose: Purpose,
        args: impl IntoIterator<Item = impl AsRef<OsStr>>,
    ) -> Result<Ran, String> {
        let groups = if purpose == Purpose::Undo { &self.undoing } else { &self.groups };
        let cannot = |error: io::Error| match error.kind() {
            io::ErrorKind::NotFound if !folder.is_dir() => format!("{} is not there", folder.display()),
            io::ErrorKind::NotFound => "git is not installed, or not on the daemon's PATH".to_owned(),
            _ => format!("git cannot be run: {error}"),
        };
        let mut child = groups.start_session(NAMED, &mut self.command(folder, purpose, args)).map_err(cannot)?;
        let (mut out, mut err) = (child.stdout.take().expect("piped"), child.stderr.take().expect("piped"));
        let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
        let read = async { tokio::try_join!(out.read_to_end(&mut stdout), err.read_to_end(&mut stderr)) };
        let (read, status) = tokio::join!(read, groups.clone().end_when(child, std::future::pending::<()>()));
        let status = read.and(status).map_err(cannot)?;
        let text = |bytes: Vec<u8>| String::from_utf8_lossy(&bytes).into_owned();
        Ok(Ran { code: status.code(), stdout: text(stdout), stderr: text(stderr) })
    }

    /// `git`, to run in `folder` for `purpose` with `args`, in the daemon's environment but for the variables local
    /// to a repository, and as this module says Git may run for Null Code.
    fn command(&self, folder: &Path, purpose: Purpose, args: impl IntoIterator<Item = impl AsRef<OsStr>>) -> Command {
        let mut command = Command::new("git");
        // Started in the folder, rather than told of it, as Git also looks at the folder it was started in.
        command.current_dir(folder);
        if purpose == Purpose::Read {
            command.arg("--no-pager");
        }
        for setting in SETTINGS {
            command.arg("-c").arg(setting);
        }
        if purpose == Purpose::Read {
            // No folder is named so, so no hook is found to run.
            command.arg("-c").arg("core.hooksPath=/dev/null");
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

    /// Why the command failed, for the user: `context`, then what Git said, without the words that mark how
    /// serious it is and without the hints, which name commands the user is not running.
    fn refused(&self, context: &str) -> String {
        let said: Vec<&str> = self
            .stderr
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with("hint:"))
            .map(|line| {
                ["fatal: ", "error: ", "warning: "].iter().find_map(|mark| line.strip_prefix(mark)).unwrap_or(line)
            })
            .collect();
        match said.is_empty() {
            true => context.to_owned(),
            false => format!("{context}: {}", said.join(" ")),
        }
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

/// Git's record of the worktree at `path` of the repository whose Git directory is `repository`, as the worktree's
/// `.git` file names it and as the record names the worktree back, or `None` for a worktree with no `.git` file, of
/// which Git has kept no record. Either may name the other by a path relative to itself. The error is a record that
/// cannot be told to be this worktree's, which is then left alone.
fn record_of(path: &Path, repository: &Path) -> Result<Option<PathBuf>, ()> {
    let named = match std::fs::read_to_string(path.join(".git")) {
        Ok(named) => named,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(()),
    };
    let line = |text: &str| text.strip_suffix('\n').unwrap_or(text).to_owned();
    let record = path.join(line(named.strip_prefix("gitdir: ").ok_or(())?));
    let back = line(&std::fs::read_to_string(record.join("gitdir")).map_err(drop)?);
    let real = |path: PathBuf| std::fs::canonicalize(path).map_err(drop);
    let (record, records) = (real(record)?, real(repository.join("worktrees"))?);
    let names_back = real(record.join(back))? == real(path.join(".git"))?;
    if record.parent() == Some(records.as_path()) && names_back { Ok(Some(record)) } else { Err(()) }
}

/// A new, empty folder in `parent`, made with it if need be, named `name`, or `name` and the lowest number from 2
/// that no folder there has, as an absolute path with every link resolved.
fn reserve(parent: &Path, name: &str) -> Result<PathBuf, String> {
    let cannot = |error: io::Error| format!("the daemon cannot make a folder for the worktree: {error}");
    std::fs::create_dir_all(parent).map_err(cannot)?;
    let parent = std::fs::canonicalize(parent).map_err(cannot)?;
    for number in 1.. {
        let path = match number {
            1 => parent.join(name),
            number => parent.join(format!("{name}-{number}")),
        };
        match std::fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(cannot(error)),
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
    /// the background, and a read of where a folder stands is also told to run no hook and no pager and to take no
    /// optional lock. Of the daemon's environment it is given all but the variables local to a repository: nothing
    /// else is taken out, so the user's own settings for Git, such as who they are, or a trace, are kept.
    #[test]
    fn git_is_told_never_to_fetch_ask_or_start_anything_and_a_read_besides_to_run_nothing() {
        let both = ["-c", "protocol.allow=never", "-c", "core.fsmonitor=false", "-c", "maintenance.auto=false"];
        let both = [&both[..], &["-c", "gc.auto=0"]].concat();
        let read = [&["--no-pager"][..], &both, &["-c", "core.hooksPath=/dev/null", "status"]].concat();
        let make = [&both[..], &["status"]].concat();
        let set = [("GIT_NO_LAZY_FETCH", "1"), ("GIT_TERMINAL_PROMPT", "0")];
        let read_set = [&set[..], &[("GIT_OPTIONAL_LOCKS", "0")]].concat();
        for (purpose, args, set) in [(Purpose::Read, read, read_set), (Purpose::Make, make, set.to_vec())] {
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
