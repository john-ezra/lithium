//! Replies and answers to [`crate::commands::git`].

use lithium_protocol::{Diff, GitDone, GitStatus};

#[derive(Clone, Debug, PartialEq)]
pub enum GitResponse {
    /// Where the folder stands, or why it could not be read. A fetch of the upstream that ends within seconds and changes
    /// what was read gives a second reading, unless the first failed.
    Status(Result<GitStatus, String>),
    /// A step of the action, as it begins.
    Progress(String),
    /// How the action ended. Steps done before a failure, such as a commit before a failed push, stay done.
    Acted(Result<GitDone, GitFailure>),
    /// What the thread changed, or why it could not be read.
    Diff(Result<Diff, String>),
    /// The folder's switch to another branch was done, or why it was refused. Either way its head, read again, is the
    /// library's.
    Switched(Result<(), String>),
}

/// Why an action failed, under a title of its own.
#[derive(Clone, Debug, PartialEq)]
pub struct GitFailure {
    pub title: String,
    pub reason: String,
}
