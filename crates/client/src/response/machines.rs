//! Answers to [`crate::commands::machines`], each the one answer to its ticket. This machine's daemon refusing is the
//! shared [`Response::Refused`].

use super::Response;
use lithium_protocol::machines::{
    MachineAgentLinks, MachinesAnswer, Member, PairingCode, ReachableBy, TailnetDevice, UnusedCode,
};
use std::net::SocketAddr;

#[derive(Clone, Debug, PartialEq)]
pub enum MachinesResponse {
    /// `id` is the number [`crate::daemons::Daemons::revoke_pairing_code`] takes; `listening` is where the daemon
    /// listens now.
    Code {
        id: u64,
        code: PairingCode,
        seconds: u64,
        listening: Vec<SocketAddr>,
    },
    /// `not_told` counts tasks the machine could not be told to stop, which may still run there.
    Switched {
        told: u32,
        not_told: u32,
    },
    /// `members` leaves out this machine. `dialed_at` is empty where the group cannot dial this machine; `codes` are
    /// those still good and unused, oldest first.
    Machines {
        members: Vec<Member>,
        dialed_at: Vec<SocketAddr>,
        codes: Vec<UnusedCode>,
    },
    /// In the order of their names.
    Tailnet(Vec<TailnetDevice>),
    /// A device of the tailnet, kept as `name`.
    Paired {
        name: String,
        address: SocketAddr,
    },
    Reachability {
        by: ReachableBy,
        listening: Vec<SocketAddr>,
    },
    AgentLinks(MachineAgentLinks),
    Done,
    /// Nothing answered, which may change: this machine's daemon could not be reached, the connection ended before it
    /// answered, or the machine it asked did not answer. In words for the user.
    Unanswered(String),
}

/// `Err` is why the connection the command was asked on gave no answer.
pub(crate) fn read(answer: Result<MachinesAnswer, String>) -> Response {
    let answered = match answer {
        Ok(MachinesAnswer::Refused { reason }) => return Response::Refused(reason),
        Ok(MachinesAnswer::Code { id, code, seconds, listening }) => {
            MachinesResponse::Code { id, code, seconds, listening }
        }
        Ok(MachinesAnswer::Switched { told, not_told }) => MachinesResponse::Switched { told, not_told },
        Ok(MachinesAnswer::Machines { members, dialed_at, codes }) => {
            MachinesResponse::Machines { members, dialed_at, codes }
        }
        Ok(MachinesAnswer::Tailnet { devices }) => MachinesResponse::Tailnet(devices),
        Ok(MachinesAnswer::Paired { name, address }) => MachinesResponse::Paired { name, address },
        Ok(MachinesAnswer::Reachability { by, listening }) => MachinesResponse::Reachability { by, listening },
        Ok(MachinesAnswer::AgentLinks(row)) => MachinesResponse::AgentLinks(row),
        Ok(MachinesAnswer::Done) => MachinesResponse::Done,
        Ok(MachinesAnswer::Unreachable { reason }) | Err(reason) => MachinesResponse::Unanswered(reason),
    };
    Response::Machines(answered)
}

impl MachinesResponse {
    pub(super) fn last(&self) -> bool {
        match self {
            Self::Code { .. }
            | Self::Switched { .. }
            | Self::Machines { .. }
            | Self::Tailnet(_)
            | Self::Paired { .. }
            | Self::Reachability { .. }
            | Self::AgentLinks(_)
            | Self::Done
            | Self::Unanswered(_) => true,
        }
    }
}
