//! Git for Windows' `sh` and Unix tools stand in for the system's.

use std::io;
use std::path::{Path, PathBuf};
use windows_sys::Win32::Foundation::{CloseHandle, WAIT_TIMEOUT};
use windows_sys::Win32::System::Console::{CTRL_BREAK_EVENT, GenerateConsoleCtrlEvent};
use windows_sys::Win32::System::Threading::{
    CREATE_NEW_PROCESS_GROUP, OpenProcess, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess,
    WaitForSingleObject,
};

/// How the system words a program's exit.
pub(crate) const EXIT: &str = "exit code";

pub(crate) fn socket_in(folder: &Path, inside: &str) -> PathBuf {
    PathBuf::from(format!(r"\\.\pipe\{}-{inside}", folder.file_name().unwrap().display()))
}

/// Windows removes no folder a program still runs in, which writes nothing there.
pub(crate) fn held(first: &io::Error) -> bool {
    first.raw_os_error() == Some(32)
}

/// For a script Git runs itself, as a hook or a helper. Git for Windows gives each to its own `sh`, whatever its mode.
pub fn runnable(_: &Path) {}

/// Whether the process is there, running or waiting to be reaped.
pub fn running(process: u32) -> bool {
    // SAFETY: OpenProcess takes integers, and the handle it returns is closed once.
    unsafe {
        let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, process);
        let running = !handle.is_null() && WaitForSingleObject(handle, 0) == WAIT_TIMEOUT;
        CloseHandle(handle);
        running
    }
}

/// Whether the process has exited, even while handles to it stay open.
pub fn exited(process: u32) -> bool {
    !running(process)
}

/// `PATH` with Git's Unix tools before the rest, for a test that runs `tool("sh")` directly without `bin\sh.exe`.
pub fn tools_path() -> std::ffi::OsString {
    super::path_with(&git().join(r"usr\bin"))
}

/// Starts the program so that [`stop`] can ask it to stop.
pub fn stoppable(command: &mut std::process::Command) -> &mut std::process::Command {
    std::os::windows::process::CommandExt::creation_flags(command, CREATE_NEW_PROCESS_GROUP)
}

/// Asks the program to stop, as Ctrl-Break does.
pub fn stop(child: &std::process::Child) {
    // SAFETY: the call takes integers, and the program heads a group of its own, as `stoppable` starts it.
    unsafe { GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, child.id()) };
}

/// Ends the process at once, as `kill -9` does.
pub fn kill(process: u32) {
    // SAFETY: OpenProcess takes integers, and the handle it returns is closed once.
    unsafe {
        let handle = OpenProcess(PROCESS_TERMINATE, 0, process);
        TerminateProcess(handle, 1);
        CloseHandle(handle);
    }
}

/// A stand-in for a program, which runs `script` in `sh`. Windows runs no script by its first line, so a command file
/// of the program's name hands the script to the `sh` that comes with Git.
pub fn program(folder: &Path, name: &str, script: &str) -> PathBuf {
    std::fs::write(folder.join(name), script).expect("the stand-in is written");
    let path = folder.join(format!("{name}.cmd"));
    std::fs::write(&path, format!("@\"{}\" \"%~dpn0\" %*\r\n", sh().display())).expect("the stand-in is written");
    path
}

/// The command that starts Git's `sh` as a test's terminal, with its home at `home` so that it reads no one's start-up
/// files, and with `prompt` as its prompt.
pub fn shell(home: &Path, prompt: &str) -> Vec<String> {
    [
        sh().display().to_string(),
        "-c".to_owned(),
        format!(r#"HOME=$0 ENV= HISTFILE=/dev/null PS1='{prompt}' exec /bin/sh "$@""#),
        home.display().to_string(),
    ]
    .into()
}

/// Git's `sh`, started by the path that puts Git's Unix tools on its own `PATH`.
pub fn sh() -> PathBuf {
    git().join(r"bin\sh.exe")
}

/// One of the Unix tools, which are Git's.
pub fn tool(name: &str) -> PathBuf {
    git().join(r"usr\bin").join(format!("{name}.exe"))
}

/// The path as Git prints it, and as Git's settings and `sh` take it.
pub fn slashed(path: &str) -> String {
    path.replace('\\', "/")
}

/// Where Git for Windows is installed, whose `sh` and `env` stand in for the system's.
fn git() -> PathBuf {
    let places = std::env::var_os("PATH").expect("PATH is set");
    let command =
        std::env::split_paths(&places).find(|place| place.join("git.exe").exists()).expect("Git is installed");
    // Git's `cmd`, or the `bin` of its MinGW tools, which Git's own sh puts first on PATH.
    command.ancestors().find(|folder| folder.join(r"bin\sh.exe").exists()).expect("Git has its sh").to_owned()
}
