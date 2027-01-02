//! The hub keeps the group's shared versions independently of its own working files.
//! Only the local library reads or installs files in a user's chosen folder.

#[cfg_attr(all(unix, not(test)), expect(dead_code, reason = "Unix machines keep a library of their own"))]
pub(super) mod absent;
mod archive;
pub(super) mod package;
mod record;
mod reports;

use archive::Archive;
pub(super) use record::Record;
use reports::Listing;
pub(super) use reports::Reports;

use super::{Machines, files, lock, noise::PublicKey, roster::Roster};
use crate::thread::ListChange;
pub(super) use lithium_protocol::configuration::Publication;
use lithium_protocol::configuration::{
    Configuration as Status, Configure, LibraryReport, PeerPlan, PersonalSkills, SkillDistribution,
};
use lithium_protocol::{Bytes, ContentHash};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Instant;

pub(super) const INSTRUCTIONS: &str = "instructions";
pub(super) const SKILL: &str = "skills/";

pub(super) type Pending<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// The library this machine keeps of its own, where its system lets it. Nothing else reads or writes the user's files.
pub(super) trait LocalLibrary: Send + Sync {
    fn allow_setup(&self) -> Result<(), &'static str> {
        Ok(())
    }
    fn peer_status(&self) -> &Reports;
    fn participating(&self) -> bool;
    fn forget_peer(&self, peer: PublicKey) -> io::Result<()>;
    fn attach_accounts(&self, accounts: &Arc<crate::accounts::Accounts>);
    fn register_profiles(&self) {}
    fn follow_distribution(&self, roster: &Roster, machines: &Machines);
    /// Apply the local selection and report whether the working library changed.
    fn library_round(
        &self,
        machines: &Machines,
        roster: &Roster,
        report: Option<(PublicKey, Option<PeerPlan>)>,
        partner: Partner<'_>,
    ) -> io::Result<(Packet, bool)>;
    fn is_library_merge(&self, folder: &str) -> bool;
    fn configure(&self, action: Configure, roster: &Roster, machines: &Machines) -> io::Result<(Status, bool)>;
    fn personal_skills(&self) -> Pending<Result<PersonalSkills, String>>;
    fn watch_library(self: Arc<Self>, machines: Arc<Machines>) -> Pending<()>;
    fn watch_native_skills(self: Arc<Self>, machines: Arc<Machines>) -> Pending<()>;
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Profile {
    pub plan: PeerPlan,
    pub instructions: bool,
    pub available: Vec<String>,
    pub pending: bool,
    pub conflict: bool,
    pub ready: bool,
}

