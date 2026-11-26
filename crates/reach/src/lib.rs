//! Sees what Null Code's programs reach for, every system call they make and every path and address those name,
//! and judges it against what they are allowed. It is a tool for checking the programs, and neither of them links it.
//!
//! [`Observed`] runs a program and records each [`Reach`] it attempts; [`Allowed`] holds the rules it is judged by.
//! Both are Linux's alone: on macOS nothing is observed.

#![cfg(target_os = "linux")]

mod allowed;
mod calls;
mod observe;
mod reach;

pub use allowed::{Allowed, Breach, Places};
pub use observe::{Observation, Observed};
pub use reach::{Address, Named, Opened, Reach};
