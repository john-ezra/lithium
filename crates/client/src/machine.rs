//! A thread's or a project's id names it only within one daemon, so a client names each by its machine as well. A
//! machine is known by a number given as the client first learns of it and never reused while it runs, so nothing held
//! of a removed machine can be taken for another's. A machine stays the one it was while the daemon lists it under the
//! same name: the daemon lists no key to its clients, and its name for a member never changes, while where the group
//! dials it can.

use crate::link::{Link, Route};
use crate::models::Catalog;
use crate::revision::Revision;
use lithium_protocol::machines::{MachineAccess, Member};
use lithium_protocol::{MemberId, ProjectId, Task, ThreadId};
use std::cell::{Ref, RefCell};
use std::collections::BTreeMap;
use std::io;

use std::rc::Rc;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Machine(u32);

impl Machine {
    pub const HERE: Self = Self(0);

    /// The number it is known by, for a binding to another language to carry, and [`Machine::numbered`] to give back.
    pub fn number(self) -> u32 {
        self.0
    }

    /// The machine whose [`Machine::number`] this is.
    pub fn numbered(number: u32) -> Self {
        Self(number)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ThreadAt {
    pub machine: Machine,
    pub id: ThreadId,
}

impl ThreadAt {
    pub fn new(machine: Machine, id: ThreadId) -> Self {
        Self { machine, id }
    }
}

/// A folder on one of the machines.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FolderAt {
    pub machine: Machine,
    pub folder: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ProjectAt {
    pub machine: Machine,
    pub id: ProjectId,
}

impl ProjectAt {
    pub fn new(machine: Machine, id: ProjectId) -> Self {
        Self { machine, id }
    }
}

#[derive(Clone, Debug)]
pub struct ChildLocator {
    on: Machine,
    machines: Machines,
    models: Catalog,
}

impl ChildLocator {
    pub fn new(on: Machine, machines: Machines, models: Catalog) -> Self {
        Self { on, machines, models }
    }

    /// Of the names a child's card shows: its machine's and its model's.
    pub fn revision(&self) -> (Revision, Revision) {
        (self.machines.revision(), self.models.revision())
    }

    /// Whether the thread is on the client's own machine.
    pub fn here(&self) -> bool {
        self.on == Machine::HERE
    }

    pub fn of(&self, task: &Task) -> Option<ThreadAt> {
        Some(ThreadAt::new(self.machine_of(task)?, task.child))
    }

    pub fn machine_of(&self, task: &Task) -> Option<Machine> {
        self.machines.read().child_machine(self.on, task)
    }

    pub fn remote_name(&self, task: &Task) -> Option<String> {
        self.machines.read().child_machine_name(self.on, task)
    }

    /// The name of the model the task was asked to run on, where it was asked for one.
    pub fn model(&self, task: &Task) -> Option<String> {
        child_model(self.machine_of(task), task, |machine, agent, id| self.models.name(machine, agent, id))
    }
}

/// Of a task whose child runs on `machine`, where it is known: the name of the model the task was asked to run on, as
/// `named` names a machine's agent's model, or its id where the machine is not known.
pub(crate) fn child_model(
    machine: Option<Machine>,
    task: &Task,
    named: impl Fn(Machine, &str, &str) -> String,
) -> Option<String> {
    let id = task.selection.as_ref()?.model.as_ref()?;
    Some(match machine {
        Some(machine) => named(machine, &task.agent, id),
        None => id.clone(),
    })
}

/// An enabled member, including one known only through the catalogue.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Linked {
    pub name: String,
    pub access: MachineAccess,
}

impl Linked {
    /// With full access and both work switches on.
    pub fn full(name: &str) -> Self {
        Self { name: name.to_owned(), access: MachineAccess::STANDALONE }
    }
}

pub fn linked_to(members: &[Member]) -> Vec<Linked> {
    let linked = members.iter().filter(|member| !member.off);
    linked.map(|member| Linked { name: member.name.clone(), access: member.access }).collect()
}

pub(crate) const THIS_MACHINE: &str = "this machine";

/// Clones share the one registry, so whatever names a machine names it as the daemon last listed the group.
#[derive(Clone, Debug)]
pub struct Machines(Rc<RefCell<Registry>>);

#[derive(Debug)]
struct Registry {
    roster: Roster,
    next: u32,
    revision: Revision,
}

/// The group's machines as the registry stood: each with its name and kind, this machine first, and the names of the
/// members the group's daemons route by. Owned, and read on any thread.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Roster {
    member_names: BTreeMap<MemberId, Option<String>>,
    /// This machine first, which is both until its daemon has said its kind.
    named: Vec<Named>,
}

