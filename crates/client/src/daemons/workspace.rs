//! What each machine's daemon lists and offers, followed on its current connection's stream of the workspace, and this
//! machine's group, on the group's stream. The library opens both itself as each connection comes up, telling nothing
//! under their tickets, and each snapshot replaces what an earlier connection said.

use super::streams::Reading;
use super::{Daemons, Gone, MachinesListed, Reachability, WriterOffer};
use crate::change::Change;
use crate::machine::{self, FolderAt, Machine, MachinesChange};
use lithium_protocol::{Account, GroupUpdate, Limits, RequestId, Streamed, Workspace, WorkspaceUpdate, request};

/// Folds into a copy the library holds, told under no ticket.
const QUIET: Reading = Reading { told: false, held: true };

impl Daemons {
    /// Of a connection just up: its workspace's stream, and on this machine's own, the group's. Nothing where the link
    /// is down.
    pub(super) fn follow_workspace(&mut self, machine: Machine) {
        let followed = self.subscribing(machine, request::Workspace {}, QUIET, move |daemons, _, said| {
            if let Streamed::Item(update) = said {
                daemons.workspace_changed(machine, update);
            }
            None
        });
        self.daemon(machine).workspace = followed.ok().map(|ticket| RequestId(ticket.request));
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
            WorkspaceUpdate::Accounts { agents, choosing, accounts } => {
                self.accounts_told(machine, &accounts);
                self.offer(machine, |offered| {
                    offered.agent_names = agents;
                    offered.choosing = choosing;
                    offered.accounts = accounts;
                });
            }
            WorkspaceUpdate::Writer { writer, writers } => {
                self.offer(machine, |offered| offered.writer = Some(WriterOffer { writer, writers }));
            }
            WorkspaceUpdate::Remembered { agent, remembered } => {
                self.offer(machine, |offered| {
                    offered.remembered.insert(agent.clone(), remembered);
                    offered.last_agent = Some(agent);
                });
            }
            WorkspaceUpdate::NewThreads { mode, agent } => {
                self.offer(machine, |offered| (offered.default_mode, offered.last_agent) = (mode, agent));
            }
            WorkspaceUpdate::Commands { agent, folder, commands } => {
                self.listed_commands(FolderAt { machine, folder }, agent, commands);
            }
            WorkspaceUpdate::Listed { thread } => {
                let at = crate::machine::ThreadAt::new(machine, thread.id);
                self.list.change(|list| list.list(machine, &thread));
                self.changed.push_back(Change::Summary(at));
            }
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
            threads,
            default_mode,
            last_agent,
            writer,
            writers,
            scratch,
            not_loaded,
        } = workspace;
        self.daemon(machine);
        self.accounts_told(machine, &accounts);
        self.list.relist(machine, &projects, &threads);
        self.changed.push_back(Change::List(machine));
        self.offer(machine, |offered| {
            offered.agent_names = agents;
            offered.choosing = choosing;
            offered.remembered = remembered;
            offered.accounts = accounts;
            (offered.default_mode, offered.last_agent) = (default_mode, last_agent);
            offered.writer = Some(WriterOffer { writer, writers });
        });
        self.ask_repositories(machine);
        if self.offered_mut(machine, |offered| std::mem::replace(&mut offered.scratch, scratch.clone())) != scratch {
            self.changed.push_back(Change::Scratch(machine));
        }
        self.list.change(|list| list.not_loaded(machine, &not_loaded));
        self.changed.push_back(Change::NotLoaded(machine));
    }

    fn group_changed(&mut self, update: GroupUpdate) {
        match update {
            GroupUpdate::Machines { members, dialed_at, codes } => {
                let MachinesChange { came, went } = self.machines.pair_with(machine::linked_to(&members));
                let gone: Vec<Gone> = went.into_iter().map(|(machine, name)| self.went(machine, &name)).collect();
                // A link that gave up is tried again each time the group is listed.
                let refused = self.machines.all().into_iter().filter(|machine| {
                    *machine != Machine::HERE
                        && !gone.iter().any(|gone| gone.machine == *machine)
                        && self.down(*machine).is_some_and(|down| !down.retrying)
                });
                let refused: Vec<_> = refused.map(|machine| (machine, self.machines.name(machine))).collect();
                for (machine, name) in came.into_iter().chain(refused) {
                    self.transport.get_mut().link(machine, &name);
                }
                self.changed.extend(gone.iter().map(|gone| Change::Went(gone.machine)));
                self.went.extend(gone);
                self.machines_listed = Some(MachinesListed { members, dialed_at, codes });
                self.changed.push_back(Change::Group);
            }
            GroupUpdate::Reachability { by, listening } => {
                self.reachability = Some(Reachability { by, listening });
                self.changed.push_back(Change::Reachability);
            }
        }
    }
}
