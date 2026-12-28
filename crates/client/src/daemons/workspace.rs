//! What each machine's daemon lists and offers, followed on its current connection's stream of the workspace, and this
//! machine's group, on the group's stream. The library opens both itself as each connection comes up, telling nothing
//! under their tickets, and each snapshot replaces what an earlier connection said.

use super::streams::Reading;
use super::{Daemons, Gone, Notice, Outage, Reachability, WriterOffer};
use crate::machine::{self, FolderAt, Machine, MachinesChange};
use lithium_protocol::{
    Account, Favorites, GroupUpdate, Limits, ProxyConnection, ProxyRouting, RequestId, Streamed, Workspace,
    WorkspaceUpdate, request,
};

/// Folds into a copy the library holds, told under no ticket.
const QUIET: Reading = Reading { told: false, held: true };

impl Daemons {
    /// Of a connection just up: its workspace's stream, and on this machine's own, the group's. Nothing where the link
    /// is down.
    pub(super) fn follow_workspace(&self, machine: Machine) {
        let followed =
            self.subscribing(machine, request::Workspace { proxy_addresses: true }, QUIET, move |daemons, _, said| {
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
                if machine != Machine::HERE && !self.machines.is_worker(machine) {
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
            WorkspaceUpdate::Listed { thread } => self.list_thread(machine, thread),
            WorkspaceUpdate::Unlisted { thread } => self.unlist(machine, thread),
            WorkspaceUpdate::ProjectListed { project } => {
                if self.list_project(machine, project) {
                    self.ask_repositories(machine);
                }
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
    fn workspace(&mut self, machine: Machine, workspace: Workspace) {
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
            last_agent,
            writer,
            writers,
            scratch,
            not_loaded,
        } = workspace;
        self.daemon(machine);
        self.favorites(machine, favorites);
        self.accounts_told(machine, &accounts, &proxies);
        self.list.relist(machine, &projects, &threads);
        self.offered_mut(machine, |offered| {
            offered.agent_names = agents;
            offered.choosing = choosing;
            offered.remembered = remembered;
            offered.accounts = accounts;
            offered.proxies = proxies;
            (offered.default_mode, offered.last_agent) = (default_mode, last_agent);
            offered.agents_start_fast = agents_start_fast;
            offered.writer = Some(WriterOffer { writer, writers });
        });
        self.ask_repositories(machine);
        self.offered_mut(machine, |offered| offered.scratch = scratch);
        self.list.not_loaded(machine, &not_loaded);
    }

    fn favorites(&self, machine: Machine, favorites: Favorites) {
        if machine != Machine::HERE && self.machines.is_worker(machine) {
            return;
        }
        // A member without a listener hears changes over the links it opened itself.
        if self.models.merge_favorites(&favorites) && machine != Machine::HERE {
            let _ = self.tell(Machine::HERE, request::MergeFavorites { favorites });
        }
    }

    fn group_changed(&mut self, update: GroupUpdate) {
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
                            a.name != b.name || a.kind != b.kind || a.off != b.off || a.addresses != b.addresses
                        })
                });
                self.group_told.0.bump();
                self.machines_listed = Some(*list);
            }
            GroupUpdate::Catalogue { listings } => {
                if !allowed {
                    return;
                }
                for (machine, index) in self.list.catalogue(&listings, &self.machines) {
                    let listing = &listings[index];
                    self.remember_projects(machine, &listing.repositories, &listing.scratch);
                }
            }
            GroupUpdate::Reachability { needs_kind, kind, by, lan, listening } => {
                self.machines.here_is(kind);
                self.reachability = Some(Reachability { needs_kind, kind, by, lan, listening });
                self.group_told.1.bump();
            }
        }
        let access_changed = allowed != self.machines.read().remote_work();
        if links_changed || access_changed {
            self.update_links(access_changed);
        }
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
            } else if self.down(machine).is_some_and(|down| matches!(down.outage, Outage::Newer | Outage::Refused)) {
                self.transport.get_mut().link(machine, &self.machines.name(machine));
                self.bump_link();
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
            self.list.forget(machine);
        }
        self.forget_workspace(machine);
        // A held thread carries the start identifier checked before a draft can be sent on a new connection.
        if let Some(daemon) = self.each.get_mut(&machine) {
            daemon.heads.clear();
            daemon.branches.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemons::Shown;
    use crate::inbox::{Inbox, Waker};
    use crate::link::{Heard, Listener, Transport};
    use crate::machine::Machines;
    use lithium_protocol::{
        At, ClientLine, ClientMessage, DaemonLine, Project, ProjectId, ProjectRepository, Replied, StreamLine,
    };
    use std::sync::{Arc, Mutex};

    struct QuietWaker;
    impl Waker for QuietWaker {
        fn wake(&self) -> bool {
            true
        }
    }

    struct Recording(Arc<Mutex<Vec<ClientLine>>>);
    impl Transport for Recording {
        fn send(&mut self, _machine: Machine, line: ClientLine) -> bool {
            self.0.lock().unwrap().push(line);
            true
        }
        fn link(&mut self, _machine: Machine, _name: &str) {}
        fn unlink(&mut self, _machine: Machine) {}
        fn reconnected(&mut self, _machine: Machine) {}
        fn ask_machines(&mut self, _request: u64, _asked: lithium_protocol::machines::MachinesRequest) {}
    }

    fn project(id: u64, folder: &str, active: Option<u64>) -> Project {
        Project {
            id: ProjectId(id),
            title: format!("proj-{id}"),
            folder: folder.into(),
            added: Some(1),
            active,
            defaults: Default::default(),
            actions: Vec::new(),
            checkout: false,
        }
    }

    #[test]
    fn project_listed_skips_repository_queries_unless_folder_changes_and_coalesces_bursts() {
        let sent = Arc::new(Mutex::new(Vec::new()));
        let inbox = Inbox::new(Arc::new(QuietWaker));
        let mut daemons = Daemons::new(Box::new(Recording(sent.clone())), inbox.clone(), Machines::new(Vec::new()));
        let ws = sent
            .lock()
            .unwrap()
            .iter()
            .find_map(|line| matches!(line.message, ClientMessage::Workspace(_)).then_some(line.id))
            .unwrap();
        let repos_sent = || -> Vec<RequestId> {
            sent.lock()
                .unwrap()
                .iter()
                .filter_map(|line| matches!(line.message, ClientMessage::Repositories(_)).then_some(line.id))
                .collect()
        };
        let push = |number: u64, update: WorkspaceUpdate| {
            let line = DaemonLine::Stream {
                stream: ws,
                line: StreamLine::Item { number, value: serde_json::value::to_raw_value(&update).unwrap() },
            };
            inbox.hear(Machine::HERE, Heard::Said(Box::new(line)));
        };

        // First new project asks once; two more mid-flight coalesce into one pending re-ask.
        push(1, WorkspaceUpdate::ProjectListed { project: project(1, "/a", Some(1)) });
        push(2, WorkspaceUpdate::ProjectListed { project: project(2, "/b", Some(1)) });
        push(3, WorkspaceUpdate::ProjectListed { project: project(3, "/c", Some(1)) });
        while daemons.notice(&Shown::default()).is_some() {}
        assert_eq!(repos_sent().len(), 1);

        // Answering the in-flight request triggers exactly one follow-up for the coalesced folders.
        let first = repos_sent()[0];
        let reply = Replied {
            request: first,
            at: At::default(),
            result: Ok(serde_json::value::to_raw_value(&Vec::<ProjectRepository>::new()).unwrap()),
        };
        inbox.hear(Machine::HERE, Heard::Said(Box::new(DaemonLine::Reply(reply))));
        while daemons.notice(&Shown::default()).is_some() {}
        assert_eq!(repos_sent().len(), 2);

        // Answering the follow-up leaves nothing in flight.
        let second = repos_sent()[1];
        let reply = Replied {
            request: second,
            at: At::default(),
            result: Ok(serde_json::value::to_raw_value(&Vec::<ProjectRepository>::new()).unwrap()),
        };
        inbox.hear(Machine::HERE, Heard::Said(Box::new(DaemonLine::Reply(reply))));
        while daemons.notice(&Shown::default()).is_some() {}
        assert_eq!(repos_sent().len(), 2);

        // Active-only and title-only updates on an existing folder send zero repository queries.
        push(4, WorkspaceUpdate::ProjectListed { project: project(1, "/a", Some(2)) });
        push(5, WorkspaceUpdate::ProjectListed { project: project(1, "/a", Some(3)) });
        while daemons.notice(&Shown::default()).is_some() {}
        assert_eq!(repos_sent().len(), 2);

        // Changing a project's folder asks again.
        push(6, WorkspaceUpdate::ProjectListed { project: project(1, "/a-moved", Some(4)) });
        while daemons.notice(&Shown::default()).is_some() {}
        assert_eq!(repos_sent().len(), 3);
    }
}
