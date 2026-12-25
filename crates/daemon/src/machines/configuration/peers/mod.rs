//! The hub matches participating members by their selections and revision clocks. Only
//! selected recipients exchange inventories and the versions missing at the other end.
//! All rounds recheck membership, the effective kind, the user's selection and the live files.

mod files;
mod record;
mod removal;
mod resolve;
pub(super) use removal::Removal;
mod watch;

use super::{Configuration, Machines, PublicKey, Roster, Settings, lock, source};
use crate::machines::library::{Change, INSTRUCTIONS, Packet, Profile, SKILL, Version};
use crate::machines::{files::read_key, noise};
use crate::thread::ListChange;
use lithium_protocol::configuration::{AgentFolder, LibraryItem, PeerPlan, PeerUpdates};
use lithium_protocol::encode;
use lithium_protocol::machines::MachineKind;
use record::Record;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn selection(unit: &str) -> &str {
    if unit.starts_with("docs/") { "docs" } else { unit }
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Approval {
    library: String,
    pub(super) plan: PeerPlan,
}

impl Settings {
    pub(super) fn includes_skill(&self, name: &str) -> bool {
        self.peers.as_ref().is_none_or(|approval| approval.plan.skills.includes(name))
    }

    pub(super) fn approved_library(&self) -> io::Result<(&Path, &str)> {
        let root = self.source.as_deref().ok_or_else(|| io::Error::other("Choose a library."))?;
        let approval = self.peers.as_ref().ok_or_else(|| io::Error::other("Approve peer updates."))?;
        if files::library_id(root)? != approval.library {
            return Err(io::Error::other(
                "Library replaced. Stop peer updates and review the new folder before restarting.",
            ));
        }
        Ok((root, &approval.library))
    }

    pub(super) fn approve_peers(
        &self,
        folder: &str,
        instructions: &Option<String>,
        plan: PeerPlan,
        home: &Path,
    ) -> io::Result<Approval> {
        if self.source.as_deref() != Some(Path::new(folder)) || &self.instructions != instructions {
            return Err(io::Error::other("The library changed. Refresh and review it again."));
        }
        let path = source::resolve(folder, home)?;
        if path != Path::new(folder) {
            return Err(io::Error::other("Choose the library folder again."));
        }
        let folder = source::inspect(&path, home)?;
        if let Some(name) = instructions
            && !folder.documents.contains(name)
            && (self.approved_library().is_err()
                || !path.join(name).symlink_metadata().is_err_and(|e| e.kind() == io::ErrorKind::NotFound))
        {
            return Err(io::Error::other("Select a global file from the library."));
        }
        Ok(Approval { library: files::library_id(&path)?, plan })
    }
}

#[derive(Default)]
struct Round {
    packet: Packet,
    issues: Vec<String>,
    conflicts: Vec<String>,
    items: Vec<LibraryItem>,
    selected: Option<resolve::Dispute>,
    changed: bool,
    size: usize,
}

impl Round {
    fn report_aliases(
        &mut self,
        profile: &mut Profile,
        prefix: &str,
        pairs: BTreeMap<PathBuf, PathBuf>,
    ) -> BTreeSet<PathBuf> {
        let mut blocked = BTreeSet::new();
        for (a, b) in pairs {
            profile.conflict = true;
            self.issues.push(format!(
                "Conflict · {prefix}{} and {prefix}{} share a name on this volume.",
                a.display(),
                b.display()
            ));
            blocked.extend([a, b]);
        }
        blocked
    }

    // Stay below the encrypted exchange's 32 MiB frame limit, including JSON and the inventory.
    fn offer(&mut self, unit: &str, record: &Record, editor: bool, profile: &mut Profile, remote: &Packet) {
        let versions = record.versions(editor);
        let selection = selection(unit);
        if !versions.is_empty() && remote.direct.is_empty() {
            let stamp = Version::stamp(&versions, profile.stamps.get(selection));
            profile.stamps.insert(selection.to_owned(), stamp);
        }
        let Some(inventory) = self.packet.inventory.as_mut() else { return };
        if remote.profile.as_ref().is_none_or(|p| !p.permits(unit))
            || !remote.direct.is_empty() && !remote.direct.contains(selection)
        {
            return;
        }
        for version in versions {
            inventory.entry(unit.to_owned()).or_default().push(version.revision.clone());
            if !record.incomplete()
                && !remote.blocked.contains(unit)
                && let Some(other) = &remote.inventory
                && other.get(unit).is_none_or(|known| !known.iter().any(|r| r.covers(&version.revision)))
            {
                let size = encode(version).len();
                if self.size + size <= 25 * 1024 * 1024 {
                    self.size += size;
                    self.packet.changes.push(Change { unit: unit.to_owned(), version: version.clone() });
                }
            }
        }
    }
}

impl Configuration {
    pub(super) fn peer_updates(
        &self,
        settings: &Settings,
        roster: &Roster,
        machines: &Machines,
        folder: Option<&AgentFolder>,
    ) -> Option<Box<PeerUpdates>> {
        folder?;
        let round = self.round(settings, machines, roster, Packet::default(), None);
        let status = match &round.packet.profile {
            None => "Off",
            Some(p) if p.conflict => "Conflict",
            Some(p) if p.pending => "Pending",
            Some(_) => "Current",
        };
        Some(Box::new(PeerUpdates {
            plan: settings.peers.as_ref().map(|approval| approval.plan.clone()),
            worker: machines.standing().kind == MachineKind::Worker,
            status: status.to_owned(),
            issues: round.issues,
            conflicts: round.conflicts,
            items: round.items,
            machines: self.peer_status.members(roster, &settings.peer_plans),
        }))
    }

    fn round(
        &self,
        settings: &Settings,
        machines: &Machines,
        roster: &Roster,
        mut remote: Packet,
        review: Option<&str>,
    ) -> Round {
        let Some(approval) = &settings.peers else { return Round::default() };
        let mut plan = approval.plan.clone();
        plan.receive_only |= machines.standing().kind == MachineKind::Worker;
        let mut profile = Profile {
            plan,
            instructions: settings.instructions.is_some(),
            available: vec![],
            stamps: BTreeMap::new(),
            pending: false,
            conflict: false,
            ready: true,
        };
        let mut result =
            self.reconcile(settings, machines, roster, &mut remote, &mut profile, review).unwrap_or_else(|e| {
                profile.ready = false;
                profile.pending = true;
                Round { issues: vec![format!("Pending · {e}")], ..Round::default() }
            });
        result.packet.profile = Some(profile);
        result.packet.direct = remote.direct;
        result
    }

    fn reconcile(
        &self,
        settings: &Settings,
        machines: &Machines,
        roster: &Roster,
        remote: &mut Packet,
        profile: &mut Profile,
        review: Option<&str>,
    ) -> io::Result<Round> {
        let mut result = Round::default();
        let editor = !profile.plan.receive_only;
        let key = read_key(&machines.directory)?.ok_or_else(|| io::Error::other("Missing pairing identity."))?.public();
        let (root, library) = settings.approved_library()?;
        let archive = self.file.with_file_name("library-peers").join(library);
        let paths = source::NativePaths::at(root)?;
        let local = settings.units(root, self.home.path())?;
        let mut units = local.clone();
        let mut records = Record::load(&archive)?;
        for name in records.keys() {
            if settings.permits(name) {
                units.insert(name.clone());
            }
        }
        let mut offered = BTreeMap::<String, Vec<Version>>::new();
        if remote.ready() {
            result.packet.inventory = Some(BTreeMap::new());
            for change in std::mem::take(&mut remote.changes) {
                if settings.permits(&change.unit) {
                    if !change.version.package.deleted() {
                        change.version.package.check(change.unit.starts_with(SKILL))?;
                    }
                    if change.version.revision.digest != change.version.package.digest() {
                        return Err(io::Error::other("The library transfer could not be verified."));
                    }
                    units.insert(change.unit.clone());
                    offered.entry(change.unit).or_default().push(change.version);
                }
            }
        }
        // A recipient's report can acknowledge local versions. It cannot reserve names on this volume.
        if remote.profile.as_ref().is_some_and(|p| p.plan.receive_only)
            && offered.is_empty()
            && let Some(inventory) = &mut remote.inventory
        {
            inventory.retain(|unit, _| units.contains(unit));
        }
        // Include the whole announced inventory even if the versions span several batches.
        let advertised = remote.inventory.iter().flat_map(|m| m.keys()).filter(|name| settings.permits(name));
        let names = units.iter().chain(advertised).flat_map(|u| Path::new(settings.local_name(u)).ancestors());
        let aliases = result.report_aliases(profile, "", paths.aliases(names));
        for unit in units.into_iter().filter(|unit| settings.permits(unit)) {
            let name = settings.local_name(&unit);
            let ambiguous = Path::new(name).ancestors().any(|p| aliases.contains(p));
            let mut record = match records.remove(name) {
                Some(record) => record,
                None => Record::new(name.to_owned())?,
            };
            let known = remote.inventory.as_ref().and_then(|i| i.get(&unit)).map(Vec::as_slice).unwrap_or_default();
            // Only the spelling actually listed on disk can supply a local edit. Keep
            // a colliding peer version under its own name in the private archive.
            let read = if ambiguous && !local.contains(&unit) {
                Ok(None)
            } else {
                files::read(root, name, unit.starts_with(SKILL))
            };
            let working = match read {
                Ok(copy) => copy,
                Err(error) => {
                    // Retain the peer version privately so the obstruction stays visible
                    // on refresh and restart, even if no local skill was discovered.
                    if record.receive(known, offered.remove(&unit).unwrap_or_default()) {
                        record.save(&archive)?;
                        result.changed = true;
                    }
                    if error.kind() == io::ErrorKind::AlreadyExists {
                        profile.conflict = true;
                    } else {
                        profile.pending = true;
                    }
                    result.issues.push(format!("{name} · {error}"));
                    // A retry must wait for a filesystem change, not spin on this exchange.
                    if remote.profile.as_ref().is_some_and(|p| p.permits(&unit)) {
                        result.packet.blocked.insert(unit.clone());
                    }
                    result.offer(&unit, &record, false, profile, remote);
                    continue;
                }
            };
            let held = working.as_ref().is_some_and(|w| {
                if w.external.is_empty() {
                    return false;
                }
                profile.pending = true;
                let versions = record.versions(editor);
                // Once a deletion replaces the old version there is no file list
                // left to match. Keep the protected package paused across refreshes.
                let deleting = !versions.is_empty() && versions.iter().all(|v| v.package.deleted());
                let replaces = versions.iter().any(|v| w.hides(&v.package, &paths));
                let reason = if deleting {
                    "Deletion paused. This skill contains external links"
                } else if replaces {
                    "Update paused. A shared file became an external link"
                } else {
                    "External links excluded"
                };
                result.issues.push(format!("{name} · {reason} · {}", w.external.join(", ")));
                deleting || replaces
            });
            let placeholder = unit == INSTRUCTIONS
                && settings.blank_instructions
                && !record.has_local_history()
                && working.as_ref().is_some_and(|w| w.package.blank());
            let edited = editor && !held && !placeholder && working.as_ref().is_some_and(|w| record.observe(w, key));
            let learned = record.receive(known, offered.remove(&unit).unwrap_or_default());
            if learned || edited {
                record.save(&archive)?;
                result.changed |= learned;
            }
            let package_conflict = record
                .versions(editor)
                .iter()
                .map(|v| paths.aliases(v.package.names()))
                .find(|pairs| !pairs.is_empty());
            let eligible = !ambiguous && !held && package_conflict.is_none() && !record.incomplete();
            if let Some(pairs) = package_conflict {
                result.report_aliases(profile, &format!("{name}/"), pairs);
            } else if !held && !ambiguous {
                match record.reconcile(root, working.as_ref(), placeholder, editor) {
                    Ok(true) => {
                        record.save(&archive)?;
                        result.changed = true;
                    }
                    Ok(false) => {}
                    Err(error) => {
                        profile.pending = true;
                        result.issues.push(format!("{name} · {error}"));
                    }
                }
            }
            if editor && record.unpublished() && remote.profile.as_ref().is_none_or(|p| p.permits(&unit)) {
                profile.pending = true;
            }
            // Only a confirmed deletion may publish a draft when the working files are gone.
            let offer_edits = editor && !held && (working.is_some() || record.deleting());
            if let Some(skill) = unit.strip_prefix(SKILL)
                && record.versions(offer_edits).iter().any(|version| !version.package.deleted())
            {
                profile.available.push(skill.to_owned());
            }
            result.offer(&unit, &record, offer_edits, profile, remote);
            if record.conflict(editor) {
                let authors: Vec<_> =
                    record.versions(editor).iter().map(|v| resolve::author(roster, key, v.revision.author)).collect();
                profile.conflict = true;
                result.issues.push(format!("Conflict · {name} · {}", authors.join(", ")));
                if eligible {
                    if review == Some(&unit) {
                        result.selected = Some(resolve::Dispute { record, working, key, editor });
                    }
                    result.conflicts.push(unit);
                }
            } else if eligible
                && remote.profile.is_none()
                && let Some(item) = record.item(&unit, root, library, working.as_ref(), editor)
            {
                if review == Some(&unit) {
                    result.selected = Some(resolve::Dispute { record, working, key, editor });
                }
                result.items.push(item);
            }
        }
        Ok(result)
    }
}

impl Machines {
    pub(in crate::machines::configuration) fn peer_round(
        &self,
        config: &Configuration,
        roster: &Roster,
        peer: PublicKey,
        contact: bool,
        mut remote: Option<Packet>,
    ) -> io::Result<(Packet, bool)> {
        let _guard = lock(&config.writing);
        let mut settings = config.read()?;
        if let Some(plan) = roster.distribution() {
            // The hub may route between participants without taking any files itself.
            // A previous opt-in on either end must never bypass the group switch.
            if roster.hub() != Some(peer) && !plan.enabled.contains(&peer.member_id()) {
                config.peer_status.disabled(peer);
                return Ok(Default::default());
            }
            if !settings.following || roster.participation(self)?.is_none() {
                settings.peers = None;
            }
        }
        if roster.hub() == Some(peer)
            && let Some(directory) = remote.as_mut().and_then(|r| r.directory.take())
        {
            config.peer_status.take_directory(roster, peer, directory);
        }
        let initial = remote.as_ref().is_some_and(|r| r.inventory.is_none());
        let report = remote.as_ref().map(|r| r.profile.clone());
        let mut round = config.round(&settings, self, roster, remote.unwrap_or_default(), None);
        if roster.hub() != Some(peer)
            && let Some(profile) = &mut round.packet.profile
        {
            profile.stamps.clear();
        }
        if let Some(profile) = report {
            let plan = profile.as_ref().map(|p| &p.plan);
            if roster.full(peer) && settings.peers.is_some() && settings.peer_plans.get(&peer) != plan {
                if let Some(plan) = plan {
                    settings.peer_plans.insert(peer, plan.clone());
                } else {
                    settings.peer_plans.remove(&peer);
                }
                config.save(settings)?;
            }
            let hub = contact && roster.hub() != Some(peer);
            round.changed |= config.peer_status.record(roster, peer, profile, hub, initial, &mut round.packet);
        }
        Ok((round.packet, round.changed))
    }
}
