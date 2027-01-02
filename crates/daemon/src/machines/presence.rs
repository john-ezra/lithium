//! Direct links are local facts. The hub reports its own neighbors once, on the subscription
//! that owns the report, so no chain of observations can keep a departed member online.

use super::noise::PublicKey;
use super::roster::Roster;
use super::{Machines, lock};
use lithium_protocol::machines::{Member, PairingRequest};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub(super) struct Links {
    next: u64,
    open: BTreeMap<u64, (PublicKey, Option<Snapshot>)>,
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Snapshot {
    direct: BTreeSet<PublicKey>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) pairing_requests: Vec<PairingRequest>,
    // Older subscribers require this empty map. Never accept secondhand reports.
    #[serde(skip_deserializing)]
    reports: BTreeMap<PublicKey, ()>,
}

impl Links {
    /// The first link to a member starts its connected time. Multiple interfaces can hold independent links.
    pub fn open(&mut self, peer: PublicKey) -> (u64, bool) {
        let first = !self.open.values().any(|(key, _)| *key == peer);
        self.next += 1;
        self.open.insert(self.next, (peer, None));
        (self.next, first)
    }

    /// Only the last link ends the member's presence.
    pub fn close(&mut self, id: u64) -> Option<PublicKey> {
        let (peer, _) = self.open.remove(&id)?;
        self.open.values().all(|(key, _)| *key != peer).then_some(peer)
    }

    pub fn heard(&mut self, id: u64, snapshot: Snapshot) {
        if let Some((_, latest)) = self.open.get_mut(&id) {
            *latest = Some(snapshot);
        }
    }

    pub fn snapshot(&self, roster: &Roster) -> Snapshot {
        let direct = self.open.values().map(|(key, _)| *key).filter(|key| roster.is_member(key)).collect();
        Snapshot { direct, ..Snapshot::default() }
    }

    pub(super) fn hub_requests(&self, hub: PublicKey) -> Vec<PairingRequest> {
        let now = super::since_epoch(std::time::SystemTime::now());
        self.open
            .values()
            .find_map(|(peer, report)| (*peer == hub).then_some(&report.as_ref()?.pairing_requests))
            .into_iter()
            .flatten()
            .filter(|request| request.expires > now)
            .cloned()
            .collect()
    }

    pub fn members(&self, roster: &Roster) -> Vec<Member> {
        let here = self.snapshot(roster);
        let hub = roster.hub().and_then(|key| roster.of(&key)?.here.as_ref().map(|local| (key, &local.name)));
        let report = hub.and_then(|(key, name)| {
            self.open.values().find_map(|(peer, seen)| (*peer == key).then_some((name, seen.as_ref()?)))
        });
        roster
            .members()
            .map(|(entry, local)| {
                let connected = here.direct.contains(&entry.key);
                let other_links = match report {
                    Some((name, seen)) if seen.direct.contains(&entry.key) => Some(vec![name.clone()]),
                    _ if connected || hub.is_none_or(|(key, _)| key == entry.key) || report.is_some() => {
                        Some(Vec::new())
                    }
                    _ => None,
                };
                Member {
                    name: local.name.clone(),
                    addresses: entry.dialed_at(),
                    access: entry.access,
                    off: local.off,
                    connected,
                    other_links,
                    last_connected: local.last_connected,
                }
            })
            .collect()
    }
}

impl Machines {
    /// Wake a parent waiting on a task as soon as its owner comes back, even
    /// when retry delays have grown to several minutes. Unrelated changes and
    /// a machine that is visible but unreachable must not force repeated dials.
    pub(crate) async fn reconnected(&self, name: &str) {
        let mut changes = self.follow();
        let Some(key) = self.roster().ok().and_then(|roster| roster.member(name).map(|(entry, _)| entry.key)) else {
            return;
        };
        // A work connection can be restored while a hub subscription reports
        // the owner online throughout. Observe that connection independently.
        let mut work = self.work.follow(key);
        let online = || {
            let roster = self.roster().ok()?;
            roster.member(name).filter(|(entry, _)| entry.key == key)?;
            let hub = roster.hub()?;
            let seen = lock(&self.seen);
            Some(seen.open.values().any(|(peer, report)| {
                *peer == key || (*peer == hub && report.as_ref().is_some_and(|r| r.direct.contains(&key)))
            }))
        };
        let mut previous = online();
        loop {
            tokio::select! {
                _ = work.changed() => return,
                changed = changes.changed() => if changed.is_err() { return; },
            }
            let current = online();
            if current.is_none() || (current == Some(true) && previous != current) {
                return;
            }
            previous = current;
        }
    }
}
