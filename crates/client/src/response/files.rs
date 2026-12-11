//! Replies to [`crate::commands::files`].

use lithium_protocol::{Bytes, ContentHash, FileEntry};

#[derive(Clone, Debug, PartialEq)]
pub enum FilesResponse {
    /// Best first. `truncated` where more matched than were listed.
    Files { entries: Vec<FileEntry>, truncated: bool },
    /// The file's text, or why it was not read.
    File(Result<String, String>),
    /// The image a reply names, whole, or why it was not read.
    Picture(Result<Bytes, String>),
    /// The attachment as the daemon keeps it, or why it was not read. `sha256` says which attachment, as one ticket's
    /// reply is told apart from another's by it.
    Content { sha256: ContentHash, read: Result<Bytes, String> },
}
