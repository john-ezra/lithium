#![allow(dead_code, reason = "each test file uses its own part")]

use crate::client::SocketPath;
use lithiumd::GIT_SETTINGS;
use std::path::{Path, PathBuf};
use std::process::Command;

/// `GIT_CONFIG_NOSYSTEM` also skips the file Apple's Git keeps beside the one `GIT_CONFIG_SYSTEM` names. The credential
/// setting, read after every file, keeps any Git a test starts from a keychain; a test that sets `GIT_CONFIG_*` of its
/// own must give it again.
pub fn known(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut command = Command::new(program);
    command.env_clear().envs(std::env::var_os("PATH").map(|path| ("PATH", path)));
    command.env("GIT_CONFIG_GLOBAL", "/dev/null").env("GIT_CONFIG_SYSTEM", "/dev/null").env("GIT_CONFIG_NOSYSTEM", "1");
    command.env("GIT_CONFIG_COUNT", "1").env("GIT_CONFIG_KEY_0", "credential.helper").env("GIT_CONFIG_VALUE_0", "");
    command
}

pub fn git_in(folder: &Path) -> Command {
    let mut command = known("git");
    command.arg("-C").arg(folder).args(GIT_SETTINGS.iter().flat_map(|setting| ["-c", setting]));
    command
}

pub fn git(folder: &Path, args: &[&str]) -> String {
    let output = git_in(folder).args(args).output().expect("git runs");
    assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap().trim_end().to_owned()
}

/// Canonical, as the daemon names folders.
pub fn folder_beside(path: &SocketPath, name: &str) -> PathBuf {
    let folder = path.0.parent().unwrap().join(name);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::canonicalize(folder).unwrap()
}

pub fn empty_repository(path: &SocketPath, name: &str) -> PathBuf {
    let folder = folder_beside(path, name);
    git(&folder, &["init", "--quiet", "--initial-branch=main"]);
    git(&folder, &["config", "user.name", "Test"]);
    git(&folder, &["config", "user.email", "test@example.com"]);
    folder
}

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
