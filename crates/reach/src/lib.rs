//! Sees what Null Code's programs reach for, every system call they make and every path and address those name,
//! and judges it against what they are allowed. It is a tool for checking the programs, and neither of them links it.
//!
//! [`Observed`] runs a program and records each [`Reach`] it attempts, and which program made it; [`Allowed`] holds
//! the rules it is judged by, and [`ClaudeAdapter`] the rules of Claude's adapter. All are Linux's alone: on macOS
//! nothing is observed.

#![cfg(target_os = "linux")]

mod adapter;
mod allowed;
mod calls;
mod observe;
mod reach;

pub use adapter::{ClaudeAdapter, SDK};
pub use allowed::{Allowed, Breach, Places};
pub use calls::Held;
pub use observe::{Observation, Observed};
pub use reach::{Address, Named, Opened, Reach, Reached};

/// What `reach-claude`, the check's stand-in for `claude`, replies to every message.
pub const STAND_IN_REPLY: &str = "Hello from the stand-in for claude, through the Agent SDK.";
