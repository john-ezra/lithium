use super::{Packet, Profile, PublicKey, Roster, lock};
use lithium_protocol::configuration::{LibraryMember, PeerPlan};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::Instant;

#[derive(Default)]
pub(in crate::machines) struct Reports(Mutex<BTreeMap<PublicKey, Listing>>);

// Discovery is visible before opting in. A listing carries no files, revisions or routing authority.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub(in crate::machines) struct Listing {
    pub(super) plan: Option<PeerPlan>,
    pub(super) available: Vec<String>,
    offline: bool,
    #[serde(skip)]
    lost: Option<Instant>,
    pending: bool,
    conflict: bool,
}

impl Reports {
    pub(in crate::machines) fn clear(&self) {
        lock(&self.0).clear();
    }

    pub(in crate::machines) fn offline(&self, peer: PublicKey) {
        let mut reports = lock(&self.0);
        let listing = reports.entry(peer).or_default();
        (listing.offline, listing.lost) = (true, Some(Instant::now()));
    }

    pub(in crate::machines) fn disabled(&self, peer: PublicKey) {
        lock(&self.0).insert(peer, Listing::default());
    }

    pub(in crate::machines) fn forget(&self, peer: PublicKey) {
        lock(&self.0).remove(&peer);
    }

    #[cfg_attr(windows, expect(dead_code, reason = "only the library engine uses it, which Windows lacks yet"))]
    pub(in crate::machines) fn members(
        &self,
        roster: &Roster,
        peer_plans: &BTreeMap<PublicKey, PeerPlan>,
    ) -> Vec<LibraryMember> {
        let reports = lock(&self.0);
        roster
            .members()
            .map(|(entry, local)| {
                let listing = reports.get(&entry.key);
                let status = match listing {
                    _ if local.off => "Offline",
                    Some(l) if l.offline => "Offline",
                    None => "Pending",
                    Some(l) if l.plan.is_none() => "Off",
                    Some(l) if l.conflict => "Conflict",
                    Some(l) if l.pending => "Pending",
                    Some(_) => "Current",
                };
                LibraryMember {
                    name: local.name.clone(),
                    status: status.into(),
                    plan: match listing {
                        None | Some(Listing { offline: true, plan: None, .. }) => peer_plans.get(&entry.key).cloned(),
                        Some(l) => l.plan.clone(),
                    },
                    available: listing.map(|l| l.available.clone()).unwrap_or_default(),
                }
            })
            .collect()
    }

    pub(in crate::machines) fn participating(&self, peer: PublicKey) -> bool {
        lock(&self.0).get(&peer).is_some_and(|listing| listing.plan.is_some())
    }

    pub(super) fn take_directory(&self, roster: &Roster, hub: PublicKey, directory: BTreeMap<PublicKey, Listing>) {
        let mut reports = lock(&self.0);
        reports.retain(|key, _| *key == hub);
        reports.extend(directory.into_iter().filter(|(key, _)| *key != hub && roster.enabled(*key)));
    }

    /// Only opening reports describe a member independently of batches in flight. One that came over a connection
    /// `opened` before the member was lost tells what it holds, but not that it is back.
    pub(super) fn record(
        &self,
        roster: &Roster,
        peer: PublicKey,
        opened: Instant,
        mut listing: Listing,
        initial: bool,
        packet: &mut Packet,
    ) -> bool {
        let mut reports = lock(&self.0);
        let publish = roster.hub() != Some(peer) && roster.members().any(|(entry, _)| entry.key != peer);
        if publish && !initial {
            return false;
        }
        if let Some(lost) = reports.get(&peer).and_then(|last| last.lost).filter(|lost| *lost >= opened) {
            (listing.offline, listing.lost) = (true, Some(lost));
        }
        let changed = publish && reports.get(&peer) != Some(&listing);
        if publish {
            packet.directory = Some(
                reports
                    .iter()
                    .filter(|(key, _)| **key != peer && roster.enabled(**key))
                    .map(|(key, listing)| (*key, listing.clone()))
                    .collect(),
            );
        }
        reports.insert(peer, listing);
        changed
    }
}

impl From<Option<&Profile>> for Listing {
    fn from(profile: Option<&Profile>) -> Self {
        profile
            .map(|p| Self {
                plan: Some(p.plan.clone()),
                available: p.available.clone(),
                pending: p.pending || !p.ready,
                conflict: p.conflict,
                offline: false,
                lost: None,
            })
            .unwrap_or_default()
    }
}
