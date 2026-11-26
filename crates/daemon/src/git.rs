//! The user's own `git`, which the daemon runs to learn where a thread's folder stands and to make a worktree for a
//! thread. It is found on the daemon's `PATH` and runs as the user's own tool would: in the daemon's environment, but
//! for the variables that would name another repository than the folder's, with its arguments passed as a list and
//! never through a shell, and with nothing to read on its input. No command here
//! contacts a remote, so a new branch starts from the commit the repository is at. What `git` prints is content: it
//! reaches the user in a refusal and nowhere else, never the daemon's log.

use crate::store::Worktree;
use nullcode_protocol::Head;
use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::process::Command;

/// The prefix of the branches the daemon names itself, each followed by a number. It has no slash, so that no one
/// branch can stand in the way of every number, as a branch `nullcode` would of every `nullcode/<number>`.
const BRANCHES: &str = "nullcode-";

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

/// How the daemon runs `git`.
#[derive(Clone, Debug, Default)]
pub struct Git {
    /// The one file `git` takes its settings from, in place of the user's and the system's, if not the usual ones.
    settings: Option<PathBuf>,
}

/// A worktree made for a thread, and where in it the thread works.
pub(crate) struct Made {
    /// The folder the thread works in: the worktree's own folder that is where the folder it was made from is in
    /// its repository.
    pub folder: String,
    pub worktree: Worktree,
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
        Self { settings: Some(file.into()) }
    }

    /// Where `folder` stands in Git now: on a branch, or at a commit and on none; or `None` for a folder in no
    /// repository, or when `git` cannot say, as when it is not installed.
    pub(crate) async fn head(&self, folder: &Path) -> Option<Head> {
        let on = self.run(folder, ["symbolic-ref", "--quiet", "--short", "HEAD"]).await.ok()?;
        match on.code {
            Some(0) => Some(Head::Branch(on.stdout.trim().to_owned())),
            // Not a branch: a commit.
            Some(1) => {
                let at = self.run(folder, ["rev-parse", "--short", "HEAD"]).await.ok()?;
                (at.code == Some(0)).then(|| Head::Detached(at.stdout.trim().to_owned()))
            }
            _ => None,
        }
    }

    /// Makes a worktree of the repository `folder` is in, in a folder of its own under `worktrees`, on a new branch
    /// named `branch`, or `nullcode-` and the lowest number no branch has, from the commit `folder` is at. A thread
    /// started in a folder below the repository's top works in the same folder of the worktree. The error says, for
    /// the user, why there is none, in Git's own words where Git refused, and nothing is left made.
    pub(crate) async fn make_worktree(
        &self,
        folder: &Path,
        branch: Option<&str>,
        worktrees: &Path,
    ) -> Result<Made, String> {
        let found = ["rev-parse", "--path-format=absolute", "--git-common-dir", "--show-prefix"];
        let found = self.run(folder, found).await?.succeeded("Git cannot find the folder's repository")?;
        let mut lines = found.stdout.lines();
        let repository = lines.next().unwrap_or_default().to_owned();
        let prefix = lines.next().unwrap_or_default().trim_end_matches('/').to_owned();
        let commit = self.run(folder, ["rev-parse", "--verify", "--quiet", "HEAD^{commit}"]).await?;
        let commit = match commit.code {
            Some(0) => commit.stdout.trim().to_owned(),
            Some(1) => {
                return Err("the repository has no commit yet, so a worktree would have nothing to start from".into());
            }
            _ => return Err(commit.refused("Git cannot tell which commit the folder is at")),
        };
        if !prefix.is_empty() {
            let kept = self.run(folder, ["rev-parse", "--verify", "--quiet", &format!("{commit}:{prefix}")]).await?;
            if kept.code != Some(0) {
                return Err(format!(
                    "{prefix} is not in the commit the worktree would start from, so it would not have it"
                ));
            }
        }
        let branches = self.run(folder, ["for-each-ref", "--format=%(refname)", "refs/heads/"]).await?;
        let branches = branches.succeeded("Git cannot list the repository's branches")?;
        let branches: Vec<&str> = branches.stdout.lines().filter_map(|line| line.strip_prefix("refs/heads/")).collect();
        let branch = match branch {
            Some(branch) => self.checked(folder, branch, &branches).await?,
            None => unused_branch(&branches),
        };

        let directory = reserve(&worktrees.join(repository_name(&repository)), &branch.replace('/', "-"))?;
        let path = directory.to_str().ok_or("the daemon's state directory has a name that is not UTF-8")?.to_owned();
        // Made before the worktree, so that a worktree Git fails to make leaves a branch known to be the daemon's.
        let made = self.run(folder, ["branch", branch.as_str(), commit.as_str()]).await;
        if let Err(refused) = made.and_then(|made| made.succeeded("Git would not make the branch")) {
            let _ = std::fs::remove_dir(&directory);
            return Err(refused);
        }
        let added = self.run(folder, ["worktree", "add", path.as_str(), branch.as_str()]).await;
        if let Err(refused) = added.and_then(|added| added.succeeded("Git would not make the worktree")) {
            let _ = self.run(folder, ["branch", "-D", branch.as_str()]).await;
            let _ = std::fs::remove_dir(&directory);
            return Err(refused);
        }
        let folder = if prefix.is_empty() { path.clone() } else { format!("{path}/{prefix}") };
        Ok(Made { folder, worktree: Worktree { path, branch, repository } })
    }

    /// Removes the worktree `made` from `folder`, the folder it was made from, and its branch, when what was to use
    /// them failed to start. Nothing but `git` has had the chance to change the worktree, so it is removed as it is.
    /// The error says, for the user, what is left.
    pub(crate) async fn unmake(&self, folder: &Path, made: &Worktree) -> Result<(), String> {
        let removed = self.run(folder, ["worktree", "remove", "--force", made.path.as_str()]).await;
        if !removed.is_ok_and(|removed| removed.code == Some(0)) {
            return Err(format!("the worktree at {} and its branch {} are left", made.path, made.branch));
        }
        let deleted = self.run(folder, ["branch", "-D", made.branch.as_str()]).await;
        if !deleted.is_ok_and(|deleted| deleted.code == Some(0)) {
            return Err(format!("the branch {} is left", made.branch));
        }
        Ok(())
    }

    /// `branch`, if Git takes it as the name of a new branch, which no branch among `branches` has.
    async fn checked(&self, folder: &Path, branch: &str, branches: &[&str]) -> Result<String, String> {
        let named = self.run(folder, ["check-ref-format", "--branch", branch]).await?;
        let named = named.succeeded(&format!("Git would not name a branch {branch}"))?;
        // Git reads a name such as `@{-1}` as another branch's.
        if named.stdout.trim() != branch {
            return Err(format!("Git reads {branch} as the name of another branch"));
        }
        if branches.contains(&branch) {
            return Err(format!("the repository has a branch named {branch} already"));
        }
        Ok(branch.to_owned())
    }

    /// Runs `git` in `folder` with `args`, to its end. The error says, for the user, why it could not run.
    async fn run(&self, folder: &Path, args: impl IntoIterator<Item = impl AsRef<OsStr>>) -> Result<Ran, String> {
        let output = self.command(folder, args).output().await.map_err(|error| match error.kind() {
            io::ErrorKind::NotFound if !folder.is_dir() => format!("{} is not there", folder.display()),
            io::ErrorKind::NotFound => "git is not installed, or not on the daemon's PATH".to_owned(),
            _ => format!("git cannot be run: {error}"),
        })?;
        let text = |bytes: Vec<u8>| String::from_utf8_lossy(&bytes).into_owned();
        Ok(Ran { code: output.status.code(), stdout: text(output.stdout), stderr: text(output.stderr) })
    }

    /// `git`, to run in `folder` with `args`, in the daemon's environment but for the variables local to a repository.
    fn command(&self, folder: &Path, args: impl IntoIterator<Item = impl AsRef<OsStr>>) -> Command {
        let mut command = Command::new("git");
        // Started in the folder, rather than told of it, as Git also looks at the folder it was started in.
        command.current_dir(folder).args(args);
        command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        for variable in LOCAL_VARIABLES {
            command.env_remove(variable);
        }
        if let Some(settings) = &self.settings {
            command.env("GIT_CONFIG_GLOBAL", settings).env("GIT_CONFIG_SYSTEM", settings);
        }
        command
    }
}

