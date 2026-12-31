//! What every Lithium client must know of the daemons it reaches, apart from drawing: the link to each machine's daemon
//! and bringing it back after a drop, which answer is to which request, and the one copy of what the daemons hold that
//! the client follows, with each event folded in once, and the drafts typed for each thread, kept in memory. It also
//! holds what every app does alike that is not drawing: the commands every app runs, the keys that run them, and where
//! a key goes among what is shown, in [`keys`]; Lithium's palette and the user's choice of theme, in [`palette`] and
//! [`theme`], and the tones the Panel look steps from that palette, in [`panel`]; which columns show beside the page,
//! in [`columns`]; how a thread stands, on its page and in a list, with its word, color and mark, in [`standing`]; what
//! a conversation shows of a thread and how it folds the agent's work, in [`conversation`]; what a provider's limits
//! and the group's usage come to, in [`limits`] and [`usage`]; each thread's workspace of panes, in [`panes`]; what the
//! details column says beside the page, in [`details`]; where a file or web address a thread names leads, in
//! [`addresses`]; which images show as pictures, how large, and how they are looked through large, in [`pictures`]; how
//! a file shows in the read-only viewer, in [`viewer`]; and which program opens a file or an address for the user, in
//! [`opener`].
//! An app holds views and input. A native app reaches the library through [`client::Client`], which runs it on a
//! thread of its own; the terminal interface assembles it by hand, sends through [`daemons::Daemons`] and reads from it.
//!
//! The public surface is kept to what a binding generator can carry to Swift and Kotlin: plain data out, change notices,
//! and commands in.

pub mod addresses;
pub mod agents;
pub mod amounts;
pub mod asking;
pub mod beside;
pub mod branches;
pub mod browse;
mod catch_up;
pub mod change;
pub mod changes;
pub mod chooser;
pub mod client;
pub mod columns;
mod command_lists;
pub mod commands;
pub mod comments;
pub mod confirm;
pub mod connection_log;
pub mod conversation;
pub mod daemons;
pub mod data;
pub mod details;
pub mod diff;
pub mod down;
pub mod family;
pub mod files;
pub mod find;
pub mod fork;
pub mod git_actions;
pub mod goal;
pub mod gone;
pub mod group;
pub mod handoff;
pub mod help;
pub mod history;
pub mod home;
pub mod inbox;
pub mod issues;
pub mod keys;
pub mod launch;
pub mod limits;
pub mod link;
pub mod listing;
pub mod local;
pub mod machine;
pub mod machines_page;
pub mod measure;
pub mod message_box;
pub mod meters;
pub mod models;
pub mod new_thread;
pub mod notify;
pub mod opener;
pub mod page_bar;
pub mod pairing;
pub mod palette;
pub mod panel;
pub mod panes;
pub mod phone;
pub mod pictures;
pub mod placement;
mod pool;
pub mod project_picker;
pub mod proxy;
pub mod pull_request;
pub mod reopen;
pub mod response;
pub mod review;
pub mod revision;
pub mod rewind;
pub mod schedules;
pub mod search;
pub mod settings;
pub mod skills;
pub mod slash;
pub mod standing;
pub mod startup;
pub mod terminal_pane;
pub mod theme;
pub mod thread_list;
pub mod unsent;
pub mod usage;
pub mod viewer;
pub mod welcome;
pub mod writer;

pub use lithium_protocol::{PACKAGE_VERSION as VERSION, package_info};
