//! Only live, authenticated links carry observations. Each link owns its last snapshot, so closing it withdraws
//! everything learned through it. The path back to each observer prevents a cycle from keeping a departed machine
//! online. Local names and switches never cross a link.

use super::noise::PublicKey;
use super::roster::Roster;
use lithium_protocol::machines::{LINK_PAYLOAD, Member};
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
    reports: BTreeMap<PublicKey, Report>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Report {
    /// Intermediaries between the sender and the observer. Empty for a direct neighbor.
    via: Vec<PublicKey>,
    direct: BTreeSet<PublicKey>,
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

    /// Keep one account per observer, preferring the shortest path. The roster's members exclude this machine,
    /// so a report that has already been here cannot come back through another link.
    pub fn snapshot(&self, roster: &Roster) -> Snapshot {
        let mut view = Snapshot::default();
        let known = |key: &PublicKey| roster.is_member(key);
        for (peer, latest) in self.open.values() {
            if !known(peer) {
                continue;
            }
            view.direct.insert(*peer);
            if !roster.full(*peer) {
                continue;
            }
            let Some(latest) = latest else { continue };
            view.reports.insert(
                *peer,
                Report { via: Vec::new(), direct: latest.direct.iter().copied().filter(known).collect() },
            );
            for (observer, report) in &latest.reports {
                if !known(observer) || !report.via.iter().all(known) {
                    continue;
                }
                let via = std::iter::once(*peer).chain(report.via.iter().copied()).collect::<Vec<_>>();
                if view.reports.get(observer).is_some_and(|held| (held.via.len(), &held.via) <= (via.len(), &via)) {
                    continue;
                }
                let direct = report.direct.iter().copied().filter(known).collect();
                view.reports.insert(*observer, Report { via, direct });
            }
        }
        view
    }
}

impl Snapshot {
    /// A large group can fit in a roster frame while all its links together cannot. Withdraw indirect
    /// observations before exceeding the frame limit, without interrupting the thread carried by the link.
    pub fn message(&self) -> Vec<u8> {
        let full = lithium_protocol::encode(self);
        if full.len() < LINK_PAYLOAD {
            return full;
        }
        let direct = lithium_protocol::encode(&Self { direct: self.direct.clone(), reports: BTreeMap::new() });
        if direct.len() < LINK_PAYLOAD { direct } else { lithium_protocol::encode(&Self::default()) }
    }

    pub fn members(&self, roster: &Roster) -> Vec<Member> {
        let mut members = Vec::new();
        for (entry, local) in roster.members() {
            let key = &entry.key;
            let connected = self.direct.contains(key);
            let addresses = entry.dialed_at();
            let mut other_links = Vec::new();
            let mut complete = true;
            for (other, here) in roster.members().filter(|(other, _)| other.key != *key) {
                let reported = self.reports.get(&other.key);
                if reported.is_some_and(|report| report.direct.contains(key))
                    || self.reports.get(key).is_some_and(|report| report.direct.contains(&other.key))
                {
                    other_links.push(here.name.clone());
                }
                // A missing witness matters only if a link between these two machines is possible.
                if reported.is_none() && (!addresses.is_empty() || !other.dialed_at().is_empty()) {
                    complete = false;
                }
            }
            members.push(Member {
                name: local.name.clone(),
                addresses,
                kind: entry.kind(),
                off: local.off,
                connected,
                other_links: (complete || connected || !other_links.is_empty()).then_some(other_links),
                last_connected: local.last_connected,
            });
        }
        members
    }
}
