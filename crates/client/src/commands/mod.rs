//! The library's commands: each a method of [`crate::daemons::Daemons`], in the file of its area, which builds the
//! request so that the app never does.

pub mod agent;
pub mod browser;
pub mod files;
pub mod git;
pub mod linear;
pub mod machines;
pub mod project;
pub mod pull_request;
pub mod schedule;
pub mod search;
pub mod terminal;
pub mod thread;
pub mod usage;
