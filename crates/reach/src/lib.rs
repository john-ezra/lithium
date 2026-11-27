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
    /// What the stand-in replies to any other message, in a session of its own.
    pub const REPLY: &str = "Hello from the stand-in for claude, through the Agent SDK.";
    /// What it replies to any other message in the session it resumed.
    pub const RESUMED: &str = "Hello again from the stand-in for claude, in the session it resumed.";
    /// The models the stand-in lists, as the SDK sets each, names it, and describes it, and as the stand-in says it
    /// runs on it. It runs on the first unless it is started on or set to another.
    pub const MODELS: [(&str, &str, &str, &str); 2] = [
        ("default", "Default", "The stand-in's own", "stand-in-default"),
        ("other", "Other", "The stand-in's other", "stand-in-other"),
    ];
    /// What the stand-in says of the account it is signed in to, in its answer to the SDK's `initialize` and beside a
    /// model it lists, which nothing of Null Code may keep or pass on.
    pub const MARK: &str = "MARK-OF-THE-ACCOUNT";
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
