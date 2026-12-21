use std::path::Path;
use std::process::Command;

pub(super) const OPENER: &str = "explorer.exe";

/// Explorer ends with exit code 1 where it opened the file too.
pub(super) const OPENER_EXIT_SAYS: bool = false;

pub(super) const DEFAULT_EDITOR: &str = "notepad";

/// How cmd, which runs an editor that is a `.cmd` or `.bat` file, exits when it finds no such command.
pub(super) const NOT_FOUND: i32 = 9009;

/// The setting's first word is the program, found by `PATHEXT`, and its other words and the path are each an argument
/// of their own. Notepad takes no line, and would take one for part of the file's name.
pub(super) fn editing(editor: &str, line: u32, path: &Path) -> Command {
    let mut command = setting(editor);
    if editor != DEFAULT_EDITOR {
        command.arg(format!("+{line}"));
    }
    command.arg(path);
    command
}

/// The editor a setting names, its first word the program and its other words arguments of their own.
pub(super) fn setting(editor: &str) -> Command {
    let mut words = editor.split_whitespace();
    let mut command = Command::new(crate::local::program_named(words.next().unwrap_or(DEFAULT_EDITOR), None));
    command.args(words);
    command
}

/// In a process group of its own, as T3 Code starts an editor detached.
pub(super) fn apart(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    command.creation_flags(CREATE_NEW_PROCESS_GROUP);
}
