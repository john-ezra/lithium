//! The hub publishes membership and kinds. Each machine reports its own addresses,
//! and keeps its own names and switches when it receives the hub's list.

use super::hub::Authority;
use super::noise::PublicKey;
use super::permissions::Permissions;
use super::{Machines, files, lock, since_epoch};
use lithium_protocol::activity::ThreadActivity;
use lithium_protocol::machines::{GroupPreview, MachineKind, RECOVERED_REMOVAL, latest_group_time};
use lithium_protocol::{Favorites, MemberId, Task, ThreadSummary};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::time::SystemTime;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Entry {
    pub key: PublicKey,
    /// A daemon that learns of the machine from the entry takes this name.
    pub name: String,
    /// A removal keeps it.
    pub joining: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub removed: bool,
    /// Retained across pairings. A machine outside the group never receives its latest removal ID.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    removals: BTreeSet<[u8; 16]>,
    #[serde(default)]
    pub found: Addresses,
    #[serde(default)]
    pub listens: Addresses,
    #[serde(default)]
    pub kind: Kind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    device: Option<TailnetId>,
}

/// For discovery only. A device can be renamed or change addresses independently of the link.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
struct TailnetId {
    stamp: u64,
    id: String,
}

/// Of stamp 0 until first written.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Kind {
    pub is: MachineKind,
    pub stamp: u64,
}

/// Of stamp 0 until first written.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Addresses {
    pub at: Vec<SocketAddr>,
    pub stamp: u64,
}

impl Addresses {
    fn written(at: Vec<SocketAddr>, held: &Self) -> Self {
        Self { at, stamp: stamp(held.stamp) }
    }

    /// Ties on the stamp go by the addresses, so that every member takes the same.
    fn take(&mut self, theirs: Self) {
        if (theirs.stamp, &theirs.at) > (self.stamp, &self.at) {
            *self = theirs;
        }
    }
}

impl Entry {
    fn stamps(&mut self) -> impl Iterator<Item = &mut u64> {
        [&mut self.joining, &mut self.found.stamp, &mut self.listens.stamp, &mut self.kind.stamp]
            .into_iter()
            .chain(self.device.as_mut().map(|device| &mut device.stamp))
    }

    pub fn device_id(&self) -> Option<&str> {
        self.device.as_ref().map(|device| device.id.as_str())
    }

    /// Where members found it comes first.
    pub fn dialed_at(&self) -> Vec<SocketAddr> {
        let particular = self.listens.at.iter().filter(|address| !address.ip().is_unspecified());
        let mut dialed = self.found.at.clone();
        dialed.extend(particular.filter(|address| !self.found.at.contains(address)));
        dialed
    }

    /// A machine of an earlier Lithium set to be reached by nobody said only that it listens nowhere, which is what
    /// a controller was then.
    pub fn kind(&self) -> MachineKind {
        let listens_nowhere = self.listens.stamp > 0 && self.listens.at.is_empty();
        if self.kind.stamp == 0 && listens_nowhere { MachineKind::Controller } else { self.kind.is }
    }

    /// A former member can recognize a notice it has already superseded, but cannot pass
    /// the notice off as proof that it has synchronized with the remaining group.
    fn notice(&self) -> BTreeSet<[u8; 32]> {
        self.removals.iter().map(|id| Sha256::digest(id).into()).collect()
    }
}

fn check_stamps<'a>(entries: impl Iterator<Item = &'a mut Entry>, favorites: &Favorites) -> Result<(), String> {
    let latest = latest_group_time().as_secs();
    if entries.flat_map(Entry::stamps).any(|stamp| *stamp > latest) || !favorites.valid_timestamps() {
        return Err("a machine's group timestamp is too far ahead of this machine's clock".to_owned());
    }
    Ok(())
}

/// Advance even on a second edit in the same second. The roster is checked before it can be saved.
fn stamp(held: u64) -> u64 {
    since_epoch(SystemTime::now()).max(held.saturating_add(1))
}

