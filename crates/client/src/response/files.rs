//! Answers to [`crate::commands::files`].

use super::Response;
use lithium_protocol::{ContentHash, DaemonMessage, FileEntry};

#[derive(Clone, Debug, PartialEq)]
pub enum FilesResponse {
    /// Best first. `truncated` where more matched than were listed.
    Files { entries: Vec<FileEntry>, truncated: bool },
    /// The file's text, or why it was not read.
    File(Result<String, String>),
    /// The attachment's text, or why it was not read. `sha256` says which attachment, as one ticket's answer is told
    /// apart from another's by it.
    Content { sha256: ContentHash, read: Result<String, String> },
}

pub(super) fn read(message: Box<DaemonMessage>) -> Result<Response, Box<DaemonMessage>> {
    let read = match *message {
        DaemonMessage::Files { entries, truncated } => FilesResponse::Files { entries, truncated },
        DaemonMessage::File { text, .. } => FilesResponse::File(Ok(text)),
        DaemonMessage::NoFile { reason, .. } => FilesResponse::File(Err(reason)),
        DaemonMessage::Content { sha256, text } => FilesResponse::Content { sha256, read: Ok(text) },
        DaemonMessage::NoContent { sha256, reason } => FilesResponse::Content { sha256, read: Err(reason) },
        _ => return Err(message),
    };
    Ok(Response::Files(read))
}

impl FilesResponse {
    pub(super) fn last(&self) -> bool {
        match self {
            Self::Files { .. } | Self::File(_) | Self::Content { .. } => true,
        }
    }
}
