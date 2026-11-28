//! Git repositories for tests, each made beside its test's socket with settings of its own, so that no test reads or
//! depends on the user's Git settings.

#![allow(dead_code, reason = "each test file uses its own part")]

use crate::client::SocketPath;
use nullcoded::GIT_SETTINGS;
use std::path::{Path, PathBuf};
use std::process::Command;

/// `program`, to run in the environment every program a test starts has, whatever the shell that runs the tests
/// sets: its `PATH`, and no one's settings for Git, not even a file a system's Git keeps of its own beside the one
/// `GIT_CONFIG_SYSTEM` names, as Apple's does. Its one setting, read after every file, empties the list of credential
/// helpers whatever a file named, so that no Git a test starts can reach a keychain; a test that gives settings in
/// the environment of its own gives this one again if it needs it.
pub fn known(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut command = Command::new(program);
    command.env_clear().envs(std::env::var_os("PATH").map(|path| ("PATH", path)));
    command.env("GIT_CONFIG_GLOBAL", "/dev/null").env("GIT_CONFIG_SYSTEM", "/dev/null").env("GIT_CONFIG_NOSYSTEM", "1");
    command.env("GIT_CONFIG_COUNT", "1").env("GIT_CONFIG_KEY_0", "credential.helper").env("GIT_CONFIG_VALUE_0", "");
    command
}

/// `git`, to run in `folder`, as [`known`] runs it, given the daemon's [`GIT_SETTINGS`].
pub fn git_in(folder: &Path) -> Command {
    let mut command = known("git");
    command.arg("-C").arg(folder).args(GIT_SETTINGS.iter().flat_map(|setting| ["-c", setting]));
    command
}

/// Runs `git` in `folder` with `args`, as [`git_in`] does, and returns what it printed, without the line break at its
/// end. It must succeed.
pub fn git(folder: &Path, args: &[&str]) -> String {
    let output = git_in(folder).args(args).output().expect("git runs");
    assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap().trim_end().to_owned()
}

/// A folder of its own beside the daemon's socket, removed with it, as the daemon names it.
pub fn folder_beside(path: &SocketPath, name: &str) -> PathBuf {
    let folder = path.0.parent().unwrap().join(name);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::canonicalize(folder).unwrap()
}

/// A repository beside the daemon's socket named `name`, on the branch `main`, with no commit.
pub fn empty_repository(path: &SocketPath, name: &str) -> PathBuf {
    let folder = folder_beside(path, name);
    git(&folder, &["init", "--quiet", "--initial-branch=main"]);
    git(&folder, &["config", "user.name", "Test"]);
    git(&folder, &["config", "user.email", "test@example.com"]);
    folder
}

/// A repository beside the daemon's socket named `name`, on the branch `main`, whose one commit holds a file at the
/// top and one in `crates/daemon`.
pub fn repository(path: &SocketPath, name: &str) -> PathBuf {
    let folder = empty_repository(path, name);
    std::fs::create_dir_all(folder.join("crates/daemon")).unwrap();
    std::fs::write(folder.join("README.md"), "A project\n").unwrap();
    std::fs::write(folder.join("crates/daemon/lib.rs"), "fn main() {}\n").unwrap();
    git(&folder, &["add", "."]);
    git(&folder, &["commit", "--quiet", "--message", "First"]);
    folder
}

pub fn text(path: &Path) -> &str {
    path.to_str().unwrap()
}
