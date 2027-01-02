//! The hub alone says what access each member has and how its work switches stand, and every machine holds a caller to
//! what the hub last said of it. A machine in no group keeps its own choice. The access of two machines alone decides
//! whether the agents of one may work on the other.

use super::hub::Change;
use super::{Machines, NOT_A_MEMBER, PublicKey, Roster, Standing};
use lithium_protocol::machines::{MachineAccess, MachinesAnswer};

pub(super) const DENIED: &str = "Only a machine with full access to the group can do that.";

impl Roster {
    /// As the hub last gave it. A machine removed has none, and neither has one this roster never held.
    pub(super) fn access_of(&self, key: PublicKey) -> Option<MachineAccess> {
        self.of(&key).filter(|member| !member.entry.removed).map(|member| member.entry.access)
    }

    /// It opens work on other machines and manages the group.
    pub(super) fn full(&self, key: PublicKey) -> bool {
        self.access_of(key).is_some_and(MachineAccess::has_full_access)
    }

    /// A member held to the few requests a machine with limited access needs. A machine this roster does not hold is
    /// no member at all, and is refused as one.
    pub(super) fn limited(&self, key: PublicKey) -> bool {
        self.access_of(key) == Some(MachineAccess::Limited)
    }
}

impl Standing {
    /// A machine in no group, for a test with no machines to ask.
    #[cfg(test)]
    pub(crate) const STANDALONE: Self =
        Self { needs_access: false, access: MachineAccess::STANDALONE, by: None, lan: None };

    /// Whether this machine starts any agent turn at all.
    pub(crate) fn runs_agents(self) -> bool {
        self.access.runs_agents()
    }

    pub(crate) fn require_agents(self) -> Result<(), String> {
        self.runs_agents().then_some(()).ok_or_else(|| {
            "Both work switches of this machine are off, so it runs no work. Choose a machine that runs work.".into()
        })
    }

    /// For what only a machine that runs the user's threads does: host a project and start a thread the user asked for.
    pub(crate) fn require_threads(self) -> Result<(), String> {
        self.access.runs_threads().then_some(()).ok_or_else(|| {
            "This machine does not run threads. Choose a machine that does to host projects and start conversations."
                .into()
        })
    }

    /// For a task an agent on another machine delegates here. An agent reads the refusal.
    pub(crate) fn require_agents_work(self) -> Result<(), String> {
        self.access
            .takes_agents_work()
            .then_some(())
            .ok_or_else(|| "This machine takes no work from agents on other machines.".into())
    }
}

impl Machines {
    /// `machine` is a member by its name, or this machine where `None`.
    pub(super) async fn set_access(
        &self,
        machine: Option<&str>,
        access: MachineAccess,
    ) -> Result<MachinesAnswer, String> {
        let roster = self.roster()?;
        if roster.hub().is_none() {
            if machine.is_some() {
                return Err(NOT_A_MEMBER.into());
            }
            self.set_own_access(access).await?;
        } else {
            let own = self.key()?.public();
            if !roster.full(own) {
                return Err(DENIED.into());
            }
            let key = match machine {
                Some(name) => roster.member(name).filter(|(_, l)| !l.off).ok_or(NOT_A_MEMBER)?.0.key,
                None => own,
            };
            let confirmed = self.administer(Change::Access { key, access }).await?;
            if confirmed.access_of(key) != Some(access) {
                return Err("The hub did not confirm this access.".into());
            }
        }
        self.changed.send_replace(());
        Ok(MachinesAnswer::Access { machine: machine.map(str::to_owned), access })
    }
}
