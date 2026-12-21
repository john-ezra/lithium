//! A thread's or a project's id names it only within one daemon, so a client names each by its machine as well. A
//! machine is known by a number given as the client first learns of it and never reused while it runs, so nothing held
//! of a removed machine can be taken for another's. A machine stays the one it was while the daemon lists it under the
//! same name: the daemon lists no key to its clients, and its name for a member never changes, while where the group
//! dials it can.

use crate::link::Link;
use crate::models::Catalog;
use crate::revision::Revision;
use lithium_protocol::machines::{MachineKind, Member};
use lithium_protocol::{MemberId, ProjectId, Task, ThreadId};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io;
use std::path::Path;
use std::rc::Rc;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Machine(u32);

impl Machine {
    pub const HERE: Self = Self(0);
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
        match &task.machine {
            None => Some(self.on),
            Some(name) => self.machines.child_owner(name, task.member.as_ref()),
        }
    }

    pub fn remote_name(&self, task: &Task) -> Option<String> {
        let name = task.machine.as_ref()?;
        Some(self.machine_of(task).map_or_else(|| name.clone(), |machine| self.machines.name(machine)))
    }

    /// The name of the model the task was asked to run on, where it was asked for one.
    pub fn model(&self, task: &Task) -> Option<String> {
        let id = task.selection.as_ref()?.model.as_ref()?;
        Some(match self.machine_of(task) {
            Some(machine) => self.models.name(machine, &task.agent, id),
            None => id.clone(),
        })
    }
}

/// An enabled member, including one known only through the catalogue.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Linked {
    pub name: String,
    pub kind: MachineKind,
}

impl Linked {
    pub fn both(name: &str) -> Self {
        Self { name: name.to_owned(), kind: MachineKind::Both }
    }
}

pub fn linked_to(members: &[Member]) -> Vec<Linked> {
    let linked = members.iter().filter(|member| !member.off);
    linked.map(|member| Linked { name: member.name.clone(), kind: member.kind }).collect()
}

pub(crate) const THIS_MACHINE: &str = "this machine";

/// Clones share the one registry, so whatever names a machine names it as the daemon last listed the group.
#[derive(Clone, Debug)]
pub struct Machines(Rc<RefCell<Registry>>);

#[derive(Debug)]
struct Registry {
    member_names: BTreeMap<MemberId, Option<String>>,
    /// This machine first, which is both until its daemon has said its kind.
    named: Vec<Named>,
    next: u32,
    revision: Revision,
}

#[derive(Debug)]
struct Named {
    machine: Machine,
    name: String,
    kind: MachineKind,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct MachinesChange {
    pub came: Vec<(Machine, String)>,
    pub went: Vec<(Machine, String)>,
}

impl Machines {
    pub fn new(linked: Vec<Linked>) -> Self {
        let here = Named { machine: Machine::HERE, name: THIS_MACHINE.to_owned(), kind: MachineKind::Both };
        let machines = Self(Rc::new(RefCell::new(Registry {
            member_names: BTreeMap::new(),
            named: vec![here],
            next: 1,
            revision: Revision::default(),
        })));
        machines.pair_with(linked);
        machines
    }

    pub fn here_only() -> Self {
        Self::new(Vec::new())
    }

    /// The machines this one links to, in the order an app lists them, and this machine's kind, as this machine's
    /// daemon says on a connection of its own.
    pub async fn of_group(path: &Path) -> io::Result<Self> {
        let mut link = Link::connect_for_machines(path).await?;
        let machines = Self::new(link.linked_machines().await?);
        machines.here_is(link.own_kind().await?);
        Ok(machines)
    }

    /// A machine that went stays named until it is forgotten, so that whoever cleans up after it can still say which
    /// machine it was.
    pub(crate) fn pair_with(&self, mut linked: Vec<Linked>) -> MachinesChange {
        let mut registry = self.0.borrow_mut();
        registry.revision.bump();
        let mut went = Vec::new();
        for held in registry.named.iter_mut().skip(1) {
            match linked.iter().position(|linked| linked.name == held.name) {
                Some(at) => held.kind = linked.remove(at).kind,
                None => went.push((held.machine, held.name.clone())),
            }
        }
        let mut came = Vec::new();
        for Linked { name, kind } in linked {
            let machine = Machine(registry.next);
            registry.next += 1;
            came.push((machine, name.clone()));
            registry.named.push(Named { machine, name, kind });
        }
        MachinesChange { came, went }
    }

