//! What members tell each other of their libraries, and how their hub routes between them. Nothing here touches the
//! user's files, so every system builds it. Each machine's own library sits behind [`LocalLibrary`].

#[cfg_attr(all(unix, not(test)), expect(dead_code, reason = "Unix machines keep a library of their own"))]
pub(super) mod absent;
mod routes;

use super::exchange::{Answer, ExchangeFailure, Request};
use super::{Machines, files, lock, noise::PublicKey, roster::Roster};
use crate::thread::ListChange;
use lithium_protocol::configuration::{
    Configuration as Status, Configure, LibraryMember, LibraryReport, PeerPlan, PersonalSkills, SkillDistribution,
};
use lithium_protocol::machines::MachinesAnswer;
use lithium_protocol::{Bytes, ContentHash};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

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
    fn follow_distribution(&self, roster: &Roster, machines: &Machines);
    /// Once `peer` is known to be one this machine exchanges with. Answers the packet and whether the library changed.
    fn library_round(
        &self,
        machines: &Machines,
        roster: &Roster,
        peer: PublicKey,
        contact: bool,
        remote: Option<Packet>,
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
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub stamps: BTreeMap<String, ContentHash>,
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

pub(super) type Selection = BTreeSet<String>;

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Packet {
    pub profile: Option<Profile>,
    pub inventory: Option<BTreeMap<String, Vec<Revision>>>,
    pub changes: Vec<Change>,
    pub blocked: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directory: Option<BTreeMap<PublicKey, Listing>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub routes: BTreeMap<PublicKey, Selection>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub direct: Selection,
}

impl Packet {
    pub(super) fn report_only(&self) -> bool {
        self.changes.is_empty() && self.directory.is_none() && self.routes.is_empty()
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

#[derive(Default)]
pub(super) struct Reports(Mutex<BTreeMap<PublicKey, Report>>);

// Discovery is visible before opting in. A listing carries no files, revisions or routing authority.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct Listing {
    plan: Option<PeerPlan>,
    available: Vec<String>,
    offline: bool,
    pending: bool,
    conflict: bool,
}

#[derive(Default)]
struct Report {
    profile: Option<Profile>,
    listing: Listing,
    connected: Option<u64>,
}

impl Reports {
    pub(super) fn offline(&self, peer: PublicKey) {
        lock(&self.0).entry(peer).or_default().listing.offline = true;
    }

    pub(super) fn disabled(&self, peer: PublicKey) {
        lock(&self.0).insert(peer, Report::default());
    }

    pub(super) fn forget(&self, peer: PublicKey) {
        lock(&self.0).remove(&peer);
    }

    #[cfg_attr(windows, expect(dead_code, reason = "only the library engine uses it, which Windows lacks yet"))]
    pub(super) fn members(&self, roster: &Roster, peer_plans: &BTreeMap<PublicKey, PeerPlan>) -> Vec<LibraryMember> {
        let reports = lock(&self.0);
        roster
            .members()
            .map(|(entry, local)| {
                let listing = reports.get(&entry.key).map(|r| &r.listing);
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
}

impl Roster {
    pub(super) fn receives_library(&self, worker: PublicKey) -> bool {
        let id = worker.member_id();
        self.distribution().is_some_and(|plan| plan.enabled.contains(&id) && plan.source.as_ref() != Some(&id))
    }

    fn shares_library(&self, from: PublicKey, to: PublicKey) -> bool {
        self.full(from) && (self.full(to) || self.worker(to) && self.receives_library(to))
    }

    pub(super) fn distribution(&self) -> Option<&SkillDistribution> {
        self.authority.as_ref().map(|a| &a.distribution).filter(|d| d.source.is_some())
    }
}

impl Machines {
    pub(super) async fn remote_configuration(&self, name: &str, request: &Request) -> Result<MachinesAnswer, String> {
        let (key, addresses) = self.settings_target(name)?;
        // A local alias can be assigned to another member while the entry dialog is open.
        if let Request::Environment { project, action } = request
            && let lithium_protocol::environment::EnvironmentAction::Secret { checkout, .. } = &**action
            && (checkout.member != key.member_id() || checkout.project != *project)
        {
            return Err("The checkout changed. Reopen its project environment.".into());
        }
        match self.ask(&key, addresses, request).await {
            Ok(Answer::Environment { result }) => result.map(|status| MachinesAnswer::Environment { status }),
            Ok(Answer::Configuration { result }) => result.map(|status| MachinesAnswer::Configuration { status }),
            Ok(Answer::PersonalSkills { result }) => {
                result.map(|inventory| MachinesAnswer::PersonalSkills { inventory })
            }
            Ok(_) => Err("Update Lithium on that machine first".into()),
            Err(ExchangeFailure::NotTaken) => Err("Connection refused".into()),
            Err(_) => Ok(MachinesAnswer::Unreachable {
                reason: "No reply. Refresh to check the configuration before trying again.".into(),
            }),
        }
    }

    pub(super) fn library_report(&self, roster: &Roster) -> io::Result<LibraryReport> {
        Ok(LibraryReport {
            member: files::read_key(&self.directory)?.map(|key| key.public().member_id()),
            distribution: roster.authority.as_ref().map(|authority| authority.distribution.clone()),
            ..LibraryReport::default()
        })
    }

    pub(super) async fn configure(self: &Arc<Self>, action: Configure) -> Result<Box<Status>, String> {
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
            machines.configuration.configure(action, &roster, &machines).map_err(|e| e.to_string())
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
    fn library_round(&self, peer: PublicKey, mut remote: Option<Packet>) -> io::Result<(Packet, bool)> {
        let _writing = lock(&self.writing);
        let roster = self.roster().map_err(io::Error::other)?;
        let contact = self.hub_contact(&roster, peer);
        if !contact
            && (!roster.enabled(peer)
                || !roster.hub().is_some_and(|hub| roster.enabled(hub))
                || remote.as_ref().is_some_and(|packet| packet.profile.is_some() && packet.direct.is_empty()))
        {
            return Err(io::Error::other("Machine is unavailable."));
        }
        let own =
            files::read_key(&self.directory)?.ok_or_else(|| io::Error::other("Missing pairing identity."))?.public();
        if !roster.shares_library(own, peer) && !roster.shares_library(peer, own) {
            self.configuration.peer_status().disabled(peer);
            return Ok(Default::default());
        }
        if roster.worker(peer)
            && let Some(report) = &mut remote
        {
            // This path also takes replies to transfers the full machine started.
            if !report.report_only() {
                return Err(io::Error::other("A Worker cannot publish library changes."));
            }
            if let Some(profile) = &mut report.profile {
                profile.plan.receive_only = true;
                profile.available.clear();
            }
        }
        let (mut packet, changed) = self.configuration.library_round(self, &roster, peer, contact, remote)?;
        if roster.worker(peer) {
            packet.directory = None;
            packet.routes.retain(|key, _| roster.full(*key));
        }
        if roster.worker(own) {
            packet.changes.clear();
            packet.directory = None;
            packet.routes.clear();
        }
        Ok((packet, changed))
    }

    pub(super) async fn library_packet(
        self: &Arc<Self>,
        peer: PublicKey,
        remote: Option<Packet>,
    ) -> Result<Packet, String> {
        let machines = self.clone();
        let (packet, changed) = tokio::task::spawn_blocking(move || machines.library_round(peer, remote))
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
