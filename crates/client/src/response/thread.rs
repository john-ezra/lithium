//! Replies to [`crate::commands::thread`].

use lithium_protocol::{RemovableWorktree, ThreadId};

#[derive(Clone, Debug, PartialEq)]
pub enum ThreadResponse {
    /// The worktree that deleting the thread may remove; none where it could remove none.
    Worktree(Option<RemovableWorktree>),
    /// The thread shows the change.
    Organized,
    /// The thread is deleted and gone from the list, with, where its worktree was to be removed and was not, why.
    Deleted(Option<String>),
    /// The thread asked for, a fork, or a side chat, now held and followed.
    Opened(ThreadId),
    /// The thread shows itself rewound.
    Rewound,
    /// The daemon did not rewind the thread, for this reason, and nothing of it changed.
    NotRewound(String),
    /// The thread shows its agent's conversation started afresh.
    Cleared,
    Retitled(RetitleOutcome),
}

/// What came of titling a thread again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RetitleOutcome {
    /// The thread shows its new title.
    Renamed,
    /// The provider found no better title, so the thread keeps its own.
    Kept,
    Failed {
        reason: String,
    },
}