#[derive(Clone, Debug, PartialEq)]
struct Named {
    machine: Machine,
    name: String,
    access: MachineAccess,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct MachinesChange {
    pub came: Vec<(Machine, String)>,
    pub went: Vec<(Machine, String)>,
}

impl Machines {
    pub fn new(linked: Vec<Linked>) -> Self {
        // As a machine in no group stands, until its daemon says, which it does before anything is offered.
        let here = Named { machine: Machine::HERE, name: THIS_MACHINE.to_owned(), access: MachineAccess::STANDALONE };
        let roster = Roster { named: vec![here], ..Roster::default() };
        let machines = Self(Rc::new(RefCell::new(Registry { roster, next: 1, revision: Revision::default() })));
        machines.pair_with(linked);
        machines
    }

    pub fn here_only() -> Self {
        Self::new(Vec::new())
    }

    /// The machines this one links to, in the order an app lists them, and this machine's access, as this machine's
    /// daemon says on a connection of its own. To a phone, this machine is the one it is paired with, by its name.
    pub async fn of_group(route: &Route) -> io::Result<Self> {
        let mut link = Link::connect_for_machines(route.clone()).await?;
        let machines = Self::new(link.linked_machines().await?);
        if let Some(name) = route.paired_with() {
            machines.0.borrow_mut().roster.named[0].name = name.to_owned();
        }
        machines.here_has(link.own_access().await?);
        Ok(machines)
    }

    /// The roster as it stands, until whatever changes it next; read and let go rather than kept.
    pub fn read(&self) -> Ref<'_, Roster> {
        Ref::map(self.0.borrow(), |registry| &registry.roster)
    }

    /// A machine that went stays named until it is forgotten, so that whoever cleans up after it can still say which
    /// machine it was.
    pub(crate) fn pair_with(&self, mut linked: Vec<Linked>) -> MachinesChange {
        let registry = &mut *self.0.borrow_mut();
        registry.revision.bump();
        let mut went = Vec::new();
        for held in registry.roster.named.iter_mut().skip(1) {
            match linked.iter().position(|linked| linked.name == held.name) {
                Some(at) => held.access = linked.remove(at).access,
                None => went.push((held.machine, held.name.clone())),
            }
        }
        let mut came = Vec::new();
        for Linked { name, access } in linked {
            let machine = Machine(registry.next);
            registry.next += 1;
            came.push((machine, name.clone()));
            registry.roster.named.push(Named { machine, name, access });
        }
        MachinesChange { came, went }
    }

    /// This machine's access, as its daemon said it.
    pub fn here_has(&self, access: MachineAccess) {
        let mut registry = self.0.borrow_mut();
        registry.roster.named[0].access = access;
        registry.revision.bump();
    }

    pub(crate) fn permits(&self, machine: Machine) -> bool {
        self.read().permits_link(machine)
    }

    /// Of a machine that went, once nothing more is to be done for it.
    pub(crate) fn forget(&self, machine: Machine) {
        let mut registry = self.0.borrow_mut();
        registry.roster.named.retain(|held| held.machine == Machine::HERE || held.machine != machine);
        registry.revision.bump();
    }

    pub fn revision(&self) -> Revision {
        self.0.borrow().revision
    }

    pub(crate) fn member_names(&self, names: &BTreeMap<MemberId, Option<String>>) {
        let mut registry = self.0.borrow_mut();
        if &registry.roster.member_names != names {
            registry.roster.member_names.clone_from(names);
            registry.revision.bump();
        }
    }

    /// As the registry stood when asked, whatever changes it meanwhile.
    pub fn all(&self) -> Vec<Machine> {
        self.read().all()
    }

    /// Each machine with its name and access, this machine first, as the registry stood when asked.
    pub(crate) fn every(&self) -> Vec<(Machine, String, MachineAccess)> {
        self.read().every()
    }

    pub fn has(&self, machine: Machine) -> bool {
        self.read().has(machine)
    }

    pub fn member(&self, name: &str) -> Result<Machine, String> {
        self.read().member(name)
    }

    pub fn named(&self, name: &str) -> Option<Machine> {
        self.read().named(name)
    }

    pub fn name(&self, machine: Machine) -> String {
        self.read().name(machine)
    }

    pub fn paired_name(&self, machine: Machine) -> Option<String> {
        self.read().paired_name(machine)
    }

    pub fn of_paired(&self, name: Option<&str>) -> Option<Machine> {
        self.read().of_paired(name)
    }

    pub fn several(&self) -> bool {
        self.read().several()
    }

    pub fn avoided(&self) -> Vec<Machine> {
        self.read().avoided()
    }

    pub fn is_limited(&self, machine: Machine) -> bool {
        self.read().is_limited(machine)
    }

    pub fn hosts_projects(&self, machine: Machine) -> bool {
        self.read().hosts_projects(machine)
    }

