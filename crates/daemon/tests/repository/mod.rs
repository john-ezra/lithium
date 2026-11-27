//! Git repositories for tests, each made beside its test's socket with settings of its own, so that no test reads or
//! depends on the user's Git settings.

#![allow(dead_code, reason = "each test file uses its own part")]

use crate::client::SocketPath;
use std::path::{Path, PathBuf};
use std::process::Command;

/// `git`, to run in `folder`, reading no one's settings, and acting on the repository `folder` is in whatever the
/// environment that runs the tests names, as the daemon's own does.
pub fn git_in(folder: &Path) -> Command {
    static LOCAL: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    let local = LOCAL.get_or_init(|| {
        let listed = Command::new("git").args(["rev-parse", "--local-env-vars"]).output().expect("git runs");
        String::from_utf8(listed.stdout).unwrap().lines().map(str::to_owned).collect()
    });
    let mut command = Command::new("git");
    command.arg("-C").arg(folder).env("GIT_CONFIG_GLOBAL", "/dev/null").env("GIT_CONFIG_SYSTEM", "/dev/null");
    for variable in local {
        command.env_remove(variable);
    }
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
