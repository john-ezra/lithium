//! The shell's one source of keys: the command table every app shares, and the user's keybindings file over it. A key
//! press is turned into the table's own form of a press here, resolved where the keys are, and the command it runs
//! goes to the feature the table says owns it. The app keeps no list of keys of its own.
//!
//! The table is moving out of the terminal interface into the client library. Until it is there, no key runs a
//! command: [`Command`] has no commands, and [`command`] resolves none.

use crate::focus::Stack;
use gpui::Keystroke;

/// One of the table's commands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {}

/// The command the key runs where the keys are, if it runs one.
pub fn command(_keystroke: &Keystroke, _stack: &Stack) -> Option<Command> {
    None
}
