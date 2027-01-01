//! What the daemons reply to the library's commands, read into its own [`Response`]. Each area's file reads the replies
//! to the commands of the file of the same name in [`crate::commands`], so that nothing of the wire leaves the two.

pub mod agent;
pub mod browser;
pub mod files;
pub mod git;
pub mod linear;
pub mod machines;
pub mod project;
pub mod pull_request;
pub mod schedule;
pub mod search;
pub mod terminal;
pub mod thread;
pub mod usage;

use lithium_protocol::{BrowserEvent, Failure, TerminalEvent};

/// What a daemon replied to a command, under the ticket the command gave out.
#[derive(Clone, Debug, PartialEq)]
pub enum Response {
    /// The daemon would not do it. `reason` is in words for the user. Any command may be refused so.
    Refused(String),
    Agent(agent::AgentResponse),
    Browser(browser::BrowserResponse),
    Files(files::FilesResponse),
    Git(git::GitResponse),
    Linear(linear::LinearResponse),
    Machines(machines::MachinesResponse),
    Project(project::ProjectResponse),
    PullRequest(pull_request::PullRequestResponse),
    Schedule(schedule::ScheduleResponse),
    Search(search::SearchResponse),
    Terminal(terminal::TerminalResponse),
    Thread(thread::ThreadResponse),
    Usage(usage::UsageResponse),
}

impl Response {
    /// Output held only by a view, so the library's snapshot needs no update.
    pub fn is_output(&self) -> bool {
        matches!(
            self,
            Self::Terminal(terminal::TerminalResponse::Event(TerminalEvent::Output { .. }))
                | Self::Browser(browser::BrowserResponse::Event(BrowserEvent::Frame { .. }))
        )
    }
}

/// The reply as `read` reads it, or the daemon's refusal.
pub(crate) fn read<T>(reply: Result<T, Failure>, read: impl FnOnce(T) -> Response) -> Response {
    reply.map_or_else(|failure| Response::Refused(failure.message), read)
}
