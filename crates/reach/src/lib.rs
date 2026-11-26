//! Sees what Null Code's programs reach for, every file they open and every address they reach, and judges it
//! against what they are allowed. It is a tool for checking the programs, and neither of them links it.
//!
//! [`Observed`] runs a program and records each [`Reach`] it attempts; [`Allowed`] holds the rules it is judged by.
//! Both are Linux's alone: on macOS nothing is observed.

#![cfg(target_os = "linux")]

mod allowed;
mod observe;
mod reach;

pub use allowed::{Allowed, Breach, Places};
pub use observe::{Observation, Observed};
pub use reach::{Address, Reach};
