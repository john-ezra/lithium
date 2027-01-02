//! Answers to [`crate::commands::machines`], including the progress of a Tailscale join. This machine's daemon refusing is the
//! shared [`Response::Refused`].

use super::Response;
use lithium_protocol::machines::{
    GroupTrust, MachineAccess, MachinesAnswer, Member, PairingCode, PairingPreview, Phones, ReachableBy, TailnetDevice,
    UnusedCode,
};
use std::net::SocketAddr;

#[derive(Clone, Debug, PartialEq)]
pub enum MachinesResponse {
    PairingPending {
        id: u32,
    },
    Preview(Box<PairingPreview>),
    Discovered(Vec<PairingPreview>),
    Environment(Box<crate::data::ProjectEnvironment>),
    Preferences(Box<crate::data::PreferenceStatus>),
    Hub(String),
    PersonalSkills(Box<crate::data::PersonalSkills>),
    Configuration(Box<crate::data::Configuration>),
    Startup {
        enabled: bool,
        uses_linger: bool,
        managed: bool,
    },
    Release(crate::data::ReleaseStatus),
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
        trust: GroupTrust,
    },
    /// In the order of their names.
    Tailnet(Vec<TailnetDevice>),
    /// A device of the tailnet, kept as `name`.
    Paired {
        name: String,
        address: SocketAddr,
    },
    /// Of this machine. `by` is `None` where it was never set and the daemon was started with no place to listen.
    Reachability {
        needs_access: bool,
        access: MachineAccess,
        by: Option<ReachableBy>,
        lan: Option<bool>,
        listening: Vec<SocketAddr>,
    },
    /// The access the hub confirmed. `None` names this machine.
    Access {
        machine: Option<String>,
        access: MachineAccess,
    },
    /// The phones that work through the daemon of the machine asked, in the order they were paired, and its codes for
    /// a phone still good.
    Phones(Phones),
    Done,
    /// Nothing answered, which may change: this machine's daemon could not be reached, the connection ended before it
    /// answered, or the machine it asked did not answer. In words for the user.
    Unanswered(String),
}

/// `Err` is why the connection the command was asked on gave no answer.
pub(crate) fn read(answer: Result<MachinesAnswer, String>) -> Response {
    let answered = match answer {
        Ok(MachinesAnswer::PairingPending { id }) => MachinesResponse::PairingPending { id },
        Ok(MachinesAnswer::Preview { preview }) => MachinesResponse::Preview(preview),
        Ok(MachinesAnswer::Discovered { previews }) => MachinesResponse::Discovered(previews),
        Ok(MachinesAnswer::Environment { status }) => MachinesResponse::Environment(status),
        Ok(MachinesAnswer::Preferences { status }) => MachinesResponse::Preferences(status),
        Ok(MachinesAnswer::Hub { summary }) => MachinesResponse::Hub(summary),
        Ok(MachinesAnswer::PersonalSkills { inventory }) => MachinesResponse::PersonalSkills(Box::new(inventory)),
        Ok(MachinesAnswer::Configuration { status }) => MachinesResponse::Configuration(status),
        Ok(MachinesAnswer::Startup { enabled, uses_linger, managed }) => {
            MachinesResponse::Startup { enabled, uses_linger, managed }
        }
        Ok(MachinesAnswer::Release { status }) => MachinesResponse::Release(status),
        Ok(MachinesAnswer::Refused { reason }) => return Response::Refused(reason),
        Ok(MachinesAnswer::Code { id, code, seconds, listening }) => {
            MachinesResponse::Code { id, code, seconds, listening }
        }
        Ok(MachinesAnswer::Switched { told, not_told }) => MachinesResponse::Switched { told, not_told },
        Ok(MachinesAnswer::Machines { members, dialed_at, codes, trust, .. }) => {
            MachinesResponse::Machines { members, dialed_at, codes, trust }
        }
        Ok(MachinesAnswer::Tailnet { devices }) => MachinesResponse::Tailnet(devices),
        Ok(MachinesAnswer::Paired { name, address }) => MachinesResponse::Paired { name, address },
        Ok(MachinesAnswer::Reachability { needs_access, access, by, lan, listening }) => {
            MachinesResponse::Reachability { needs_access, access, by, lan, listening }
        }
        Ok(MachinesAnswer::Access { machine, access }) => MachinesResponse::Access { machine, access },
        Ok(MachinesAnswer::Phones { phones, codes }) => MachinesResponse::Phones(Phones { paired: phones, codes }),
        Ok(MachinesAnswer::Done) => MachinesResponse::Done,
        Ok(MachinesAnswer::Unreachable { reason }) | Err(reason) => MachinesResponse::Unanswered(reason),
        // Only `lithiumd uninstall` asks a daemon to stop.
        Ok(MachinesAnswer::Stop { .. }) => {
            MachinesResponse::Unanswered("the daemon answered with what was not asked".to_owned())
        }
    };
    Response::Machines(answered)
}
