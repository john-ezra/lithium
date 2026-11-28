//! Sees what Null Code's programs reach for, every system call they make and every path and address those name,
//! and judges it against what they are allowed. It is a tool for checking the programs, and neither of them links it.
//!
//! [`Observed`] runs a program and records each [`Reach`] it attempts, and which program made it; [`Allowed`] holds
//! the rules it is judged by, [`ClaudeAdapter`] the rules of Claude's adapter, [`Git`] those of the daemon's `git`, and
//! [`Shell`] those of a thread's terminal. All are Linux's alone: on macOS nothing is observed.

#![cfg(target_os = "linux")]

mod adapter;
mod allowed;
mod calls;
mod git;
mod observe;
mod reach;
mod shell;

pub use adapter::{ClaudeAdapter, SDK};
pub use allowed::{Allowed, Breach, Places};
pub use calls::Held;
pub use git::Git;
pub use observe::{Observation, Observed};
pub use reach::{Address, Named, Opened, Reach, Reached};
pub use shell::Shell;

/// What the check's conversation with Claude says to `reach-claude`, its stand-in for `claude`, and what the stand-in
/// does and says for each, so that the conversation takes each path the daemon takes with Claude.
pub mod stand_in {
    /// The session the stand-in says every turn is of, which it resumes when asked to.
    pub const SESSION: &str = "00000000-0000-4000-8000-000000000000";
    /// A message the stand-in answers by calling a tool, which it asks permission for, and then by replying
    /// [`RAN`] if it was allowed, or [`REFUSED`] if not.
    pub const CALL_A_TOOL: &str = "Run a command.";
    pub const RAN: &str = "The command ran.";
    pub const REFUSED: &str = "The command was refused.";
    /// A message the stand-in answers by beginning a reply, [`WAITING`], and then running until the SDK asks it to
    /// stop, when it says [`STOPPED`], which only the request reaching it brings.
    pub const WAIT: &str = "Wait to be interrupted.";
    pub const WAITING: &str = "Waiting to be interrupted.";
    pub const STOPPED: &str = "Stopped, as the SDK asked.";
    /// A message the stand-in answers by calling the daemon's `orchestrator_capabilities` through the tool server
    /// the SDK told it to start, which it starts as it starts, as Claude Code does, and lists the tools of; asking no
    /// permission, as the daemon has every tool of that server allowed; and then by replying [`CAN_DELEGATE_TO`]
    /// followed by the agents the tool named, joined by commas.
    pub const ASK_WHAT_TO_DELEGATE_TO: &str = "Say what you can delegate to.";
    pub const CAN_DELEGATE_TO: &str = "This thread can delegate to: ";
    /// What the stand-in replies to any other message, in a session of its own.
    pub const REPLY: &str = "Hello from the stand-in for claude, through the Agent SDK.";
    /// What it replies to any other message in the session it resumed.
    pub const RESUMED: &str = "Hello again from the stand-in for claude, in the session it resumed.";
}

/// What `reach-shell`, the check's stand-in for the user's login shell in a thread's terminal, writes, and what ends
/// it, so that the check can tell it ran, heard what was typed, and came back to the thread showing it.
pub mod shell_stand_in {
    /// What it writes as it starts, and after each line it answers.
    pub const PROMPT: &str = "reach-shell$ ";
    /// What it writes before each line it heard, as it answers it.
    pub const HEARD: &str = "reach-shell heard: ";
    /// The line it ends on.
    pub const EXIT: &str = "exit";
}
