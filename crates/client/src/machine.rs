//! A thread's or a project's id names it only within one daemon, so a client names each by its machine as well. A
//! machine is known by a number given as the client first learns of it and never reused while it runs, so nothing held
//! of a removed machine can be taken for another's. A machine stays the one it was while the daemon lists it under the
//! same name: the daemon lists no key to its clients, and its name for a member never changes, while where the group
//! dials it can.

use crate::models::Catalog;
use crate::revision::Revision;
use lithium_protocol::machines::{MachineKind, Member};
use lithium_protocol::{ProjectId, Task, ThreadId};
use std::cell::RefCell;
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

    /// A daemon's name for a member it learned of through the group is the group's name, so the name is this machine's
    /// daemon's for it wherever `on` is. This machine, which its daemon names for no client, is not found so.
    pub fn machine_of(&self, task: &Task) -> Option<Machine> {
        match &task.machine {
            None => Some(self.on),
            Some(name) => self.machines.named(name),
        }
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

pub fn linked_to(members: &[Member]) -> Vec<String> {
    members.iter().filter(|member| !member.off && member.can_be_dialed()).map(|member| member.name.clone()).collect()
}

pub(crate) const THIS_MACHINE: &str = "this machine";

/// Clones share the one registry, so whatever names a machine names it as the daemon last listed the group.
#[derive(Clone, Debug)]
pub struct Machines(Rc<RefCell<Registry>>);

#[derive(Debug)]
struct Registry {
    named: Vec<(Machine, String)>,
    next: u32,
    revision: Revision,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct MachinesChange {
    pub came: Vec<(Machine, String)>,
    pub went: Vec<(Machine, String)>,
}

impl Machines {
    pub fn new(linked: Vec<String>) -> Self {
        let machines = Self(Rc::new(RefCell::new(Registry {
            named: vec![(Machine::HERE, THIS_MACHINE.to_owned())],
            next: 1,
            revision: Revision::default(),
        })));
        machines.pair_with(linked);
        machines
    }

    pub fn here_only() -> Self {
        Self::new(Vec::new())
    }

    /// A machine that went stays named until it is forgotten, so that whoever cleans up after it can still say which
    /// machine it was.
    pub(crate) fn pair_with(&self, mut linked: Vec<String>) -> MachinesChange {
        let mut registry = self.0.borrow_mut();
        registry.revision.bump();
        let mut went = Vec::new();
        for (machine, held) in registry.named.iter().skip(1) {
            match linked.iter().position(|name| name == held) {
                Some(at) => _ = linked.remove(at),
                None => went.push((*machine, held.clone())),
            }
        }
        let mut came = Vec::new();
        for name in linked {
            let machine = Machine(registry.next);
            registry.next += 1;
            came.push((machine, name.clone()));
            registry.named.push((machine, name));
        }
        MachinesChange { came, went }
    }

    /// Of a machine that went, once nothing more is to be done for it.
    pub(crate) fn forget(&self, machine: Machine) {
        let mut registry = self.0.borrow_mut();
        registry.named.retain(|(held, _)| *held == Machine::HERE || *held != machine);
        registry.revision.bump();
    }

    pub fn revision(&self) -> Revision {
        self.0.borrow().revision
    }

    /// As the registry stood when asked, whatever changes it meanwhile.
    pub fn all(&self) -> Vec<Machine> {
        self.0.borrow().named.iter().map(|(machine, _)| *machine).collect()
    }

    pub fn has(&self, machine: Machine) -> bool {
        self.0.borrow().named.iter().any(|(held, _)| *held == machine)
    }

    pub fn named(&self, name: &str) -> Option<Machine> {
        self.0.borrow().named.iter().skip(1).find(|(_, held)| held == name).map(|(machine, _)| *machine)
    }

    /// Empty for a machine the group no longer has.
    pub fn name(&self, machine: Machine) -> String {
        self.0
            .borrow()
            .named
            .iter()
            .find(|(held, _)| *held == machine)
            .map_or_else(String::new, |(_, name)| name.clone())
    }

    pub fn paired_name(&self, machine: Machine) -> Option<String> {
        (machine != Machine::HERE).then(|| self.name(machine))
    }

    pub fn several(&self) -> bool {
        self.0.borrow().named.len() > 1
    }

    /// The machine no new thread starts on unless the user picks it: this one, while it is a controller and links to
    /// another machine.
    pub fn avoided(&self, kind: MachineKind) -> Option<Machine> {
        (kind == MachineKind::Controller && self.several()).then_some(Machine::HERE)
    }
}
