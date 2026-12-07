//! What the daemons answer the library's commands, read into its own [`Response`]. Each area's file reads the answers
//! to the commands of the file of the same name in [`crate::commands`], so that nothing of the wire leaves the two.

pub mod agent;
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

use lithium_protocol::DaemonMessage;

/// What a daemon answered to a command, under the ticket the command gave out.
#[derive(Clone, Debug, PartialEq)]
pub enum Response {
    /// The daemon would not do it. `reason` is in words for the user. Any command may be refused so.
    Refused(String),
    Agent(agent::AgentResponse),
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
}

impl Response {
    /// Of an answer to a command, the message itself where no area reads it.
    pub(crate) fn read(message: Box<DaemonMessage>) -> Result<Self, Box<DaemonMessage>> {
        match *message {
            DaemonMessage::Refused { reason } => Ok(Self::Refused(reason)),
            _ => agent::read(message)
                .or_else(files::read)
                .or_else(git::read)
                .or_else(linear::read)
                .or_else(project::read)
                .or_else(pull_request::read)
                .or_else(schedule::read)
                .or_else(search::read)
                .or_else(terminal::read)
                .or_else(thread::read),
        }
    }

    /// Whether nothing more answers the command.
    pub(crate) fn last(&self) -> bool {
        match self {
            Self::Refused(_) => true,
            Self::Agent(agent) => agent.last(),
            Self::Files(files) => files.last(),
            Self::Git(git) => git.last(),
            Self::Linear(linear) => linear.last(),
            Self::Machines(machines) => machines.last(),
            Self::Project(project) => project.last(),
            Self::PullRequest(pull_request) => pull_request.last(),
            Self::Schedule(schedule) => schedule.last(),
            Self::Search(search) => search.last(),
            Self::Terminal(terminal) => terminal.last(),
            Self::Thread(thread) => thread.last(),
        }
    }
}
