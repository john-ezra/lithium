//! Replies to [`crate::commands::files`].

use lithium_protocol::{ContentHash, FileEntry};

#[derive(Clone, Debug, PartialEq)]
pub enum FilesResponse {
    /// Best first. `truncated` where more matched than were listed.
    Files { entries: Vec<FileEntry>, truncated: bool },
    /// The file's text, or why it was not read.
    File(Result<String, String>),
    /// The attachment's text, or why it was not read. `sha256` says which attachment, as one ticket's reply is told
    /// apart from another's by it.
    Content { sha256: ContentHash, read: Result<String, String> },
}
