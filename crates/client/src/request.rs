//! What a daemon answers under the number the request carries, which the library gives each request as it is sent, so
//! that an app matches an answer to its request by the ticket alone.

use lithium_protocol::{
    ClientMessage, GitAct, ItemId, LinearAsk, PullRequestAct, ScheduleAct, TerminalId, TerminalNumber, TerminalSize,
    ThreadId,
};

/// As the [`ClientMessage`] of the same name, without the number its answers carry. Each answer comes back as
/// [`crate::daemons::ReceiveOutcome::Requested`] with the ticket [`crate::daemons::Daemons::request`] gave.
#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    Files {
        folder: String,
        query: String,
    },
    Search {
        query: String,
    },
    Diff {
        thread: ThreadId,
        turn: Option<ItemId>,
    },
    PullRequest {
        thread: ThreadId,
        host: String,
        repository: String,
        number: u64,
    },
    PullRequestDiff {
        thread: ThreadId,
        host: String,
        repository: String,
        number: u64,
        page: Option<u32>,
    },
    PullRequestAct {
        thread: ThreadId,
        host: String,
        repository: String,
        number: u64,
        act: PullRequestAct,
    },
    GitStatus {
        thread: ThreadId,
    },
    GitAct {
        thread: ThreadId,
        act: GitAct,
    },
    File {
        thread: ThreadId,
        path: String,
    },
    Browse {
        path: String,
        from: Option<String>,
    },
    Linear {
        ask: LinearAsk,
    },
    Schedule {
        act: ScheduleAct,
    },
    Repositories,
    /// Every message of the terminal from then on is an answer, until the next following of it.
    OpenTerminal {
        thread: ThreadId,
        number: TerminalNumber,
        size: TerminalSize,
    },
    /// As [`Request::OpenTerminal`].
    FollowTerminal {
        thread: ThreadId,
        number: TerminalNumber,
        terminal: TerminalId,
        size: TerminalSize,
    },
}

impl Request {
    pub(crate) fn message(self, request: u64) -> ClientMessage {
        match self {
            Request::Files { folder, query } => ClientMessage::Files { folder, query, request },
            Request::Search { query } => ClientMessage::Search { query, request },
            Request::Diff { thread, turn } => ClientMessage::Diff { thread, request, turn },
            Request::PullRequest { thread, host, repository, number } => {
                ClientMessage::PullRequest { thread, request, host, repository, number }
            }
            Request::PullRequestDiff { thread, host, repository, number, page } => {
                ClientMessage::PullRequestDiff { thread, request, host, repository, number, page }
            }
            Request::PullRequestAct { thread, host, repository, number, act } => {
                ClientMessage::PullRequestAct { thread, request, host, repository, number, act }
            }
            Request::GitStatus { thread } => ClientMessage::GitStatus { thread, request },
            Request::GitAct { thread, act } => ClientMessage::GitAct { thread, request, act },
            Request::File { thread, path } => ClientMessage::File { thread, request, path },
            Request::Browse { path, from } => ClientMessage::Browse { path, from, request },
            Request::Linear { ask } => ClientMessage::Linear { request, ask },
            Request::Schedule { act } => ClientMessage::Schedule { request, act },
            Request::Repositories => ClientMessage::Repositories { request },
            Request::OpenTerminal { thread, number, size } => {
                ClientMessage::OpenTerminal { thread, number, size, following: request }
            }
            Request::FollowTerminal { thread, number, terminal, size } => {
                ClientMessage::FollowTerminal { thread, number, terminal, size, following: request }
            }
        }
    }
}
