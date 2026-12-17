//! Each owner numbers its own listings. A member gives the hub only its own, the hub gives each member
//! the ones it lacks. Replacing a listing retires deleted threads and their counts together. Hourly totals
//! already include anonymous usage and never have to be added to an earlier copy of the same owner's.

use super::{Machines, PublicKey, files, lock, said};
use crate::{daemon::Daemon, projects::now, usage::Reporting};
use lithium_protocol::{
    CachedListing, CachedUsage, Project, ProjectRepository, RemoteChild, ThreadId, ThreadSummary, UsageReport, encode,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;
use tokio::sync::{Notify, watch};

const FORMAT: &str = "lithium-catalogue";

pub(super) struct Catalogue {
    /// Serialize project registration with its listing, including when two exchanges overlap.
    accepting: Mutex<()>,
    owners: Mutex<BTreeMap<PublicKey, Record>>,
    changed: watch::Sender<()>,
    published: watch::Sender<u64>,
    push: Notify,
    repositories: watch::Sender<Option<Vec<ProjectRepository>>>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Record {
    format: String,
    version: u32,
    group: [u8; 16],
    revision: u64,
    confirmed: u64,
    snapshot: Snapshot,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Snapshot {
    threads: Vec<ThreadSummary>,
    children: Vec<(ThreadId, PublicKey, ThreadId)>,
    projects: Vec<Project>,
    repositories: Vec<ProjectRepository>,
    scratch: Option<String>,
    hourly: UsageReport,
}

/// One owner per round keeps the size of a message independent of the number of machines.
#[derive(Serialize, Deserialize)]
pub(super) struct Packet {
    group: [u8; 16],
    known: BTreeMap<PublicKey, u64>,
    next: Option<(PublicKey, Record)>,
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
    format!("catalogue-{}.json", files::hex(&owner.0))
}

impl Catalogue {
    pub(super) fn open(directory: &Path) -> Self {
        let catalogue = Self {
            accepting: Mutex::default(),
            owners: Mutex::default(),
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
                    lock(&catalogue.owners).insert(owner, record);
                }
                Ok(_) => {}
                Err(error) => eprintln!("lithiumd: could not read a catalogue listing: {error}"),
            }
        }
        catalogue
    }

    pub(super) fn forget(&self, directory: &Path, owner: PublicKey) {
        let mut owners = lock(&self.owners);
        if owners.remove(&owner).is_some() {
            if let Err(error) = std::fs::remove_file(directory.join(filename(owner))) {
                eprintln!("lithiumd: could not remove a former member's catalogue listing: {error}");
            }
            self.changed.send_replace(());
        }
    }
}

impl Machines {
    /// A sleeping or disconnected owner's data remains visible, but cannot authorize an action.
    pub(crate) fn cached_listings(&self) -> Result<Vec<CachedListing>, String> {
        let roster = self.roster()?;
        let Some(group) = roster.group_id() else { return Ok(Vec::new()) };
        let own = self.key()?.public();
        let mut listings = Vec::new();
        {
            let owners = lock(&self.catalogue.owners);
            for (entry, local) in roster.members().filter(|(_, local)| !local.off) {
                let Some(record) = owners.get(&entry.key).filter(|record| record.group == group) else { continue };
                let snapshot = &record.snapshot;
                let mut threads = snapshot.threads.clone();
                for &(parent, member, thread) in &snapshot.children {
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
        let owners = lock(&self.catalogue.owners);
        Ok(roster
            .members()
            .filter(|(_, local)| !local.off)
            .map(|(entry, local)| {
                let source = owners.get(&entry.key).filter(|record| record.group == group);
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
            match self.publish_listing(&daemon, fresh, counted != Some(latest), recheck, observed).await {
                Ok(()) => counted = Some(latest),
                Err(error) => eprintln!("lithiumd: could not update the group catalogue: {error}"),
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
                .iter()
                .filter(|(key, record)| (**key == own || roster.enabled(**key)) && record.group == group)
                .map(|(key, record)| (*key, record.snapshot.projects.clone(), record.snapshot.repositories.clone()))
                .collect();
            for (owner, projects, repositories) in projects {
                self.register_projects(owner, &projects, &repositories)?;
            }
        }
        // A workspace subscription would start provider polling. The catalogue already follows changes separately.
        let mut threads = Vec::new();
        let mut children = Vec::new();
        let members: BTreeMap<_, _> = roster.members().map(|(entry, _)| (entry.key.member_id(), entry.key)).collect();
        for thread in daemon.threads() {
            let Some(held) = thread.hold_summary() else { continue };
            let summary = held.summary();
            for child in &summary.remote_children {
                let owner = match &child.member {
                    Some(member) => members.get(member).copied(),
                    None => roster.member(&child.machine).map(|(entry, _)| entry.key),
                };
                if let Some(key) = owner {
                    children.push((summary.id, key, child.thread));
                }
            }
            threads.push(metadata(summary));
        }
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
                // Controllers need an eligible destination before the first scratch project exists.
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
        let snapshot = Snapshot { threads, children, projects, repositories, scratch, hourly };
        let confirmed = now();
        let mut revision = confirmed.max(1);
        if let Some(previous) = lock(&self.catalogue.owners).get(&own).filter(|held| held.group == group) {
            if !fresh && previous.snapshot == snapshot {
                return Ok(());
            }
            revision = revision.max(previous.revision.saturating_add(1));
        }
        let record = Record { format: FORMAT.into(), version: 1, group, revision, confirmed, snapshot };
        self.keep_listing(own, own, own, record)
    }

    fn keep_listing(&self, own: PublicKey, peer: PublicKey, owner: PublicKey, record: Record) -> Result<(), String> {
        let _accepting = lock(&self.catalogue.accepting);
        let roster = self.roster()?;
        let hub = roster.hub().ok_or("The group has no hub.")?;
        if Some(record.group) != roster.group_id()
            || (peer != own && !roster.enabled(peer))
            || (owner != own && !roster.enabled(owner))
            || (owner == own && peer != own)
            || (peer != own && peer != hub && (hub != own || peer != owner))
        {
            return Err("The listing does not belong to this member.".into());
        }
        let current = |held: &Record| held.group == record.group && held.revision >= record.revision;
        let project_change = {
            let owners = lock(&self.catalogue.owners);
            let previous = owners.get(&owner).filter(|held| held.group == record.group);
            if previous.is_some_and(current) {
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
                || (owner != own && !roster.enabled(owner))
                || (peer != own && !roster.enabled(peer))
            {
                return Err("Group changed during catalogue update.".into());
            }
            let mut owners = lock(&self.catalogue.owners);
            crate::store::replace(&self.directory.join(filename(owner)), &encode(&record)).map_err(said)?;
            owners.insert(owner, record);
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
        let theirs = if let Some(packet) = incoming {
            if packet.group != group {
                return Err("The catalogue belongs to another group.".into());
            }
            if let Some((owner, record)) = packet.next {
                self.keep_listing(own, peer, owner, record)?;
            }
            packet.known
        } else {
            BTreeMap::new()
        };
        let _writing = lock(&self.writing);
        let roster = self.roster()?;
        if roster.group_id() != Some(group) || roster.hub() != Some(hub) || !roster.enabled(peer) {
            return Err("The group changed during catalogue exchange.".into());
        }
        let owners = lock(&self.catalogue.owners);
        let mut known = BTreeMap::new();
        let mut next = None;
        for owner in
            std::iter::once(own).chain(roster.members().filter(|(_, local)| !local.off).map(|(entry, _)| entry.key))
        {
            let record = owners.get(&owner).filter(|record| record.group == group);
            known.insert(owner, record.map_or(0, |record| record.revision));
            if owner != peer
                && (own == hub || owner == own)
                && next.is_none()
                && let Some(record) = record
                && theirs.get(&owner).is_some_and(|revision| *revision < record.revision)
            {
                next = Some((owner, record.clone()));
            }
        }
        Ok(Packet { group, known, next })
    }
}