impl Profile {
    pub(super) fn permits(&self, unit: &str) -> bool {
        if unit == INSTRUCTIONS {
            self.instructions
        } else {
            unit.strip_prefix(SKILL).is_none_or(|name| self.plan.skills.includes(name))
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct Change {
    pub unit: String,
    pub version: Version,
}

pub(super) type Clock = BTreeMap<String, u64>;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Revision {
    pub author: PublicKey,
    pub digest: ContentHash,
    pub clock: Clock,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Version {
    pub revision: Revision,
    pub package: Package,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(super) enum Item {
    Folder,
    File { bytes: Bytes, executable: bool },
    Link(String),
}

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct Package(pub BTreeMap<String, Item>);

#[cfg_attr(windows, expect(dead_code, reason = "only native libraries install working files"))]
pub(super) enum Partner<'a> {
    Inspect,
    Remote(&'a mut Packet),
    Local(&'a mut Archive),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Offer {
    Edits,
    Accepted,
    InventoryOnly,
}

pub(super) fn publication_directory(publication: Publication) -> String {
    let group = format!("{:032x}", u128::from_le_bytes(publication.group));
    if publication.number == 0 { group } else { format!("{group}-{}", publication.number) }
}

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Packet {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    publication: Option<Publication>,
    pub profile: Option<Profile>,
    pub inventory: Option<BTreeMap<String, Vec<Revision>>>,
    pub changes: Vec<Change>,
    pub blocked: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directory: Option<BTreeMap<PublicKey, Listing>>,
    // On a hub the transfer profile accepts every shared unit, while this listing
    // shows what the user actually chose to install there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    hub: Option<Listing>,
}

impl Packet {
    /// It says what its sender holds, and offers nothing to keep.
    pub(super) fn report_only(&self) -> bool {
        self.changes.is_empty() && self.directory.is_none()
    }

    pub(super) fn complete(&self, other: &Self) -> bool {
        !self.ready()
            || !other.ready()
            || self.inventory.is_some()
                && other.inventory.is_some()
                && self.changes.is_empty()
                && other.changes.is_empty()
    }

    pub(super) fn ready(&self) -> bool {
        self.profile.as_ref().is_some_and(|p| p.ready)
    }
}

impl Roster {
    /// A machine with limited access takes the library only where one with full access chose it as a recipient.
    pub(super) fn receives_library(&self, member: PublicKey) -> bool {
        let id = member.member_id();
        self.distribution().is_some_and(|plan| plan.enabled.contains(&id) && plan.source.as_ref() != Some(&id))
    }

    pub(super) fn publication(&self) -> Option<Publication> {
        self.authority.as_ref().map(|a| a.publication())
    }

    pub(super) fn distribution(&self) -> Option<&SkillDistribution> {
        self.authority.as_ref().map(|a| &a.distribution).filter(|d| d.source.is_some())
    }
}

impl Machines {
    pub(super) fn library_report(&self, roster: &Roster) -> io::Result<LibraryReport> {
        Ok(LibraryReport {
            member: files::read_key(&self.directory)?.map(|key| key.public().member_id()),
            distribution: roster.authority.as_ref().map(|authority| authority.distribution.clone()),
            publication: roster.publication(),
            ..LibraryReport::default()
        })
    }

    pub(super) async fn configure(self: &Arc<Self>, action: Configure) -> Result<Box<Status>, String> {
        let choosing = matches!(action, Configure::Peers { plan: Some(_), .. } | Configure::Distribute(_));
        let action = match action {
            Configure::Distribute(change) => {
                self.distribute(change).await?;
                Configure::Inspect
            }
            action => action,
        };
        let inspect = matches!(action, Configure::Inspect);
        let machines = self.clone();
        let (status, exchange) = tokio::task::spawn_blocking(move || {
            if matches!(action, Configure::Peers { plan: Some(_), .. }) {
                machines.configuration.allow_setup()?;
                machines.key()?;
            }
            let _guard = lock(&machines.writing);
            let roster = machines.roster()?;
            let apply =
                |action| machines.configuration.configure(action, &roster, &machines).map_err(|e| e.to_string());
            let (mut status, exchange) = apply(action)?;
            if choosing && machines.refresh_hub_library(&roster).map_err(|e| e.to_string())? {
                status = apply(Configure::Inspect)?.0;
            }
            Ok::<_, String>((status, exchange))
        })
        .await
        .map_err(|_| "Agent configuration interrupted")??;
        if exchange {
            self.library_changed();
        }
        if !inspect {
            self.list.send(ListChange::ConfigurationChanged);
        }
        Ok(Box::new(status))
    }

    pub(crate) fn attach_accounts(&self, accounts: &Arc<crate::accounts::Accounts>) {
        self.configuration.attach_accounts(accounts);
    }

    pub(crate) fn register_profiles(&self) {
        self.configuration.register_profiles();
    }

    pub(super) fn start_distribution(&self) {
        if let Ok(roster) = self.roster() {
            self.configuration.follow_distribution(&roster, self);
        }
    }

    pub(crate) fn is_library_merge(&self, folder: &str) -> bool {
        self.configuration.is_library_merge(folder)
    }

    pub(crate) async fn watch_native_skills(self: Arc<Self>) {
        self.configuration.clone().watch_native_skills(self).await;
    }

    pub(super) fn library_changed(&self) {
        {
            let _guard = lock(&self.writing);
            self.exchanges.revise();
        }
        self.changed.send_replace(());
        self.exchange_with_hub(true);
    }

    pub(super) fn library_disconnected(&self, peer: PublicKey) {
        let reports = self.configuration.peer_status();
        if reports.participating(peer)
            && let Ok(roster) = self.roster()
            && self.hub_contact(&roster, peer)
        {
            reports.offline(peer);
            // Only the hub publishes a directory to the other members.
            if roster.hub() != Some(peer) {
                self.library_changed();
            }
        }
    }

    // A roster exchange can change membership. Recheck it before every round
    // and hold it through the local read or install, never across network I/O.
    fn library_round(&self, peer: PublicKey, opened: Instant, remote: Option<Packet>) -> io::Result<(Packet, bool)> {
        let _writing = lock(&self.writing);
        let roster = self.roster().map_err(io::Error::other)?;
        if !self.hub_contact(&roster, peer) {
            return Err(io::Error::other("Only the hub exchanges shared library files."));
        }
        let publication = roster.publication().ok_or_else(|| io::Error::other("Missing group information."))?;
        // A source may have changed while a previous batch was in flight, even on the same machine.
        if remote.as_ref().is_some_and(|p| !publication.accepts(p.publication)) {
            return Err(io::Error::other("The shared library changed. Refresh the group and try again."));
        }
        let hub = roster.hub() != Some(peer);
        // What a machine with limited access sends is held to its access here too, since it also answers the
        // exchanges this hub starts.
        let limited = hub && roster.limited(peer);
        let reports = self.configuration.peer_status();
        let withheld = if limited {
            !roster.receives_library(peer)
        } else {
            roster.distribution().is_some_and(|d| !d.enabled.contains(&peer.member_id()))
        };
        if hub && withheld {
            reports.disabled(peer);
            return Ok((Packet { publication: Some(publication), ..Packet::default() }, false));
        }
        let mut remote = remote;
        if limited && let Some(report) = &mut remote {
            if !report.report_only() {
                return Err(io::Error::other("A machine with limited access cannot publish library changes."));
            }
            // It can say what it holds of the library chosen for it. It offers and chooses nothing.
            if let Some(profile) = &mut report.profile {
                profile.plan.receive_only = true;
                profile.available.clear();
            }
        }
        let initial = remote.as_ref().is_some_and(|p| p.inventory.is_none());
        let listing = remote.as_mut().map(|p| {
            if !hub {
                if let Some(directory) = p.directory.take() {
                    reports.take_directory(&roster, peer, directory);
                }
                if let Some(listing) = p.hub.take() {
                    return listing;
                }
            }
            Listing::from(p.profile.as_ref())
        });
        let report = listing.as_ref().map(|l| (peer, l.plan.clone()));
        let mut remote = remote.unwrap_or_default();
        let (mut packet, mut changed) = if hub {
            if roster.moving.is_some() {
                return Err(io::Error::other("The hub is moving. Retry the library exchange after the move."));
            }
            let mut group = Archive::open(self, &roster)?;
            if remote.ready() {
                if !remote.changes.is_empty()
                    && roster.distribution().is_some_and(|d| d.source.as_ref() != Some(&peer.member_id()))
                {
                    return Err(io::Error::other("Only the selected source can publish library changes."));
                }
                group.receive(&mut remote)?;
            }
            let (local, changed) =
                self.configuration.library_round(self, &roster, report, Partner::Local(&mut group))?;
            (group.reply(local.profile.as_ref(), &remote), changed || group.changed)
        } else {
            self.configuration.library_round(self, &roster, report, Partner::Remote(&mut remote))?
        };
        packet.publication = Some(publication);
        if let Some(listing) = listing {
            changed |= reports.record(&roster, peer, opened, listing, initial, &mut packet);
        }
        if limited {
            // What the other members hold and choose is theirs to know.
            packet.directory = None;
        }
        Ok((packet, changed))
    }

    /// `opened` is when the connection that carries the packets was.
    pub(super) async fn library_packet(
        self: &Arc<Self>,
        peer: PublicKey,
        opened: Instant,
        remote: Option<Packet>,
    ) -> Result<Packet, String> {
        let machines = self.clone();
        let (packet, changed) = tokio::task::spawn_blocking(move || machines.library_round(peer, opened, remote))
            .await
            .map_err(|_| "Checking the library was interrupted")?
            .map_err(|e| e.to_string())?;
        if changed {
            self.list.send(ListChange::ConfigurationChanged);
            self.library_changed();
        }
        Ok(packet)
    }
}
