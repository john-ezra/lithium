use super::streams::Source;
use super::{Connection, Replying};
use crate::daemon::{Daemon, no_such_thread};
use crate::machines::Standing;
use crate::terminal::{Feed, TerminalFollower, TerminalOpening};
use crate::thread::{ListChange, ListChanges};
use lithium_protocol::{
    CachedListing, Ended, Failure, GroupUpdate, HeldListing, RequestId, ScheduleList, Streamed, Subscription,
    TerminalEvent, TerminalNumber, ThreadId, Workspace, WorkspaceUpdate, request,
};
use std::collections::BTreeMap;
use std::sync::Arc;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::watch;

impl<W> Connection<'_, W> {
    /// Ends this connection's earlier following of the terminal as left.
    pub(super) fn follow_terminal<S: Subscription<Item = TerminalEvent, Outcome = ()>>(
        &mut self,
        request: RequestId,
        asked: &S,
        at: (ThreadId, TerminalNumber),
        opened: Option<TerminalOpening>,
    ) -> Replying {
        if let Some(&(_, earlier)) = self.terminals.get(&at) {
            self.leave_stream(earlier);
        }
        let source = match opened {
            Some(TerminalOpening::Terminal(terminal, feed)) => {
                self.terminals.insert(at, (terminal, request));
                Ok(Some(feed))
            }
            Some(TerminalOpening::Ended) => Ok(None),
            Some(TerminalOpening::Failed(reason)) => Err(Failure::failed(reason)),
            None => Err(Failure::not_found(no_such_thread(at.0))),
        };
        self.open_stream(asked.replier(request), asked.streamer(request), source)
    }

    pub(super) fn followed_terminal(&self, at: (ThreadId, TerminalNumber)) -> Result<&TerminalFollower, Failure> {
        let unfollowed = || Failure::not_found("this connection does not follow that terminal");
        self.terminals.get(&at).map(|(terminal, _)| terminal).ok_or_else(unfollowed)
    }
}

/// A terminal followed, or `None` for one that had already ended, whose stream completes at once.
impl Source<TerminalEvent, ()> for Option<Feed> {
    async fn next(&mut self) -> Streamed<TerminalEvent, ()> {
        let event = match self {
            Some(feed) => feed.next().await,
            None => None,
        };
        event.map_or(Streamed::End(Ended::Completed(())), Streamed::Item)
    }
}

/// What the workspace's stream says: the workspace as it stands, then each of its changes, numbered by the workspace's
/// count. A connection that falls behind is sent it whole again.
pub(super) struct WorkspaceFeed {
    linked: bool,
    /// Whether the client asked for the proxy connections' addresses, as
    /// [`lithium_protocol::request::Workspace`] says.
    addresses: bool,
    resumable: bool,
    held: Option<HeldListing>,
    daemon: Arc<Daemon>,
    /// `None` until the workspace is next read whole.
    changes: Option<ListChanges>,
}

impl WorkspaceFeed {
    pub(super) fn of(daemon: Arc<Daemon>, linked: bool, resumable: bool, asked: request::Workspace) -> Self {
        Self { daemon, linked, resumable, held: asked.held, addresses: asked.proxy_addresses, changes: None }
    }
}

impl Source<(u64, WorkspaceUpdate), ()> for WorkspaceFeed {
    async fn next(&mut self) -> Streamed<(u64, WorkspaceUpdate), ()> {
        loop {
            let Some(changes) = &mut self.changes else {
                let (at, mut workspace, changes) = whole(&self.daemon, self.addresses).await;
                if self.linked {
                    for thread in &mut workspace.threads {
                        self.daemon.machines.linked_summary(thread);
                    }
                }
                self.changes = Some(changes);
                // After `whole`, so its Git check for scratch never waits behind reading every folder's head.
                self.daemon.read_heads();
                // Only now, since the limits are asked for, and the models ahead, only while the workspace is followed.
                self.daemon.accounts().subscriptions().asking().look();
                self.daemon.proxies().look();
                self.daemon.agents().look();
                let mut workspace = Box::new(workspace);
                let update = if self.resumable {
                    let (start, gone) = self.daemon.recent_listings.prepare(&mut workspace.threads, self.held.take());
                    WorkspaceUpdate::Resumable { workspace, start, gone }
                } else {
                    WorkspaceUpdate::Snapshot { workspace }
                };
                return Streamed::Item((at, update));
            };
            match changes.numbered().await {
                Ok((number, mut change)) => {
                    if self.linked
                        && let ListChange::Listed(thread) = &mut change
                    {
                        self.daemon.machines.linked_summary(thread);
                    }
                    return Streamed::Item((number, update(&self.daemon, change, self.addresses)));
                }
                Err(RecvError::Lagged(_)) => self.changes = None,
                Err(RecvError::Closed) => return Streamed::End(Ended::Failed(stopping())),
            }
        }
    }
}