    /// This machine's kind, as its daemon said it.
    pub fn here_is(&self, kind: MachineKind) {
        let mut registry = self.0.borrow_mut();
        registry.named[0].kind = kind;
        registry.revision.bump();
    }

    /// Of a machine that went, once nothing more is to be done for it.
    pub(crate) fn forget(&self, machine: Machine) {
        let mut registry = self.0.borrow_mut();
        registry.named.retain(|held| held.machine == Machine::HERE || held.machine != machine);
        registry.revision.bump();
    }

    pub fn revision(&self) -> Revision {
        self.0.borrow().revision
    }

    /// As the registry stood when asked, whatever changes it meanwhile.
    pub fn all(&self) -> Vec<Machine> {
        self.0.borrow().named.iter().map(|held| held.machine).collect()
    }

    /// Each machine with its name and kind, this machine first, as the registry stood when asked.
    pub(crate) fn every(&self) -> Vec<(Machine, String, MachineKind)> {
        self.0.borrow().named.iter().map(|held| (held.machine, held.name.clone(), held.kind)).collect()
    }

    pub fn has(&self, machine: Machine) -> bool {
        self.0.borrow().named.iter().any(|held| held.machine == machine)
    }

    pub(crate) fn member_names(&self, names: &BTreeMap<MemberId, Option<String>>) {
        let mut registry = self.0.borrow_mut();
        if &registry.member_names != names {
            registry.member_names.clone_from(names);
            registry.revision.bump();
        }
    }

    pub(crate) fn child_owner(&self, name: &str, member: Option<&MemberId>) -> Option<Machine> {
        match member {
            Some(id) => self.of_paired(self.0.borrow().member_names.get(id)?.as_deref()),
            // A cached parent names a child on this machine with the empty name.
            None if name.is_empty() => Some(Machine::HERE),
            None => self.named(name),
        }
    }

    /// The member of the group this machine links to by `name`, which a user named it by, or why there is none.
    pub fn member(&self, name: &str) -> Result<Machine, String> {
        self.named(name).ok_or_else(|| format!("{name} is not a member of this machine's group that it links to"))
    }

    pub fn named(&self, name: &str) -> Option<Machine> {
        self.0.borrow().named.iter().skip(1).find(|held| held.name == name).map(|held| held.machine)
    }

    /// Empty for a machine the group no longer has.
    pub fn name(&self, machine: Machine) -> String {
        let registry = self.0.borrow();
        registry.named.iter().find(|held| held.machine == machine).map_or_else(String::new, |held| held.name.clone())
    }

    pub fn paired_name(&self, machine: Machine) -> Option<String> {
        (machine != Machine::HERE).then(|| self.name(machine))
    }

    /// The machine [`Machines::paired_name`] names so.
    pub fn of_paired(&self, name: Option<&str>) -> Option<Machine> {
        name.map_or(Some(Machine::HERE), |name| self.named(name))
    }

    pub fn several(&self) -> bool {
        self.0.borrow().named.len() > 1
    }

    /// Machines that cannot host a new conversation.
    pub fn avoided(&self) -> Vec<Machine> {
        let registry = self.0.borrow();
        let avoided = registry.named.iter().filter(|held| !held.kind.is_both());
        avoided.map(|held| held.machine).collect()
    }

    /// Whether it is a worker, which is not offered where the machines a thread could run on are listed, nor named as
    /// a place a project lives.
    pub fn is_worker(&self, machine: Machine) -> bool {
        self.is_of(machine, MachineKind::Worker)
    }

    pub fn hosts_projects(&self, machine: Machine) -> bool {
        self.is_of(machine, MachineKind::Both)
    }

    pub fn is_controller(&self, machine: Machine) -> bool {
        self.is_of(machine, MachineKind::Controller)
    }

    fn is_of(&self, machine: Machine, kind: MachineKind) -> bool {
        self.0.borrow().named.iter().any(|held| held.machine == machine && held.kind == kind)
    }
}
