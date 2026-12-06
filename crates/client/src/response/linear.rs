//! Answers to [`crate::commands::linear`].

use super::Response;
use lithium_protocol::{DaemonMessage, LinearAnswer};

#[derive(Clone, Debug, PartialEq)]
pub enum LinearResponse {
    Answered(LinearAnswer),
}

pub(super) fn read(message: Box<DaemonMessage>) -> Result<Response, Box<DaemonMessage>> {
    match *message {
        DaemonMessage::Linear { answer } => Ok(Response::Linear(LinearResponse::Answered(answer))),
        _ => Err(message),
    }
}

impl LinearResponse {
    pub(super) fn last(&self) -> bool {
        match self {
            Self::Answered(_) => true,
        }
    }
}
