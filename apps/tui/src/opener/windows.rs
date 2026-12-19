use std::path::Path;
use std::process::Command;

pub(super) const OPENER: &str = "explorer.exe";

pub(super) const DEFAULT_EDITOR: &str = "notepad";

/// How cmd, which runs an editor that is a `.cmd` or `.bat` file, exits when it finds no such command.
pub(super) const NOT_FOUND: i32 = 9009;

/// The setting's first word is the program, found by `PATHEXT`, and its other words and the path are each an argument
/// of their own. Notepad takes no line, and would take one for part of the file's name.
pub(super) fn editing(editor: &str, line: u32, path: &Path) -> Command {
    let mut words = editor.split_whitespace();
    let mut command = Command::new(lithium_client::local::program_named(words.next().unwrap_or(DEFAULT_EDITOR), None));
    command.args(words);
    if editor != DEFAULT_EDITOR {
        command.arg(format!("+{line}"));
    }
    command.arg(path);
    command
}
