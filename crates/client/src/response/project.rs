//! Answers to [`crate::commands::project`].

use super::Response;
use lithium_protocol::{DaemonMessage, FolderListing};

#[derive(Clone, Debug, PartialEq)]
pub enum ProjectResponse {
    /// The folders a path names, as [`crate::daemons::Daemons::browse_folders`] says.
    Browsed(FolderListing),
}

pub(super) fn read(message: Box<DaemonMessage>) -> Result<Response, Box<DaemonMessage>> {
    match *message {
        DaemonMessage::Browsed { listed } => Ok(Response::Project(ProjectResponse::Browsed(listed))),
        _ => Err(message),
    }
}

impl ProjectResponse {
    pub(super) fn last(&self) -> bool {
        match self {
            Self::Browsed(_) => true,
        }
    }
}
