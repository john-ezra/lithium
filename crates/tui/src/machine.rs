//! The machines whose threads the interface shows together, as T3 Code's sidebar shows every linked environment's:
//! this one, whose daemon it connects to, and each other member of its group, whose daemon it reaches through this
//! one's. A thread's or a project's number names it only within one daemon's state, so the interface names each by
//! its machine as well.
//!
//! The members of the group change while the interface runs, as the user adds one or removes one, on this machine or
//! on another member, or switches one off, which the interface then links to no more than to one removed, as T3 Code
//! shows nothing of an environment switched off, so a machine is known by a number the interface gives it as it first
//! learns of it, which no other machine is given while the interface runs, not by its place among the others: what is
//! held of a machine removed names it alone, and nothing of it can be taken for another machine's.
//!
//! A machine stays the one it was while the daemon lists it under the same name. The daemon tells a member apart by
//! its key, but lists no key to its clients, as `lithium pair --list` shows none; the name is the daemon's own for the
//! member, which no other member has there and which it never changes, while where the group dials a member changes as
//! the member listens elsewhere. The daemon tells its clients of each change to the group as it makes it, so a
//! member removed and another added under its name are heard of as two changes, the second a machine of its own.

use lithium_protocol::machines::Member;
use lithium_protocol::{ProjectId, Task, ThreadId};
use std::rc::Rc;

/// A machine the interface links to, by the number it gave it: this machine's own first, then each machine it pairs
/// with, in the order it learned of them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Machine(u32);

impl Machine {
    /// This machine, whose daemon the interface connects to itself.
    pub const HERE: Self = Self(0);
}

/// What the daemon of `machine` names `id`, a thread or a project of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct At<Id> {
    pub machine: Machine,
    pub id: Id,
}

impl<Id> At<Id> {
    pub fn new(machine: Machine, id: Id) -> Self {
        Self { machine, id }
    }
}

pub type ThreadAt = At<ThreadId>;
pub type ProjectAt = At<ProjectId>;

/// Where the children of the tasks of a thread of the machine `on` are, as the machines the interface links to, of
/// `machines`, tell.
#[derive(Clone, Debug)]
pub struct Children {
    on: Machine,
    machines: Machines,
}

impl Children {
    pub fn new(on: Machine, machines: Machines) -> Self {
        Self { on, machines }
    }

    /// The child of `task`: a thread of `on`, or, for a task delegated to another machine, of that machine as its
    /// daemon named it; none where it is not known.
    pub fn of(&self, task: &Task) -> Option<ThreadAt> {
        match &task.machine {
            None => Some(At::new(self.on, task.child)),
            Some(name) => self.elsewhere(name, task.child),
        }
    }

    /// The thread `child` of the machine `on`'s daemon named `machine`, for a task delegated there, as [`Self::of`]
    /// knows it. A daemon's name for a member it learned of through the group is the group's name for it, so the name
    /// is this machine's daemon's for the same machine wherever `on` is; this machine itself, which its daemon names
    /// for no client, is not found so.
    pub fn elsewhere(&self, machine: &str, child: ThreadId) -> Option<ThreadAt> {
        Some(At::new(self.machines.named(machine)?, child))
    }
}

/// The names of the machines the interface links to, of `members`, those the daemon lists: each that is switched on
/// and can be dialed.
pub fn linked_to(members: &[Member]) -> impl Iterator<Item = String> {
    members.iter().filter(|member| !member.off && member.can_be_dialed()).map(|member| member.name.clone())
}

/// What the interface calls the machine it runs on, beside the names the daemon gives the other members.
pub const THIS_MACHINE: &str = "this machine";

/// The machines the interface links to: this one, and each other member it links to now, by the name the daemon knows
/// it by.
#[derive(Clone, Debug)]
pub struct Machines {
    named: Rc<[(Machine, String)]>,
    /// The number the next machine learned of is given.
    next: u32,
}

/// What a change to the machines the interface links to did to [`Machines`].
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Changed {
    /// The machines newly linked to, each with its name.
    pub came: Vec<(Machine, String)>,
    /// The machines no longer linked to, each with its name.
    pub went: Vec<(Machine, String)>,
}

impl Machines {
    /// This machine, and the other members it links to, by the names in `linked`.
    pub fn new(linked: impl IntoIterator<Item = String>) -> Self {
        let mut machines = Self { named: Rc::new([(Machine::HERE, THIS_MACHINE.to_owned())]), next: 1 };
        machines.pair_with(linked);
        machines
    }

    /// This machine alone.
    #[cfg(test)]
    pub fn here_only() -> Self {
        Self::new([])
    }

    /// Takes the other members the interface links to to be those named `linked` now: a machine listed under the name
    /// it was stays the machine it was, any other is a machine of its own, and one no longer listed is no longer
    /// linked to. Says what changed.
    pub fn pair_with(&mut self, linked: impl IntoIterator<Item = String>) -> Changed {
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
        Changed { came, went }
    }

    /// Every machine, this one first.
    pub fn all(&self) -> impl Iterator<Item = Machine> + use<> {
        let named = self.named.clone();
        (0..named.len()).map(move |at| named[at].0)
    }

    /// Whether the interface links to `machine` now.
    pub fn has(&self, machine: Machine) -> bool {
        self.named.iter().any(|(held, _)| *held == machine)
    }

    /// The other member named `name`, if the interface links to one so named.
    pub fn named(&self, name: &str) -> Option<Machine> {
        self.named.iter().skip(1).find(|(_, held)| held == name).map(|(machine, _)| *machine)
    }

    /// The name of `machine`: the daemon's for it, or [`THIS_MACHINE`], or nothing for one no longer linked to.
    pub fn name(&self, machine: Machine) -> &str {
        self.named.iter().find(|(held, _)| *held == machine).map_or("", |(_, name)| name)
    }

    /// The name of `machine`, if it is another than this one.
    pub fn paired_name(&self, machine: Machine) -> Option<&str> {
        (machine != Machine::HERE).then(|| self.name(machine))
    }

    /// Whether there is more than this machine, so that what shows a thread or a project says which it is on.
    pub fn several(&self) -> bool {
        self.named.len() > 1
    }
}
