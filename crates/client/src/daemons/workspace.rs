//! What each machine's daemon lists and offers, followed on its current connection's stream of the workspace, and this
//! machine's group, on the group's stream. The library opens both itself as each connection comes up, telling nothing
//! under their tickets, and each snapshot replaces what an earlier connection said.

use super::streams::Reading;
use super::{Daemons, Gone, Notice, Outage, Reachability, WriterOffer};
use crate::machine::{self, FolderAt, Machine, MachinesChange};
use lithium_protocol::{
    Account, Edits, Favorites, GroupUpdate, HeldListing, Limits, MachinesListed, ProxyConnection, ProxyRouting,
    RequestId, Streamed, ThreadSummary, Workspace, WorkspaceUpdate, request,
};
use std::sync::Arc;

pub(super) struct Resume {
    held: HeldListing,
    /// From the drop until the next snapshot. Meanwhile a hub listing may replace the visible copy.
    rows: Vec<Arc<ThreadSummary>>,
}

/// Folds into a copy the library holds, told under no ticket.
const QUIET: Reading = Reading { told: false, held: true };

impl Daemons {
    pub(super) fn hold_workspace(&mut self, machine: Machine) {
        let Some(resume) = self.each.get_mut(&machine).and_then(|daemon| daemon.resume.as_mut()) else { return };
        let list = self.list.read();
        if list.listed.contains(&machine) {
            resume.rows =
                list.threads.iter().filter(|(at, _)| at.machine == machine).map(|(_, thread)| thread.clone()).collect();
            resume.rows.sort_unstable_by_key(|thread| thread.id);
        }
    }

    /// Of a connection just up: its workspace's stream, and on this machine's own, the group's. Nothing where the link
    /// is down.
    pub(super) fn follow_workspace(&self, machine: Machine) {
        let held = self.each[&machine].resume.as_ref().map(|resume| resume.held.clone());
        let followed = self.subscribing(
            machine,
            request::Workspace { proxy_addresses: true, held },
            QUIET,
            move |daemons, _, said| {
                if let Streamed::Item(update) = said {
                    daemons.workspace_changed(machine, update);
                }
                None
            },
        );
        self.each[&machine].workspace.set(followed.ok().map(|ticket| RequestId(ticket.request)));
        // Another machine's daemon's group is that machine's own, which this one has no say in.
        if machine == Machine::HERE {
            let asked = request::Group { changes: true, held: self.listings.held() };
            let mut fresh = false;
            let _ = self.subscribing(machine, asked, QUIET, move |daemons, _, said| {
                if let Streamed::Item(update) = said {
                    daemons.group_changed(update, &mut fresh);
                }
                None
            });
        }
    }

    fn workspace_changed(&mut self, machine: Machine, update: WorkspaceUpdate) {
        match update {
            WorkspaceUpdate::Snapshot { workspace } => {
                self.daemon(machine).resume = None;
                self.workspace(machine, *workspace, None);
            }
            WorkspaceUpdate::Resumable { mut workspace, start, gone } => {
                let mut rows = self.daemon(machine).resume.take().filter(|_| start.resumed).map(|r| r.rows);
                if let Some(rows) = &mut rows {
                    Edits { put: std::mem::take(&mut workspace.threads), gone }.make(rows);
                }
                self.daemon(machine).resume = Some(Resume { held: HeldListing::new(start), rows: Vec::new() });
                self.workspace(machine, *workspace, rows);
            }
            WorkspaceUpdate::LinearChanged => {
                // A member without a listener must initiate the exchange itself.
                if machine != Machine::HERE && !self.machines.is_limited(machine) {
                    let _ = self.tell(Machine::HERE, request::Linear { ask: lithium_protocol::LinearAsk::Sync });
                }
            }
            WorkspaceUpdate::Favorites { favorites } => self.favorites(machine, favorites),
            WorkspaceUpdate::Models { agent, models } => self.listed_models(machine, agent, models),
            WorkspaceUpdate::Accounts { agents, choosing, accounts, proxies } => {
                self.accounts_told(machine, &accounts, &proxies);
                self.offered_mut(machine, |offered| {
                    offered.agent_names = agents;
                    offered.choosing = choosing;
                    offered.accounts = accounts;
                    offered.proxies = proxies;
                });
            }
            WorkspaceUpdate::Writer { writer, writers } => {
                self.offered_mut(machine, |offered| offered.writer = Some(WriterOffer { writer, writers }));
            }
            WorkspaceUpdate::Remembered { agent, remembered } => {
                self.offered_mut(machine, |offered| {
                    offered.remembered.insert(agent.clone(), remembered);
                    offered.last_agent = Some(agent);
                });
            }
            WorkspaceUpdate::NewThreads { mode, agent } => {
                self.offered_mut(machine, |offered| (offered.default_mode, offered.last_agent) = (mode, agent));
            }
            WorkspaceUpdate::AgentSettings { agents_start_fast, keep_awake, remove_worktrees_on_archive } => {
                self.offered_mut(machine, |offered| {
                    offered.agents_start_fast = agents_start_fast;
                    offered.keep_awake = keep_awake;
                    offered.remove_worktrees_on_archive = remove_worktrees_on_archive;
                });
            }
            WorkspaceUpdate::ConfigurationChanged => {
                self.commands.forget(machine);
                self.configuration_revision.bump();
            }
            WorkspaceUpdate::Commands { agent, folder, commands } => {
                self.listed_commands(FolderAt { machine, folder }, agent, commands);
            }
            WorkspaceUpdate::Listed { thread } => {
                if let Some(resume) = &mut self.daemon(machine).resume {
                    resume.held.listed(&thread);
                }
                self.list.change(|list| list.list(machine, &thread));
            }
            WorkspaceUpdate::Unlisted { thread } => {
                if let Some(resume) = &mut self.daemon(machine).resume {
                    resume.held.unlisted(thread);
                }
                self.unlist(machine, thread);
            }
            WorkspaceUpdate::ProjectListed { project } => {
                self.list_project(machine, &project);
                self.ask_repositories(machine);
            }
            WorkspaceUpdate::ProjectUnlisted { project } => self.unlist_project(machine, project),
        }
    }

