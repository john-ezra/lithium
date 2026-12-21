use std::path::Path;
use std::process::Command;

pub(super) const OPENER: &str = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };

pub(super) const DEFAULT_EDITOR: &str = "vi";

/// How the shell exits when it finds no such command.
pub(super) const NOT_FOUND: i32 = 127;

pub(super) fn editing(editor: &str, line: u32, path: &Path) -> Command {
    let mut command = Command::new("/bin/sh");
    command.arg("-c").arg(format!("{editor} \"$@\"")).arg(editor).arg(format!("+{line}")).arg(path);
    command
}
