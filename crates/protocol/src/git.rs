use crate::PullRequestState;
use serde::{Deserialize, Serialize};

/// Read from what the repository holds now, which a fetch of the upstream the daemon makes by itself keeps current; the
/// pull request as GitHub has it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitStatus {
    /// `None` off every branch.
    pub branch: Option<String>,
    /// As its primary remote's `HEAD` names it.
    pub default_branch: bool,
    /// As `origin/main`.
    pub upstream: Option<String>,
    /// As the upstream was last fetched.
    pub ahead: u64,
    pub behind: u64,
    /// As the default branch was last fetched; `None` where that is not known.
    pub ahead_of_default: Option<u64>,
    /// Whether there is a remote to push a branch with no upstream to.
    pub primary_remote: bool,
    /// What a commit of everything would hold, by path from the repository's top.
    pub files: Vec<ChangedFile>,
    /// Its open pull request, or else its latest; `None` where it has none or GitHub did not say.
    pub pull_request: Option<PullRequestState>,
}

impl GitStatus {
    pub fn has_changes(&self) -> bool {
        !self.files.is_empty()
    }
}

/// Git counts no lines for a binary file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangedFile {
    pub path: String,
    pub insertions: u64,
    pub deletions: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "act", rename_all = "snake_case")]
pub enum GitAct {
    /// A commit takes `message`, or one the user's provider writes where it is `None`, and holds `files` alone where
    /// they are given, and everything otherwise. With `feature_branch`, the commit goes on a new branch named from its
    /// message, which the folder then is on.
    Run {
        action: GitAction,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        feature_branch: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        files: Option<Vec<String>>,
    },
    /// A fast-forward only.
    Pull,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GitAction {
    Commit,
    Push,
    /// Pushes the branch first if it needs to be.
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

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitDone {
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The branch the action made and moved the folder to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// The address of the pull request it opened or found open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull_request: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Branch {
    /// A local branch's own, as `main`; a remote branch's with its remote's before it, as `origin/main`.
    pub name: String,
    /// `None` for a branch of this machine's repository.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub current: bool,
    /// As the primary remote's `HEAD` names it, here or on the primary remote.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub default: bool,
}

impl Branch {
    pub fn local_name(&self) -> &str {
        let on_remote = self.remote.as_ref().and_then(|remote| self.name.strip_prefix(remote.as_str()));
        on_remote.and_then(|name| name.strip_prefix('/')).unwrap_or(&self.name)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "listed", rename_all = "snake_case")]
pub enum BranchList {
    /// The folder's own first, then the default branch, then the other local branches, then the remote ones, each
    /// newest commit first. A branch of `origin` is left out where a local branch has its name.
    Listed { branches: Vec<Branch> },
    /// In words for the user.
    Unsaid { reason: String },
}
