//! What each machine's daemon lists and offers, followed on its current connection's stream of the workspace, and this
//! machine's group, on the group's stream. The library opens both itself as each connection comes up, telling nothing
//! under their tickets, and each snapshot replaces what an earlier connection said.

use super::streams::Reading;
use super::{Daemons, Gone, Notice, Outage, Reachability, WriterOffer};
use crate::machine::{self, FolderAt, Machine, MachinesChange};
use lithium_protocol::machines::Member;
use lithium_protocol::{
    Account, Favorites, GroupUpdate, Limits, RequestId, Streamed, Workspace, WorkspaceUpdate, request,
};

/// Folds into a copy the library holds, told under no ticket.
const QUIET: Reading = Reading { told: false, held: true };

impl Daemons {
    /// Of a connection just up: its workspace's stream, and on this machine's own, the group's. Nothing where the link
    /// is down.
    pub(super) fn follow_workspace(&self, machine: Machine) {
        let followed =
            self.subscribing(machine, request::Workspace { variables: true }, QUIET, move |daemons, _, said| {
                if let Streamed::Item(update) = said {
                    daemons.workspace_changed(machine, update);
                }
                None
            });
        self.each[&machine].workspace.set(followed.ok().map(|ticket| RequestId(ticket.request)));
        // Another machine's daemon's group is that machine's own, which this one has no say in.
        if machine == Machine::HERE {
            let _ = self.subscribing(machine, request::Group {}, QUIET, |daemons, _, said| {
                if let Streamed::Item(update) = said {
                    daemons.group_changed(update);
                }
                None
            });
        }
    }

