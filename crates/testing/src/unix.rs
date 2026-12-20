use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// How the system words a program's exit.
pub(crate) const EXIT: &str = "exit status";

pub(crate) fn socket_in(folder: &Path, inside: &str) -> PathBuf {
    folder.join(inside)
}

/// Only Windows keeps a folder a program runs in.
pub(crate) fn held(_: &io::Error) -> bool {
    false
}

/// For a script Git runs itself, as a hook or a helper.
pub fn runnable(script: &Path) {
    std::fs::set_permissions(script, std::fs::Permissions::from_mode(0o755)).expect("the script may run");
}

/// Whether the process is there, running or waiting to be reaped.
pub fn running(process: u32) -> bool {
    // SAFETY: a signal of 0 is never sent; kill only checks that the process is there to take one.
    unsafe { libc::kill(process as libc::pid_t, 0) == 0 }
}

/// Whether a child of this process has exited, even while it waits to be reaped.
pub fn exited(process: u32) -> bool {
    // SAFETY: an all-zero siginfo_t is a valid one, which waitid fills in if the process has exited.
    let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
    let options = libc::WEXITED | libc::WNOHANG | libc::WNOWAIT;
    // SAFETY: info is a siginfo_t that lives across the call.
    let asked = unsafe { libc::waitid(libc::P_PID, process as libc::id_t, &mut info, options) };
    // Failing, it has been reaped already. macOS also reports a process that was stopped, though only exits were asked
    // for.
    asked != 0 || matches!(info.si_code, libc::CLD_EXITED | libc::CLD_KILLED | libc::CLD_DUMPED)
}

/// `PATH` with the Unix tools on it, for a test that runs [`tool`] directly.
pub fn tools_path() -> std::ffi::OsString {
    std::env::var_os("PATH").unwrap_or_default()
}

/// Starts the program so that [`stop`] can ask it to stop.
pub fn stoppable(command: &mut std::process::Command) -> &mut std::process::Command {
    command
}

/// Asks the program to stop, as a signal does.
pub fn stop(child: &std::process::Child) {
    // SAFETY: kill takes integers.
    unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) };
}

/// Ends the process at once, as `kill -9` does.
pub fn kill(process: u32) {
    // SAFETY: kill takes integers.
    unsafe { libc::kill(process as libc::pid_t, libc::SIGKILL) };
}

/// A stand-in for a program, which runs `script` in `sh`.
pub fn program(folder: &Path, name: &str, script: &str) -> PathBuf {
    let path = folder.join(name);
    std::fs::write(&path, script).expect("the stand-in is written");
    runnable(&path);
    path
}

/// The command that starts `sh` as a test's terminal, with its home at `home` so that it reads no one's start-up files,
/// and with `prompt` as its prompt. A test that reads what a command wrote gives none: a shell without a line editor,
/// as dash, which is `/bin/sh` on Debian, prints its prompt after the kernel has echoed what was typed before the shell
/// started, so what the command writes would follow the prompt on its line.
pub fn shell(home: &Path, prompt: &str) -> Vec<String> {
    let (home, prompt) = (format!("HOME={}", home.display()), format!("PS1={prompt}"));
    ["/usr/bin/env", &home, "ENV=", "HISTFILE=/dev/null", &prompt, "/bin/sh"].map(str::to_owned).into()
}

pub fn sh() -> PathBuf {
    "sh".into()
}

/// One of the Unix tools.
pub fn tool(name: &str) -> PathBuf {
    name.into()
}

/// The path as Git prints it, and as Git's settings and `sh` take it.
pub fn slashed(path: &str) -> String {
    path.to_owned()
}
