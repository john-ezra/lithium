//! An archive is scoped to the group. A new or recovered group must never
//! inherit another group's files just because the same machine is its hub.

use super::{
    Change, Listing, Machines, Offer, Packet, Partner, Profile, PublicKey, Publication, Record, Revision, Roster,
    SKILL, Version, lock, package, publication_directory,
};
use crate::machines::{
    files,
    hub::{Operation, Outcome},
    said,
};
use lithium_protocol::encode;
use std::collections::BTreeMap;
use std::io;
use std::net::SocketAddr;
use std::path::PathBuf;

// Leave room in the 32 MiB encrypted exchange for JSON and the inventory.
const BATCH: usize = 25 * 1024 * 1024;

pub(in crate::machines) struct Archive {
    path: PathBuf,
    records: BTreeMap<String, Record>,
    pub(super) changed: bool,
}

impl Packet {
    pub(in crate::machines) fn known(&self, unit: &str) -> &[Revision] {
        self.inventory.as_ref().and_then(|m| m.get(unit)).map(Vec::as_slice).unwrap_or_default()
    }

    pub(in crate::machines) fn take_changes(
        &mut self,
        permits: impl Fn(&str) -> bool,
    ) -> io::Result<BTreeMap<String, Vec<Version>>> {
        let mut changes = BTreeMap::<String, Vec<Version>>::new();
        for change in std::mem::take(&mut self.changes) {
            if !permits(&change.unit) || self.profile.as_ref().is_some_and(|p| !p.permits(&change.unit)) {
                continue;
            }
            if !package::valid_unit(&change.unit) {
                return Err(package::invalid());
            }
            if !change.version.package.deleted() {
                change.version.package.check(change.unit.starts_with(SKILL))?;
            }
            if change.version.revision.digest != change.version.package.digest() {
                return Err(io::Error::other("The library transfer could not be verified."));
            }
            changes.entry(change.unit).or_default().push(change.version);
        }
        Ok(changes)
    }

    pub(in crate::machines) fn offer(
        &mut self,
        unit: &str,
        record: &Record,
        offer: Offer,
        remote: &Packet,
        size: &mut usize,
    ) {
        let Some(inventory) = self.inventory.as_mut() else { return };
        if remote.profile.as_ref().is_none_or(|p| !p.permits(unit)) {
            return;
        }
        for version in record.versions(offer == Offer::Edits) {
            inventory.entry(unit.to_owned()).or_default().push(version.revision.clone());
            if offer != Offer::InventoryOnly
                && !record.incomplete()
                && !remote.blocked.contains(unit)
                && remote.inventory.is_some()
                && !remote.known(unit).iter().any(|r| r.covers(&version.revision))
            {
                let bytes = encode(version).len();
                if *size + bytes <= BATCH {
                    *size += bytes;
                    self.changes.push(Change { unit: unit.to_owned(), version: version.clone() });
                }
            }
        }
    }
}

impl Archive {
    fn path(machines: &Machines, roster: &Roster) -> io::Result<PathBuf> {
        let publication = roster.publication().ok_or_else(|| io::Error::other("Missing group information."))?;
        Ok(machines.directory.join("library").join(publication_directory(publication)))
    }

    pub(super) fn open(machines: &Machines, roster: &Roster) -> io::Result<Self> {
        let path = Self::path(machines, roster)?;
        let records = Record::load(&path)?;
        Ok(Self { path, records, changed: false })
    }

    #[cfg(unix)]
    pub(in crate::machines) fn units(&self) -> impl Iterator<Item = &String> {
        self.records.keys()
    }

    fn accept(&mut self, unit: &str, known: &[Revision], versions: Vec<Version>) -> io::Result<()> {
        if versions.is_empty() {
            return Ok(());
        }
        let record = self.records.entry(unit.to_owned()).or_insert_with(|| Record::shared(unit.to_owned()));
        if record.receive(known, versions) {
            record.save(&self.path)?;
            self.changed = true;
        }
        Ok(())
    }

    pub(super) fn receive(&mut self, remote: &mut Packet) -> io::Result<()> {
        for (unit, versions) in remote.take_changes(|_| true)? {
            self.accept(&unit, remote.known(&unit), versions)?;
        }
        Ok(())
    }

    /// The hub's own selected files participate just like a member's. A draft
    /// is acknowledged only after it is durable in the group archive.
    #[cfg(unix)]
    pub(in crate::machines) fn exchange(&mut self, unit: &str, local: &mut Record, offer: Offer) -> io::Result<bool> {
        if offer != Offer::InventoryOnly && !local.incomplete() {
            let held = self.records.get(unit);
            let versions = local
                .versions(offer == Offer::Edits)
                .into_iter()
                .filter(|v| held.is_none_or(|r| !r.accepted.iter().any(|a| a.revision.covers(&v.revision))))
                .cloned()
                .collect();
            self.accept(unit, &[], versions)?;
        }
        let Some(shared) = self.records.get(unit).filter(|record| !record.incomplete()) else { return Ok(false) };
        let known: Vec<_> = shared.accepted.iter().map(|v| v.revision.clone()).collect();
        let changes = shared
            .accepted
            .iter()
            .filter(|v| !local.accepted.iter().any(|a| a.revision.covers(&v.revision)))
            .cloned()
            .collect();
        Ok(local.receive(&known, changes))
    }

