use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "listed", rename_all = "snake_case")]
pub enum FolderListing {
    /// `parent` is absolute, its `~` read and its `.` and `..` taken away. `folders` is sorted by name, and empty where
    /// the daemon may not read the folder.
    Folders {
        parent: String,
        folders: Vec<Folder>,
    },
    Unread {
        missing: bool,
    },
}

/// A folder, or a link to one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Folder {
    pub name: String,
    pub path: String,
}
