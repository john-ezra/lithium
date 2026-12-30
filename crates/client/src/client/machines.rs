//! The group of machines: each machine and how its link stands, this machine's group as its daemon lists it, how the
//! group reaches it, pairing, and what is set for each machine. The group's commands are asked of this machine's daemon
//! on a connection of their own, with a progress report for Tailscale pairing.

use super::snapshot::{Read, moved};
use super::{Client, Part, Snapshot, Ticket};
use crate::daemons::{Daemons, MachinesListed, Reachability, Shown};
use crate::data::{Configure, EnvironmentAction, HubAction, PreferenceAction, ProjectId, ReleaseAction};
use crate::link::Disconnected;
use crate::machine::{self, Machine, Roster, ThreadAt};
use crate::pairing::PairingLink;
use crate::revision::Revision;
use crate::skills::Destination;
use lithium_protocol::Task;
use lithium_protocol::machines::{MachineKind, Phones, ReachableBy};
use std::sync::Arc;

/// The commands, each as [`Daemons`]' own says.
impl Client {
    /// Follows the workspace of a member no command has reached yet.
    pub fn connect(&self, machine: Machine) {
        self.change(move |daemons| daemons.connect(machine));
    }

    /// Of a machine that went from the group, once the app has done what it does for it.
    pub fn forget(&self, machine: Machine) {
        self.change(move |daemons| daemons.forget(machine));
    }

    /// Of a daemon that speaks only to a newer app, where none is to take this one's place: what it had yet to take is
    /// given back, as told in a [`super::Notice::Dropped`].
    pub fn give_up(&self, machine: Machine, reason: String) {
        self.change(move |daemons| daemons.give_up(machine, reason));
    }

    pub fn list_machines(&self) -> Ticket {
        self.ask(|daemons| daemons.list_machines())
    }

    pub fn refresh_machines(&self) -> Ticket {
        self.ask(|daemons| daemons.refresh_machines())
    }

    pub fn discover(&self) -> Ticket {
        self.ask(|daemons| daemons.discover())
    }

    pub fn inspect_pairing(&self, name: String, link: PairingLink) -> Ticket {
        self.ask(move |daemons| daemons.inspect_pairing(name, link))
    }

    pub fn confirm_pairing(&self, plan: Box<crate::data::PairingPlan>) -> Ticket {
        self.ask(move |daemons| daemons.confirm_pairing(plan))
    }

    pub fn make_pairing_code(&self, name: String, kind: MachineKind) -> Ticket {
        self.ask(move |daemons| daemons.make_pairing_code(name, kind))
    }

    pub fn approve_pairing(&self, id: u32, kind: MachineKind) -> Ticket {
        self.ask(move |daemons| daemons.approve_pairing(id, kind))
    }

    pub fn revoke_pairing_code(&self, machine: Option<String>, code: u64) -> Ticket {
        self.ask(move |daemons| daemons.revoke_pairing_code(machine, code))
    }

    pub fn phones(&self, machine: Option<String>, known: Option<Phones>) -> Ticket {
        self.ask(move |daemons| daemons.phones(machine, known))
    }

    pub fn make_phone_code(&self, machine: Option<String>, name: Option<String>) -> Ticket {
        self.ask(move |daemons| daemons.make_phone_code(machine, name))
    }

    pub fn forget_phone(&self, machine: Option<String>, name: String) -> Ticket {
        self.ask(move |daemons| daemons.forget_phone(machine, name))
    }

    pub fn pair_machine(&self, name: String, link: PairingLink) -> Ticket {
        self.ask(move |daemons| daemons.pair_machine(name, link))
    }

    pub fn list_tailnet(&self) -> Ticket {
        self.ask(|daemons| daemons.list_tailnet())
    }

    pub fn pair_tailnet_device(&self, device: String, name: Option<String>, port: Option<u16>) -> Ticket {
        self.ask(move |daemons| daemons.pair_tailnet_device(device, name, port))
    }

    pub fn forget_machine(&self, name: String) -> Ticket {
        self.ask(move |daemons| daemons.forget_machine(name))
    }

    pub fn switch_machine(&self, name: String, on: bool) -> Ticket {
        self.ask(move |daemons| daemons.switch_machine(name, on))
    }

    pub fn read_reachability(&self) -> Ticket {
        self.ask(|daemons| daemons.read_reachability())
    }

    pub fn set_lan(&self, enabled: bool) -> Ticket {
        self.ask(move |daemons| daemons.set_lan(enabled))
    }

    pub fn set_reachability(&self, by: ReachableBy) -> Ticket {
        self.ask(move |daemons| daemons.set_reachability(by))
    }

    pub fn set_kind(&self, machine: Option<String>, kind: MachineKind) -> Ticket {
        self.ask(move |daemons| daemons.set_kind(machine, kind))
    }

    pub fn startup(&self, machine: Option<String>, enabled: Option<bool>) -> Ticket {
        self.ask(move |daemons| daemons.startup(machine, enabled))
    }

    /// An install shows the machine as [`MachineState::updating`] until it is answered.
    pub fn manage_release(&self, machine: Option<String>, action: ReleaseAction) -> Ticket {
        self.ask(move |daemons| daemons.manage_release(machine, action))
    }

    pub fn preferences(&self, machine: Option<String>, action: PreferenceAction) -> Ticket {
        self.ask(move |daemons| daemons.preferences(machine, action))
    }

    pub fn hub(&self, action: HubAction) -> Ticket {
        self.ask(move |daemons| daemons.hub(action))
    }

