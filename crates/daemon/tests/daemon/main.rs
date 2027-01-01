//! One integration test binary for the daemon, so that its helper modules compile once and the linker links one
//! executable instead of twenty-two. Only `open_files.rs` stays apart, because it lowers the process's open-file limit.

#[cfg(unix)]
mod adding;
mod antigravity;
mod choosing;
mod claude;
mod clearing;
mod client;
mod codex;
mod deleting;
mod diff;
mod forking;
mod home;
mod organizing;
mod pairing;
mod proxies;
mod replies;
mod repository;
mod resending;
mod rewind;
mod scheduling;
mod scratch;
#[cfg(unix)]
mod service;
mod socket;
mod switching;
mod terminal;
mod tools;
#[cfg(unix)]
mod uninstall;
#[cfg(unix)]
mod workflows;
mod worktree;
