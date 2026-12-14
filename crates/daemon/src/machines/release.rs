use super::exchange::{Answer, ExchangeFailure, Request};
use super::{Machines, NOT_A_MEMBER};
use lithium_protocol::edit_interface;
use lithium_protocol::machines::{Channel, MachineKind, MachinesAnswer, ReleaseAction, ReleaseStatus};
use serde::{Deserialize, Serialize};
use std::io;

#[derive(Default, Deserialize, Serialize)]
struct Settings {
    #[serde(default)]
    update_channel: Channel,
    #[serde(flatten)]
    other: serde_json::Map<String, serde_json::Value>,
}

impl Machines {
    pub(super) async fn release(
        &self,
        machine: Option<String>,
        action: ReleaseAction,
    ) -> Result<MachinesAnswer, String> {
        let Some(name) = machine else {
            return self.own_release(action).map(|status| MachinesAnswer::Release { status });
        };
        let (key, addresses) = {
            let roster = self.roster()?;
            let (entry, local) = roster.member(&name).ok_or(NOT_A_MEMBER)?;
            if local.off {
                return Err("Switched off here".into());
            }
            if entry.kind() == MachineKind::Controller {
                return Err("Manage this controller on the machine itself".into());
            }
            (entry.key, entry.dialed_at())
        };
        match self.ask(&key, addresses, &Request::Release { action }).await {
            Ok(Answer::Release { result }) => result.map(|status| MachinesAnswer::Release { status }),
            Ok(_) => Err("Update Lithium on that machine first".into()),
            Err(ExchangeFailure::NotTaken) => Err("Connection refused".into()),
            Err(_) => Err("No reply. Refresh to check this machine.".into()),
        }
    }

    pub(super) fn own_release(&self, action: ReleaseAction) -> Result<ReleaseStatus, String> {
        let state = self.directory.parent().expect("machines is inside userdata");
        let channel = match action {
            ReleaseAction::Status => match std::fs::read(state.join("interface.json")) {
                Ok(bytes) => {
                    serde_json::from_slice::<Settings>(&bytes).map_err(|_| "Cannot read update channel")?.update_channel
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => Channel::Stable,
                Err(_) => return Err("Cannot read update channel".into()),
            },
            ReleaseAction::Choose(channel) => {
                edit_interface(state, |settings: &mut Settings| settings.update_channel = channel)
                    .map_err(|_| "Cannot save update channel")?;
                channel
            }
        };
        Ok(ReleaseStatus { running: env!("CARGO_PKG_VERSION").into(), channel })
    }
}
