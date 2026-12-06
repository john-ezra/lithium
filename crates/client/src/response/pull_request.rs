//! Answers to [`crate::commands::pull_request`].

use super::Response;
use lithium_protocol::{DaemonMessage, Diff, PullRequestActOutcome, PullRequestDetail};

#[derive(Clone, Debug, PartialEq)]
pub enum PullRequestResponse {
    /// The pull request, or why GitHub did not give it.
    Detail(Result<Box<PullRequestDetail>, String>),
    /// What it changes, or why GitHub did not give it.
    Diff(Result<DiffPage, String>),
    /// What came of acting on it, or why it was not done.
    Acted(Result<PullRequestActOutcome, String>),
}

/// What a pull request changes, or a page of its files where GitHub would not give it whole.
#[derive(Clone, Debug, PartialEq)]
pub struct DiffPage {
    pub diff: Diff,
    /// The page that holds the files after these; none when these are the last.
    pub more: Option<u32>,
}

pub(super) fn read(message: Box<DaemonMessage>) -> Result<Response, Box<DaemonMessage>> {
    let read = match *message {
        DaemonMessage::PullRequest { pull_request, .. } => PullRequestResponse::Detail(Ok(pull_request)),
        DaemonMessage::NoPullRequest { reason, .. } => PullRequestResponse::Detail(Err(reason)),
        DaemonMessage::PullRequestDiff { diff, more, .. } => PullRequestResponse::Diff(Ok(DiffPage { diff, more })),
        DaemonMessage::NoPullRequestDiff { reason, .. } => PullRequestResponse::Diff(Err(reason)),
        DaemonMessage::PullRequestActed { acted, .. } => PullRequestResponse::Acted(Ok(acted)),
        DaemonMessage::PullRequestNotActed { reason, .. } => PullRequestResponse::Acted(Err(reason)),
        _ => return Err(message),
    };
    Ok(Response::PullRequest(read))
}

impl PullRequestResponse {
    pub(super) fn last(&self) -> bool {
        match self {
            Self::Detail(_) | Self::Diff(_) | Self::Acted(_) => true,
        }
    }
}
