//! The hub sees a stamp per selection, including confirmed deletions. All supporting
//! documents have the same audience, so one stamp covers them without naming them.

use super::{Listing, Profile, PublicKey, Report, Reports, Roster, Round, Selection, lock};
use std::collections::BTreeMap;

pub(super) fn selection(unit: &str) -> &str {
    if unit.starts_with("docs/") { "docs" } else { unit }
}

impl Profile {
    fn uncovered(&self, other: &Self, hub: Option<&Self>) -> Selection {
        self.stamps
            .keys()
            .chain(other.stamps.keys())
            .filter(|unit| {
                self.permits(unit)
                    && other.permits(unit)
                    && hub.is_none_or(|p| !p.ready || !p.permits(unit))
                    && self.stamps.get(*unit) != other.stamps.get(*unit)
            })
            .cloned()
            .collect()
    }
}

impl Report {
    fn advertised(&self, sender: &Profile, connected: Option<u64>) -> bool {
        self.connected == connected
            && self.profile.as_ref().is_some_and(|p| {
                p.ready && p.stamps == sender.stamps && p.plan == sender.plan && p.instructions == sender.instructions
            })
    }
}

impl Reports {
    // A member turning sharing off must withdraw its last offer even from an opted-out hub.
    pub(in crate::machines) fn participating(&self, peer: PublicKey) -> bool {
        lock(&self.0).get(&peer).is_some_and(|report| report.profile.is_some())
    }

    pub(super) fn take_directory(&self, roster: &Roster, hub: PublicKey, directory: BTreeMap<PublicKey, Listing>) {
        let mut reports = lock(&self.0);
        reports.retain(|key, report| *key == hub || report.profile.is_some());
        for (key, listing) in directory {
            if key != hub && roster.enabled(key) {
                reports.insert(key, Report { listing, ..Report::default() });
            }
        }
    }

    pub(super) fn record(
        &self,
        roster: &Roster,
        peer: PublicKey,
        mut profile: Option<Profile>,
        hub: bool,
        initial: bool,
        round: &mut Round,
    ) {
        let mut reports = lock(&self.0);
        let connected = roster.of(&peer).and_then(|m| m.here.as_ref()?.last_connected);
        if let Some(sender) = profile.as_ref().filter(|p| hub && p.ready) {
            for (key, report) in &*reports {
                let Some(other) = report.profile.as_ref().filter(|p| p.ready) else { continue };
                if *key == peer || !roster.enabled(*key) {
                    continue;
                }
                let units = sender.uncovered(other, round.packet.profile.as_ref());
                if !units.is_empty() {
                    round.packet.routes.insert(*key, units);
                }
            }
            // A listener may have to wake a member that can only dial out. A blocked
            // transfer must not keep waking the same pair until something changes.
            if !round.packet.routes.is_empty()
                && roster.of(&peer).is_some_and(|m| !m.entry.dialed_at().is_empty())
                && reports.get(&peer).is_none_or(|last| !last.advertised(sender, connected))
            {
                round.changed = true;
            }
        }
        let mut listing = profile
            .as_mut()
            .map(|p| Listing {
                plan: Some(p.plan.clone()),
                available: std::mem::take(&mut p.available),
                pending: p.pending || !p.ready || !round.packet.changes.is_empty(),
                conflict: p.conflict,
                offline: false,
            })
            .unwrap_or_default();
        if hub && roster.members().any(|(entry, _)| entry.key != peer) {
            // The opening report describes the member independently of batches in flight.
            let previous = reports.remove(&peer).map(|r| r.listing);
            if initial {
                round.changed |= previous.as_ref() != Some(&listing);
                round.packet.directory = Some(
                    reports
                        .iter()
                        .filter(|(key, _)| roster.enabled(**key))
                        .map(|(key, report)| (*key, report.listing.clone()))
                        .collect(),
                );
            } else if let Some(previous) = previous {
                listing = previous;
            }
        }
        reports.insert(peer, Report { profile, listing, connected });
    }
}
