//! The hub alone says what each member is, and every machine holds a caller to what the hub last said of it. A
//! machine in no group keeps its own choice. The kinds of two machines alone decide whether the agents of one may
//! work on the other.

use super::hub::Change;
use super::{Machines, NOT_A_MEMBER, PublicKey, Roster, Standing};
use lithium_protocol::machines::{MachineKind, MachinesAnswer};

pub(super) const DENIED: &str = "Only a full member can do that. Ask a Controller or a machine set to Both.";

impl Roster {
    /// As the hub last gave it. A machine removed has none, and neither has one this roster never held.
    pub(super) fn kind_of(&self, key: PublicKey) -> Option<MachineKind> {
        self.of(&key).filter(|member| !member.entry.removed).map(|member| member.entry.kind())
    }

    /// A Controller, or a machine set to Both: it opens work on other machines and manages the group.
    pub(super) fn full(&self, key: PublicKey) -> bool {
        self.kind_of(key).is_some_and(|kind| kind != MachineKind::Worker)
    }

    pub(super) fn worker(&self, key: PublicKey) -> bool {
        self.kind_of(key) == Some(MachineKind::Worker)
    }
}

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
        let roster = self.roster()?;
        if roster.hub().is_none() {
            if machine.is_some() {
                return Err(NOT_A_MEMBER.into());
            }
            self.set_own_kind(kind).await?;
        } else {
            let own = self.key()?.public();
            if !roster.full(own) {
                return Err(DENIED.into());
            }
            let key = match machine {
                Some(name) => roster.member(name).filter(|(_, l)| !l.off).ok_or(NOT_A_MEMBER)?.0.key,
                None => own,
            };
            let confirmed = self.administer(Change::Kind { key, kind }).await?;
            if confirmed.kind_of(key) != Some(kind) {
                return Err("The hub did not confirm this role.".into());
            }
        }
        self.changed.send_replace(());
        Ok(MachinesAnswer::Kind { machine: machine.map(str::to_owned), kind })
    }
}
