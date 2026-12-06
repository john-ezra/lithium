//! Answers to [`crate::commands::git`].

use super::Response;
use lithium_protocol::{DaemonMessage, Diff, GitDone, GitStatus};

#[derive(Clone, Debug, PartialEq)]
pub enum GitResponse {
    /// Where the folder stands, or why it could not be read. Never the last: a fetch of the upstream that ends within
    /// seconds and changes what was read gives a second reading, whether either failed.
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

pub(super) fn read(message: Box<DaemonMessage>) -> Result<Response, Box<DaemonMessage>> {
    let read = match *message {
        DaemonMessage::GitStatus { status, .. } => GitResponse::Status(Ok(status)),
        DaemonMessage::NoGitStatus { reason, .. } => GitResponse::Status(Err(reason)),
        DaemonMessage::GitProgress { step, .. } => GitResponse::Progress(step),
        DaemonMessage::GitActed { done, .. } => GitResponse::Acted(Ok(done)),
        DaemonMessage::GitFailed { title, reason, .. } => GitResponse::Acted(Err(GitFailure { title, reason })),
        DaemonMessage::Diff { diff, .. } => GitResponse::Diff(Ok(diff)),
        DaemonMessage::NoDiff { reason, .. } => GitResponse::Diff(Err(reason)),
        DaemonMessage::Switched { refused, .. } => GitResponse::Switched(refused.map_or(Ok(()), Err)),
        _ => return Err(message),
    };
    Ok(Response::Git(read))
}

impl GitResponse {
    pub(super) fn last(&self) -> bool {
        match self {
            Self::Status(_) | Self::Progress(_) => false,
            Self::Acted(_) | Self::Diff(_) | Self::Switched(_) => true,
        }
    }
}
