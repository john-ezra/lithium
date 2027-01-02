//! A Tailscale decision belongs to the live connection that proved the device's identity.
//! The hub holds the group's requests. An invitation to a standalone machine stays there.
use super::exchange::{Answer, Request, ask_direct};
use super::hub::{Operation, Outcome, UNAVAILABLE};
use super::noise::{PublicKey, random_id};
use super::{Machines, Roster, lock, review, said, since_epoch};
use lithium_protocol::machines::{MachineAccess, MachinesAnswer, PairingRequest};
use std::net::SocketAddr;
use std::time::SystemTime;
use tokio::sync::oneshot;

#[derive(Clone, Copy)]
pub(super) struct Invitation {
    pub group: Option<[u8; 16]>,
    /// What the code grants whoever pairs with it, work switches included.
    pub access: MachineAccess,
}

struct RemoteHub {
    group: [u8; 16],
    key: PublicKey,
    addresses: Vec<SocketAddr>,
}

pub(super) struct Pending {
    group: Option<[u8; 16]>,
    shown: PairingRequest,
    decision: oneshot::Sender<MachineAccess>,
}

/// Withdrawing a request on drop covers losing either the caller or the forwarding member.
struct Waiting<'a> {
    machines: &'a Machines,
    id: u32,
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        lock(&self.machines.pending).retain(|p| p.shown.id != self.id);
        self.machines.changed.send_replace(());
    }
}

pub(super) const INVITING_DENIED: &str = "Only a machine with full access to the group can invite another machine.";
pub(super) const NO_REQUEST: &str = "No such request. Ask the other machine to try again.";
pub(super) const EXPIRED: &str = "The pairing request expired. Start pairing again.";

impl Roster {
    pub(super) fn can_approve(&self, own: PublicKey) -> bool {
        self.group_id().is_none() || self.full(own)
    }

    pub(super) fn check_pairing(&self, own: PublicKey, group: [u8; 16], caller: PublicKey) -> Result<(), String> {
        if self.hub() != Some(own) || self.group_id() != Some(group) || self.moving.is_some() {
            return Err(review::CHANGED.into());
        }
        if !self.enabled(caller) || !self.full(caller) {
            return Err(super::access::DENIED.into());
        }
        Ok(())
    }
}

impl Machines {
    pub(super) fn inviting_group(&self, access: MachineAccess) -> Result<Option<[u8; 16]>, String> {
        let roster = self.roster()?;
        let own = self.key()?.public();
        if !roster.can_approve(own) {
            return Err(INVITING_DENIED.into());
        }
        if !self.standing().access.has_full_access() && !access.has_full_access() {
            return Err("A machine with limited access that is in no group can only join another machine's group. Grant full access to the machine that invites it.".into());
        }
        Ok(roster.group_id())
    }

    pub(super) fn requests(&self, group: Option<[u8; 16]>) -> Vec<PairingRequest> {
        let now = since_epoch(SystemTime::now());
        lock(&self.pending)
            .iter()
            .filter(|p| p.group == group && p.shown.expires > now)
            .map(|p| p.shown.clone())
            .collect()
    }

    fn approval_hub(&self, group: Option<[u8; 16]>) -> Result<Option<RemoteHub>, String> {
        let roster = self.roster()?;
        if roster.group_id() != group || roster.moving.is_some() {
            return Err(review::CHANGED.into());
        }
        let Some(group) = group else { return Ok(None) };
        let key = roster.hub().ok_or(UNAVAILABLE)?;
        if key == self.key()?.public() {
            return Ok(None);
        }
        if !roster.enabled(key) {
            return Err(UNAVAILABLE.into());
        }
        let addresses = roster.of(&key).ok_or(UNAVAILABLE)?.entry.dialed_at();
        Ok(Some(RemoteHub { group, key, addresses }))
    }

