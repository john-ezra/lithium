//! Each approved folder exchanges its selection with the group archive.
//! On the hub that archive is local. Elsewhere the same revisions travel in batches.

mod files;
mod record;
mod removal;
mod resolve;
pub(super) use removal::Removal;
mod watch;

use super::{Configuration, Machines, PublicKey, Roster, Settings, lock, source};
use crate::machines::library::{
    INSTRUCTIONS, Offer, Packet, Partner, Profile, Publication, Record, SKILL, publication_directory,
};
use crate::machines::{files::read_key, noise};
use crate::thread::ListChange;
use lithium_protocol::configuration::{AgentFolder, LibraryItem, PeerPlan, PeerUpdates};
use lithium_protocol::machines::MachineKind;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Approval {
    library: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) publication: Option<Publication>,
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
        publication: Option<Publication>,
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
        Ok(Approval { library: files::library_id(&path)?, publication, plan })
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

    fn offer(&mut self, unit: &str, record: &Record, offer: Offer, partner: &Partner<'_>) {
        if let Partner::Remote(remote) = partner {
            self.packet.offer(unit, record, offer, remote, &mut self.size);
        }
    }
}

impl Configuration {
    fn history(&self, library: &str, roster: &Roster) -> PathBuf {
        let folder = self.file.with_file_name("library-peers").join(library);
        match roster.publication() {
            Some(publication) if publication.number != 0 => folder.join(publication_directory(publication)),
            _ => folder,
        }
    }

