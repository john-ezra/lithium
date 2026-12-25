//! The accepting machine authorizes the caller and direction of a pairing. A Tailscale
//! approval survives one retry by that same authenticated device, never a daemon restart.
use super::noise::{PublicKey, random_id};
use super::{Machines, Roster, lock, review, said, since_epoch};
use lithium_protocol::machines::{MachineKind, MachinesAnswer, PairingRequest};
use std::time::SystemTime;

#[derive(Clone, Copy)]
pub(super) struct Invitation {
    pub group: Option<[u8; 16]>,
    pub kind: MachineKind,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Request {
    pub key: PublicKey,
    pub device: Option<String>,
    pub name: String,
    pub here: Option<[u8; 16]>,
    pub there: Option<[u8; 16]>,
    pub joining_as: Option<MachineKind>,
    pub requested: Option<MachineKind>,
}

pub(super) struct Pending {
    request: Request,
    shown: PairingRequest,
}

pub(super) const NO_REQUEST: &str = "No such request. Ask the other machine to try again.";

impl Roster {
    pub(super) fn can_approve(&self, own: PublicKey) -> bool {
        self.group_id().is_none() || self.full(own)
    }
}

impl Machines {
    pub(super) fn inviting_group(&self, kind: MachineKind) -> Result<Option<[u8; 16]>, String> {
        let roster = self.roster()?;
        let own = self.key()?.public();
        let local = self.standing().kind;
        if !roster.can_approve(own) {
            return Err("Only a Controller or Both can invite another machine.".into());
        }
        if local == MachineKind::Worker && kind == MachineKind::Worker {
            return Err("A standalone Worker can only join another machine's group. Choose the full role of the machine inviting it.".into());
        }
        Ok(roster.group_id())
    }

    pub(super) fn requests(&self, group: Option<[u8; 16]>) -> Vec<PairingRequest> {
        let mut pending = lock(&self.pending);
        let now = since_epoch(SystemTime::now());
        pending.retain(|p| p.shown.expires > now);
        pending.iter().filter(|p| p.request.here == group).map(|p| p.shown.clone()).collect()
    }

    pub(super) fn approve(&self, id: u32, kind: MachineKind) -> Result<MachinesAnswer, String> {
        let group = self.inviting_group(kind)?;
        let mut pending = lock(&self.pending);
        let now = since_epoch(SystemTime::now());
        let request = pending
            .iter_mut()
            .find(|p| p.shown.id == id && p.shown.expires > now && p.request.here == group)
            .ok_or(NO_REQUEST)?;
        let shown = &mut request.shown;
        if shown.approved.is_some() {
            return Err("Already approved. Retry pairing on the other machine.".into());
        }
        if shown.joining_as.is_some() && kind == MachineKind::Worker {
            return Err("Joining another group requires trusting its inviting machine with full access.".into());
        }
        if shown.requested.is_some_and(|wanted| wanted != kind) {
            return Err(
                "The requested role is different. Check the request or start again on the other machine.".into()
            );
        }
        shown.approved = Some(kind);
        self.changed.send_replace(());
        Ok(MachinesAnswer::Done)
    }

    pub(super) fn authorize(&self, request: Request, invitation: Option<Invitation>) -> Result<MachineKind, String> {
        if self.standing().kind == MachineKind::Worker && request.joining_as != Some(MachineKind::Worker) {
            return Err("A standalone Worker can only join another machine's group as a Worker.".into());
        }
        if request.joining_as.is_some() && request.requested.is_none_or(|kind| kind == MachineKind::Worker) {
            return Err("Only a Controller or Both can invite another machine.".into());
        }
        let kind = request.requested.unwrap_or(MachineKind::Worker);
        if self.inviting_group(kind)? != request.here {
            return Err(review::CHANGED.into());
        }
        let allowed = if let Some(invitation) = invitation {
            if invitation.group != request.here {
                return Err(review::CHANGED.into());
            }
            invitation.kind
        } else {
            self.tailnet_approval(&request)?
        };
        if request.joining_as.is_some() && allowed == MachineKind::Worker {
            return Err("A Worker invitation cannot make the caller a hub or join its group.".into());
        }
        if request.requested.is_some_and(|kind| kind != allowed) {
            return Err("The invitation grants a different role. Check the invitation and try again.".into());
        }
        Ok(request.joining_as.unwrap_or(allowed))
    }

    fn tailnet_approval(&self, request: &Request) -> Result<MachineKind, String> {
        if !self.pairs_over_tailnet() {
            return Err("Tailscale pairing is off on the accepting machine.".into());
        }
        let mut pending = lock(&self.pending);
        let now = SystemTime::now();
        pending.retain(|p| p.shown.expires > since_epoch(now));
        let id = if let Some(index) = pending.iter().position(|p| &p.request == request) {
            if let Some(kind) = pending[index].shown.approved {
                pending.remove(index);
                self.changed.send_replace(());
                return Ok(kind);
            }
            pending[index].shown.id
        } else {
            if pending.len() >= 32 {
                return Err("Too many pending pairing requests. Try again in five minutes.".into());
            }
            let id = loop {
                let id = u32::from_le_bytes(random_id().map_err(said)?[..4].try_into().unwrap());
                if pending.iter().all(|p| p.shown.id != id) {
                    break id;
                }
            };
            let shown = PairingRequest {
                id,
                name: request.name.clone(),
                joining_as: request.joining_as,
                requested: request.requested,
                approved: None,
                expires: since_epoch(now + self.lifetime),
            };
            pending.push(Pending { request: request.clone(), shown });
            self.changed.send_replace(());
            id
        };
        Err(format!(
            "Approve request {id} in Settings > Machines on the other machine, then retry within five minutes. On a headless machine, run lithiumd pair --requests."
        ))
    }
}
