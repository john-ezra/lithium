//! Membership can travel by any route. Settings and addresses still come from the hub.
//! Only the signed decision can confer access, including when a peer has a newer copy than we do.

use super::exchange::{receive, send};
use super::hub::Authority;
use super::noise::PublicKey;
use super::roster::{MemberName, Roster};
use super::succession::Succession;
use super::{Machines, NOT_A_MEMBER, lock};
use lithium_protocol::machines::MachineKind;
use lithium_protocol::{ContentHash, MemberId, encode};
use ring::signature::{ED25519, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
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
    // A backup can produce a different history with a larger revision number.
    ancestors: Vec<ContentHash>,
    grants: ContentHash,
    removed: Vec<ContentHash>,
}

fn key_hash(key: &PublicKey) -> ContentHash {
    ContentHash(Sha256::digest(key.0).into())
}

impl Decision {
    fn message(&self) -> Vec<u8> {
        [PURPOSE, &encode(self)].concat()
    }

    fn matches(&self, authority: &Authority) -> bool {
        self.group == authority.group && self.hub == authority.hub && self.succession == authority.succession
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Signed {
    decision: Decision,
    signature: Vec<u8>,
    // Former members receive the signed decision without the names, keys or roles.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    members: BTreeMap<PublicKey, Grant>,
}

impl Signed {
    fn id(&self) -> ContentHash {
        ContentHash(Sha256::digest(&self.signature).into())
    }

    fn verify(&self, pinned: &Authority) -> Result<(), String> {
        let next = &self.decision;
        if !(next.matches(pinned) || next.group == pinned.group && next.succession.follows(pinned, next.hub))
            || next.revision == 0
            || (!self.members.is_empty()
                && (!self.members.get(&next.hub).is_some_and(|grant| grant.kind != MachineKind::Worker)
                    || next.grants != ContentHash(Sha256::digest(encode(&self.members)).into())))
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
    // Only the latest decision on each independent history. One is enough in normal use.
    records: Vec<Signed>,
}

impl Permissions {
    pub fn empty(&self) -> bool {
        self.records.is_empty()
    }

    fn current(&self) -> Option<&Signed> {
        match self.records.as_slice() {
            [record] => Some(record),
            _ => None,
        }
    }

    fn revision(&self) -> u64 {
        self.records.iter().map(|r| r.decision.revision).max().unwrap_or_default()
    }

    pub fn kind(&self, key: PublicKey) -> Option<MachineKind> {
        self.current()?.members.get(&key).map(|grant| grant.kind)
    }

    // Only the explicit review can sign a decision descending from multiple branches.
    // A verified transfer starts a new history so stale edits by a retired hub never win.
    fn ancestors(&self, authority: &Authority) -> Vec<ContentHash> {
        let mut history = Vec::new();
        for held in &self.records {
            if held.decision.matches(authority) {
                history.extend_from_slice(&held.decision.ancestors);
                history.push(held.id());
            }
        }
        if self.records.len() > 1 {
            history.sort_unstable_by_key(|id| id.0);
            history.dedup();
        }
        history
    }

    fn merge(&mut self, authority: &Authority, offered: &Self) -> Result<bool, String> {
        // A batch can contain disagreements from one signer, never a mix of hub terms.
        let Some(first) = offered.records.first() else { return Ok(false) };
        if offered.records.iter().any(|r| r.decision.succession != first.decision.succession) {
            return Err(INVALID.into());
        }
        let mut changed = false;
        for record in &offered.records {
            let next = &record.decision;
            let id = record.id();
            if next.succession.generation() < authority.succession.generation()
                || self.records.iter().any(|r| r.decision.ancestors.contains(&id))
            {
                continue;
            }
            if let Some(held) = self.records.iter_mut().find(|r| r.signature == record.signature) {
                // A copy that came by way of a former member has no member list. The hub's review needs it.
                if held.members.is_empty() && !record.members.is_empty() {
                    record.verify(authority)?;
                    held.members.clone_from(&record.members);
                    changed = true;
                }
                continue;
            }
            record.verify(authority)?;
            self.records.retain(|r| r.decision.succession == next.succession && !next.ancestors.contains(&r.id()));
            self.records.push(record.clone());
            changed = true;
        }
        if changed && self.records.len() > 1 {
            self.records.sort_unstable_by(|a, b| a.signature.cmp(&b.signature));
        }
        Ok(changed)
    }
}

impl Roster {
    pub(super) fn full(&self, key: PublicKey) -> bool {
        matches!(self.permissions.kind(key), Some(MachineKind::Controller | MachineKind::Both))
    }

    pub(super) fn worker(&self, key: PublicKey) -> bool {
        self.permissions.kind(key) == Some(MachineKind::Worker)
    }

    pub(super) fn reviewed(&self) -> bool {
        self.permissions.current().is_some()
    }

    // A restored backup, or a snapshot from one, can lack the entry of a machine that has left.
    // The signed decisions still name it, and it still needs their proof.
    pub(super) fn exchanges_with(&self, key: PublicKey) -> bool {
        let left = || self.permissions.records.iter().any(|r| r.decision.removed.contains(&key_hash(&key)));
        self.enabled(key) || self.of(&key).is_some_and(|m| m.entry.removed) || (!self.is_member(&key) && left())
    }

    pub(super) fn permissions_for(&self, key: PublicKey) -> Permissions {
        let mut offer = self.permissions.clone();
        for record in &mut offer.records {
            if !self.enabled(key) || !record.members.contains_key(&key) {
                record.members.clear();
            }
        }
        offer
    }

    // Everyone a held decision admitted or removed who is no longer a member, so that the
    // list survives a hub whose own file never knew them.
    fn removals(&self, members: &BTreeMap<PublicKey, Grant>) -> Vec<ContentHash> {
        let held = self.permissions.records.iter();
        let named = held.flat_map(|r| r.decision.removed.iter().copied().chain(r.members.keys().map(key_hash)));
        let mut removed: Vec<_> = named.chain(self.entries().filter(|e| e.removed).map(|e| key_hash(&e.key))).collect();
        let active: Vec<_> = members.keys().map(key_hash).collect();
        removed.retain(|id| !active.contains(id));
        removed.sort_unstable_by_key(|id| id.0);
        removed.dedup();
        removed
    }

    fn grants(&self) -> BTreeMap<PublicKey, Grant> {
        self.entries().filter(|e| !e.removed).map(|e| (e.key, Grant { name: e.name.clone(), kind: e.kind() })).collect()
    }

    pub(super) fn check_grants(&self) -> Result<(), String> {
        let authority = self.authority.as_ref().ok_or(INVALID)?;
        let signed = self.permissions.current().ok_or(UPGRADE)?;
        signed.verify(authority)?;
        if !signed.decision.matches(authority) || signed.members != self.grants() {
            return Err(INVALID.into());
        }
        Ok(())
    }

    // A relayed decision never supplies another member's addresses, preferences or project data.
    pub(super) fn apply_permissions(&mut self, own: PublicKey, offered: &Permissions) -> Result<(), String> {
        let authority = self.authority.as_ref().ok_or(INVALID)?;
        let mut permissions = self.permissions.clone();
        if !permissions.merge(authority, offered)? {
            return Ok(());
        }
        let next = &permissions.records[0].decision;
        let authority = self.authority.as_mut().ok_or(INVALID)?;
        if !next.matches(authority) {
            authority.hub = next.hub;
            authority.succession = next.succession.clone();
            // Settings revisions from the previous hub cannot order the successor's snapshots.
            authority.revision = 0;
        }
        let Some(record) = permissions.current() else {
            self.permissions = permissions;
            return Ok(());
        };
        if next.removed.contains(&key_hash(&own)) {
            self.reset_members();
            return Ok(());
        }
        // Redacting an active member's grant must never count as proof of removal.
        if !record.members.contains_key(&own) {
            return Err(INVALID.into());
        }
        for key in self.member_keys() {
            if !record.members.contains_key(&key) {
                self.withdraw(key);
            }
        }
        for (&key, grant) in &record.members {
            if key != own && !self.is_member(&key) {
                self.join(key, MemberName::Found(grant.name.clone()), None)?;
            }
            self.entry_mut(key).name.clone_from(&grant.name);
            self.is_kind(key, grant.kind);
        }
        self.permissions = permissions;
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
        if roster.permissions.current().is_some_and(|held| held.decision.matches(authority) && held.members == members)
        {
            return Ok(());
        }
        if self.verifier(&authority.group)? != authority.succession.verifier {
            return Err(INVALID.into());
        }
        let revision = roster.permissions.revision().checked_add(1).ok_or("Group permissions revision exhausted.")?;
        let (group, succession) = (authority.group, authority.succession.clone());
        let ancestors = roster.permissions.ancestors(authority);
        let grants = ContentHash(Sha256::digest(encode(&members)).into());
        let removed = roster.removals(&members);
        let decision = Decision { group, hub: own, succession, revision, ancestors, grants, removed };
        let signature = self.signer(&decision.group)?.sign(&decision.message()).as_ref().to_vec();
        roster.permissions = Permissions { records: vec![Signed { decision, signature, members }] };
        roster.awaiting = roster.member_keys().into_iter().collect();
        Ok(())
    }

    fn synchronize(&self, peer: PublicKey, offered: &Permissions) -> Result<Roster, String> {
        let own = self.key()?.public();
        let current = self.roster()?;
        if !current.exchanges_with(peer) {
            return Err(NOT_A_MEMBER.into());
        }
        if &current.permissions == offered {
            return Ok(current);
        }
        let saved = self.rewrite(|roster| {
            if !roster.exchanges_with(peer) {
                return Err(NOT_A_MEMBER.into());
            }
            roster.apply_permissions(own, offered)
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
        if !roster.exchanges_with(peer) {
            return Err(io::Error::other(NOT_A_MEMBER));
        }
        let offered = roster.permissions_for(peer);
        send(stream, transport, &offered).await?;
        let reply = receive::<Permissions>(stream, transport).await?.ok_or_else(|| io::Error::other(UPGRADE))?;
        self.confirm_protocol(peer);
        let saved = self.synchronize(peer, &reply).map_err(io::Error::other)?;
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
        let saved = self.synchronize(peer, &offered).map_err(io::Error::other)?;
        let permissions = saved.permissions_for(peer);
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
        status.conflict = r.permissions.records.len() > 1;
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
