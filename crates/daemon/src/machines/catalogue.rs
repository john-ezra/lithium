//! Each owner numbers its own listings. A member gives the hub only its own, the hub gives each member
//! the ones it lacks. Replacing a listing retires deleted threads and their counts together. Hourly totals
//! already include anonymous usage and never have to be added to an earlier copy of the same owner's.

mod change;

use super::{Machines, PublicKey, Roster, files, lock, said};
use crate::{daemon::Daemon, projects::now, usage::Reporting};
use change::{Held, Sent};
use lithium_protocol::{
    CachedListing, CachedUsage, ItemId, Keyed, Project, ProjectRepository, RemoteChild, ThreadId, ThreadSummary,
    UsageReport, encode,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;
use tokio::sync::{Notify, watch};

const FORMAT: &str = "lithium-catalogue";
const VERSION: u32 = 1;

pub(super) struct Catalogue {
    /// Serialize project registration with its listing, including when two exchanges overlap.
    accepting: Mutex<()>,
    owners: Mutex<BTreeMap<PublicKey, Held>>,
    collected: watch::Sender<Option<u64>>,
    subscribers: Mutex<BTreeMap<PublicKey, Subscriber>>,
    via_hub: Mutex<Option<HubReport>>,
    changed: watch::Sender<()>,
    published: watch::Sender<u64>,
    push: Notify,
    repositories: watch::Sender<Option<Vec<ProjectRepository>>>,
}

/// Link IDs increase on the hub. A member confirms its listing for everyone who
/// had joined by the time it checked, even if its contents did not change.
#[derive(PartialEq, Eq)]
struct Subscriber {
    link: u64,
    confirmed_through: u64,
}

struct HubReport {
    hub: PublicKey,
    link: u64,
    current: BTreeMap<PublicKey, u64>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Record {
    format: String,
    version: u32,
    group: [u8; 16],
    revision: u64,
    confirmed: u64,
    snapshot: Snapshot,
    /// Sent alongside the live revision, never written to the saved catalogue.
    #[serde(skip)]
    requests: Vec<(ThreadId, ItemId)>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Snapshot {
    threads: Vec<ThreadSummary>,
    children: Vec<Child>,
    projects: Vec<Project>,
    repositories: Vec<ProjectRepository>,
    scratch: Option<String>,
    hourly: UsageReport,
}

/// A thread, and the member and thread it delegated a task to.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
struct Child(ThreadId, PublicKey, ThreadId);

impl Keyed for Child {
    type Key = Self;

    fn key(&self) -> Self {
        self.clone()
    }
}

impl Snapshot {
    // A machine with limited access can describe its folders, but cannot supply group actions or agent defaults.
    fn restrict_projects(&mut self, roster: &Roster, owner: PublicKey) {
        if !roster.full(owner) {
            for project in &mut self.projects {
                project.checkout = true;
                project.actions.clear();
                project.defaults = Default::default();
            }
        }
    }
}

/// One owner per round keeps the size of a message independent of the number of machines.
#[derive(Serialize, Deserialize)]
pub(super) struct Packet {
    group: [u8; 16],
    known: BTreeMap<PublicKey, u64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    requests: BTreeMap<PublicKey, Vec<(ThreadId, ItemId)>>,
    /// Whether the sender can take a change to a listing it holds. An earlier Lithium cannot, and does not say so.
    #[serde(default)]
    changes: bool,
    next: Option<(PublicKey, Sent)>,
}

impl Packet {
    pub(super) fn empty(&self) -> bool {
        self.next.is_none()
    }
}

/// Choose each field explicitly. New workspace details must never be copied into the group by default.
fn metadata(thread: &ThreadSummary) -> ThreadSummary {
    ThreadSummary {
        id: thread.id,
        project: thread.project,
        started_by: thread.started_by,
        agent: thread.agent.clone(),
        folder: String::new(),
        title: thread.title.clone(),
        state: thread.state,
        head: thread.head.clone(),
        worktree: thread.worktree,
        parent: thread.parent,
        handed_off_from: thread.handed_off_from,
        side_chat: thread.side_chat,
        unseen: thread.unseen,
        place: thread.place,
        titling: false,
        pull_request: thread.pull_request,
        issue_keys: thread.issue_keys.clone(),
        tasks_running: thread.tasks_running,
        commands_running: thread.commands_running,
        activity: Box::default(),
        remote_children: Vec::new(),
        active: thread.active,
        allowed: Vec::new(),
    }
}

fn filename(owner: PublicKey) -> String {
    format!("catalogue-{}.json", super::noise::hex(&owner.0))
}

impl Catalogue {
    pub(super) fn open(directory: &Path) -> Self {
        let catalogue = Self {
            accepting: Mutex::default(),
            owners: Mutex::default(),
            collected: watch::channel(None).0,
            subscribers: Mutex::default(),
            via_hub: Mutex::default(),
            changed: watch::channel(()).0,
            published: watch::channel(0).0,
            push: Notify::new(),
            repositories: watch::channel(None).0,
        };
        let Ok(roster) = files::read_group(directory) else { return catalogue };
        let Some(group) = roster.group_id() else { return catalogue };
        let Ok(Some(key)) = files::read_key(directory) else { return catalogue };
        for owner in roster.member_keys().into_iter().chain([key.public()]) {
            match files::read::<Record>(directory, &filename(owner), FORMAT) {
                Ok(Some(record)) if record.group == group => {
                    lock(&catalogue.owners).insert(owner, record.into());
                }
                Ok(_) => {}
                Err(error) => eprintln!("lithiumd: could not read a catalogue listing: {error}"),
            }
        }
        catalogue
    }

    /// The whole that `sent` comes to, or `None` for a change that this copy cannot take. The revision the reply says
    /// this machine holds then has the sender go on from there, as where another exchange got here first.
    fn received(&self, group: [u8; 16], owner: PublicKey, sent: Sent) -> Option<Record> {
        match sent {
            Sent::Whole(record) => Some(record),
            Sent::Change(change) => {
                lock(&self.owners).get_mut(&owner).filter(|held| held.group == group)?.changed(change)
            }
        }
    }

    pub(super) fn forget(&self, directory: &Path, owner: PublicKey) {
        lock(&self.subscribers).remove(&owner);
        let mut owners = lock(&self.owners);
        if owners.remove(&owner).is_some() {
            if let Err(error) = std::fs::remove_file(directory.join(filename(owner))) {
                eprintln!("lithiumd: could not remove a former member's catalogue listing: {error}");
            }
            self.changed.send_replace(());
        }
    }

    pub(super) fn observing(&self, peer: PublicKey, link: u64, confirmed_through: u64) {
        let mut subscribers = lock(&self.subscribers);
        let subscriber = Subscriber { link, confirmed_through };
        if subscribers.get(&peer).is_some_and(|s| s.link > link || *s == subscriber) {
            return;
        }
        subscribers.insert(peer, subscriber);
        self.changed.send_replace(());
        self.published.send_modify(|revision| *revision += 1);
    }

    pub(super) fn confirmed(&self, viewer: u64, hub: Option<PublicKey>) -> (u64, BTreeMap<PublicKey, u64>) {
        let subscribers = lock(&self.subscribers);
        let latest = subscribers.values().map(|s| s.link).max().unwrap_or_default();
        let owners = lock(&self.owners);
        let mut current = BTreeMap::new();
        for (&key, record) in owners.iter() {
            if Some(key) == hub
                || subscribers.get(&key).is_some_and(|s| s.confirmed_through != 0 && s.confirmed_through >= viewer)
            {
                current.insert(key, record.revision);
            }
        }
        (latest, current)
    }

    pub(super) fn reporting(&self, hub: PublicKey, link: u64, current: BTreeMap<PublicKey, u64>) {
        let mut report = lock(&self.via_hub);
        if report.as_ref().is_some_and(|r| r.link == link && r.current == current) {
            return;
        }
        *report = Some(HubReport { hub, link, current });
        self.changed.send_replace(());
    }

    pub(super) fn withdraw(&self, current: &BTreeMap<PublicKey, u64>) {
        let mut report = lock(&self.via_hub);
        if let Some(report) = report.as_mut() {
            let before = report.current.len();
            report.current.retain(|key, _| current.contains_key(key));
            if before != report.current.len() {
                self.changed.send_replace(());
            }
        }
    }

    pub(super) fn disconnected(&self, peer: PublicKey, link: u64) {
        let mut subscribers = lock(&self.subscribers);
        if subscribers.get(&peer).is_some_and(|s| s.link == link) {
            subscribers.remove(&peer);
            self.published.send_modify(|revision| *revision += 1);
            self.changed.send_replace(());
        }
        if lock(&self.via_hub).take_if(|r| r.link == link).is_some() {
            self.changed.send_replace(());
        }
    }
}

impl Machines {
    /// A saved copy predates this process. On reconnect the collector may still be
    /// coalescing edits made during the outage. Later edits need not delay the answer.
    pub(super) async fn catalogue_ready(&self) -> bool {
        let needed = self.list.catalogue_updates().borrow().revision;
        self.catalogue
            .collected
            .subscribe()
            .wait_for(|done| done.is_none_or(|n| n >= needed))
            .await
            .is_ok_and(|done| done.is_some())
    }

    /// A sleeping or disconnected owner's data remains visible, but cannot authorize an action.
    pub(crate) fn cached_listings(&self) -> Result<Vec<CachedListing>, String> {
        let roster = self.roster()?;
        let Some(group) = roster.group_id() else { return Ok(Vec::new()) };
        let own = self.key()?.public();
        let Some(hub) = roster.hub() else { return Ok(Vec::new()) };
        if !roster.full(own) {
            return Ok(Vec::new());
        }
        let current = if own == hub {
            self.catalogue.confirmed(0, None).1
        } else {
            lock(&self.catalogue.via_hub)
                .as_ref()
                .filter(|r| r.hub == hub && roster.enabled(hub))
                .map(|r| r.current.clone())
                .unwrap_or_default()
        };
        let mut listings = Vec::new();
        {
            let owners = lock(&self.catalogue.owners);
            for (entry, local) in roster.members().filter(|(_, local)| !local.off) {
                let Some(record) = owners.get(&entry.key).filter(|record| record.group == group) else { continue };
                let snapshot = &record.snapshot;
                let mut threads = snapshot.threads.clone();
                for &(thread, item) in &record.requests {
                    if let Ok(at) = threads.binary_search_by_key(&thread.0, |summary| summary.id.0) {
                        threads[at].activity.input_item = Some(item);
                    }
                }
                for &Child(parent, member, thread) in &snapshot.children {
                    let machine = if member == own {
                        String::new()
                    } else if let Some(name) = roster.of(&member).and_then(|stored| stored.here.as_ref()) {
                        name.name.clone()
                    } else {
                        continue;
                    };
                    if let Ok(at) = threads.binary_search_by_key(&parent.0, |summary| summary.id.0) {
                        threads[at].remote_children.push(RemoteChild { machine, member: None, thread });
                    }
                }
                listings.push((
                    entry.key,
                    CachedListing {
                        machine: local.name.clone(),
                        confirmed: record.confirmed,
                        current: current.get(&entry.key).is_some_and(|revision| record.revision >= *revision),
                        projects: snapshot.projects.clone(),
                        repositories: snapshot.repositories.clone(),
                        scratch: snapshot.scratch.clone(),
                        threads,
                    },
                ));
            }
        }
        Ok(listings
            .into_iter()
            .map(|(owner, mut listing)| {
                Self::projected_projects(&roster, owner, &mut listing.projects);
                listing
            })
            .collect())
    }

    /// A live request has already looked these up. A manual refresh or reconnection
    /// asks us to recheck remotes even if the folder names stayed the same.
    pub(crate) fn refresh_repositories(&self, observed: Option<Vec<ProjectRepository>>) {
        self.catalogue.repositories.send_replace(observed);
    }

    pub(crate) fn follow_catalogue(&self) -> watch::Receiver<()> {
        self.catalogue.changed.subscribe()
    }

    pub(crate) fn cached_usage(&self, starts: &[u64]) -> Result<Vec<CachedUsage>, String> {
        let roster = self.roster()?;
        let Some(group) = roster.group_id() else { return Ok(Vec::new()) };
        // A machine with limited access is sent no other member's figures, so it names each as one it has none of.
        let full = roster.full(self.key()?.public());
        let owners = lock(&self.catalogue.owners);
        Ok(roster
            .members()
            .filter(|(_, local)| !local.off)
            .map(|(entry, local)| {
                let source = owners.get(&entry.key).filter(|record| full && record.group == group);
                let report =
                    source.map(|record| Reporting::from_hours(starts, &record.snapshot.hourly)).unwrap_or_default();
                CachedUsage {
                    machine: local.name.clone(),
                    confirmed: source.map(|record| record.confirmed),
                    used: report.used,
                    threads: report.threads,
                }
            })
            .collect())
    }

    pub(super) fn catalogue_publications(&self) -> watch::Receiver<u64> {
        self.catalogue.published.subscribe()
    }

    pub(crate) async fn watch_catalogue(self: Arc<Self>, daemon: Weak<Daemon>) {
        tokio::select! {
            () = self.collect_catalogue(daemon) => {},
            () = self.push_catalogue() => {},
        }
    }

    /// A slow or disconnected hub cannot hold up local publication. Its next exchange also picks up missed edits.
    async fn push_catalogue(&self) {
        loop {
            self.catalogue.push.notified().await;
            if let Ok(roster) = self.roster()
                && let Some(hub) = roster.hub()
                && self.with_hub(hub)
            {
                let _ = self.sync_catalogue(hub).await;
            }
        }
    }

    /// Coalesce the summary, project and usage changes of a turn. A local-only daemon never runs Git for this.
    async fn collect_catalogue(&self, daemon: Weak<Daemon>) {
        let mut updates = self.list.catalogue_updates();
        let mut membership = self.follow();
        let mut repositories = self.catalogue.repositories.subscribe();
        let mut authority = None;
        let mut moving = false;
        let mut counted = None;
        membership.mark_changed();
        loop {
            let mut recheck = false;
            let fresh = tokio::select! {
                changed = repositories.changed() => {
                    if changed.is_err() {return}
                    recheck=true;
                    false
                }
                changed = membership.changed() => {
                    if changed.is_err() { return }
                    let Ok(roster) = self.roster() else { continue };
                    let next = roster.group_id().zip(roster.hub());
                    let resumed = moving && roster.moving.is_none();
                    moving = roster.moving.is_some();
                    if authority == next && !resumed { continue }
                    authority = next;
                    true
                }
                changed = updates.changed() => {
                    if changed.is_err() { return }
                    false
                }
            };
            if authority.is_none() {
                continue;
            }
            if !fresh {
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            let Some(daemon) = daemon.upgrade() else { return };
            let latest = *updates.borrow_and_update();
            let observed = if recheck { repositories.borrow_and_update().clone() } else { None };
            match self.publish_listing(&daemon, fresh, counted != Some(latest.usage), recheck, observed).await {
                Ok(()) => {
                    counted = Some(latest.usage);
                    if self.catalogue.collected.send_replace(Some(latest.revision)).is_none() {
                        self.catalogue.published.send_modify(|revision| *revision += 1);
                    }
                }
                Err(error) => {
                    self.catalogue.collected.send_replace(None);
                    eprintln!("lithiumd: could not update the group catalogue: {error}");
                }
            }
        }
    }

    async fn publish_listing(
        &self,
        daemon: &Arc<Daemon>,
        fresh: bool,
        recount: bool,
        recheck: bool,
        observed: Option<Vec<ProjectRepository>>,
    ) -> Result<(), String> {
        let roster = self.roster()?;
        let Some(group) = roster.group_id() else { return Ok(()) };
        let own = self.key()?.public();
        if fresh && roster.hub() == Some(own) && roster.moving.is_none() {
            let _accepting = lock(&self.catalogue.accepting);
            // A handover can accept a listing while project registration on the previous hub is frozen.
            let projects: Vec<_> = lock(&self.catalogue.owners)
                .iter_mut()
                .filter(|(key, record)| (**key == own || roster.enabled(**key)) && record.group == group)
                .map(|(key, held)| {
                    held.record.snapshot.restrict_projects(&roster, *key);
                    (*key, held.snapshot.projects.clone(), held.snapshot.repositories.clone())
                })
                .collect();
            for (owner, projects, repositories) in projects {
                self.register_projects(owner, &projects, &repositories)?;
            }
        }
        // A workspace subscription would start provider polling. The catalogue already follows changes separately.
        let mut threads = Vec::new();
        let mut children = Vec::new();
        let mut requests = Vec::new();
        let members: BTreeMap<_, _> = roster.members().map(|(entry, _)| (entry.key.member_id(), entry.key)).collect();
        for thread in daemon.threads() {
            let Some(held) = thread.hold_summary() else { continue };
            let summary = held.summary();
            if let Some(item) = summary.activity.input_item {
                requests.push((summary.id, item));
            }
            for child in &summary.remote_children {
                let owner = match &child.member {
                    Some(member) => members.get(member).copied(),
                    None => roster.member(&child.machine).map(|(entry, _)| entry.key),
                };
                if let Some(key) = owner {
                    children.push(Child(summary.id, key, child.thread));
                }
            }
            threads.push(metadata(summary));
        }
        // A task followed up in the thread it began names the same one again.
        children.sort_unstable();
        children.dedup();
        let projects = daemon.projects().local_listing();
        let (folders, hours) = {
            let owners = lock(&self.catalogue.owners);
            let previous = owners.get(&own).filter(|record| record.group == group && !fresh).map(|r| &r.snapshot);
            let same_folders = |snapshot: &&Snapshot| {
                snapshot.projects.len() == projects.len()
                    && snapshot.projects.iter().zip(&projects).all(|(a, b)| a.id == b.id && a.folder == b.folder)
            };
            let folders =
                previous.filter(|s| !recheck && same_folders(s)).map(|s| (s.repositories.clone(), s.scratch.clone()));
            (folders, previous.filter(|_| !recount).map(|s| s.hourly.clone()))
        };
        let (repositories, scratch) = match folders {
            Some(folders) => folders,
            None => {
                // A machine that runs no threads needs an eligible destination before the first scratch project exists.
                let scratch = daemon.scratch().folder(daemon.git()).await.ok();
                let repositories = match observed {
                    Some(observed) if observed.iter().map(|r| r.project).eq(projects.iter().map(|p| p.id)) => observed,
                    _ => daemon.projects().repositories(daemon.git()).await,
                };
                (repositories, scratch)
            }
        };
        let hourly = match hours {
            Some(hours) => hours,
            None => daemon.usage(None).await?,
        };
        let mut snapshot = Snapshot { threads, children, projects, repositories, scratch, hourly };
        // As every member that takes it will, so that one revision is the same listing on each of them.
        snapshot.restrict_projects(&roster, own);
        let confirmed = now();
        let mut revision = confirmed.max(1);
        if let Some(previous) = lock(&self.catalogue.owners).get(&own).filter(|held| held.group == group) {
            if !fresh && previous.snapshot == snapshot && previous.requests == requests {
                return Ok(());
            }
            revision = revision.max(previous.revision.saturating_add(1));
        }
        let record = Record { format: FORMAT.into(), version: VERSION, group, revision, confirmed, snapshot, requests };
        self.keep_listing(own, own, own, record)
    }

    fn keep_listing(
        &self,
        own: PublicKey,
        peer: PublicKey,
        owner: PublicKey,
        mut record: Record,
    ) -> Result<(), String> {
        let _accepting = lock(&self.catalogue.accepting);
        let roster = self.roster()?;
        let hub = roster.hub().ok_or("The group has no hub.")?;
        if Some(record.group) != roster.group_id()
            || (peer != own && !roster.enabled(peer))
            || (owner != own && (!roster.enabled(owner) || !roster.full(own)))
            || (owner == own && peer != own)
            || (peer != own && peer != hub && (hub != own || peer != owner))
        {
            return Err("The listing does not belong to this member.".into());
        }
        if owner != own {
            record.snapshot.restrict_projects(&roster, owner);
        }
        let project_change = {
            let owners = lock(&self.catalogue.owners);
            let previous = owners.get(&owner).filter(|held| held.group == record.group);
            if previous.is_some_and(|held| held.known() >= record.revision) {
                return Ok(());
            }
            previous.is_none_or(|held| {
                held.snapshot.projects != record.snapshot.projects
                    || held.snapshot.repositories != record.snapshot.repositories
            })
        };
        if own == hub && roster.moving.is_none() && project_change {
            self.register_projects(owner, &record.snapshot.projects, &record.snapshot.repositories)?;
        }
        {
            // The member could have left while its projects were being registered.
            let _writing = lock(&self.writing);
            let roster = self.roster()?;
            if roster.group_id() != Some(record.group)
                || roster.hub() != Some(hub)
                || (owner != own && (!roster.enabled(owner) || !roster.full(own)))
                || (peer != own && !roster.enabled(peer))
            {
                return Err("Group changed during catalogue update.".into());
            }
            let mut owners = lock(&self.catalogue.owners);
            crate::store::replace(&self.directory.join(filename(owner)), &encode(&record)).map_err(said)?;
            match owners.get_mut(&owner).filter(|held| held.group == record.group) {
                Some(held) => held.replace(record),
                None => _ = owners.insert(owner, record.into()),
            }
            if own == hub {
                self.catalogue.published.send_modify(|revision| *revision += 1);
            } else if owner == own {
                self.catalogue.push.notify_one();
            }
        }
        if owner != own {
            self.catalogue.changed.send_replace(());
        }
        Ok(())
    }

    pub(super) fn catalogue_packet(&self, peer: PublicKey, incoming: Option<Packet>) -> Result<Packet, String> {
        if !self.with_hub(peer) {
            return Err("Catalogue exchange needs the hub.".into());
        }
        let roster = self.roster()?;
        let own = self.key()?.public();
        let group = roster.group_id().ok_or("The group has no hub.")?;
        let hub = roster.hub().ok_or("The group has no hub.")?;
        let (theirs, mut pending, takes_changes) = if let Some(mut packet) = incoming {
            if packet.group != group {
                return Err("The catalogue belongs to another group.".into());
            }
            if let Some((owner, sent)) = packet.next {
                let requests = packet.requests.remove(&owner).unwrap_or_default();
                if let Some(record) = self.catalogue.received(group, owner, sent) {
                    self.keep_listing(own, peer, owner, Record { requests, ..record })?;
                }
            }
            (packet.known, packet.requests, packet.changes)
        } else {
            Default::default()
        };
        let _writing = lock(&self.writing);
        let roster = self.roster()?;
        if roster.group_id() != Some(group) || roster.hub() != Some(hub) || !roster.enabled(peer) {
            return Err("The group changed during catalogue exchange.".into());
        }
        let mut owners = lock(&self.catalogue.owners);
        let mut known = BTreeMap::new();
        let mut requests = BTreeMap::new();
        let mut next = None;
        for owner in
            std::iter::once(own).chain(roster.members().filter(|(_, local)| !local.off).map(|(entry, _)| entry.key))
        {
            if !roster.full(peer) && owner != peer || !roster.full(own) && owner != own {
                continue;
            }
            let held = owners.get_mut(&owner).filter(|held| held.group == group);
            let Some(held) = held else {
                known.insert(owner, 0);
                continue;
            };
            // A restarted member may already have the full listing on disk. Restore just
            // the request numbers from the same revision, and only from its authority.
            if owner != own
                && (peer == hub || peer == owner)
                && held.requests.is_empty()
                && theirs.get(&owner) == Some(&held.revision)
                && let Some(input) = pending.remove(&owner)
            {
                held.record.requests = input;
                self.catalogue.changed.send_replace(());
            }
            known.insert(owner, held.known());
            if owner == peer || (own != hub && owner != own) {
                continue;
            }
            // A member sends its own request numbers on the first round. The hub
            // replies only for owners the recipient included in its catalogue.
            if (own != hub || theirs.contains_key(&owner)) && !held.requests.is_empty() {
                requests.insert(owner, held.requests.clone());
            }
            if next.is_none()
                && let Some(&revision) = theirs.get(&owner)
                && revision < held.revision
            {
                next = Some((owner, held.sent_since(revision, takes_changes)));
            }
        }
        Ok(Packet { group, known, requests, changes: true, next })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machines::exchange::{Answer, Request, ask_direct};
    use crate::machines::tests::paired;

    fn listing(group: [u8; 16], projects: Vec<Project>) -> Record {
        let snapshot = Snapshot {
            threads: vec![],
            children: vec![],
            projects,
            repositories: vec![],
            scratch: Some("private folder".into()),
            hourly: UsageReport::default(),
        };
        Record { format: FORMAT.into(), version: VERSION, group, revision: 1, confirmed: 1, snapshot, requests: vec![] }
    }

    #[tokio::test]
    async fn a_machine_with_limited_access_claiming_to_need_the_whole_catalogue_gets_only_its_own_revision() {
        let (hub, worker, address) = paired().await;
        let peer = worker.machines.key().unwrap();
        let own = hub.machines.key().unwrap().public();
        let group = hub.machines.roster().unwrap().group_id().unwrap();
        hub.machines.keep_listing(own, own, own, listing(group, vec![])).unwrap();
        let known = [(own, 0), (peer.public(), 0)].into();
        let packet = Packet { group, known, requests: Default::default(), changes: true, next: None };
        let request = Request::Catalogue { packet: Box::new(packet) };
        let ask = async || {
            let Ok(Answer::Catalogue { packet }) = ask_direct(&peer, &own, vec![address], &request).await else {
                panic!("the hub did not answer the catalogue request")
            };
            packet
        };
        assert!(!ask().await.empty());
        hub.demote(peer.public()).await;
        let reply = ask().await;
        assert!(reply.empty() && reply.requests.is_empty());
        assert_eq!(reply.known, [(peer.public(), 0)].into());
    }
}
