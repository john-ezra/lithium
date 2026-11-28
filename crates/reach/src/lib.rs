//! Sees what Null Code's programs reach for, every file they open, every socket they make, and every address they
//! connect or send to, and judges it against what they are allowed. It is a tool for checking the programs, and
//! neither of them links it.
//!
//! [`Observed`] runs a program and records each [`Reach`] it attempts, and which program made it; [`Allowed`] holds
//! the rules it is judged by. Both are Linux's alone: on macOS nothing is observed.

#![cfg(target_os = "linux")]

mod allowed;
mod calls;
mod observe;
mod reach;

pub use allowed::{Allowed, Breach, Places};
pub use observe::{Observation, Observed};
pub use reach::{Address, Named, Reach, Reached};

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
    /// A message the stand-in answers by calling the daemon's `delegate_task` the same way, to hand [`TASK`] to the
    /// test agent, and then by replying [`DELEGATED`].
    pub const DELEGATE: &str = "Delegate a task to the test agent.";
    pub const TASK: &str = "Say hello.";
    pub const DELEGATED: &str = "The task is delegated.";
    /// What the stand-in replies to the message the daemon wakes it with once the task has ended, if that message
    /// carries the test agent's reply, as the task's result.
    pub const TOLD: &str = "The test agent's reply reached the stand-in.";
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