    pub(super) fn peer_updates(
        &self,
        settings: &Settings,
        roster: &Roster,
        machines: &Machines,
        folder: Option<&AgentFolder>,
    ) -> Option<Box<PeerUpdates>> {
        folder?;
        let mut round = self.round(settings, machines, roster, Partner::Inspect, None);
        let shared_skills = machines.shared_skills(roster).unwrap_or_else(|e| {
            round.issues.push(format!("Cannot check shared skills · {e}"));
            Vec::new()
        });
        let status = match &round.packet.profile {
            None => "Off",
            Some(p) if p.conflict => "Conflict",
            Some(p) if p.pending => "Pending",
            Some(_) => "Current",
        };
        Some(Box::new(PeerUpdates {
            shared_skills,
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
        mut partner: Partner<'_>,
        review: Option<&str>,
    ) -> Round {
        let Some(approval) = settings.peers.as_ref().filter(|p| p.publication == roster.publication()) else {
            return Round::default();
        };
        let mut plan = approval.plan.clone();
        plan.receive_only |= machines.standing().kind == MachineKind::Worker;
        let mut profile = Profile {
            plan,
            instructions: settings.instructions.is_some(),
            available: vec![],
            pending: false,
            conflict: false,
            ready: true,
        };
        let mut result =
            self.reconcile(settings, machines, roster, &mut partner, &mut profile, review).unwrap_or_else(|e| {
                profile.ready = false;
                profile.pending = true;
                Round { issues: vec![format!("Pending · {e}")], ..Round::default() }
            });
        result.packet.profile = Some(profile);
        result
    }

    fn reconcile(
        &self,
        settings: &Settings,
        machines: &Machines,
        roster: &Roster,
        partner: &mut Partner<'_>,
        profile: &mut Profile,
        review: Option<&str>,
    ) -> io::Result<Round> {
        let mut result = Round::default();
        let editor = !profile.plan.receive_only;
        let key = read_key(&machines.directory)?.ok_or_else(|| io::Error::other("Missing pairing identity."))?.public();
        let (root, library) = settings.approved_library()?;
        let archive = self.history(library, roster);
        // A receiver advertises what it has so the hub can skip unchanged files.
        // Only the chosen source can seed or extend a managed publication.
        let offer = |edits: bool| {
            if settings.following && !editor {
                Offer::InventoryOnly
            } else if edits {
                Offer::Edits
            } else {
                Offer::Accepted
            }
        };
        let paths = source::NativePaths::at(root)?;
        let local = settings.units(root, self.home.path())?;
        let mut units = local.clone();
        let mut records = Record::load(&archive)?;
        for name in records.keys() {
            if settings.permits(name) {
                units.insert(name.clone());
            }
        }
        let mut offered = BTreeMap::new();
        if let Partner::Local(group) = partner {
            units.extend(group.units().filter(|name| settings.permits(name)).cloned());
        }
        if let Partner::Remote(remote) = partner
            && remote.ready()
        {
            result.packet.inventory = Some(BTreeMap::new());
            offered = remote.take_changes(|unit| settings.permits(unit))?;
            units.extend(offered.keys().cloned());
        }
        // Include the whole announced inventory even if the versions span several batches.
        let inventory = match partner {
            Partner::Remote(remote) => remote.inventory.as_ref(),
            _ => None,
        };
        let advertised = inventory.into_iter().flat_map(|m| m.keys()).filter(|name| settings.permits(name));
        let names = units.iter().chain(advertised).flat_map(|u| Path::new(settings.local_name(u)).ancestors());
        let aliases = result.report_aliases(profile, "", paths.aliases(names));
        for unit in units.into_iter().filter(|unit| settings.permits(unit)) {
            let name = settings.local_name(&unit);
            let ambiguous = Path::new(name).ancestors().any(|p| aliases.contains(p));
            let mut record = match records.remove(name) {
                Some(record) => record,
                None => Record::new(name.to_owned())?,
            };
            let mut receive = |record: &mut Record, edits| match partner {
                Partner::Inspect => Ok(false),
                Partner::Remote(remote) => {
                    Ok(record.receive(remote.known(&unit), offered.remove(&unit).unwrap_or_default()))
                }
                Partner::Local(group) => group.exchange(&unit, record, offer(edits)),
            };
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
                    if receive(&mut record, false)? {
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
                    if let Partner::Remote(remote) = partner
                        && remote.profile.as_ref().is_some_and(|p| p.permits(&unit))
                    {
                        result.packet.blocked.insert(unit.clone());
                    }
                    result.offer(&unit, &record, offer(false), partner);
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
            // Only a confirmed deletion may publish a draft when the working files are gone.
            let offer_edits = editor && !held && (working.is_some() || record.deleting());
            // Persist the counter before a local hub can accept this revision.
            if edited {
                record.save(&archive)?;
            }
            if receive(&mut record, offer_edits)? {
                record.save(&archive)?;
                result.changed = true;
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
            if editor && record.unpublished() {
                profile.pending = true;
            }
            if let Some(skill) = unit.strip_prefix(SKILL)
                && record.versions(offer_edits).iter().any(|version| !version.package.deleted())
            {
                profile.available.push(skill.to_owned());
            }
            result.offer(&unit, &record, offer(offer_edits), partner);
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
                && matches!(partner, Partner::Inspect)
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

impl Configuration {
    pub(super) fn peer_round(
        &self,
        machines: &Machines,
        roster: &Roster,
        report: Option<(PublicKey, Option<PeerPlan>)>,
        partner: Partner<'_>,
    ) -> io::Result<(Packet, bool)> {
        let _guard = lock(&self.writing);
        let mut settings = self.read()?;
        if roster.distribution().is_some() && (!settings.following || roster.participation(machines)?.is_none()) {
            return Ok(Default::default());
        }
        if let Some((peer, plan)) = report
            && settings.peers.is_some()
            && settings.peer_plans.get(&peer) != plan.as_ref()
        {
            if let Some(plan) = plan {
                settings.peer_plans.insert(peer, plan);
            } else {
                settings.peer_plans.remove(&peer);
            }
            self.save(settings.clone())?;
        }
        let round = self.round(&settings, machines, roster, partner, None);
        Ok((round.packet, round.changed))
    }
}
