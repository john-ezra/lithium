//! Replies to [`crate::commands::pull_request`].

pub use lithium_protocol::DiffPage;
use lithium_protocol::{PullRequestActOutcome, PullRequestDetail};

#[derive(Clone, Debug, PartialEq)]
pub enum PullRequestResponse {
    /// The pull request, or why GitHub did not give it.
    Detail(Result<Box<PullRequestDetail>, String>),
    /// What it changes, or why GitHub did not give it.
    Diff(Result<DiffPage, String>),
    /// What came of acting on it, or why it was not done.
    Acted(Result<PullRequestActOutcome, String>),
}
