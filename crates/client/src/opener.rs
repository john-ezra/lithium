//! Programs outside Lithium that the user chose to run, as T3 Code runs them: the desktop's own opener for a web
//! address, and the user's editor for a file on this machine. Each app runs the editor as it can, a terminal giving it
//! the terminal until it ends, and says what these say of how it ended.

#[cfg_attr(unix, path = "opener/unix.rs")]
#[cfg_attr(windows, path = "opener/windows.rs")]
mod platform;

use platform::{DEFAULT_EDITOR, NOT_FOUND, OPENER};
use std::io;
use std::path::PathBuf;
use std::process::{Command, ExitStatus, Stdio};

/// Said where the user asks to edit a file on another machine. T3 Code reaches another machine's through an editor's
/// own remote opening, which Lithium does not have.
pub const ELSEWHERE: &str = "This file is on another machine, so it opens in an editor only there.";

/// With the desktop's own opener, `open` on macOS, `explorer.exe` on Windows, and `xdg-open` elsewhere, apart from the
/// app, which waits for nothing. Its end is collected, so that it leaves no process behind.
pub fn browse(address: &str) -> Result<(), String> {
    let opener = OPENER;
    let started =
        Command::new(opener).arg(address).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    let mut child = started.map_err(|error| format!("{opener} could not be started: {error}"))?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// The user's `VISUAL`, else `EDITOR`, else `vi`, or Notepad on Windows, as Git chooses one.
pub fn editor() -> String {
    let variable = |name| std::env::var(name).ok().filter(|value: &String| !value.trim().is_empty());
    variable("VISUAL").or_else(|| variable("EDITOR")).unwrap_or_else(|| DEFAULT_EDITOR.to_owned())
}

/// The editor at `line` of the file, given `+line` before the path, as `less` gives it. The shell reads the setting, or
/// Windows splits it at spaces, so that it may carry words of its own, as Git lets it.
pub fn editing(editor: &str, line: u32, path: &std::path::Path) -> Command {
    platform::editing(editor, line, path)
}

/// Why the editor did not run as asked, for the app to say, where it did not.
pub fn failure(editor: &str, ran: io::Result<ExitStatus>) -> Option<String> {
    Some(match ran {
        Ok(status) if status.success() => return None,
        Ok(status) => match status.code() {
            Some(NOT_FOUND) => format!("{editor} was not found."),
            Some(code) => format!("{editor} ended with exit code {code}."),
            None => format!("{editor} was stopped by a signal."),
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => format!("{editor} was not found."),
        Err(error) => format!("The shell could not be started to run {editor}: {error}"),
    })
}

/// The file at a path a thread names, on this machine, whose home folder `~/` is.
pub fn local(named: &str) -> PathBuf {
    let home = || crate::local::home().unwrap_or_default();
    match named.strip_prefix("~/") {
        Some(rest) => home().join(rest),
        None if named == "~" => home(),
        None => PathBuf::from(named),
    }
}
