//! Answers to [`crate::commands::project`].

use super::Response;
use lithium_protocol::{DaemonMessage, Project};

#[derive(Clone, Debug, PartialEq)]
pub enum ProjectResponse {
    /// As it stands once it was added, made, renamed or set up, or the one a folder asked to be added already had.
    Project(Project),
    /// The project asked to be removed is gone, with its threads.
    Removed,
}

pub(super) fn read(message: Box<DaemonMessage>) -> Result<Response, Box<DaemonMessage>> {
    match *message {
        DaemonMessage::Project { project } => Ok(Response::Project(ProjectResponse::Project(project))),
        DaemonMessage::ProjectRemoved { .. } => Ok(Response::Project(ProjectResponse::Removed)),
        _ => Err(message),
    }
}

impl ProjectResponse {
    pub(super) fn last(&self) -> bool {
        match self {
            Self::Project(_) | Self::Removed => true,
        }
    }
}
