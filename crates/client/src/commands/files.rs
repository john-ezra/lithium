//! A folder's files, a file's text, a picture a reply names, and an attachment's content.

use crate::daemons::{Daemons, NotSent, Ticket};
use crate::machine::{FolderAt, Machine, ThreadAt};
use crate::response::files::FilesResponse;
use crate::response::{self, Response};
use lithium_protocol::{ContentHash, FailureKind, FileMatches, request};

impl Daemons {
    /// The folder's files that match `query`, best first, without what Git ignores. A newer one overtakes any earlier
    /// one still unanswered on the link, of which nothing is then told.
    pub fn find_files(&self, at: FolderAt, query: String) -> Result<Ticket, NotSent> {
        self.call(at.machine, request::Files { folder: at.folder, query }, |_, _, found| match found {
            Err(failure) if failure.kind == FailureKind::Overtaken => None,
            found => Some(response::read(found, |FileMatches { entries, truncated }| {
                Response::Files(FilesResponse::Files { entries, truncated })
            })),
        })
    }

    /// A file for the user to look at, read whole: anywhere the user's account can read but the daemon's own state, and
    /// only text. `path` is absolute on the thread's machine, under `~/`, or from the thread's folder.
    pub fn read_file(&self, at: ThreadAt, path: String) -> Result<Ticket, NotSent> {
        self.call(at.machine, request::File { thread: at.id, path }, |_, _, read| {
            Some(Response::Files(FilesResponse::File(read.map_err(|failure| failure.message))))
        })
    }

    /// An image a reply of the thread names, as the thread's daemon reads it when asked: anywhere the user's account can
    /// read but the daemon's own state. `path` is absolute on the thread's machine, or from the thread's folder.
    pub fn read_picture(&self, at: ThreadAt, path: String) -> Result<Ticket, NotSent> {
        self.call(at.machine, request::Picture { thread: at.id, path }, |_, _, read| {
            Some(Response::Files(FilesResponse::Picture(read.map_err(|failure| failure.message))))
        })
    }

    /// What was attached under `sha256`, as the machine's daemon keeps it.
    pub fn read_attachment(&self, machine: Machine, sha256: ContentHash) -> Result<Ticket, NotSent> {
        self.call(machine, request::Content { sha256 }, move |_, _, read| {
            Some(Response::Files(FilesResponse::Content { sha256, read: read.map_err(|failure| failure.message) }))
        })
    }
}
