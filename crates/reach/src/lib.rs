//! A tool for checking Lithium's programs, which neither of them links. Linux's alone: on macOS nothing is observed.

#![cfg(target_os = "linux")]

mod allowed;
mod calls;
mod observe;
mod reach;

pub use allowed::{Breach, Desktop, Places, ReachPolicy};
pub use observe::{Observation, ObservedProcess};
pub use reach::{Address, Bus, BusMessage, NamedPath, ProgramReach, Reach};

/// So that the conversation takes each path the daemon takes with Claude.
pub mod stand_in {
    pub const SESSION: &str = "00000000-0000-4000-8000-000000000000";
    /// Answered by calling a tool, which the stand-in asks permission for, then by replying [`RAN`] if it was allowed,
    /// or [`REFUSED`] if not.
    pub const CALL_A_TOOL: &str = "Run a command.";
    pub const RAN: &str = "The command ran.";
    pub const REFUSED: &str = "The command was refused.";
    /// Answered with [`WAITING`], then, only once the SDK's request to stop reaches the stand-in, [`STOPPED`].
    pub const WAIT: &str = "Wait to be interrupted.";
    pub const WAITING: &str = "Waiting to be interrupted.";
    pub const STOPPED: &str = "Stopped, as the SDK asked.";
    /// Answered by calling the daemon's `orchestrator_capabilities` through the tool server the SDK named, without
    /// asking, then by replying [`CAN_DELEGATE_TO`] followed by the agents it named, joined by commas.
    pub const ASK_WHAT_TO_DELEGATE_TO: &str = "Say what you can delegate to.";
    pub const CAN_DELEGATE_TO: &str = "This thread can delegate to: ";
    /// Answered by handing [`TASK`] to the test agent through the daemon's `delegate_task`, then by replying
    /// [`DELEGATED`].
    pub const DELEGATE: &str = "Delegate a task to the test agent.";
    pub const TASK: &str = "Say hello.";
    pub const DELEGATED: &str = "The task is delegated.";
    /// The reply to the message the daemon wakes the stand-in with, where that message carries the test agent's reply.
    pub const TOLD: &str = "The test agent's reply reached the stand-in.";
    /// The reply to any other message, in a session of its own.
    pub const REPLY: &str = "Hello from the stand-in for claude, through the Agent SDK.";
    pub const RESUMED: &str = "Hello again from the stand-in for claude, in the session it resumed.";
}

/// So that the check can tell the shell ran, heard what was typed, and came back to the thread showing it.
pub mod shell_stand_in {
    pub const PROMPT: &str = "reach-shell$ ";
    pub const HEARD: &str = "reach-shell heard: ";
    pub const EXIT: &str = "exit";
}
