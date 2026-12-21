use std::path::Path;
use std::process::Command;

pub(super) const OPENER: &str = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };

/// Whether the opener's exit code says whether it opened the file, as `open`'s and `xdg-open`'s do.
pub(super) const OPENER_EXIT_SAYS: bool = true;

pub(super) const DEFAULT_EDITOR: &str = "vi";

/// How the shell exits when it finds no such command.
pub(super) const NOT_FOUND: i32 = 127;

pub(super) fn editing(editor: &str, line: u32, path: &Path) -> Command {
    let mut command = setting(editor);
    command.arg(format!("+{line}")).arg(path);
    command
}

/// The editor a setting names, run by the shell with the setting's own words and then the arguments added.
pub(super) fn setting(editor: &str) -> Command {
    let mut command = Command::new("/bin/sh");
    command.arg("-c").arg(format!("{editor} \"$@\"")).arg(editor);
    command
}

/// In a process group of its own, as T3 Code starts an editor detached, so that what ends the app's group, such as
/// Ctrl+C in the terminal it was started from, leaves the editor open.
pub(super) fn apart(command: &mut Command) {
    use std::os::unix::process::CommandExt;
    command.process_group(0);
}