    fn available(&self) -> Vec<String> {
        self.records
            .iter()
            .filter_map(|(unit, record)| {
                let name = unit.strip_prefix(SKILL)?;
                record.accepted.iter().any(|v| !v.package.deleted()).then(|| name.to_owned())
            })
            .collect()
    }

    pub(super) fn reply(&self, local: Option<&Profile>, remote: &Packet) -> Packet {
        let mut listing = Listing::from(local);
        listing.available = self.available();
        let profile = Profile {
            plan: Default::default(),
            instructions: true,
            available: Vec::new(),
            pending: false,
            conflict: false,
            ready: true,
        };
        let mut packet =
            Packet { profile: Some(profile), inventory: remote.ready().then(BTreeMap::new), ..Packet::default() };
        let mut size = 0;
        for (unit, record) in &self.records {
            packet.offer(unit, record, Offer::Accepted, remote, &mut size);
        }
        packet.hub = Some(listing);
        packet
    }
}

impl Machines {
    fn holds_library(&self, roster: &Roster) -> io::Result<bool> {
        Ok(roster.hub().is_some()
            && files::read_key(&self.directory)?.is_some_and(|key| Some(key.public()) == roster.hub()))
    }

    pub(in crate::machines) fn has_shared_library(&self, roster: &Roster) -> bool {
        self.holds_library(roster).unwrap_or(false) && Archive::path(self, roster).is_ok_and(|path| path.is_dir())
    }

    #[cfg(unix)]
    pub(in crate::machines) fn shared_skills(&self, roster: &Roster) -> io::Result<Vec<String>> {
        if !self.holds_library(roster)? {
            return Ok(Vec::new());
        }
        Ok(Archive::open(self, roster)?.available())
    }

    /// Under the roster lock. Applying a local selection or edit cannot depend
    /// on another member being online to trigger a round.
    pub(in crate::machines) fn refresh_hub_library(&self, roster: &Roster) -> io::Result<bool> {
        if roster.moving.is_some() || !self.holds_library(roster)? || !self.configuration.participating() {
            return Ok(false);
        }
        let mut archive = Archive::open(self, roster)?;
        let (_, changed) = self.configuration.library_round(self, roster, None, Partner::Local(&mut archive))?;
        Ok(changed || archive.changed)
    }

    // The roster freeze excludes new publications until the move is committed
    // or released. Include approved edits here even when all members are away.
    fn frozen_library(&self, next: PublicKey) -> Result<(Publication, Archive), String> {
        let _writing = lock(&self.writing);
        let roster = self.roster()?;
        if roster.moving != Some(next)
            || !roster.enabled(next)
            || !self.hub_contact(&roster, next)
            || roster.hub() == Some(next)
        {
            return Err("The hub changed. Resume the move.".into());
        }
        let mut archive = Archive::open(self, &roster).map_err(said)?;
        self.configuration.library_round(self, &roster, None, Partner::Local(&mut archive)).map_err(said)?;
        Ok((roster.publication().ok_or("Missing group information.")?, archive))
    }

    pub(in crate::machines) async fn transfer_library(
        &self,
        next: PublicKey,
        addresses: &[SocketAddr],
    ) -> Result<(), String> {
        let (publication, archive) = self.frozen_library(next)?;
        let send = async |mut packet: Packet| {
            packet.publication = Some(publication);
            let request = Operation::StoreLibrary { packet: Box::new(packet) };
            match self.operation(next, addresses.to_owned(), request).await? {
                Outcome::Ready => Ok(()),
                _ => Err("The replacement hub did not confirm the shared library.".to_owned()),
            }
        };
        let mut packet = Packet::default();
        let mut size = 0;
        for (unit, record) in archive.records {
            // Send the entire set of expected revisions with every part of a
            // conflict, including any still missing when the transfer began.
            let mut known = record.awaiting;
            known.extend(record.accepted.iter().map(|v| v.revision.clone()));
            for version in record.accepted {
                let bytes = encode(&version).len();
                if size + bytes > BATCH && !packet.changes.is_empty() {
                    send(std::mem::take(&mut packet)).await?;
                    size = 0;
                }
                packet.inventory.get_or_insert_default().insert(unit.clone(), known.clone());
                packet.changes.push(Change { unit: unit.clone(), version });
                size += bytes;
            }
        }
        // Even an empty publication needs a successor that understands its number.
        send(packet).await
    }

    pub(in crate::machines) fn store_library(&self, caller: PublicKey, mut packet: Packet) -> Result<(), String> {
        let _writing = lock(&self.writing);
        let roster = self.roster()?;
        if !roster.enabled(caller) || roster.hub() != Some(caller) || roster.publication() != packet.publication {
            return Err("Only the current hub can transfer this group's shared library.".into());
        }
        Archive::open(self, &roster).map_err(said)?.receive(&mut packet).map_err(said)
    }
}