    /// An account changed otherwise than in name starts its agent's program otherwise, whose commands may then differ,
    /// and the daemon tells of an agent's commands only as their files change.
    fn accounts_told(&mut self, machine: Machine, accounts: &[Account], proxies: &[ProxyConnection]) {
        let offered = self.offered(machine).unwrap_or_default();
        let required = |connections: &[ProxyConnection]| {
            connections.iter().find(|proxy| proxy.routing == ProxyRouting::Required).map(|proxy| proxy.id.clone())
        };
        if required(proxies) != required(&offered.proxies) {
            self.commands.forget(machine);
            self.models.forget(machine);
        }
        let held = offered.accounts;
        let starts = |account: &Account| Account {
            name: String::new(),
            limits: Limits::NotYetKnown,
            pooled: None,
            ..account.clone()
        };
        for account in accounts.iter().filter(|account| !held.iter().any(|before| starts(before) == starts(account))) {
            self.commands.stale(machine, &account.id);
        }
    }

    /// Replaces what was held of the machine's workspace.
    fn workspace(&mut self, machine: Machine, workspace: Workspace, resumed: Option<Vec<Arc<ThreadSummary>>>) {
        let Workspace {
            agents,
            choosing,
            accounts,
            proxies,
            projects,
            remembered,
            favorites,
            threads,
            default_mode,
            agents_start_fast,
            keep_awake,
            remove_worktrees_on_archive,
            last_agent,
            writer,
            writers,
            scratch,
            not_loaded,
        } = workspace;
        self.daemon(machine);
        self.favorites(machine, favorites);
        self.accounts_told(machine, &accounts, &proxies);
        let threads = resumed.unwrap_or_else(|| threads.into_iter().map(Arc::new).collect());
        self.list.relist(machine, &projects, threads);
        self.offered_mut(machine, |offered| {
            offered.agent_names = agents;
            offered.choosing = choosing;
            offered.remembered = remembered;
            offered.accounts = accounts;
            offered.proxies = proxies;
            (offered.default_mode, offered.last_agent) = (default_mode, last_agent);
            offered.agents_start_fast = agents_start_fast;
            offered.keep_awake = keep_awake;
            offered.remove_worktrees_on_archive = remove_worktrees_on_archive;
            offered.writer = Some(WriterOffer { writer, writers });
        });
        self.ask_repositories(machine);
        self.offered_mut(machine, |offered| offered.scratch = scratch);
        self.list.change(|list| list.not_loaded(machine, &not_loaded));
    }

    fn favorites(&self, machine: Machine, favorites: Favorites) {
        if machine != Machine::HERE && self.machines.is_limited(machine) {
            return;
        }
        // A member without a listener hears changes over the links it opened itself.
        if self.models.merge_favorites(&favorites) && machine != Machine::HERE {
            let _ = self.tell(Machine::HERE, request::MergeFavorites { favorites });
        }
    }

