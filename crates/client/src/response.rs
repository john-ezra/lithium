//! What the daemons reply to the library's commands, read into its own [`Response`], so that nothing of the wire
//! leaves [`crate::commands`] and this module.

use lithium_protocol::machines::{
    MachineKind, MachinesAnswer, MachinesListed, PairingCode, Reachability, TailnetDevice,
};
use lithium_protocol::{
    Bytes, ContentHash, Diff, DiffPage, Failure, FileMatches, FolderListing, Found, GitDone, GitStatus, LinearAnswer,
    ProjectId, PullRequestActOutcome, PullRequestDetail, RemovableWorktree, TerminalEvent, ThreadId,
};
use std::net::SocketAddr;

/// What a daemon replied to a command, under the ticket the command gave out.
#[derive(Clone, Debug, PartialEq)]
pub enum Response {
    /// The daemon would not do it. In words for the user. Any command may be refused so.
    Refused(String),
    /// The daemon's file of accounts holds the change, which the offers tell.
    AccountChanged,
    Files(FilesResponse),
    Git(GitResponse),
    /// What Linear answered, or why it did not.
    Linear(Result<LinearAnswer, String>),
    Machines(MachinesResponse),
    Project(ProjectResponse),
    PullRequest(PullRequestResponse),
    /// Done, or why the daemon refused it.
    Schedule(Result<(), String>),
    /// Matches across a machine's threads: at most 20 by title/branch/project and 10 others by messages.
    Search(Found),
    Terminal(TerminalResponse),
    Thread(ThreadResponse),
}

macro_rules! response_from {
    ($($variant:ident($ty:ty)),* $(,)?) => {
        $(
            impl From<$ty> for Response {
                fn from(value: $ty) -> Self {
                    Self::$variant(value)
                }
            }
        )*
    };
}

response_from!(
    Files(FilesResponse),
    Git(GitResponse),
    Machines(MachinesResponse),
    Project(ProjectResponse),
    PullRequest(PullRequestResponse),
    Terminal(TerminalResponse),
    Thread(ThreadResponse),
);

#[derive(Clone, Debug, PartialEq)]
pub enum FilesResponse {
    /// Best first. `truncated` where more matched than were listed.
    Files(FileMatches),
    /// The file's text, or why it was not read.
    File(Result<String, String>),
    /// The image a reply names, whole, or why it was not read.
    Picture(Result<Bytes, String>),
    /// The attachment as the daemon keeps it, or why it was not read. `sha256` tells replies apart.
    Content { sha256: ContentHash, read: Result<Bytes, String> },
}

#[derive(Clone, Debug, PartialEq)]
pub enum GitResponse {
    /// Where the folder stands, or why it could not be read.
    Status(Result<GitStatus, String>),
    /// A step of the action, as it begins.
    Progress(String),
    /// How the action ended. Steps done before a failure stay done.
    Acted(Result<GitDone, GitFailure>),
    /// What the thread changed, or why it could not be read.
    Diff(Result<Diff, String>),
    /// The folder's switch to another branch was done, or why it was refused.
    Switched(Result<(), String>),
}

/// Why an action failed, under a title of its own.
#[derive(Clone, Debug, PartialEq)]
pub struct GitFailure {
    pub title: String,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum MachinesResponse {
    /// `id` is the number [`crate::daemons::Daemons::revoke_pairing_code`] takes; `listening` is where the daemon
    /// listens now.
    Code {
        id: u64,
        code: PairingCode,
        seconds: u64,
        listening: Vec<SocketAddr>,
    },
    /// `not_told` counts tasks the machine could not be told to stop, which may still run there.
    Switched {
        told: u32,
        not_told: u32,
    },
    Machines(MachinesListed),
    /// In the order of their names.
    Tailnet(Vec<TailnetDevice>),
    /// A device of the tailnet, kept as `name`.
    Paired {
        name: String,
        address: SocketAddr,
    },
    Reachability(Reachability),
    /// Of the machine asked to set its own, as it then stands; `None` is this machine.
    Kind {
        machine: Option<String>,
        kind: MachineKind,
    },
    Done,
    /// Nothing answered, which may change. In words for the user.
    Unanswered(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum ProjectResponse {
    Browsed(FolderListing),
    /// The one added or made, or the one the folder asked for already had, which the list holds.
    Made(ProjectId),
    /// Renamed, set up, or made of a thread, as the list now holds it.
    Changed,
    /// The project asked to be removed is gone, with its threads.
    Removed,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PullRequestResponse {
    /// The pull request, or why GitHub did not give it.
    Detail(Result<Box<PullRequestDetail>, String>),
    /// What it changes, or why GitHub did not give it.
    Diff(Result<DiffPage, String>),
    /// What came of acting on it, or why it was not done.
    Acted(Result<PullRequestActOutcome, String>),
}

/// Of the terminal opened or followed: its screen and then each change, until it ends or fails.
#[derive(Clone, Debug, PartialEq)]
pub enum TerminalResponse {
    Event(TerminalEvent),
    /// Also of a terminal followed that had already ended.
    Ended,
    /// In words for the user.
    Failed(String),
}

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

/// The reply as `read` reads it, or the daemon's refusal.
pub(crate) fn read<T, R: Into<Response>>(reply: Result<T, Failure>, read: impl FnOnce(T) -> R) -> Response {
    reply.map_or_else(|failure| Response::Refused(failure.message), |value| read(value).into())
}

/// `Err` is why the connection the machines command was asked on gave no answer.
pub(crate) fn read_machines(answer: Result<MachinesAnswer, String>) -> Response {
    let answered = match answer {
        Ok(MachinesAnswer::Refused { reason }) => return Response::Refused(reason),
        Ok(MachinesAnswer::Code { id, code, seconds, listening }) => {
            MachinesResponse::Code { id, code, seconds, listening }
        }
        Ok(MachinesAnswer::Switched { told, not_told }) => MachinesResponse::Switched { told, not_told },
        Ok(MachinesAnswer::Machines(listed)) => MachinesResponse::Machines(listed),
        Ok(MachinesAnswer::Tailnet { devices }) => MachinesResponse::Tailnet(devices),
        Ok(MachinesAnswer::Paired { name, address }) => MachinesResponse::Paired { name, address },
        Ok(MachinesAnswer::Reachability(reachability)) => MachinesResponse::Reachability(reachability),
        Ok(MachinesAnswer::Kind { machine, kind }) => MachinesResponse::Kind { machine, kind },
        Ok(MachinesAnswer::Done) => MachinesResponse::Done,
        Ok(MachinesAnswer::Unreachable { reason }) | Err(reason) => MachinesResponse::Unanswered(reason),
    };
    Response::Machines(answered)
}
