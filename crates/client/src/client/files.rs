//! A folder's files, a file's text, a picture a reply names, and an attachment's content, each answered once.

use super::{Client, Ticket};
use crate::machine::{FolderAt, Machine, ThreadAt};
use lithium_protocol::ContentHash;

/// The commands, each as [`crate::daemons::Daemons`]' own says.
impl Client {
    pub fn read_image(&self, at: ThreadAt, source: crate::pictures::Source) -> Ticket {
        self.ask(move |daemons| daemons.read_image(at, source))
    }

    pub fn find_files(&self, at: FolderAt, query: String) -> Ticket {
        self.ask(move |daemons| daemons.find_files(at, query))
    }

    pub fn read_file(&self, at: ThreadAt, path: String) -> Ticket {
        self.ask(move |daemons| daemons.read_file(at, path))
    }

    pub fn read_picture(&self, at: ThreadAt, path: String) -> Ticket {
        self.ask(move |daemons| daemons.read_picture(at, path))
    }

    pub fn read_attachment(&self, machine: Machine, sha256: ContentHash) -> Ticket {
        self.ask(move |daemons| daemons.read_attachment(machine, sha256))
    }
}
