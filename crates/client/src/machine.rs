//! A thread's or a project's id names it only within one daemon, so the interface names each by its machine as well. A
//! machine is known by a number given as the interface first learns of it and never reused while it runs, so nothing
//! held of a removed machine can be taken for another's. A machine stays the one it was while the daemon lists it under
//! the same name: the daemon lists no key to its clients, and its name for a member never changes, while where the
//! group dials it can.

use crate::models::Catalog;
use lithium_protocol::machines::Member;
use lithium_protocol::{ProjectId, Task, ThreadId};
use std::rc::Rc;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Machine(u32);

impl Machine {
    pub const HERE: Self = Self(0);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MachineScoped<Id> {
    pub machine: Machine,
    pub id: Id,
}

impl<Id> MachineScoped<Id> {
    pub fn new(machine: Machine, id: Id) -> Self {
        Self { machine, id }
    }
}

pub type ThreadAt = MachineScoped<ThreadId>;
pub type ProjectAt = MachineScoped<ProjectId>;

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

    /// Whether the thread is on the interface's own machine.
    pub fn here(&self) -> bool {
        self.on == Machine::HERE
    }

    pub fn of(&self, task: &Task) -> Option<ThreadAt> {
        Some(MachineScoped::new(self.machine_of(task)?, task.child))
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

pub fn linked_to(members: &[Member]) -> impl Iterator<Item = String> {
    members.iter().filter(|member| !member.off && member.can_be_dialed()).map(|member| member.name.clone())
}

pub const THIS_MACHINE: &str = "this machine";

#[derive(Clone, Debug)]
pub struct Machines {
    named: Rc<[(Machine, String)]>,
    next: u32,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct MachinesChange {
    pub came: Vec<(Machine, String)>,
    pub went: Vec<(Machine, String)>,
}

impl Machines {
    pub fn new(linked: impl IntoIterator<Item = String>) -> Self {
        let mut machines = Self { named: Rc::new([(Machine::HERE, THIS_MACHINE.to_owned())]), next: 1 };
        machines.pair_with(linked);
        machines
    }

    #[cfg(test)]
    pub fn here_only() -> Self {
        Self::new([])
    }

    pub fn pair_with(&mut self, linked: impl IntoIterator<Item = String>) -> MachinesChange {
        let mut linked: Vec<String> = linked.into_iter().collect();
        let (mut named, mut came, mut went) = (Vec::new(), Vec::new(), Vec::new());
        for (machine, held) in self.named.iter().cloned() {
            match linked.iter().position(|name| *name == held) {
                _ if machine == Machine::HERE => named.push((machine, held)),
                Some(at) => named.push((machine, linked.remove(at))),
                None => went.push((machine, held)),
            }
        }
        for name in linked {
            let machine = Machine(self.next);
            self.next += 1;
            came.push((machine, name.clone()));
            named.push((machine, name));
        }
        self.named = named.into();
        MachinesChange { came, went }
    }

    pub fn all(&self) -> impl Iterator<Item = Machine> + use<> {
        let named = self.named.clone();
        (0..named.len()).map(move |at| named[at].0)
    }

    pub fn has(&self, machine: Machine) -> bool {
        self.named.iter().any(|(held, _)| *held == machine)
    }

    pub fn named(&self, name: &str) -> Option<Machine> {
        self.named.iter().skip(1).find(|(_, held)| held == name).map(|(machine, _)| *machine)
    }

    pub fn name(&self, machine: Machine) -> &str {
        self.named.iter().find(|(held, _)| *held == machine).map_or("", |(_, name)| name)
    }

    pub fn paired_name(&self, machine: Machine) -> Option<&str> {
        (machine != Machine::HERE).then(|| self.name(machine))
    }

    pub fn several(&self) -> bool {
        self.named.len() > 1
    }
}