/// The workspace as it stands at the count it is read at, and its changes after. What the list leaves out is read
/// after it, and so is as new, or newer, as the changes that follow say again.
async fn whole(daemon: &Daemon, addresses: bool) -> (u64, Workspace, ListChanges) {
    let (threads, changes, projects) = daemon.list();
    let (agents, remembered) = (daemon.agents(), daemon.remembered());
    let defaults = *remembered.follow_defaults().borrow();
    let workspace = Workspace {
        favorites: daemon.machines.favorites(),
        agents: agents.offered(),
        choosing: agents.choosing(),
        accounts: daemon.accounts().listed(agents),
        proxies: daemon.proxies().listed_to(addresses),
        projects,
        remembered: remembered.choices(),
        threads,
        default_mode: defaults.mode,
        agents_start_fast: defaults.agents_start_fast,
        keep_awake: defaults.offered_keep_awake(),
        remove_worktrees_on_archive: Some(defaults.remove_worktrees_on_archive),
        last_agent: remembered.last_agent(),
        writer: remembered.writer(),
        writers: agents.writers(),
        scratch: daemon.scratch().folder(daemon.git()).await.ok(),
        not_loaded: daemon.not_loaded(),
    };
    (changes.count(), workspace, changes)
}

fn stopping() -> Failure {
    Failure::failed("the daemon is stopping")
}

fn update(daemon: &Daemon, change: ListChange, addresses: bool) -> WorkspaceUpdate {
    match change {
        ListChange::Listed(thread) => WorkspaceUpdate::Listed { thread },
        ListChange::Unlisted(thread) => WorkspaceUpdate::Unlisted { thread },
        ListChange::Project(project) => WorkspaceUpdate::ProjectListed { project },
        ListChange::ProjectGone(project) => WorkspaceUpdate::ProjectUnlisted { project },
        ListChange::Remembered(agent, remembered) => WorkspaceUpdate::Remembered { agent, remembered },
        ListChange::Models(agent, models) => WorkspaceUpdate::Models { agent, models },
        ListChange::Accounts => WorkspaceUpdate::Accounts {
            agents: daemon.agents().offered(),
            choosing: daemon.agents().choosing(),
            accounts: daemon.accounts().listed(daemon.agents()),
            proxies: daemon.proxies().listed_to(addresses),
        },
        ListChange::ConfigurationChanged => WorkspaceUpdate::ConfigurationChanged,
        ListChange::Commands(agent, folder, commands) => WorkspaceUpdate::Commands { agent, folder, commands },
        ListChange::NewThreads(mode, agent) => WorkspaceUpdate::NewThreads { mode, agent },
        ListChange::AgentSettings { agents_start_fast, keep_awake, remove_worktrees_on_archive } => {
            WorkspaceUpdate::AgentSettings {
                agents_start_fast,
                keep_awake,
                remove_worktrees_on_archive: Some(remove_worktrees_on_archive),
            }
        }
        ListChange::LinearChanged => WorkspaceUpdate::LinearChanged,
        ListChange::Favorites(favorites) => WorkspaceUpdate::Favorites { favorites },
        ListChange::Writer(writer) => WorkspaceUpdate::Writer { writer, writers: daemon.agents().writers() },
    }
}

/// What the group's stream says: the machines, unless they cannot be read, and how the daemon may be reached, then each
/// time either changes, and what the other machines list as that does.
pub(super) struct GroupFeed {
    daemon: Arc<Daemon>,
    /// Whether an app of this machine follows, which alone is told of the machine's phones: a phone administers
    /// nothing, and has no use for the others' names.
    local: bool,
    /// The other machines' listings as the client's copy has them, where it asked for their changes.
    told: Option<BTreeMap<String, CachedListing>>,
    /// Only the first set of listings can build on an earlier connection's copy.
    held: Option<BTreeMap<String, HeldListing>>,
    machines: watch::Receiver<()>,
    catalogue: watch::Receiver<()>,
    reachability: watch::Receiver<Standing>,
}