impl Ran {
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
            .map(|line| line.strip_prefix("fatal: ").or(line.strip_prefix("error: ")).unwrap_or(line))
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

        let listed = Git::with_settings("/dev/null").run(&directory.0, ["rev-parse", "--local-env-vars"]).await;

        let mut listed: Vec<String> = listed.unwrap().stdout.lines().map(str::to_owned).collect();
        let mut taken = LOCAL_VARIABLES.map(str::to_owned).to_vec();
        listed.sort();
        taken.sort();
        assert_eq!(taken, listed);
    }

    /// Of the daemon's environment, `git` is given all but the variables local to a repository: nothing else is taken
    /// out, so the user's own settings for Git, such as who they are, how to reach a remote, or a pager, are kept.
    #[test]
    fn git_runs_in_the_daemons_environment_but_for_the_variables_local_to_a_repository() {
        let command = Git::installed().command(Path::new("/"), ["status"]);

        let mut taken: Vec<&OsStr> =
            command.as_std().get_envs().filter(|(_, value)| value.is_none()).map(|(name, _)| name).collect();
        let mut local: Vec<&OsStr> = LOCAL_VARIABLES.iter().map(OsStr::new).collect();
        taken.sort();
        local.sort();
        assert_eq!(taken, local);
        assert!(
            command.as_std().get_envs().all(|(_, value)| value.is_none()),
            "git is given a variable of the daemon's"
        );
    }

    /// A folder in no repository is no failure: Git has nothing to say of it.
    #[tokio::test]
    async fn git_says_nothing_of_a_folder_in_no_repository() {
        let directory = TestDirectory::new();
        std::fs::create_dir_all(&directory.0).unwrap();

        assert_eq!(Git::with_settings("/dev/null").head(&directory.0).await, None);
    }
}