/// Held by this daemon alone, never sent to another member.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Local {
    /// No other member has it here.
    pub name: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub off: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_connected: Option<u64>,
}

impl Local {
    fn new(name: String) -> Self {
        Self { name, off: false, last_connected: None }
    }
}

/// `here` is held for each member but this machine.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct StoredMember {
    #[serde(flatten)]
    pub entry: Entry,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub here: Option<Local>,
}

pub(super) enum MemberName {
    /// Refused where another member has that name.
    Typed(String),
    /// Numbered where another member has that name.
    Found(String),
}

pub(super) const TAKEN: &str =
    "another machine of this machine's group has that name: choose another, or remove that one first";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Roster {
    #[serde(default, skip_serializing_if = "Permissions::empty")]
    pub permissions: Permissions,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub awaiting: BTreeSet<PublicKey>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replace_key: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_preferences: Option<super::preferences::Report>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authority: Option<Authority>,
    /// Only the current hub can start a move. A crash here leaves it frozen until resumed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moving: Option<PublicKey>,
    // Preferences for previously known devices convey no permission to rejoin.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    returning: BTreeMap<PublicKey, Local>,
    members: Vec<StoredMember>,
    #[serde(default, skip_serializing_if = "Favorites::is_empty")]
    pub favorites: Favorites,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Shared {
    #[serde(default, skip_serializing_if = "Permissions::empty")]
    pub permissions: Permissions,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    awaiting: BTreeSet<PublicKey>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report: Option<super::preferences::Report>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authority: Option<Authority>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub library: bool,
    members: Vec<Entry>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    notice: BTreeSet<[u8; 32]>,
    #[serde(default, skip_serializing_if = "Favorites::is_empty")]
    pub favorites: Favorites,
}

/// A local alias is private and may point to a different member on the receiver.
impl PublicKey {
    pub(super) fn member_id(self) -> MemberId {
        let hash = Sha256::new().chain_update(b"lithium child owner").chain_update(self.0).finalize();
        MemberId(files::hex(&hash.into()))
    }
}

pub(super) struct ChildOwners(BTreeMap<String, (MemberId, String)>);

impl ChildOwners {
    fn identify(&self, name: &mut String, owner: Option<&MemberId>) -> MemberId {
        let known = match owner {
            Some(id) => self.0.values().find(|(member, _)| member == id),
            None => self.0.get(name),
        };
        if let Some((member, label)) = known {
            name.clone_from(label);
            return member.clone();
        }
        // No longer paired. An unresolved ID prevents a fallback to a different machine by name.
        *name = "another machine".into();
        MemberId(String::new())
    }

    /// The machine each task is on, as the client's machine knows it.
    fn name_tasks(&self, activity: &mut ThreadActivity) {
        for (index, task) in activity.tasks.iter_mut().enumerate() {
            let Some(name) = &mut task.environment_id else { continue };
            let before = name.clone();
            self.identify(name, None);
            // The first running task can also name its machine in the wait reason.
            if index == 0
                && before != *name
                && let Some(waiting) = &mut activity.waiting_on
                && let Some(base) = waiting.strip_suffix(&format!(" on {before}"))
            {
                *waiting = format!("{base} on {name}");
            }
        }
    }
}

impl Machines {
    pub(crate) fn linked_task(&self, task: &mut Task) {
        if let Some(name) = &mut task.machine
            && let Some(owners) = lock(&self.child_owners).as_ref()
        {
            task.member = Some(owners.identify(name, task.member.as_ref()));
        }
    }

    pub(crate) fn linked_summary(&self, summary: &mut ThreadSummary) {
        if summary.remote_children.is_empty() {
            return;
        }
        let held = lock(&self.child_owners);
        let Some(owners) = held.as_ref() else { return };
        for child in &mut summary.remote_children {
            child.member = Some(owners.identify(&mut child.machine, child.member.as_ref()));
        }
        owners.name_tasks(&mut summary.activity);
    }

    /// As [`Self::linked_summary`] does of a summary's.
    pub(crate) fn linked_activity(&self, activity: &mut ThreadActivity) {
        if let Some(owners) = lock(&self.child_owners).as_ref() {
            owners.name_tasks(activity);
        }
    }
}

impl Roster {
    pub(super) fn member_names(&self, own: Option<PublicKey>) -> BTreeMap<MemberId, Option<String>> {
        let peers = self.members().map(|(entry, local)| (entry.key.member_id(), Some(local.name.clone())));
        peers.chain(own.map(|key| (key.member_id(), None))).collect()
    }

    pub(super) fn child_owners(&self) -> Option<ChildOwners> {
        self.members().next()?;
        let names =
            self.members().map(|(entry, local)| (local.name.clone(), (entry.key.member_id(), entry.name.clone())));
        Some(ChildOwners(names.collect()))
    }

    pub fn hub(&self) -> Option<PublicKey> {
        Some(self.authority.as_ref()?.hub)
    }

    pub fn group_id(&self) -> Option<[u8; 16]> {
        Some(self.authority.as_ref()?.group)
    }

    /// The group's names, never aliases private to the machine answering a review.
    pub(super) fn group_preview(&self) -> Option<GroupPreview> {
        let authority = self.authority.as_ref()?;
        let hub = self.of(&authority.hub).map(|m| m.entry.name.clone()).unwrap_or_default();
        let mut members: Vec<_> =
            self.members.iter().filter(|m| !m.entry.removed).map(|m| m.entry.name.clone()).collect();
        members.sort();
        Some(GroupPreview { id: authority.group, hub, members })
    }

    pub fn authority_mut(&mut self, own: PublicKey) -> Result<&mut Authority, String> {
        if self.moving.is_some() {
            return Err("Resume the hub move before changing group settings.".into());
        }
        self.authority
            .as_mut()
            .filter(|a| a.hub == own)
            .ok_or_else(|| "Only the current hub can publish group changes.".into())
    }

    pub fn identify_self(&mut self, own: PublicKey, name: &str) {
        if self.of(&own).is_none_or(|m| m.entry.name.is_empty()) {
            let entry = self.entry_mut(own);
            entry.name = name.to_owned();
            entry.joining = stamp(entry.joining);
        }
    }

    pub fn found_at(&mut self, key: PublicKey, address: SocketAddr) {
        let entry = self.entry_mut(key);
        if !entry.dialed_at().contains(&address) {
            entry.found = Addresses::written(vec![address], &entry.found);
        }
    }

    pub fn leave_for_replacement(&mut self) {
        self.returning = self.members().map(|(entry, local)| (entry.key, local.clone())).collect();
        self.reset_members();
    }

    pub fn reset_members(&mut self) {
        self.permissions = Permissions::default();
        self.awaiting.clear();
        self.replace_key = None;
        self.members.clear();
        self.authority = None;
        self.moving = None;
    }

    /// A roster from the authenticated hub replaces membership. Names, switches and the
    /// machine's own newer address survive. A member can only report its own details.
    pub fn receive(&mut self, mut incoming: Shared, own: PublicKey, peer: PublicKey) -> Result<(), String> {
        if !self.enabled(peer) {
            return Ok(());
        }
        let Some(authority) = &self.authority else { return Ok(()) };
        check_stamps(incoming.members.iter_mut(), &incoming.favorites)?;
        if authority.hub == peer && incoming.members.iter().any(|entry| entry.key == own && entry.removed) {
            // An old notice may arrive after this machine has joined again.
            let superseded = !incoming.notice.is_empty()
                && self.of(&own).is_some_and(|kept| incoming.notice.is_subset(&kept.entry.notice()));
            if !superseded {
                self.reset_members();
            }
            return Ok(());
        }
        let Some(other) = &incoming.authority else { return Ok(()) };
        if other.group != authority.group {
            return Ok(());
        }
        if authority.hub == peer {
            if other.succeeds(authority) && other.hub == own {
                if incoming.permissions != self.permissions || !self.full(own) {
                    return Err("The hub transfer needs the approved group.".into());
                }
                self.authority = Some(other.clone());
                return Ok(());
            }
            if other.hub != authority.hub || other.succession != authority.succession {
                return Ok(());
            }
            if other.revision < authority.revision {
                return Ok(());
            }
            if let Some(record) = incoming.permissions.current.clone() {
                self.apply_record(own, record)?;
            }
            if incoming.permissions != self.permissions {
                return Err("The membership changed. Synchronize with the hub and retry.".into());
            }
            return self.install(incoming, own);
        }
        let peer_full = self.full(peer);
        if let Some(report) = incoming.members.into_iter().find(|e| e.key == peer && !e.removed) {
            let entry = self.entry_mut(peer);
            entry.listens.take(report.listens);
            if peer_full && report.device > entry.device {
                entry.device = report.device;
            }
        }
        if self.hub() == Some(own) {
            if peer_full {
                self.favorites.merge(&incoming.favorites);
            }
            if let Some(report) = incoming.report {
                self.accept_preferences(own, peer, report);
            }
        }
        Ok(())
    }

    /// Called only with an authenticated hub snapshot, or during an approved join.
    pub fn install(&mut self, mut incoming: Shared, own: PublicKey) -> Result<(), String> {
        let Some(authority) = incoming.authority.take() else { return Err("Missing group information.".into()) };
        check_stamps(incoming.members.iter_mut(), &incoming.favorites)?;
        if ![own, authority.hub].iter().all(|key| incoming.members.iter().any(|e| e.key == *key && !e.removed)) {
            return Err("The group does not include this machine and its hub.".into());
        }
        self.favorites.merge(&incoming.favorites);
        self.authority = Some(authority);
        self.permissions = incoming.permissions;
        self.awaiting = incoming.awaiting;
        self.members.retain(|kept| incoming.members.iter().any(|entry| entry.key == kept.entry.key));
        for mut entry in incoming.members {
            let key = entry.key;
            if let Some(kept) = self.of(&key) {
                entry.found.take(kept.entry.found.clone());
            }
            if key == own
                && let Some(kept) = self.of(&own)
            {
                entry.listens.take(kept.entry.listens.clone());
            }
            let local = if key == own || entry.removed {
                None
            } else {
                let known = self.of(&key).and_then(|m| m.here.clone());
                Some(known.unwrap_or_else(|| self.local_for(key, &entry.name)))
            };
            *self.entry_mut(key) = entry;
            self.set_local(key, local);
        }
        self.check_grants()
    }

    pub fn name_here(&mut self, key: PublicKey, name: String) -> Result<String, String> {
        if self.taken(&name, &key) {
            return Err(TAKEN.into());
        }
        self.local_mut(&key).ok_or(super::NOT_A_MEMBER)?.name = name.clone();
        Ok(name)
    }

    pub fn pairing_name(&self, key: PublicKey, naming: MemberName) -> Result<String, String> {
        if let Some(local) = self.of(&key).and_then(|m| m.here.as_ref()) {
            return Ok(local.name.clone());
        }
        match naming {
            MemberName::Typed(name) if self.taken(&name, &key) => Err(TAKEN.into()),
            MemberName::Typed(name) => Ok(name),
            MemberName::Found(name) => Ok(self.named_after(&name)),
        }
    }

    /// Older daemons could have stored an impossible stamp. Preserve the value it labeled, including removals.
    pub fn repair_stamps(&mut self) {
        let latest = latest_group_time().as_secs();
        for member in &mut self.members {
            let entry = &mut member.entry;
            if entry.removed && entry.joining > latest {
                entry.joining = RECOVERED_REMOVAL.as_secs();
            }
            for stamp in entry.stamps() {
                if *stamp > latest {
                    *stamp = 1;
                }
            }
        }
        self.favorites.repair_timestamps();
    }

    pub fn check_stamps(&mut self) -> Result<(), String> {
        check_stamps(self.members.iter_mut().map(|member| &mut member.entry), &self.favorites)
    }

    pub(super) fn restrict_data(&mut self, own: PublicKey) {
        if self.worker(own)
            && let Some(authority) = &mut self.authority
        {
            authority.for_worker(own);
        }
    }

    pub fn shared(&self) -> Shared {
        let members = self.members.iter().map(|kept| kept.entry.clone()).collect();
        Shared {
            permissions: self.permissions.clone(),
            awaiting: self.awaiting.clone(),
            authority: self.authority.clone(),
            members,
            favorites: self.favorites.clone(),
            ..Shared::default()
        }
    }

    /// A machine held as removed is told only its own entry.
    pub fn told_to(&self, key: &PublicKey) -> Shared {
        if self.is_member(key) {
            let mut shared = self.shared();
            if !self.full(*key) {
                shared.favorites = Favorites::default();
                shared.awaiting.clear();
                if let Some(authority) = &mut shared.authority {
                    authority.for_worker(*key);
                }
            }
            if self.hub() == Some(*key) {
                shared.report = self.local_preferences;
            }
            return shared;
        }
        let mut reply = Shared::default();
        if let Some(kept) = self.of(key).filter(|kept| kept.entry.removed) {
            let mut entry = kept.entry.clone();
            reply.notice = entry.notice();
            entry.removals.clear();
            reply.members.push(entry);
        }
        reply
    }

    /// The same members can have learned about one another by different routes.
    pub fn holds_exactly(&self, shared: &Shared) -> bool {
        self.permissions == shared.permissions
            && self.awaiting == shared.awaiting
            && self.authority == shared.authority
            && self.favorites == shared.favorites
            && self.members.len() == shared.members.len()
            && self.members.iter().all(|kept| shared.members.contains(&kept.entry))
    }

    pub fn of(&self, key: &PublicKey) -> Option<&StoredMember> {
        self.members.iter().find(|kept| kept.entry.key == *key)
    }

    /// In the order this daemon came to know them.
    pub fn members(&self) -> impl Iterator<Item = (&Entry, &Local)> {
        self.members.iter().filter_map(|kept| kept.here.as_ref().map(|local| (&kept.entry, local)))
    }

    pub fn member(&self, name: &str) -> Option<(&Entry, &Local)> {
        self.members().find(|(_, local)| local.name == name)
    }

    pub fn member_mut(&mut self, name: &str) -> Option<(PublicKey, &mut Local)> {
        let kept = self.members.iter_mut().find(|kept| kept.here.as_ref().is_some_and(|local| local.name == name))?;
        Some((kept.entry.key, kept.here.as_mut().expect("found by its local part")))
    }

    pub fn local_mut(&mut self, key: &PublicKey) -> Option<&mut Local> {
        self.members.iter_mut().find(|kept| kept.entry.key == *key)?.here.as_mut()
    }

    pub fn entries(&self) -> impl Iterator<Item = &Entry> {
        self.members.iter().map(|member| &member.entry)
    }

    pub fn member_keys(&self) -> Vec<PublicKey> {
        self.members().map(|(entry, _)| entry.key).collect()
    }

    pub fn is_member(&self, key: &PublicKey) -> bool {
        self.of(key).is_some_and(|kept| kept.here.is_some())
    }

    pub fn taken(&self, name: &str, key: &PublicKey) -> bool {
        self.members().any(|(entry, local)| local.name == name && entry.key != *key)
    }

    fn named_after(&self, wanted: &str) -> String {
        let free = |name: &str| !self.members().any(|(_, local)| local.name == name);
        if free(wanted) {
            return wanted.to_owned();
        }
        (2..).map(|number| format!("{wanted} {number}")).find(|name| free(name)).expect("some number names none")
    }

    pub(super) fn entry_mut(&mut self, key: PublicKey) -> &mut Entry {
        let at = match self.members.iter().position(|kept| kept.entry.key == key) {
            Some(at) => at,
            None => {
                let (found, listens, kind) = (Addresses::default(), Addresses::default(), Kind::default());
                let entry = Entry {
                    key,
                    name: String::new(),
                    joining: 0,
                    removed: false,
                    removals: BTreeSet::new(),
                    found,
                    listens,
                    kind,
                    device: None,
                };
                self.members.push(StoredMember { entry, here: None });
                self.members.len() - 1
            }
        };
        &mut self.members[at].entry
    }

    /// A member already keeps its name. A typed name another member has is refused, changing nothing.
    pub fn join(
        &mut self,
        key: PublicKey,
        naming: MemberName,
        address: Option<SocketAddr>,
    ) -> Result<String, &'static str> {
        let local = match self.of(&key).and_then(|kept| kept.here.clone()) {
            Some(local) => local,
            None => match naming {
                MemberName::Typed(name) if self.taken(&name, &key) => return Err(TAKEN),
                MemberName::Typed(name) | MemberName::Found(name) => self.local_for(key, &name),
            },
        };
        let name = local.name.clone();
        let entry = self.entry_mut(key);
        (entry.name, entry.joining, entry.removed) = (name.clone(), stamp(entry.joining), false);
        if let Some(address) = address {
            entry.found = Addresses::written(vec![address], &entry.found);
        }
        self.set_local(key, Some(local));
        Ok(name)
    }

    pub fn needs_device(&self, key: &PublicKey) -> bool {
        self.of(key).is_some_and(|kept| kept.here.is_some() && kept.entry.device.is_none())
    }

    /// A lookup may complete after removal. It must never recreate a member.
    pub fn identify(&mut self, key: PublicKey, id: &str) {
        if let Some(kept) = self.of(&key)
            && !kept.entry.removed
            && kept.entry.device_id() != Some(id)
        {
            let previous = kept.entry.device.as_ref().map_or(0, |device| device.stamp);
            self.entry_mut(key).device = Some(TailnetId { stamp: stamp(previous), id: id.to_owned() });
        }
    }

    pub fn remove(&mut self, key: PublicKey) -> Result<(), String> {
        let entry = self.entry_mut(key);
        entry.removals.insert(super::noise::random_id().map_err(super::said)?);
        self.withdraw(key);
        Ok(())
    }

    pub(super) fn withdraw(&mut self, key: PublicKey) {
        let entry = self.entry_mut(key);
        entry.removed = true;
        entry.device = None;
        self.set_local(key, None);
    }

    pub fn listens_at(&mut self, own: PublicKey, addresses: Vec<SocketAddr>) {
        let said = |listens: &Addresses| listens.stamp > 0 && listens.at == addresses;
        if self.of(&own).is_some_and(|kept| !kept.entry.removed && !said(&kept.entry.listens)) {
            let entry = self.entry_mut(own);
            entry.listens = Addresses::written(addresses, &entry.listens);
        }
    }

    pub fn is_kind(&mut self, own: PublicKey, is: MachineKind) {
        let said = |kind: &Kind| kind.stamp > 0 && kind.is == is;
        if self.of(&own).is_some_and(|kept| !kept.entry.removed && !said(&kept.entry.kind)) {
            let entry = self.entry_mut(own);
            entry.kind = Kind { is, stamp: stamp(entry.kind.stamp) };
        }
    }

    fn local_for(&mut self, key: PublicKey, suggested: &str) -> Local {
        if let Some(mut local) = self.returning.remove(&key) {
            local.name = self.named_after(&local.name);
            local
        } else {
            Local::new(self.named_after(suggested))
        }
    }

    fn set_local(&mut self, key: PublicKey, local: Option<Local>) {
        if let Some(kept) = self.members.iter_mut().find(|kept| kept.entry.key == key) {
            kept.here = local;
        }
    }
}

impl Authority {
    fn for_worker(&mut self, worker: PublicKey) {
        self.projects.for_worker(worker);
        self.preferences.for_worker(worker);
        let id = worker.member_id();
        if self.distribution.enabled.contains(&id) && self.distribution.source.as_ref() != Some(&id) {
            self.distribution.enabled.retain(|key| key == &id || Some(key) == self.distribution.source.as_ref());
        } else {
            self.distribution = Default::default();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stamp_after_the_largest_one_held_is_that_one() {
        assert_eq!(stamp(u64::MAX), u64::MAX);
    }
}
