//! A folder's files, a file's text, a picture a reply names, and an attachment's content.

use crate::daemons::{Daemons, NotSent, Ticket};
use crate::machine::{FolderAt, Machine, ThreadAt};
use crate::pictures::Source;
use crate::response::files::FilesResponse;
use crate::response::{self, Response};
use lithium_protocol::{ContentHash, FileMatches, request};

impl Daemons {
    /// A picture from the thread's daemon, wherever it keeps or reads it.
    pub fn read_image(&self, at: ThreadAt, source: Source) -> Result<Ticket, NotSent> {
        match source {
            Source::Kept(hash) => self.read_attachment(at.machine, hash),
            Source::File { path, .. } => self.read_picture(at, path),
            Source::GitHub(image) => {
                self.call(at.machine, request::PullRequestImage { thread: at.id, image }, |_, _, read| {
                    Some(Response::Files(FilesResponse::Picture(read.map_err(|failure| failure.message))))
                })
            }
        }
    }

    /// The folder's files that match `query`, best first, without what Git ignores.
    pub fn find_files(&self, at: FolderAt, query: String) -> Result<Ticket, NotSent> {
        self.call(at.machine, request::Files { folder: at.folder, query }, |_, _, found| {
            Some(response::read(found, |FileMatches { entries, truncated }| {
                Response::Files(FilesResponse::Files { entries, truncated })
            }))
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
