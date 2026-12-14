//! A machine's kind is its own to keep. A member's is set only by asking that member, and what the group says of it is
//! what that machine last told. The kinds of two machines alone decide whether the agents of one may work on the other.

use super::exchange::{Answer, ExchangeFailure, Request};
use super::{Machines, NOT_A_MEMBER, Standing};
use lithium_protocol::machines::{MachineKind, MachinesAnswer};

/// Why the agents of one machine may not work on another.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NoAgentWork {
    /// A worker sends no work, whatever machine is named.
    FromWorker,
    IntoController,
}

/// Whether the agents of a machine of kind `own` may work on one of kind `there`: are offered it, delegate a task
/// there, and read a thread there.
pub(crate) fn agent_work(own: MachineKind, there: MachineKind) -> Result<(), NoAgentWork> {
    match (own, there) {
        (MachineKind::Worker, _) => Err(NoAgentWork::FromWorker),
        (_, MachineKind::Controller) => Err(NoAgentWork::IntoController),
        (_, MachineKind::Worker | MachineKind::Both) => Ok(()),
    }
}

impl Standing {
    pub(crate) fn takes_work(self) -> bool {
        self.kind != MachineKind::Controller
    }

    pub(crate) fn require_work(self) -> Result<(), String> {
        self.takes_work()
            .then_some(())
            .ok_or_else(|| "This machine is a controller. Choose a machine that runs work.".into())
    }

    pub(crate) fn require_host(self) -> Result<(), String> {
        self.kind
            .is_both()
            .then_some(())
            .ok_or_else(|| "Choose a machine set to Both to host projects and start conversations.".into())
    }
}

impl Machines {
    /// `machine` is a member by its name, or this machine where `None`.
    pub(super) async fn set_kind(&self, machine: Option<&str>, kind: MachineKind) -> Result<MachinesAnswer, String> {
        let Some(name) = machine else {
            self.set_own_kind(kind).await?;
            return Ok(MachinesAnswer::Kind { machine: None, kind: self.reachability().0.kind });
        };
        let (key, addresses) = self.settings_target(name)?;
        match self.ask(&key, addresses, &Request::SetKind { kind }).await {
            Ok(Answer::Roster(members)) => {
                self.take(key, members)?;
                // Told even where nothing changed, so that whoever asked hears how it stands.
                self.changed.send_replace(());
                let kind = self.roster()?.of(&key).ok_or(NOT_A_MEMBER)?.entry.kind();
                Ok(MachinesAnswer::Kind { machine: Some(name.to_owned()), kind })
            }
            Ok(Answer::Linear(_) | Answer::Startup { .. } | Answer::Release { .. } | Answer::Unknown)
            | Err(ExchangeFailure::NotTaken) => Err(format!("{name} runs an earlier Lithium, which has no kinds")),
            Err(ExchangeFailure::Unanswered | ExchangeFailure::Failed(_)) => Ok(MachinesAnswer::Unreachable {
                reason: format!("{name} did not answer, so whether it took the kind is not known: ask it again"),
            }),
        }
    }
}
