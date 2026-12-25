//! A machine's kind is its own to keep. A member's is set only by asking that member, and what the group says of it is
//! what that machine last told. The kinds of two machines alone decide whether the agents of one may work on the other.

use super::{Machines, Management, Standing};
use lithium_protocol::machines::{MachineKind, MachinesAnswer};
use std::sync::Arc;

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
    pub(super) async fn set_kind(
        self: &Arc<Self>,
        machine: Option<&str>,
        kind: MachineKind,
    ) -> Result<MachinesAnswer, String> {
        let Some(name) = machine else {
            self.set_own_kind(kind).await?;
            return Ok(MachinesAnswer::Kind { machine: None, kind: self.reachability().0.kind });
        };
        self.manage_member(name.to_owned(), Management::SetKind(kind)).await
    }
}