    fn group_changed(&mut self, update: GroupUpdate, fresh: &mut bool) {
        let allowed = self.machines.read().remote_work();
        let mut links_changed = false;
        match update {
            GroupUpdate::Machines(list) => {
                if crate::reopen::changed(&list.installed)
                    && self.machines_listed.as_ref().is_none_or(|last| last.installed != list.installed)
                    && !self.updating(Machine::HERE)
                {
                    self.told.push_back(Notice::InterfaceUpdated);
                }
                self.machines.member_names(&list.member_names);
                // Retrying a refused link on an availability report could itself trigger another report.
                links_changed = self.machines_listed.as_ref().is_none_or(|last| {
                    last.members.len() != list.members.len()
                        || last.members.iter().zip(&list.members).any(|(a, b)| {
                            a.name != b.name || a.access != b.access || a.off != b.off || a.addresses != b.addresses
                        })
                });
                self.group_told.0.bump();
                self.machines_listed = Some(*list);
            }
            // From a daemon that says all of it each time.
            GroupUpdate::Catalogue { listings: whole } => {
                self.listings.change(whole.iter().filter_map(|listing| listing.since(None)), &[], true);
                *fresh = true;
            }
            GroupUpdate::Listings { changed, gone } => {
                self.listings.change(changed, &gone, !*fresh);
                *fresh = true;
            }
            GroupUpdate::Reachability { needs_access, access, by, lan, listening } => {
                self.machines.here_has(access);
                self.reachability = Some(Reachability { needs_access, access, by, lan, listening });
                self.group_told.1.bump();
            }
        }
        let access_changed = allowed != self.machines.read().remote_work();
        if links_changed || access_changed {
            self.update_links(access_changed);
        }
        // After every update, since a machine that came back, or that this one may reach again, was forgotten here and
        // may have nothing new to say.
        if *fresh && self.machines.read().remote_work() {
            let listings: Vec<_> =
                self.listings.iter().filter_map(|(name, held)| Some((self.linked(name)?, held))).collect();
            self.list.change(|list| {
                for &(machine, listing) in &listings {
                    if let Some(places) = list.remember(machine, listing) {
                        self.remember_projects(machine, &places);
                    }
                }
                list.reporting(&listings);
            });
        }
    }

    /// The machine this one links to by that name. One that went is still named until the app has cleaned up after it,
    /// and may still be among the listings held.
    fn linked(&self, name: &str) -> Option<Machine> {
        let linked = |list: &MachinesListed| list.members.iter().any(|member| member.name == name && !member.off);
        self.machines_listed.as_ref().is_none_or(linked).then(|| self.machines.named(name))?
    }

    fn update_links(&mut self, access_changed: bool) {
        let MachinesChange { came, went } = self
            .machines_listed
            .as_ref()
            .map_or_else(MachinesChange::default, |list| self.machines.pair_with(machine::linked_to(&list.members)));
        let gone: Vec<Gone> = went.into_iter().map(|(machine, name)| self.went(machine, &name)).collect();
        for (machine, _) in came {
            self.register(machine);
        }
        for machine in self.machines.all().into_iter().skip(1) {
            if gone.iter().any(|gone| gone.machine == machine) {
                continue;
            }
            if !self.machines.permits(machine) {
                if access_changed {
                    self.suspend(machine);
                }
            } else if self
                .down(machine)
                .is_some_and(|down| matches!(down.outage, Outage::Newer | Outage::Refused | Outage::Removed))
            {
                self.transport.get_mut().link(machine, &self.machines.name(machine));
                if access_changed {
                    // A suspended link was removed. The first connection needs a fresh subscription.
                    self.reconnected(machine);
                    self.told.push_back(Notice::Reconnected(machine));
                }
            }
        }
        self.told.extend(gone.iter().map(|gone| Notice::Went(gone.machine)));
        self.went.extend(gone);
    }

    /// Losing permission keeps the member's identity and drafts. Only a previously requested link
    /// should start again without the user opening anything.
    fn suspend(&mut self, machine: Machine) {
        if self.transport.get_mut().carries(machine) {
            let gone = self.went(machine, &self.machines.name(machine));
            self.went.push_back(gone);
        } else {
            self.list.change(|list| list.forget(machine));
        }
        self.forget_workspace(machine);
        // A held thread carries the start identifier checked before a draft can be sent on a new connection.
        if let Some(daemon) = self.each.get_mut(&machine) {
            daemon.heads.clear();
            daemon.branches.clear();
        }
    }
}
