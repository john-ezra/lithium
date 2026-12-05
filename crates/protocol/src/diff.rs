use serde::{Deserialize, Serialize};

/// Each file comes once, in the order Git gives them, the files Git does not track last; a pull request's, in the order
/// GitHub gives them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diff {
    pub since: Since,
    pub files: Vec<FileDiff>,
    /// Each bound that cut this diff; empty if none did.
    pub cut: Vec<Cut>,
}

/// Each commit by its short id.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Since {
    Started(String),
    /// For a thread with no record of the commit it started at.
    Now(String),
    /// From the checkpoint before the turn this item opened to the one after it.
    Turn(crate::ItemId),
    /// A pull request's, as GitHub gives them: from where its branch left the branch it merges into, to its head.
    PullRequest,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileDiff {
    /// From the repository's top; as it was, for a file deleted.
    pub path: String,
    /// For a file Git takes as renamed or copied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    pub change: Change,
    /// `None` for a binary file, and for a file Git does not track that is too large to read.
    pub lines: Option<Lines>,
    pub contents: Contents,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lines {
    pub added: u64,
    pub removed: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Change {
    Added,
    Deleted,
    Modified,
    Renamed,
    Copied,
    TypeChanged,
    Unmerged,
    /// Should Git have tracked it at the commit, its change takes away what it held then and adds what it holds now.
    Untracked,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Contents {
    /// Each hunk from its `@@` line; empty for a change of only mode or name, or an empty file added or deleted.
    Hunks(String),
    Binary,
    /// Its change is longer than the daemon shows of one file, or, for a file Git does not track, the file is longer
    /// than it reads.
    TooLarge,
    /// A folder Git does not track that is a repository of its own.
    Repository,
    /// A [`Cut::Long`] came before it.
    Unread,
    /// A file Git does not track that the daemon could not read.
    Unreadable,
    /// GitHub listed the file without its lines: its change is too long for the list or, where it counts no line of
    /// it, the file is binary or none of its lines changed.
    Withheld,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "bound", rename_all = "snake_case")]
pub enum Cut {
    /// Files not reached show as [`Contents::Unread`]; unless `every_file`, some files are missing from the list.
    Long { bytes: u64, every_file: bool },
    /// Only the first `listed` are listed.
    Untracked { listed: u64 },
}
