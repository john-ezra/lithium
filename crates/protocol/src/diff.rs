use serde::{Deserialize, Serialize};

/// What differs in the repository of a thread's folder, as Git says, from a commit: what is committed since, what is
/// changed and not committed, and the files Git does not track that it does not ignore. Each file comes once, in the
/// order Git gives them, the files Git does not track last. It says what differs and since when; it never says who
/// made a change.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diff {
    pub since: Since,
    pub files: Vec<FileDiff>,
    /// Each bound the daemon holds a diff to that cut what this one holds, if any did.
    pub cut: Vec<Cut>,
}

/// The commit a diff is from, by its short id.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Since {
    /// The commit the folder was at when the thread started.
    Started(String),
    /// The commit the folder is at now, for a thread that has no record of where it started: one started before the
    /// daemon kept that, or where Git could say nothing then.
    Now(String),
}

/// One file that differs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileDiff {
    /// Its path from the top of the repository, as it is now, or as it was for a file deleted.
    pub path: String,
    /// The path it had at the commit, for a file Git takes as renamed or copied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    pub change: Change,
    /// How many lines it gained and lost, where Git counts them, which it does not for a binary file; nor are they
    /// counted for a file Git does not track that is too large to read.
    pub lines: Option<Lines>,
    pub contents: Contents,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lines {
    pub added: u64,
    pub removed: u64,
}

/// How a file differs, as Git names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Change {
    Added,
    Deleted,
    Modified,
    Renamed,
    Copied,
    /// It became another kind of file, as a file that became a link.
    TypeChanged,
    /// Its merge is unfinished, with conflicts to resolve.
    Unmerged,
    /// Git does not track it, and does not ignore it. Should Git have tracked it at the commit, its change takes away
    /// what it held then and adds what it holds now.
    Untracked,
}

/// What of a file's change shows.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Contents {
    /// Its hunks, as Git writes them in a unified diff, each from its `@@` line; none for a change of only its mode
    /// or its name, or an empty file added or deleted.
    Hunks(String),
    /// Git takes it as binary, so its contents are not shown.
    Binary,
    /// Its change is longer than the daemon sends of one file, as this message writes it, or the file, of one Git does
    /// not track, longer than it reads of one, so its contents are not shown.
    TooLarge,
    /// A folder Git does not track that is a repository of its own, whose contents are not shown.
    Repository,
    /// Not read: a [`Cut::Long`] came before it, or a [`Cut::Late`] or a [`Cut::Failed`] says why.
    Unread,
    /// A file Git does not track that the daemon could not read, as one it may not.
    Unreadable,
}

/// A bound that cut what a diff holds, or a failure that did.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "bound", rename_all = "snake_case")]
pub enum Cut {
    /// The diff is longer than the `bytes` the daemon reads of one, or sends of its files, their names and changes,
    /// as this message writes them: the files it had not reached show as [`Contents::Unread`], and unless `every_file`
    /// the list itself was cut, so some files are not in it.
    Long { bytes: u64, every_file: bool },
    /// More files that Git does not track differ than the daemon lists: only the first `listed` are.
    Untracked { listed: u64 },
    /// The files Git does not track could not be read within the `seconds` the daemon gives a diff, as a filesystem
    /// that does not answer keeps them: they show as [`Contents::Unread`], and the files Git tracks as Git told them.
    Late { seconds: u64 },
    /// The daemon could not read the files Git does not track, as the thread that reads them could not start or ended
    /// without an answer: they show as [`Contents::Unread`], and the files Git tracks as Git told them.
    Failed,
}
