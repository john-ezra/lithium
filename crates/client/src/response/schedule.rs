//! Answers to [`crate::commands::schedule`].

use super::Response;
use lithium_protocol::DaemonMessage;

pub enum ScheduleResponse {}

pub(super) fn read(message: Box<DaemonMessage>) -> Result<Response, Box<DaemonMessage>> {
    Err(message)
}

impl ScheduleResponse {
    pub(super) fn last(&self) -> bool {
        match *self {}
    }
}
