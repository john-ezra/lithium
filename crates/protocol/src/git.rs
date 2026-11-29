use crate::PullRequestState;
use serde::{Deserialize, Serialize};

/// Where the folder of a thread stands in Git, as its Git actions need it: what a commit would hold, and how its
/// branch stands against its upstream and against the repository's default branch, read from what the repository
/// holds now, which a fetch of the upstream the daemon makes by itself keeps current; and how the branch's pull
/// request stands, as GitHub has it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitStatus {
    /// The branch the folder is on, or `None` off every branch.
    pub branch: Option<String>,
    /// Whether that branch is the repository's default branch, as its primary remote's `HEAD` names it.
    pub default_branch: bool,
    /// The branch's upstream, as `origin/main`, if it has one.
    pub upstream: Option<String>,
    /// How many commits the branch has that its upstream has not, and the other way round, as the upstream was last
    /// fetched.
    pub ahead: u64,
    pub behind: u64,
    /// How many commits the branch has that the default branch, as last fetched, has not, where that is known.
    pub ahead_of_default: Option<u64>,
    /// Whether the repository has a remote to push a branch with no upstream to.
    pub primary_remote: bool,
    /// The files a commit of everything would hold, by their paths from the top of the repository.
    pub files: Vec<ChangedFile>,
    /// How the branch's pull request stands, its open one or else its latest, where it has one and GitHub said.
    pub pull_request: Option<PullRequestState>,
}

impl GitStatus {
    /// Whether anything is there to commit.
    pub fn has_changes(&self) -> bool {
        !self.files.is_empty()
    }
}

/// A file a commit would hold, and the lines it would add and take away, which Git does not count for a binary file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangedFile {
    pub path: String,
    pub insertions: u64,
    pub deletions: u64,
}

/// What a client asks the daemon to do with the folder of a thread in Git, as T3 Code's Git actions do.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "act", rename_all = "snake_case")]
pub enum GitAct {
    /// Runs `action`. A commit takes `message`, or one the user's provider writes where it is `None`, and holds
    /// `files` alone where they are given, and everything otherwise. With `feature_branch`, the commit goes on a new
    /// branch named from its message, which the folder then is on.
    Run {
        action: GitAction,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        feature_branch: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        files: Option<Vec<String>>,
    },
    /// Brings the branch up to its upstream, as a fast-forward only.
    Pull,
}

/// The steps of a Git action, each taking the ones named before it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GitAction {
    Commit,
    Push,
    /// Pushes the branch if it needs to be, and opens a pull request of it.
    CreatePr,
    CommitPush,
    CommitPushPr,
}

impl GitAction {
    pub fn commits(self) -> bool {
        matches!(self, Self::Commit | Self::CommitPush | Self::CommitPushPr)
    }

    pub fn opens_pr(self) -> bool {
        matches!(self, Self::CreatePr | Self::CommitPushPr)
    }
}

/// What a Git action came to, for the user.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitDone {
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The branch the action made and moved the folder to, if it made one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// The address of the pull request it opened or found open, if it did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull_request: Option<String>,
}