impl GroupFeed {
    pub(super) fn of(daemon: Arc<Daemon>, local: bool, resumable: bool, asked: request::Group) -> Self {
        let mut machines = daemon.machines.follow();
        let mut reachability = daemon.machines.follow_reachability();
        machines.mark_changed();
        reachability.mark_changed();
        let catalogue = daemon.machines.follow_catalogue();
        let told = asked.changes.then(BTreeMap::new);
        let held = resumable.then_some(asked.held);
        Self { daemon, local, told, held, machines, catalogue, reachability }
    }

    /// `None` where the client has nothing to be told of them.
    fn listings(&mut self) -> Option<GroupUpdate> {
        let listings = self.daemon.machines.cached_listings().ok()?;
        let Some(told) = &mut self.told else {
            return (!listings.is_empty()).then_some(GroupUpdate::Catalogue { listings });
        };
        let mut before = std::mem::take(told);
        let mut changed = Vec::new();
        let mut held = self.held.as_mut().map(std::mem::take);
        for listing in listings {
            let prior = before.remove(&listing.machine);
            if let Some(mut change) = listing.since(prior.as_ref()) {
                if prior.is_none()
                    && let Some(held) = &mut held
                {
                    let (start, gone) =
                        self.daemon.recent_listings.prepare(&mut change.threads.put, held.remove(&listing.machine));
                    change.start = Some(start);
                    change.threads.gone = gone;
                }
                changed.push(change);
            }
            told.insert(listing.machine.clone(), listing);
        }
        let gone: Vec<_> = before.into_keys().collect();
        let forgotten = held.is_some_and(|held| !held.is_empty());
        (forgotten || !changed.is_empty() || !gone.is_empty()).then_some(GroupUpdate::Listings { changed, gone })
    }
}

impl Source<GroupUpdate, ()> for GroupFeed {
    async fn next(&mut self) -> Streamed<GroupUpdate, ()> {
        loop {
            let machines = tokio::select! {
                biased;
                changed = self.machines.changed() => changed.map(|()| true),
                changed = self.reachability.changed() => changed.map(|()| false),
                changed = self.catalogue.changed() => {
                    if changed.is_err() { return Streamed::End(Ended::Failed(stopping())) }
                    match self.listings() {
                        Some(update) => return Streamed::Item(update),
                        None => continue,
                    }
                }
            };
            match machines {
                Err(_) => return Streamed::End(Ended::Failed(stopping())),
                // A roster that cannot be read is not sent; the next change sends it.
                Ok(true) => match self.daemon.machines.list() {
                    Ok(mut list) => {
                        list.phones = self.local.then(|| self.daemon.machines.told_phones());
                        // The catalogue is addressed by the names in this roster, and projects can change with it.
                        self.catalogue.mark_changed();
                        return Streamed::Item(GroupUpdate::Machines(Box::new(list)));
                    }
                    Err(_) => continue,
                },
                Ok(false) => {
                    let (Standing { needs_access, access, by, lan }, listening) = self.daemon.machines.reachability();
                    return Streamed::Item(GroupUpdate::Reachability { needs_access, access, by, lan, listening });
                }
            }
        }
    }
}

/// What the stream of the scheduled tasks says: every task as they stand, again each time any changes, numbered by
/// their count of changes.
pub(super) struct ScheduleFeed {
    daemon: Arc<Daemon>,
    changed: watch::Receiver<u64>,
}

impl ScheduleFeed {
    pub(super) fn of(daemon: Arc<Daemon>) -> Self {
        let mut changed = daemon.schedules().follow();
        changed.mark_changed();
        Self { daemon, changed }
    }
}

impl Source<(u64, ScheduleList), ()> for ScheduleFeed {
    async fn next(&mut self) -> Streamed<(u64, ScheduleList), ()> {
        if self.changed.changed().await.is_err() {
            return Streamed::End(Ended::Failed(stopping()));
        }
        let (count, tasks) = self.daemon.schedules().counted();
        Streamed::Item((count, ScheduleList { tasks, time_zone: crate::schedules::time::zone_name() }))
    }
}
