//! Answers to [`crate::commands::project`].

use super::Response;
use lithium_protocol::DaemonMessage;

pub enum ProjectResponse {}

pub(super) fn read(message: Box<DaemonMessage>) -> Result<Response, Box<DaemonMessage>> {
    Err(message)
}

impl ProjectResponse {
    pub(super) fn last(&self) -> bool {
        match *self {}
    }
}
