//! Answers to the commands of Linear's issues.

use super::Response;
use lithium_protocol::DaemonMessage;

pub enum LinearResponse {}

pub(super) fn read(message: Box<DaemonMessage>) -> Result<Response, Box<DaemonMessage>> {
    Err(message)
}

impl LinearResponse {
    pub(super) fn last(&self) -> bool {
        match *self {}
    }
}