    pub(super) async fn approve(&self, id: u32, access: MachineAccess) -> Result<MachinesAnswer, String> {
        let group = self.inviting_group(access)?;
        if let Some(RemoteHub { group, key, addresses }) = self.approval_hub(group)? {
            let operation = Operation::ApprovePairing { group, id, access };
            if !matches!(self.operation(key, addresses, operation).await?, Outcome::Ready) {
                return Err(NO_REQUEST.into());
            }
        } else {
            self.decide(group, id, access)?;
        }
        Ok(MachinesAnswer::Done)
    }

    /// The approver grants what was asked for, limited or full, and may change the work switches that came with it.
    pub(super) fn decide(&self, group: Option<[u8; 16]>, id: u32, access: MachineAccess) -> Result<(), String> {
        let mut pending = lock(&self.pending);
        let now = since_epoch(SystemTime::now());
        let index = pending
            .iter()
            .position(|p| p.shown.id == id && p.shown.expires > now && p.group == group)
            .ok_or(NO_REQUEST)?;
        let shown = &pending[index].shown;
        if shown.joining_as.is_some() && !access.has_full_access() {
            return Err("Joining another group requires trusting its inviting machine with full access to it.".into());
        }
        if shown.requested.is_some_and(|wanted| !wanted.same_access(access)) {
            return Err(
                "The request asks for different access. Check the request or start again on the other machine.".into(),
            );
        }
        pending.remove(index).decision.send(access).map_err(|_| NO_REQUEST.to_owned())
    }

    pub(super) fn validate_pairing(
        &self,
        group: Option<[u8; 16]>,
        joining_as: Option<MachineAccess>,
        requested: Option<MachineAccess>,
    ) -> Result<(), String> {
        if !self.standing().access.has_full_access() && joining_as != Some(MachineAccess::Limited) {
            return Err("A machine with limited access that is in no group can only join another machine's group with limited access.".into());
        }
        if joining_as.is_some() && !requested.is_some_and(MachineAccess::has_full_access) {
            return Err(INVITING_DENIED.into());
        }
        if self.inviting_group(requested.unwrap_or(MachineAccess::Limited))? != group {
            return Err(review::CHANGED.into());
        }
        Ok(())
    }

    pub(super) fn pairing_request(
        &self,
        name: String,
        joining_as: Option<MachineAccess>,
        requested: Option<MachineAccess>,
    ) -> Result<PairingRequest, String> {
        let id = u32::from_le_bytes(random_id().map_err(said)?[..4].try_into().unwrap());
        Ok(PairingRequest {
            id,
            name,
            joining_as,
            requested,
            approved: None,
            expires: since_epoch(SystemTime::now() + self.lifetime),
        })
    }

    pub(super) async fn tailnet_approval(
        &self,
        group: Option<[u8; 16]>,
        request: PairingRequest,
    ) -> Result<MachineAccess, String> {
        if let Some(RemoteHub { group, key, addresses }) = self.approval_hub(group)? {
            let asked = Request::Pairing { group, request };
            return match ask_direct(&self.key()?, &key, addresses, &asked).await {
                Ok(Answer::Pairing { result }) => result,
                _ => Err("The hub could not take the pairing request. Check that it is online and up to date.".into()),
            };
        }
        self.wait_for_approval(group, request).await
    }

    pub(super) async fn wait_for_approval(
        &self,
        group: Option<[u8; 16]>,
        shown: PairingRequest,
    ) -> Result<MachineAccess, String> {
        let id = shown.id;
        let (decision, decided) = oneshot::channel();
        {
            let mut pending = lock(&self.pending);
            if pending.len() >= 32 {
                return Err("Too many pending pairing requests. Try again in five minutes.".into());
            }
            if pending.iter().any(|p| p.shown.id == id) {
                return Err("That request number is already in use. Start pairing again.".into());
            }
            pending.push(Pending { group, shown, decision });
        }
        let _waiting = Waiting { machines: self, id };
        self.changed.send_replace(());
        tokio::time::timeout(self.lifetime, decided).await.map_err(|_| EXPIRED)?.map_err(|_| NO_REQUEST.into())
    }
}
