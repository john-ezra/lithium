//! What a script's `run` is given, on whichever machine it runs: a line for the user's shell, or a program with its
//! arguments.

use crate::agent::first_line;
use crate::git::Git;
use crate::setup::{program_command, shell_command};
use lithium_protocol::WorkflowCommand;
use std::borrow::Cow;

pub(super) fn starting(git: &Git, command: &WorkflowCommand, folder: &str) -> tokio::process::Command {
    match command {
        WorkflowCommand::Line(line) => shell_command(git, line, folder),
        WorkflowCommand::Program(program) => program_command(git, program, folder),
    }
}

/// As the user reads it, whole. A program is shown as the command line that would run it, so that it is plain where each
/// argument ends and that nothing in one is expanded.
pub(super) fn shown(command: &WorkflowCommand) -> Cow<'_, str> {
    match command {
        WorkflowCommand::Line(line) => line.into(),
        WorkflowCommand::Program(program) => {
            program.iter().map(|given| quoted(given)).collect::<Vec<_>>().join(" ").into()
        }
    }
}

/// As a shell would have to be given it to read it as it is, in the quotes that leave it easiest to read.
fn quoted(given: &str) -> Cow<'_, str> {
    let plain = |char: char| char.is_ascii_alphanumeric() || "-_/.,:+@%".contains(char);
    if !given.is_empty() && given.chars().all(plain) {
        given.into()
    } else if !given.contains('\'') {
        format!("'{given}'").into()
    } else if !given.contains(['"', '$', '`', '\\', '!']) {
        format!("\"{given}\"").into()
    } else {
        format!("'{}'", given.replace('\'', r"'\''")).into()
    }
}

/// The first line of it. That of a program says where more follows, since it may end within an argument.
pub(super) fn shown_in_a_line(command: &WorkflowCommand) -> String {
    let whole = shown(command);
    let line = first_line(&whole).unwrap_or_default();
    match command {
        WorkflowCommand::Program(_) if whole.trim() != line => format!("{line} …"),
        _ => line.to_owned(),
    }
}
