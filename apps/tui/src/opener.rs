//! Programs outside Lithium that the user chose to run from a link, as T3 Code runs them: the desktop's own opener for a
//! web address, and the user's editor for a file on this machine.

#[cfg_attr(unix, path = "opener/unix.rs")]
#[cfg_attr(windows, path = "opener/windows.rs")]
mod platform;

use opentui::prelude::*;
use platform::{DEFAULT_EDITOR, NOT_FOUND, OPENER, editing};
use std::path::PathBuf;
use std::process::{Command, Stdio};

/// Why an editor the user chose did not run as asked, for the screen to say.
pub struct EditorFailure(pub String);

/// The file an editor had, once it ends however it ends, since it may have written the file before it failed.
pub struct EditorExited(pub PathBuf);

/// With the desktop's own opener, `open` on macOS, `explorer.exe` on Windows, and `xdg-open` elsewhere, apart from the
/// interface, which waits for nothing. Its end is collected, so that it leaves no process behind.
pub fn browse(address: &str) -> Result<(), String> {
    let opener = OPENER;
    let started =
        Command::new(opener).arg(address).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    let mut child = started.map_err(|error| format!("{opener} could not be started: {error}"))?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// In the user's `VISUAL`, else `EDITOR`, else `vi`, or Notepad on Windows, as Git chooses one, given `+line` before the
/// path, as `less` gives it. The shell reads the setting, or Windows splits it at spaces, so that it may carry words of
/// its own, as Git lets it. The editor has the terminal until it ends.
pub fn edit(app: &App, path: PathBuf, line: u32) {
    app.release_terminal(move |cx| {
        let variable = |name| std::env::var(name).ok().filter(|value| !value.trim().is_empty());
        let editor = variable("VISUAL").or_else(|| variable("EDITOR")).unwrap_or_else(|| DEFAULT_EDITOR.to_owned());
        let ran = editing(&editor, line, &path).status();
        let _ = cx.app().proxy().send(EditorExited(path));
        let failed = match ran {
            Ok(status) if status.success() => return,
            Ok(status) => match status.code() {
                Some(NOT_FOUND) => format!("{editor} was not found."),
                Some(code) => format!("{editor} ended with exit code {code}."),
                None => format!("{editor} was stopped by a signal."),
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => format!("{editor} was not found."),
            Err(error) => format!("The shell could not be started to run {editor}: {error}"),
        };
        let _ = cx.app().proxy().send(EditorFailure(failed));
    });
}
