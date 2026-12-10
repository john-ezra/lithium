//! A machine's kind is its own to keep. A member's is set only by asking that member, and what the group says of it is
//! what that machine last told.

use super::exchange::{Answer, ExchangeFailure, Request};
use super::{Machines, NOT_A_MEMBER};
use lithium_protocol::machines::{MachineKind, MachinesAnswer};

impl Machines {
    /// `machine` is a member by its name, or this machine where `None`.
    pub(super) async fn set_kind(&self, machine: Option<&str>, kind: MachineKind) -> Result<MachinesAnswer, String> {
        let Some(name) = machine else {
            self.set_own_kind(kind).await?;
            return Ok(MachinesAnswer::Kind { machine: None, kind: self.reachability().0.kind });
        };
        let (key, off, addresses, held) = {
            let roster = self.roster()?;
            let (entry, local) = roster.member(name).ok_or(NOT_A_MEMBER)?;
            (entry.key, local.off, entry.dialed_at(), entry.kind())
        };
        let on_itself = format!("its kind is set on {name} itself, from its machines page or with lithium pair --kind");
        if held == MachineKind::Controller {
            return Err(format!("{name} is a controller, which no machine can dial: {on_itself}"));
        }
        if off {
            return Err(format!(
                "{name} is switched off on this machine, so it is not asked: switch it on first, from the machines \
                 page or with lithium pair --switch-on"
            ));
        }
        if addresses.is_empty() {
            return Err(format!("{name} cannot be dialed, as the group knows nowhere it listens: {on_itself}"));
        }
        match self.ask(&key, addresses, &Request::SetKind { kind }).await {
            Ok(Answer::Roster { members }) => {
                self.take(key, members)?;
                // Told even where nothing changed, so that whoever asked hears how it stands.
                self.changed.send_replace(());
                let kind = self.roster()?.of(&key).map_or(held, |kept| kept.entry.kind());
                Ok(MachinesAnswer::Kind { machine: Some(name.to_owned()), kind })
            }
            Ok(Answer::Unknown) | Err(ExchangeFailure::NotTaken) => {
                Err(format!("{name} runs an earlier Lithium, which has no kinds"))
            }
            Ok(_) | Err(ExchangeFailure::Unanswered | ExchangeFailure::Failed(_)) => Ok(MachinesAnswer::Unreachable {
                reason: format!("{name} did not answer, so whether it took the kind is not known: ask it again"),
            }),
        }
    }
}
