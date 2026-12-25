//! Membership can travel by any route. Settings and addresses still come from the hub.
//! Only the signed decision can confer access, including when a peer has a newer copy than we do.

use super::exchange::{receive, send};
use super::hub::Authority;
use super::noise::PublicKey;
use super::roster::{MemberName, Roster};
use super::succession::Succession;
use super::{Machines, NOT_A_MEMBER, lock};
use lithium_protocol::machines::MachineKind;
use lithium_protocol::{MemberId, encode};
use ring::signature::{ED25519, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use tokio::net::TcpStream;

pub(super) const UPGRADE: &str = "Update every daemon for Worker permissions and review the group on the hub.";
pub(super) const DENIED: &str = "Only a full member can do that. Ask a Controller or a machine set to Both.";
const INVALID: &str = "The group permissions could not be verified.";
const PURPOSE: &[u8] = b"Lithium group permissions v1\0";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Grant {
    name: String,
    kind: MachineKind,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Decision {
    group: [u8; 16],
    hub: PublicKey,
    succession: Succession,
    revision: u64,
    members: BTreeMap<PublicKey, Grant>,
}

impl Decision {
    fn message(&self) -> Vec<u8> {
        [PURPOSE, &encode(self)].concat()
    }

    // A restored former hub may have advanced its own counter after handing over.
    fn version(&self) -> (usize, u64) {
        (self.succession.generation(), self.revision)
    }

    fn matches(&self, authority: &Authority) -> bool {
        self.group == authority.group && self.hub == authority.hub && self.succession == authority.succession
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Signed {
    decision: Decision,
    signature: Vec<u8>,
}

impl Signed {
    fn verify(&self, pinned: &Authority) -> Result<(), String> {
        let next = &self.decision;
        if !(next.matches(pinned) || next.group == pinned.group && next.succession.follows(pinned, next.hub))
            || !next.members.get(&next.hub).is_some_and(|grant| grant.kind != MachineKind::Worker)
            || next.revision == 0
        {
            return Err(INVALID.into());
        }
        UnparsedPublicKey::new(&ED25519, next.succession.verifier)
            .verify(&next.message(), &self.signature)
            .map_err(|_| INVALID.to_owned())
    }
}

#[derive(Clone, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Permissions {
    pub current: Option<Signed>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conflict: Option<Signed>,
}

impl Permissions {
    pub fn empty(&self) -> bool {
        self.current.is_none()
    }

    fn revision(&self) -> u64 {
        self.current.as_ref().map_or(0, |record| record.decision.revision)
    }

    pub fn kind(&self, key: PublicKey) -> Option<MachineKind> {
        self.current.as_ref()?.decision.members.get(&key).map(|grant| grant.kind)
    }
}

impl Roster {
    pub(super) fn full(&self, key: PublicKey) -> bool {
        self.permissions.conflict.is_none()
            && matches!(self.permissions.kind(key), Some(MachineKind::Controller | MachineKind::Both))
    }

    pub(super) fn worker(&self, key: PublicKey) -> bool {
        self.permissions.conflict.is_none() && self.permissions.kind(key) == Some(MachineKind::Worker)
    }

    pub(super) fn reviewed(&self) -> bool {
        !self.permissions.empty() && self.permissions.conflict.is_none()
    }

    fn grants(&self) -> BTreeMap<PublicKey, Grant> {
        self.entries().filter(|e| !e.removed).map(|e| (e.key, Grant { name: e.name.clone(), kind: e.kind() })).collect()
    }

    pub(super) fn check_grants(&self) -> Result<(), String> {
        let authority = self.authority.as_ref().ok_or(INVALID)?;
        let signed = self.permissions.current.as_ref().ok_or(UPGRADE)?;
        signed.verify(authority)?;
        if !signed.decision.matches(authority) || signed.decision.members != self.grants() {
            return Err(INVALID.into());
        }
        Ok(())
    }

    // A relayed decision never supplies another member's addresses, preferences or project data.
    pub(super) fn apply_record(&mut self, own: PublicKey, record: Signed) -> Result<(), String> {
        let next = &record.decision;
        let current = self.permissions.current.as_ref().map(|r| r.decision.version());
        if Some(next.version()) < current || self.permissions.current.as_ref() == Some(&record) {
            return Ok(());
        }
        let authority = self.authority.as_ref().ok_or(INVALID)?;
        record.verify(authority)?;
        if Some(next.version()) == current {
            self.permissions.conflict = Some(record);
            return Ok(());
        }
        if !next.members.contains_key(&own) {
            self.reset_members();
            return Ok(());
        }
        let authority = self.authority.as_mut().ok_or(INVALID)?;
        if !next.matches(authority) {
            authority.hub = next.hub;
            authority.succession = next.succession.clone();
            // Settings revisions from the previous hub cannot order the successor's snapshots.
            authority.revision = 0;
        }
        for key in self.member_keys() {
            if !next.members.contains_key(&key) {
                self.withdraw(key);
            }
        }
        for (&key, grant) in &next.members {
            if key != own && !self.is_member(&key) {
                self.join(key, MemberName::Found(grant.name.clone()), None)?;
            }
            self.entry_mut(key).name.clone_from(&grant.name);
            self.is_kind(key, grant.kind);
        }
        self.permissions = Permissions { current: Some(record), conflict: None };
        // A restored hub can recover its own newer decision from a peer. The backup
        // cannot tell us who saw that decision.
        self.awaiting =
            if self.hub() == Some(own) { self.member_keys().into_iter().collect() } else { BTreeSet::new() };
        Ok(())
    }
}

impl Machines {
    /// A settings edit must not start another round of membership acknowledgements.
    pub(super) fn publish_permissions(&self, roster: &mut Roster, own: PublicKey) -> Result<(), String> {
        let authority = roster.authority.as_ref().ok_or(INVALID)?;
        if authority.hub != own {
            return Err(INVALID.into());
        }
        let members = roster.grants();
        if !members.get(&own).is_some_and(|grant| grant.kind != MachineKind::Worker) {
            return Err("Move the hub to a full machine before choosing Worker.".into());
        }
        if roster.permissions.conflict.is_none()
            && roster
                .permissions
                .current
                .as_ref()
                .is_some_and(|held| held.decision.matches(authority) && held.decision.members == members)
        {
            return Ok(());
        }
        if self.verifier(&authority.group)? != authority.succession.verifier {
            return Err(INVALID.into());
        }
        let revision = roster.permissions.revision().checked_add(1).ok_or("Group permissions revision exhausted.")?;
        let decision =
            Decision { group: authority.group, hub: own, succession: authority.succession.clone(), revision, members };
        let signature = self.signer(&decision.group)?.sign(&decision.message()).as_ref().to_vec();
        roster.permissions = Permissions { current: Some(Signed { decision, signature }), conflict: None };
        roster.awaiting = roster.member_keys().into_iter().collect();
        Ok(())
    }

    fn synchronize(&self, peer: PublicKey, offered: &Permissions) -> Result<Roster, String> {
        let own = self.key()?.public();
        let current = self.roster()?;
        if !current.enabled(peer) {
            return Err(NOT_A_MEMBER.into());
        }
        if &current.permissions == offered {
            return Ok(current);
        }
        let saved = self.rewrite(|roster| {
            if !roster.enabled(peer) {
                return Err(NOT_A_MEMBER.into());
            }
            if let Some(record) = &offered.current {
                roster.apply_record(own, record.clone())?;
            }
            if let Some(conflict) = &offered.conflict {
                roster.apply_record(own, conflict.clone())?;
            }
            Ok(())
        })?;
        Ok(saved.roster)
    }

    fn acknowledge(&self, peer: PublicKey, confirmed: &Permissions) -> Result<(), String> {
        // Other full machines display the hub's last confirmation list. Only the hub edits it.
        let current = self.roster()?;
        if current.awaiting.contains(&peer) && current.hub() == Some(self.key()?.public()) {
            self.rewrite(|r| {
                if &r.permissions == confirmed && r.reviewed() {
                    r.awaiting.remove(&peer);
                }
                Ok(())
            })?;
        }
        Ok(())
    }

    pub(super) async fn send_permissions(
        &self,
        peer: PublicKey,
        stream: &mut TcpStream,
        transport: &mut snow::TransportState,
    ) -> io::Result<bool> {
        let roster = self.roster().map_err(io::Error::other)?;
        if !roster.enabled(peer) && !roster.of(&peer).is_some_and(|m| m.entry.removed) {
            return Err(io::Error::other(NOT_A_MEMBER));
        }
        let offered = if roster.enabled(peer) { roster.permissions.clone() } else { Permissions::default() };
        send(stream, transport, &offered).await?;
        let reply = receive::<Permissions>(stream, transport).await?.ok_or_else(|| io::Error::other(UPGRADE))?;
        self.confirm_protocol(peer);
        let saved =
            if roster.enabled(peer) { self.synchronize(peer, &reply).map_err(io::Error::other)? } else { roster };
        let received = if saved.reviewed() && saved.permissions == reply { reply.revision() } else { 0 };
        send(stream, transport, &received).await?;
        if received != 0 {
            self.acknowledge(peer, &reply).map_err(io::Error::other)?;
        }
        Ok(saved.reviewed() && saved.enabled(peer))
    }

    pub(super) async fn receive_permissions(
        &self,
        peer: PublicKey,
        stream: &mut TcpStream,
        transport: &mut snow::TransportState,
    ) -> io::Result<bool> {
        let offered = receive::<Permissions>(stream, transport).await?.ok_or_else(|| io::Error::other(UPGRADE))?;
        self.confirm_protocol(peer);
        let here = self.roster().map_err(io::Error::other)?;
        let saved = if here.enabled(peer) { self.synchronize(peer, &offered).map_err(io::Error::other)? } else { here };
        let permissions = if saved.enabled(peer) { saved.permissions.clone() } else { Permissions::default() };
        send(stream, transport, &permissions).await?;
        let revision = receive::<u64>(stream, transport).await?.ok_or_else(|| io::Error::other(UPGRADE))?;
        if revision != 0 && revision == permissions.revision() {
            self.acknowledge(peer, &permissions).map_err(io::Error::other)?;
        }
        Ok(saved.reviewed() && saved.enabled(peer))
    }
}

#[derive(Default)]
pub(super) struct Compatibility {
    confirmed: BTreeSet<PublicKey>,
    refused: BTreeSet<PublicKey>,
}

impl Machines {
    fn confirm_protocol(&self, peer: PublicKey) {
        let mut known = lock(&self.compatibility);
        if known.confirmed.insert(peer) | known.refused.remove(&peer) {
            self.changed.send_replace(());
        }
    }

    pub(super) fn unconfirmed_protocol(&self, peer: PublicKey) {
        let mut known = lock(&self.compatibility);
        if known.confirmed.remove(&peer) | known.refused.insert(peer) {
            self.changed.send_replace(());
        }
    }
    pub(super) fn group_trust(&self, r: &Roster, own: Option<PublicKey>) -> lithium_protocol::machines::GroupTrust {
        let mut status = lithium_protocol::machines::GroupTrust::default();
        let Some(hub) = r.hub() else { return status };
        if !r.reviewed() {
            status.review = r.group_id();
        }
        status.conflict = r.permissions.conflict.is_some();
        status.replace_linear_key = r.replace_key.is_some_and(|stamp| self.linear.key_generation() == Some(stamp));
        let known = lock(&self.compatibility);
        for (e, l) in r.members() {
            if own.is_some_and(|key| r.full(key)) && r.awaiting.contains(&e.key) {
                status.pending.push(l.name.clone());
            }
            if known.refused.contains(&e.key)
                || (r.permissions.empty() && Some(hub) == own && !known.confirmed.contains(&e.key))
            {
                status.incompatible.push(l.name.clone());
            }
        }
        status
    }

    pub(super) fn review_group(
        &self,
        group: [u8; 16],
        roles: BTreeMap<MemberId, MachineKind>,
    ) -> Result<String, String> {
        let own = self.key()?.public();
        self.rewrite(|r| {
            if r.group_id() != Some(group) || r.hub() != Some(own) || r.reviewed() {
                return Err("Only the current hub can review unresolved permissions.".into());
            }
            if r.moving.is_some() {
                return Err("Resume the hub move first.".into());
            }
            if r.permissions.empty() && !self.group_trust(r, Some(own)).incompatible.is_empty() {
                return Err(UPGRADE.into());
            }
            let peers = r.member_keys();
            if roles.len() != peers.len() + 1 {
                return Err(super::review::CHANGED.into());
            }
            r.identify_self(own, "");
            for key in peers.into_iter().chain([own]) {
                let kind = *roles.get(&key.member_id()).ok_or(super::review::CHANGED)?;
                r.is_kind(key, kind);
                if kind == MachineKind::Worker
                    && let Some(authority) = &mut r.authority
                    && authority.distribution.source.as_ref() == Some(&key.member_id())
                {
                    authority.distribution = Default::default();
                }
            }
            self.publish_permissions(r, own)
        })?;
        Ok("Saved the reviewed group permissions.".into())
    }
}
