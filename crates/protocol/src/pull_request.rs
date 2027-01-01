use crate::{Diff, PullRequestLink, PullRequestStanding, PullRequestState, Thread};
use serde::{Deserialize, Serialize};

/// An embedded image on GitHub. The thread's daemon constructs the request itself, so a review cannot
/// direct the user's signed-in CLI to an arbitrary address.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GitHubImage {
    File { repository: String, revision: String, path: String },
    Upload(String),
}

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
    /// The commit its head branch is at, which a merge is pinned to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    /// Those its repository allows, in this order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub merge_methods: Vec<MergeMethod>,
    #[serde(default)]
    pub access: PullRequestAccess,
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

/// A pull request by its address, each name in lowercase as every link to one is kept, so that the daemon and its
/// clients name it alike.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequestAddress {
    pub host: String,
    pub owner: String,
    pub name: String,
    pub number: u64,
}

impl PullRequestAddress {
    /// `https://<host>/<owner>/<name>/pull/<number>`, with anything after.
    pub fn parse(url: &str) -> Option<Self> {
        let rest = url.trim().strip_prefix("https://")?;
        let mut parts = rest.split(['?', '#']).next()?.split('/');
        let (host, owner, name, pull, number) =
            (parts.next()?, parts.next()?, parts.next()?, parts.next()?, parts.next()?);
        let number = number.parse().ok().filter(|number| *number > 0)?;
        if pull != "pull" || !Self::valid_host(host) || !Self::named(owner) || !Self::named(name) {
            return None;
        }
        let (host, owner, name) = (host.to_lowercase(), owner.to_lowercase(), name.to_lowercase());
        Some(Self { host, owner, name, number })
    }

    fn named(part: &str) -> bool {
        !matches!(part, "" | "." | "..") && part.bytes().all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
    }

    pub fn valid_repository(repository: &str) -> bool {
        repository.split_once('/').is_some_and(|(owner, name)| Self::named(owner) && Self::named(name))
    }

    pub fn valid_host(host: &str) -> bool {
        host.split('.').all(|label| !label.is_empty() && label.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-'))
    }

    /// `owner/name`.
    pub fn repository(&self) -> String {
        format!("{}/{}", self.owner, self.name)
    }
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
}

/// How the checks stand together, each with how many checks stand so: failing if any failed, else awaiting action if
/// any waits on someone, else running if any runs, else passing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChecksStanding {
    Failing(usize),
    AwaitingAction(usize),
    Running(usize),
    /// Fewer than all where the others were skipped or neutral.
    Passing(usize),
}

impl ChecksStanding {
    pub fn running(self) -> bool {
        matches!(self, Self::AwaitingAction(_) | Self::Running(_))
    }
}

/// `None` with no check.
pub fn checks_standing(checks: &[PullRequestCheck]) -> Option<ChecksStanding> {
    let count = |of: fn(CheckStatus) -> bool| checks.iter().filter(|check| of(check.status)).count();
    let failed = count(CheckStatus::failed);
    let waiting = count(|status| status == CheckStatus::ActionRequired);
    let running = count(|status| status == CheckStatus::Pending);
    Some(match () {
        () if checks.is_empty() => return None,
        () if failed > 0 => ChecksStanding::Failing(failed),
        () if waiting > 0 => ChecksStanding::AwaitingAction(waiting),
        () if running > 0 => ChecksStanding::Running(running),
        () => ChecksStanding::Passing(count(|status| status == CheckStatus::Success)),
    })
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
    /// A review thread's, by which it is replied to and resolved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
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

/// What GitHub lets the user do to a pull request.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequestAccess {
    /// May push to its repository, and so merge it, re-run its checks, and resolve its review threads.
    pub writes: bool,
    /// May mark it ready or draft, and close or reopen it.
    pub updates: bool,
    /// Opened it, and so may resolve its review threads too.
    pub authored: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MergeMethod {
    Merge,
    Squash,
    Rebase,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "act", rename_all = "snake_case")]
pub enum PullRequestAct {
    /// Refused once its head has moved from `head`.
    Merge {
        method: MergeMethod,
        head: String,
    },
    Comment {
        body: String,
    },
    /// `discussion` is a review thread's [`Discussion::id`].
    Reply {
        discussion: String,
        body: String,
    },
    Resolve {
        discussion: String,
        resolved: bool,
    },
    /// Marks it ready for review, or makes it a draft again.
    Ready {
        ready: bool,
    },
    /// Opens it again, or closes it unmerged.
    Open {
        open: bool,
    },
    /// Runs its failed checks again.
    Rerun,
    /// The thread's agent is woken by what changes on it, as when the agent watches it itself.
    Watch {
        watching: bool,
    },
}

/// What a pull request changes, or a page of its files where GitHub would not give it whole.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffPage {
    pub diff: Diff,
    /// The page that holds the files after these; none when these are the last.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub more: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "acted", rename_all = "snake_case")]
pub enum PullRequestActOutcome {
    Done,
    /// How it stands after: still open where GitHub holds the merge, as a merge queue does.
    Merged {
        state: PullRequestState,
    },
    /// Each failed check, and whether it runs again.
    Reran {
        checks: Vec<CheckRerun>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckRerun {
    pub name: String,
    /// Why it does not run again, where it does not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused: Option<String>,
}

impl Thread {
    /// The one to show of those [`Thread::shown_pull_requests`] holds: the open one, or of several the last linked, or
    /// with none open the one that ended last. One not yet read counts as open.
    pub fn current_pull_request(&self) -> Option<&PullRequestLink> {
        let shown = self.shown_pull_requests();
        let open = |link: &&PullRequestLink| link.standing().is_none_or(PullRequestStanding::is_open);
        let ended = |link: &&PullRequestLink| link.snapshot.as_ref().and_then(|snapshot| snapshot.ended);
        shown.iter().rev().find(open).or_else(|| shown.iter().max_by_key(ended))
    }
}
