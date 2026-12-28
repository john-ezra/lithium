//! Each owner numbers its own listings. A member gives the hub only its own, the hub gives each member
//! the ones it lacks. Replacing a listing retires deleted threads and their counts together. Hourly totals
//! already include anonymous usage and never have to be added to an earlier copy of the same owner's.

use super::{Machines, PublicKey, Roster, files, lock, said};
use crate::{daemon::Daemon, projects::now, usage::Reporting};
use lithium_protocol::{
    CachedListing, CachedUsage, ItemId, Project, ProjectRepository, RemoteChild, ThreadId, ThreadSummary, UsageReport,
    encode,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};
use tokio::sync::{Notify, watch};

const FORMAT: &str = "lithium-catalogue";
const CATALOGUE_FLUSH_EVERY: Duration = Duration::from_secs(15);
const HANDOVER_FLUSH_WINDOW: Duration = Duration::from_secs(60);

#[derive(Default)]
struct CatalogueState {
    owners: BTreeMap<PublicKey, Arc<Record>>,
    dirty: BTreeSet<PublicKey>,
}

pub(super) struct Catalogue {
    directory: PathBuf,
    /// Serialize project registration with its listing, including when two exchanges overlap.
    accepting: Mutex<()>,
    /// Serialize disk writes and deletions of `catalogue-<owner>.json`, never acquired inside `writing` or `state`.
    flushing: Mutex<()>,
    state: Mutex<CatalogueState>,
    dirty_ready: Notify,
    handover_until: Mutex<Option<Instant>>,
    collected: watch::Sender<Option<u64>>,
    subscribers: Mutex<BTreeMap<PublicKey, Subscriber>>,
    via_hub: Mutex<Option<HubReport>>,
    changed: watch::Sender<()>,
    published: watch::Sender<u64>,
    push: Notify,
    repositories: watch::Sender<Option<Vec<ProjectRepository>>>,
}

impl Drop for Catalogue {
    fn drop(&mut self) {
        if let Err(error) = self.flush_sync() {
            eprintln!("lithiumd: could not save a catalogue listing: {error}");
        }
    }
}

pub(crate) struct FlushCatalogueOnDrop(Arc<Machines>);

impl Drop for FlushCatalogueOnDrop {
    fn drop(&mut self) {
        if let Err(error) = self.0.catalogue.flush_sync() {
            eprintln!("lithiumd: could not save a catalogue listing: {error}");
        }
    }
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
    children: Vec<(ThreadId, PublicKey, ThreadId)>,
    projects: Vec<Project>,
    repositories: Vec<ProjectRepository>,
    scratch: Option<String>,
    hourly: UsageReport,
}

impl Snapshot {
    // A Worker can describe its folders, but cannot supply group actions or agent defaults.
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

/// Matches every field [`metadata`] and [`Machines::publish_listing`] copy from a [`ThreadSummary`].
pub(crate) fn summary_affects_catalogue(before: &ThreadSummary, after: &ThreadSummary) -> bool {
    let ThreadSummary {
        id,
        project,
        started_by,
        agent,
        folder: _,
        title,
        state,
        head,
        worktree,
        parent,
        handed_off_from,
        side_chat,
        unseen,
        place,
        titling: _,
        pull_request,
        issue_keys,
        tasks_running,
        commands_running,
        activity,
        remote_children,
        active,
        allowed: _,
    } = before;
    *id != after.id
        || *project != after.project
        || *started_by != after.started_by
        || *agent != after.agent
        || *title != after.title
        || *state != after.state
        || *head != after.head
        || *worktree != after.worktree
        || *parent != after.parent
        || *handed_off_from != after.handed_off_from
        || *side_chat != after.side_chat
        || *unseen != after.unseen
        || *place != after.place
        || *pull_request != after.pull_request
        || *issue_keys != after.issue_keys
        || *tasks_running != after.tasks_running
        || *commands_running != after.commands_running
        || activity.input_item != after.activity.input_item
        || *remote_children != after.remote_children
        || *active != after.active
}

fn filename(owner: PublicKey) -> String {
    format!("catalogue-{}.json", files::hex(&owner.0))
}

impl Catalogue {
    pub(super) fn open(directory: &Path, roster: Option<&Roster>, own: Option<PublicKey>) -> Self {
        let catalogue = Self {
            directory: directory.to_owned(),
            accepting: Mutex::default(),
            flushing: Mutex::default(),
            state: Mutex::default(),
            dirty_ready: Notify::new(),
            handover_until: Mutex::default(),
            collected: watch::channel(None).0,
            subscribers: Mutex::default(),
            via_hub: Mutex::default(),
            changed: watch::channel(()).0,
            published: watch::channel(0).0,
            push: Notify::new(),
            repositories: watch::channel(None).0,
        };
        let Some(roster) = roster else { return catalogue };
        let Some(group) = roster.group_id() else { return catalogue };
        let Some(own) = own else { return catalogue };
        let mut state = lock(&catalogue.state);
        for owner in roster.member_keys().into_iter().chain([own]) {
            match files::read::<Record>(directory, &filename(owner), FORMAT) {
                Ok(Some(record)) if record.group == group => {
                    state.owners.insert(owner, Arc::new(record));
                }
                Ok(_) => {}
                Err(error) => eprintln!("lithiumd: could not read a catalogue listing: {error}"),
            }
        }
        drop(state);
        catalogue
    }

