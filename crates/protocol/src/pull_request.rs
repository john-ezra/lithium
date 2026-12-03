use crate::{PullRequestLink, PullRequestStanding, PullRequestState, Thread};
use serde::{Deserialize, Serialize};

/// A pull request as GitHub has it when read. Times are in milliseconds since the Unix epoch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequestDetail {
    pub url: String,
    pub title: String,
    pub state: PullRequestState,
    pub is_draft: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    pub head_branch: String,
    pub base_branch: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated: Option<u64>,
    pub changed_files: u64,
    pub additions: u64,
    pub deletions: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
    /// As written, in Markdown.
    pub body: String,
    /// Those of its head; of a check run again, only the latest.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<PullRequestCheck>,
    /// Those asked to review it first, then the others whose latest verdict stands.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reviewers: Vec<Reviewer>,
    /// Its comments, its reviews with words or a verdict, and its review threads, each a discussion, in the order begun.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub discussions: Vec<Discussion>,
    /// Whether GitHub held more of them than were read.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub discussions_cut: bool,
}

impl PullRequestDetail {
    pub fn standing(&self) -> PullRequestStanding {
        PullRequestStanding::of(self.state, self.is_draft)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequestCheck {
    pub name: String,
    pub status: CheckStatus,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckStatus {
    Pending,
    /// Waits on someone, as a workflow from a fork waits for a maintainer's approval.
    ActionRequired,
    Success,
    Failure,
    Cancelled,
    Skipped,
    Neutral,
}

impl CheckStatus {
    pub fn failed(self) -> bool {
        matches!(self, Self::Failure | Self::Cancelled)
    }

    pub fn running(self) -> bool {
        matches!(self, Self::Pending | Self::ActionRequired)
    }
}

/// How the checks stand together: failing if any failed, else running if any runs, else passing if any passed. `None`
/// with no check, or none of these.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChecksStanding {
    Failing,
    Running,
    Passing,
}

pub fn checks_standing(checks: &[PullRequestCheck]) -> Option<ChecksStanding> {
    let any = |of: fn(CheckStatus) -> bool| checks.iter().any(|check| of(check.status));
    match () {
        () if any(CheckStatus::failed) => Some(ChecksStanding::Failing),
        () if any(CheckStatus::running) => Some(ChecksStanding::Running),
        () if any(|status| status == CheckStatus::Success) => Some(ChecksStanding::Passing),
        () => None,
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reviewer {
    /// A user's login, or a team's name.
    pub name: String,
    /// `None` for one asked who has given none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verdict: Option<Verdict>,
    /// The verdict was given on a head the pull request has since moved from.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stale: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Approved,
    ChangesRequested,
}

/// A comment, a review, or a review thread with its replies.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Discussion {
    /// The file a review thread is about.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u64>,
    /// A review thread resolved, or a review dismissed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub finished: bool,
    /// Oldest first; never empty.
    pub remarks: Vec<Remark>,
    /// Whether a review thread held more replies than were read.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub more: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Remark {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub bot: bool,
    /// As written, in Markdown.
    pub body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<u64>,
    /// A review's state, as GitHub names it: `APPROVED`, `CHANGES_REQUESTED`, `COMMENTED`, or `DISMISSED`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<String>,
}

impl Thread {
    /// The one to show of those [`Thread::shown_pull_requests`] holds, as T3 Code chooses the one its panel opens: the
    /// open one, or of several the last linked, or with none open the one that ended last. One not yet read counts as
    /// open.
    pub fn current_pull_request(&self) -> Option<&PullRequestLink> {
        let shown = self.shown_pull_requests();
        let open = |link: &&PullRequestLink| link.standing().is_none_or(PullRequestStanding::is_open);
        let ended = |link: &&PullRequestLink| link.snapshot.as_ref().and_then(|snapshot| snapshot.ended);
        shown.iter().rev().find(open).or_else(|| shown.iter().max_by_key(ended))
    }

    /// Of those [`Thread::shown_pull_requests`] holds.
    pub fn shown_pull_request(&self, number: u64) -> Option<&PullRequestLink> {
        self.shown_pull_requests().iter().find(|link| link.number == number)
    }
}
