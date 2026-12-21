//! What every Lithium client must know of the daemons it reaches, apart from drawing: the link to each machine's daemon
//! and bringing it back after a drop, which answer is to which request, and the one copy of what the daemons hold that
//! the client follows, with each event folded in once, and the drafts typed for each thread, kept in memory. It also
//! holds the commands every app runs and the keys that run them, in [`keys`].
//! An app holds views and input; it sends through [`daemons::Daemons`] and reads from it.
//!
//! The public surface is kept to what a binding generator can carry to Swift and Kotlin: plain data out, a waker that
//! tells the app something was heard, and commands in.

mod catch_up;
pub mod change;
pub mod columns;
mod command_lists;
pub mod commands;
pub mod comments;
pub mod daemons;
pub mod data;
pub mod family;
pub mod files;
pub mod group;
pub mod inbox;
pub mod keys;
pub mod link;
pub mod local;
pub mod machine;
pub mod models;
pub mod new_thread;
pub mod palette;
pub mod response;
pub mod revision;
pub mod schedules;
pub mod skills;
pub mod theme;
pub mod thread_list;
pub mod unsent;

/// Lithium's version, which every app carries: the one the repository's manifest sets for all its parts.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