    pub(super) fn forget(&self, directory: &Path, owner: PublicKey) {
        lock(&self.subscribers).remove(&owner);
        let _flushing = lock(&self.flushing);
        let removed = {
            let mut state = lock(&self.state);
            state.dirty.remove(&owner);
            state.owners.remove(&owner).is_some()
        };
        if removed {
            if let Err(error) = std::fs::remove_file(directory.join(filename(owner)))
                && error.kind() != std::io::ErrorKind::NotFound
            {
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
        let state = lock(&self.state);
        let mut current = BTreeMap::new();
        for (&key, record) in state.owners.iter() {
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

    /// Writes every dirty catalogue listing to disk outside the roster and catalogue state locks.
    pub(super) fn flush_sync(&self) -> Result<(), String> {
        if lock(&self.state).dirty.is_empty() {
            return Ok(());
        }
        let _flushing = lock(&self.flushing);
        let batch: Vec<(PublicKey, Arc<Record>)> = {
            let mut state = lock(&self.state);
            let mut missing = Vec::new();
            let mut batch = Vec::with_capacity(state.dirty.len());
            for &owner in &state.dirty {
                if let Some(record) = state.owners.get(&owner) {
                    batch.push((owner, Arc::clone(record)));
                } else {
                    missing.push(owner);
                }
            }
            for owner in missing {
                state.dirty.remove(&owner);
            }
            batch
        };
        let mut failed = None;
        for (owner, record) in batch {
            let current = lock(&self.state).owners.get(&owner).is_some_and(|held| held.group == record.group);
            if !current {
                continue;
            }
            let bytes = encode(&*record);
            match crate::store::replace(&self.directory.join(filename(owner)), &bytes) {
                Ok(()) => {
                    let mut state = lock(&self.state);
                    if state
                        .owners
                        .get(&owner)
                        .is_none_or(|held| held.group == record.group && held.revision == record.revision)
                    {
                        state.dirty.remove(&owner);
                    }
                }
                Err(error) => {
                    if failed.is_none() {
                        failed = Some(said(error));
                    }
                }
            }
        }
        failed.map_or(Ok(()), Err)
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
        let own = self.own_public()?;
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
            let state = lock(&self.catalogue.state);
            for (entry, local) in roster.members().filter(|(_, local)| !local.off) {
                let Some(record) = state.owners.get(&entry.key).filter(|record| record.group == group) else {
                    continue;
                };
                let snapshot = &record.snapshot;
                let mut threads = snapshot.threads.clone();
                for &(thread, item) in &record.requests {
                    if let Ok(at) = threads.binary_search_by_key(&thread.0, |summary| summary.id.0) {
                        threads[at].activity.input_item = Some(item);
                    }
                }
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
        if !roster.full(self.own_public()?) {
            return Ok(Vec::new());
        }
        let state = lock(&self.catalogue.state);
        Ok(roster
            .members()
            .filter(|(_, local)| !local.off)
            .map(|(entry, local)| {
                let source = state.owners.get(&entry.key).filter(|record| record.group == group);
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

    pub(super) fn mark_handover_pending(&self, pending: bool) {
        *lock(&self.catalogue.handover_until) = pending.then(|| Instant::now() + HANDOVER_FLUSH_WINDOW);
    }

    pub(super) fn handover_pending(&self) -> bool {
        let mut until = lock(&self.catalogue.handover_until);
        if until.is_some_and(|deadline| Instant::now() < deadline) {
            true
        } else {
            *until = None;
            false
        }
    }

    pub(crate) fn flush_on_drop(self: &Arc<Self>) -> FlushCatalogueOnDrop {
        FlushCatalogueOnDrop(Arc::clone(self))
    }

    pub(super) async fn flush_catalogue(self: &Arc<Self>) -> Result<(), String> {
        if lock(&self.catalogue.state).dirty.is_empty() {
            return Ok(());
        }
        let machines = Arc::clone(self);
        tokio::task::spawn_blocking(move || machines.catalogue.flush_sync()).await.map_err(|error| error.to_string())?
    }

    async fn flush_catalogue_periodically(self: &Arc<Self>) {
        loop {
            let notified = self.catalogue.dirty_ready.notified();
            if lock(&self.catalogue.state).dirty.is_empty() {
                notified.await;
            }
            tokio::time::sleep(CATALOGUE_FLUSH_EVERY).await;
            if let Err(error) = self.flush_catalogue().await {
                eprintln!("lithiumd: could not save a catalogue listing: {error}");
            }
        }
    }

    pub(crate) async fn watch_catalogue(self: Arc<Self>, daemon: Weak<Daemon>) {
        let _flush = self.flush_on_drop();
        tokio::select! {
            () = self.collect_catalogue(daemon) => {},
            () = self.push_catalogue() => {},
            () = self.flush_catalogue_periodically() => {},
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
        let own = self.own_public()?;
        if fresh && roster.hub() == Some(own) && roster.moving.is_none() {
            let _accepting = lock(&self.catalogue.accepting);
            // A handover can accept a listing while project registration on the previous hub is frozen.
            let projects: Vec<_> = lock(&self.catalogue.state)
                .owners
                .iter_mut()
                .filter(|(key, record)| (**key == own || roster.enabled(**key)) && record.group == group)
                .map(|(key, record)| {
                    if !roster.full(*key) {
                        Arc::make_mut(record).snapshot.restrict_projects(&roster, *key);
                    }
                    (*key, record.snapshot.projects.clone(), record.snapshot.repositories.clone())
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
                    children.push((summary.id, key, child.thread));
                }
            }
            threads.push(metadata(summary));
        }
        let projects = daemon.projects().local_listing();
        let (folders, hours) = {
            let state = lock(&self.catalogue.state);
            let previous = state.owners.get(&own).filter(|record| record.group == group && !fresh).map(|r| &r.snapshot);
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
        if let Some(previous) = lock(&self.catalogue.state).owners.get(&own).filter(|held| held.group == group) {
            if !fresh && previous.snapshot == snapshot && previous.requests == requests {
                return Ok(());
            }
            revision = revision.max(previous.revision.saturating_add(1));
        }
        let record = Record { format: FORMAT.into(), version: 1, group, revision, confirmed, snapshot, requests };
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
        let current = |held: &Arc<Record>| held.group == record.group && held.revision >= record.revision;
        let project_change = {
            let state = lock(&self.catalogue.state);
            let previous = state.owners.get(&owner).filter(|held| held.group == record.group);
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
                || (owner != own && (!roster.enabled(owner) || !roster.full(own)))
                || (peer != own && !roster.enabled(peer))
            {
                return Err("Group changed during catalogue update.".into());
            }
            let mut state = lock(&self.catalogue.state);
            state.owners.insert(owner, Arc::new(record));
            state.dirty.insert(owner);
            self.catalogue.dirty_ready.notify_one();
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
        let own = self.own_public()?;
        let group = roster.group_id().ok_or("The group has no hub.")?;
        let hub = roster.hub().ok_or("The group has no hub.")?;
        let (theirs, mut pending) = if let Some(mut packet) = incoming {
            if packet.group != group {
                return Err("The catalogue belongs to another group.".into());
            }
            if let Some((owner, mut record)) = packet.next {
                record.requests = packet.requests.remove(&owner).unwrap_or_default();
                self.keep_listing(own, peer, owner, record)?;
            }
            (packet.known, packet.requests)
        } else {
            Default::default()
        };
        let _writing = lock(&self.writing);
        let roster = self.roster()?;
        if roster.group_id() != Some(group) || roster.hub() != Some(hub) || !roster.enabled(peer) {
            return Err("The group changed during catalogue exchange.".into());
        }
        let mut state = lock(&self.catalogue.state);
        let mut known = BTreeMap::new();
        let mut requests = BTreeMap::new();
        let mut next = None;
        for owner in
            std::iter::once(own).chain(roster.members().filter(|(_, local)| !local.off).map(|(entry, _)| entry.key))
        {
            if !roster.full(peer) && owner != peer || !roster.full(own) && owner != own {
                continue;
            }
            let record = state.owners.get_mut(&owner).filter(|record| record.group == group);
            let Some(record) = record else {
                known.insert(owner, 0);
                continue;
            };
            // A restarted member may already have the full listing on disk. Restore just
            // the request numbers from the same revision, and only from its authority.
            if owner != own
                && (peer == hub || peer == owner)
                && record.requests.is_empty()
                && theirs.get(&owner) == Some(&record.revision)
                && let Some(input) = pending.remove(&owner)
            {
                Arc::make_mut(record).requests = input;
                self.catalogue.changed.send_replace(());
            }
            known.insert(owner, record.revision);
            if owner == peer || (own != hub && owner != own) {
                continue;
            }
            // A member sends its own request numbers on the first round. The hub
            // replies only for owners the recipient included in its catalogue.
            if (own != hub || theirs.contains_key(&owner)) && !record.requests.is_empty() {
                requests.insert(owner, record.requests.clone());
            }
            if next.is_none() && theirs.get(&owner).is_some_and(|revision| *revision < record.revision) {
                next = Some((owner, (**record).clone()));
            }
        }
        Ok(Packet { group, known, requests, next })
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
        Record { format: FORMAT.into(), version: 1, group, revision: 1, confirmed: 1, snapshot, requests: vec![] }
    }

    #[tokio::test]
    async fn a_worker_claiming_to_need_the_whole_catalogue_gets_only_its_own_revision() {
        let (hub, worker, address) = paired().await;
        let peer = worker.machines.key().unwrap();
        let own = hub.machines.key().unwrap().public();
        let group = hub.machines.roster().unwrap().group_id().unwrap();
        hub.machines.keep_listing(own, own, own, listing(group, vec![])).unwrap();
        let known = [(own, 0), (peer.public(), 0)].into();
        let packet = Packet { group, known, requests: Default::default(), next: None };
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

    #[tokio::test]
    async fn debounced_catalogue_persists_on_flush_and_forget_prevents_resurrection() {
        let (hub, member, _) = paired().await;
        let own = hub.machines.own_public().unwrap();
        let peer = member.machines.own_public().unwrap();
        let group = hub.machines.roster().unwrap().group_id().unwrap();
        let path = hub.machines.directory.join(filename(peer));

        hub.machines.keep_listing(own, peer, peer, listing(group, vec![])).unwrap();
        assert_eq!(hub.machines.cached_listings().unwrap().len(), 1);
        assert!(!path.exists(), "keep_listing should defer disk persistence");

        hub.machines.flush_catalogue().await.unwrap();
        assert!(path.exists(), "explicit flush should persist catalogue file");

        let mut newer = listing(group, vec![]);
        newer.revision = 2;
        hub.machines.keep_listing(own, peer, peer, newer).unwrap();
        hub.machines.catalogue.forget(&hub.machines.directory, peer);
        hub.machines.flush_catalogue().await.unwrap();
        assert!(!path.exists(), "flushing must not resurrect a forgotten member's catalogue");
    }
}