    pub fn personal_skills(&self, machine: Option<String>) -> Ticket {
        self.ask(move |daemons| daemons.personal_skills(machine))
    }

    pub fn configure_agents(&self, machine: Option<String>, action: Configure) -> Ticket {
        self.ask(move |daemons| daemons.configure_agents(machine, action))
    }

    pub fn project_environment(
        &self,
        machine: Option<String>,
        project: ProjectId,
        action: EnvironmentAction,
    ) -> Ticket {
        self.ask(move |daemons| daemons.project_environment(machine, project, action))
    }
}

impl Snapshot {
    /// The group's machines, this machine first.
    pub fn machines(&self) -> Vec<MachineState> {
        self.machines.to_vec()
    }

    /// Whether the link to the machine's daemon is up, as it is taken to be for one not yet heard of.
    pub fn up(&self, machine: Machine) -> bool {
        self.machines.iter().find(|state| state.machine == machine).is_none_or(|state| state.down.is_none())
    }

    /// Whether the group has machines besides this one.
    pub fn several_machines(&self) -> bool {
        self.group.roster.several()
    }

    /// The machines no new thread starts on unless the user picks one: those that cannot host a conversation.
    pub fn avoided(&self) -> Vec<Machine> {
        self.group.roster.avoided()
    }

    /// The group as this machine's daemon last listed it.
    pub fn machines_listed(&self) -> Option<MachinesListed> {
        self.group.listed.clone()
    }

    /// This machine's kind and how its daemon may be reached by the group, once it has said.
    pub fn reachability(&self) -> Option<Reachability> {
        self.group.reachability.clone()
    }

    /// Of [`Snapshot::machines_listed`] and of [`Snapshot::reachability`], each moving every time the daemon tells it,
    /// whether or not it differs, as a view that asked for either waits for the next telling.
    pub fn group_told(&self) -> (Revision, Revision) {
        self.group.told
    }

    /// Of the agents' configuration on the machines linked to, which moves as any of their daemons says it changed.
    pub fn configuration_revision(&self) -> Revision {
        self.group.configuration
    }

    /// Where skills may be shared: this machine, then each member, with whether it can take them.
    pub fn skill_destinations(&self) -> Vec<Destination> {
        self.group.destinations.clone()
    }

    /// The group's machines by name and kind, which says which machine a name or a member's id is.
    pub fn roster(&self) -> Arc<Roster> {
        self.group.roster.clone()
    }

    /// The thread a task of a thread on `on` delegated to, where its machine is known.
    pub fn child(&self, on: Machine, task: Task) -> Option<ThreadAt> {
        Some(ThreadAt::new(self.group.roster.child_machine(on, &task)?, task.child))
    }

    /// The name of the machine a task's child runs on, where that is not its parent's.
    pub fn child_machine_name(&self, on: Machine, task: Task) -> Option<String> {
        self.group.roster.child_machine_name(on, &task)
    }

    /// The name of the model the task was asked to run on, where it was asked for one.
    pub fn child_model(&self, on: Machine, task: Task) -> Option<String> {
        let machine = self.group.roster.child_machine(on, &task);
        let named = |machine, agent: &str, id: &str| self.model_name(machine, agent.to_owned(), id.to_owned());
        machine::child_model(machine, &task, named)
    }
}

/// A machine of the group, and how the link to its daemon stands.
#[derive(Clone, Debug, PartialEq)]
pub struct MachineState {
    pub machine: Machine,
    /// "this machine" for this one.
    pub name: String,
    pub kind: MachineKind,
    /// Why its link is down, and `None` while it is up.
    pub down: Option<Disconnected>,
    /// Whether an update asked from here is being installed on it.
    pub updating: bool,
    /// Whether it is a member up whose workspace nothing has asked for, which [`Client::connect`] asks for.
    pub dormant: bool,
    /// Whether no attempt to reach it has ended yet: it may be reachable, and has had no chance to say so.
    pub untried: bool,
}

/// A few machines, compared by value.
impl Read for Vec<MachineState> {
    const PART: Part = Part::Machines;

    fn read(daemons: &Daemons, _: &Shown, before: &Self) -> Option<Self> {
        let state = |(machine, name, kind)| {
            let (down, updating, dormant) =
                (daemons.down(machine), daemons.updating(machine), daemons.dormant(machine));
            MachineState { machine, name, kind, down, updating, dormant, untried: daemons.untried(machine) }
        };
        moved(daemons.machines().every().into_iter().map(state).collect(), before)
    }
}

/// This machine's group as its daemon tells it.
#[derive(Clone, Debug, Default)]
pub(super) struct Group {
    told: (Revision, Revision),
    configuration: Revision,
    /// Of the machines, which the roster and the destinations name.
    machines: Revision,
    roster: Arc<Roster>,
    listed: Option<MachinesListed>,
    reachability: Option<Reachability>,
    destinations: Vec<Destination>,
}

/// By the revisions of each telling.
impl Read for Group {
    const PART: Part = Part::Group;

    fn read(daemons: &Daemons, _: &Shown, before: &Self) -> Option<Self> {
        let (told, configuration, machines) =
            (daemons.group_told(), daemons.configuration_revision(), daemons.machines().revision());
        if (told, configuration, machines) == (before.told, before.configuration, before.machines) {
            return None;
        }
        Some(Self {
            told,
            configuration,
            machines,
            listed: daemons.machines_listed().cloned(),
            reachability: daemons.reachability().cloned(),
            destinations: daemons.skill_destinations(),
            roster: Arc::new(daemons.machines().read().clone()),
        })
    }
}