    pub fn runs_no_work(&self, machine: Machine) -> bool {
        self.read().runs_no_work(machine)
    }
}

impl Roster {
    pub fn all(&self) -> Vec<Machine> {
        self.named.iter().map(|held| held.machine).collect()
    }

    /// Each machine with its name and access, this machine first.
    pub(crate) fn every(&self) -> Vec<(Machine, String, MachineAccess)> {
        self.named.iter().map(|held| (held.machine, held.name.clone(), held.access)).collect()
    }

    pub fn has(&self, machine: Machine) -> bool {
        self.named.iter().any(|held| held.machine == machine)
    }

    /// The machine a parent names its child's by: by its member's id where it has one, which the group routes by.
    pub fn child_owner(&self, name: &str, member: Option<&MemberId>) -> Option<Machine> {
        match member {
            Some(id) => self.of_paired(self.member_names.get(id)?.as_deref()),
            // A cached parent names a child on this machine with the empty name.
            None if name.is_empty() => Some(Machine::HERE),
            None => self.named(name),
        }
    }

    /// The machine a task's child runs on, of a parent on `on`.
    pub fn child_machine(&self, on: Machine, task: &Task) -> Option<Machine> {
        match &task.machine {
            None => Some(on),
            Some(name) => self.child_owner(name, task.member.as_ref()),
        }
    }

    /// The name of the machine a task's child runs on, where that is not the parent's, as the parent names it where
    /// it is not a member this machine links to.
    pub fn child_machine_name(&self, on: Machine, task: &Task) -> Option<String> {
        let name = task.machine.as_ref()?;
        Some(self.child_machine(on, task).map_or_else(|| name.clone(), |machine| self.name(machine)))
    }

    /// The member of the group this machine links to by `name`, which a user named it by, or why there is none.
    pub fn member(&self, name: &str) -> Result<Machine, String> {
        self.named(name)
            .ok_or_else(|| format!("{name} is not a member of {}'s group that it links to", self.name(Machine::HERE)))
    }

    pub fn named(&self, name: &str) -> Option<Machine> {
        self.named.iter().skip(1).find(|held| held.name == name).map(|held| held.machine)
    }

    /// Empty for a machine the group no longer has.
    pub fn name(&self, machine: Machine) -> String {
        self.named.iter().find(|held| held.machine == machine).map_or_else(String::new, |held| held.name.clone())
    }

    pub fn paired_name(&self, machine: Machine) -> Option<String> {
        (machine != Machine::HERE).then(|| self.name(machine))
    }

    /// The member this machine names now, for requests that must never follow a reused name.
    pub(crate) fn member_id(&self, machine: Machine) -> Option<&MemberId> {
        let name = self.paired_name(machine);
        self.member_names.iter().find(|(_, alias)| **alias == name).map(|(member, _)| member)
    }

    /// The machine [`Roster::paired_name`] names so.
    pub fn of_paired(&self, name: Option<&str>) -> Option<Machine> {
        name.map_or(Some(Machine::HERE), |name| self.named(name))
    }

    pub fn several(&self) -> bool {
        self.named.len() > 1
    }

    /// Machines that cannot host a new conversation.
    pub fn avoided(&self) -> Vec<Machine> {
        let remote = self.remote_work();
        let avoided = |held: &&Named| !held.access.runs_threads() || (held.machine != Machine::HERE && !remote);
        self.named.iter().filter(avoided).map(|held| held.machine).collect()
    }

    /// Whether the app may open this workspace. A machine with limited access still follows its hub for group
    /// membership.
    pub fn permits_link(&self, machine: Machine) -> bool {
        machine == Machine::HERE || self.remote_work()
    }

    /// Whether this machine opens the other members' work, which only full access lets it.
    pub(crate) fn remote_work(&self) -> bool {
        !self.is_limited(Machine::HERE)
    }

    /// Whether it has limited access, so that it is not offered where the machines a thread could run on are listed,
    /// nor named as a place a project lives.
    pub fn is_limited(&self, machine: Machine) -> bool {
        self.is(machine, |access| !access.has_full_access())
    }

    /// Whether it runs the user's threads, and this machine may open them there.
    pub fn hosts_projects(&self, machine: Machine) -> bool {
        (machine == Machine::HERE || self.remote_work()) && self.is(machine, MachineAccess::runs_threads)
    }

    /// Whether both its work switches are off, so that it starts no agent turn and offers no provider.
    pub fn runs_no_work(&self, machine: Machine) -> bool {
        self.is(machine, |access| !access.runs_agents())
    }

    /// Of a machine the group holds. One it does not hold is none of these.
    fn is(&self, machine: Machine, so: impl Fn(MachineAccess) -> bool) -> bool {
        self.named.iter().any(|held| held.machine == machine && so(held.access))
    }
}
