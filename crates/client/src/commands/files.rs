//! A folder's files, a file's text, and an attachment's content.

use crate::daemons::{Daemons, NotSent, Ticket};
use crate::machine::{FolderAt, Machine, ThreadAt};
use lithium_protocol::{ClientMessage, ContentHash};

impl Daemons {
    /// The folder's files that match `query`, best first, without what Git ignores.
    pub fn find_files(&self, at: FolderAt, query: String) -> Result<Ticket, NotSent> {
        self.command_read(at.machine, ClientMessage::Files { folder: at.folder, query })
    }

    /// A file for the user to look at, read whole: anywhere the user's account can read but the daemon's own state, and
    /// only text. `path` is absolute on the thread's machine, under `~/`, or from the thread's folder.
    pub fn read_file(&self, at: ThreadAt, path: String) -> Result<Ticket, NotSent> {
        self.command_read(at.machine, ClientMessage::File { thread: at.id, path })
    }

    /// What was attached under `sha256`, as the machine's daemon keeps it.
    pub fn read_attachment(&self, machine: Machine, sha256: ContentHash) -> Result<Ticket, NotSent> {
        self.command_read(machine, ClientMessage::Content { sha256 })
    }
}