    fn workspace_changed(&mut self, machine: Machine, update: WorkspaceUpdate) {
        match update {
            WorkspaceUpdate::Snapshot { workspace } => self.workspace(machine, *workspace),
            WorkspaceUpdate::LinearChanged => {
                // A member without a listener must initiate the exchange itself.
                if machine != Machine::HERE {
                    let _ = self.tell(Machine::HERE, request::Linear { ask: lithium_protocol::LinearAsk::Sync });
                }
            }
            WorkspaceUpdate::Favorites { favorites } => self.favorites(machine, favorites),
            WorkspaceUpdate::Models { agent, models } => self.listed_models(machine, agent, models),
            WorkspaceUpdate::Accounts { agents, choosing, accounts } => {
                self.accounts_told(machine, &accounts);
                self.offered_mut(machine, |offered| {
                    offered.agent_names = agents;
                    offered.choosing = choosing;
                    offered.accounts = accounts;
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
            WorkspaceUpdate::AgentsStartFast { allowed } => {
                self.offered_mut(machine, |offered| offered.agents_start_fast = allowed);
            }
            WorkspaceUpdate::ConfigurationChanged => {
                self.commands.forget(machine);
                self.configuration_revision.bump();
            }
            WorkspaceUpdate::Commands { agent, folder, commands } => {
                self.listed_commands(FolderAt { machine, folder }, agent, commands);
            }
            WorkspaceUpdate::Listed { thread } => self.list.change(|list| list.list(machine, &thread)),
            WorkspaceUpdate::Unlisted { thread } => self.unlist(machine, thread),
            WorkspaceUpdate::ProjectListed { project } => {
                self.list_project(machine, &project);
                self.ask_repositories(machine);
            }
            WorkspaceUpdate::ProjectUnlisted { project } => self.unlist_project(machine, project),
        }
    }

    /// An account changed otherwise than in name starts its agent's program otherwise, whose commands may then differ,
    /// and the daemon tells of an agent's commands only as their files change.
    fn accounts_told(&mut self, machine: Machine, accounts: &[Account]) {
        let held = self.offered(machine).map(|offered| offered.accounts).unwrap_or_default();
        let starts = |account: &Account| Account { name: String::new(), limits: Limits::NoSource, ..account.clone() };
        for account in accounts.iter().filter(|account| !held.iter().any(|before| starts(before) == starts(account))) {
            self.commands.stale(machine, &account.id);
        }
    }

    /// Replaces what was held of the machine's workspace.
    fn workspace(&mut self, machine: Machine, workspace: Workspace) {
        let Workspace {
            agents,
            choosing,
            accounts,
            projects,
            remembered,
            favorites,
            threads,
            default_mode,
            agents_start_fast,
            last_agent,
            writer,
            writers,
            scratch,
            not_loaded,
        } = workspace;
        self.daemon(machine);
        self.favorites(machine, favorites);
        self.accounts_told(machine, &accounts);
        self.list.relist(machine, &projects, &threads);
        self.offered_mut(machine, |offered| {
            offered.agent_names = agents;
            offered.choosing = choosing;
            offered.remembered = remembered;
            offered.accounts = accounts;
            (offered.default_mode, offered.last_agent) = (default_mode, last_agent);
            offered.agents_start_fast = agents_start_fast;
            offered.writer = Some(WriterOffer { writer, writers });
        });
        self.ask_repositories(machine);
        self.offered_mut(machine, |offered| offered.scratch = scratch);
        self.list.change(|list| list.not_loaded(machine, &not_loaded));
    }

    fn favorites(&self, machine: Machine, favorites: Favorites) {
        // A member without a listener hears changes over the links it opened itself.
        if self.models.merge_favorites(&favorites) && machine != Machine::HERE {
            let _ = self.tell(Machine::HERE, request::MergeFavorites { favorites });
        }
    }

    fn group_changed(&mut self, update: GroupUpdate) {
        match update {
            GroupUpdate::Machines(list) => {
                if crate::reopen::changed(&list.installed)
                    && self.machines_listed.as_ref().is_none_or(|last| last.installed != list.installed)
                    && !self.updating(Machine::HERE)
                {
                    self.told.push_back(Notice::InterfaceUpdated);
                }
                self.machines.member_names(&list.member_names);
                self.update_links(&list.members);
                self.group_told.0.bump();
                self.machines_listed = Some(list);
            }
            GroupUpdate::Catalogue { listings } => {
                self.list.change(|list| {
                    for listing in &listings {
                        let Some(machine) = self.machines.named(&listing.machine) else { continue };
                        if list.remember(machine, listing) {
                            self.remember_projects(machine, listing);
                        }
                    }
                    list.reporting(&listings, &self.machines);
                });
            }
            GroupUpdate::Reachability { needs_kind, kind, by, lan, listening } => {
                self.machines.here_is(kind);
                self.reachability = Some(Reachability { needs_kind, kind, by, lan, listening });
                self.group_told.1.bump();
            }
        }
    }

    fn update_links(&mut self, members: &[Member]) {
        // An attempt can itself change availability. Retrying a refused link on that report would
        // trigger another attempt. Manual refresh wakes the link independently.
        if let Some(before) = &self.machines_listed
            && before.members.len() == members.len()
            && before
                .members
                .iter()
                .zip(members)
                .all(|(a, b)| a.name == b.name && a.kind == b.kind && a.off == b.off && a.addresses == b.addresses)
        {
            return;
        }
        let MachinesChange { came, went } = self.machines.pair_with(machine::linked_to(members));
        let gone: Vec<Gone> = went.into_iter().map(|(machine, name)| self.went(machine, &name)).collect();
        // A change to the group can make a refused target reachable.
        let refused = self.machines.all().into_iter().filter(|machine| {
            *machine != Machine::HERE
                && !gone.iter().any(|gone| gone.machine == *machine)
                && self.down(*machine).is_some_and(|down| matches!(down.outage, Outage::Newer | Outage::Refused))
        });
        let refused: Vec<_> = refused.map(|machine| (machine, self.machines.name(machine))).collect();
        for (machine, _) in came {
            self.register(machine);
        }
        for (machine, name) in refused {
            self.transport.get_mut().link(machine, &name);
        }
        self.told.extend(gone.iter().map(|gone| Notice::Went(gone.machine)));
        self.went.extend(gone);
    }
}
