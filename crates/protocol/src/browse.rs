//! What a [`ClientMessage::Browse`](crate::ClientMessage::Browse) lists of a folder on the daemon's machine, as T3
//! Code's `filesystem.browse` lists it, for the user to browse to the folder of a project being added.

use serde::{Deserialize, Serialize};

/// What the daemon said of the folder a browse asked for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "listed", rename_all = "snake_case")]
pub enum Listed {
    /// The folders in `parent`, the folder listed, as an absolute path with its `~` read and its `.` and `..` taken
    /// away, sorted by name. None where the daemon may not read it.
    Folders { parent: String, folders: Vec<Folder> },
    /// The folder could not be read, and is not there if `missing`.
    Unread { missing: bool },
}

/// A folder listed, or a link to one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Folder {
    pub name: String,
    /// Its absolute path: the folder listed's, then its name.
    pub path: String,
}
