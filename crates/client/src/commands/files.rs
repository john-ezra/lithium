//! A folder's files, a file's text, and an attachment's content.

use crate::daemons::{Daemons, NotSent, Ticket};
use crate::machine::{FolderAt, Machine, ThreadAt};
use lithium_protocol::{ClientMessage, ContentHash};

impl Daemons {
    /// The folder's files that match `query`, best first, without what Git ignores.
    pub fn find_files(&self, at: FolderAt, query: String) -> Result<Ticket, NotSent> {
        self.request(at.machine, ClientMessage::Files { folder: at.folder, query }).ok_or(NotSent::Down)
    }

    /// A text file read whole, for the user to look at. `path` is absolute, under `~/`, or from the thread's folder.
    pub fn read_file(&self, at: ThreadAt, path: String) -> Result<Ticket, NotSent> {
        self.request(at.machine, ClientMessage::File { thread: at.id, path }).ok_or(NotSent::Down)
    }

    /// What was attached under `sha256`, kept by the machine's daemon.
    pub fn read_attachment(&self, machine: Machine, sha256: ContentHash) -> Result<Ticket, NotSent> {
        self.request(machine, ClientMessage::Content { sha256 }).ok_or(NotSent::Down)
    }
}
