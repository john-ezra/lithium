//! Answers to [`crate::commands::schedule`].

use super::Response;
use lithium_protocol::DaemonMessage;

#[derive(Clone, Debug, PartialEq)]
pub enum ScheduleResponse {
    /// Done, or why the daemon refused it.
    Acted(Result<(), String>),
}

pub(super) fn read(message: Box<DaemonMessage>) -> Result<Response, Box<DaemonMessage>> {
    match *message {
        DaemonMessage::ScheduleActed { refused } => {
            Ok(Response::Schedule(ScheduleResponse::Acted(refused.map_or(Ok(()), Err))))
        }
        _ => Err(message),
    }
}

impl ScheduleResponse {
    pub(super) fn last(&self) -> bool {
        match self {
            Self::Acted(_) => true,
        }
    }
}
