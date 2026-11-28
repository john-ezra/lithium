//! The machines whose threads the interface shows together, as T3 Code's sidebar shows every linked environment's:
//! this one, whose daemon it connects to, and each machine this one pairs with, whose daemon it reaches through this
//! one's. A thread's or a project's number names it only within one daemon's state, so the interface names each by
//! its machine as well.

use nullcode_protocol::{ProjectId, ThreadId};
use std::rc::Rc;

/// A machine the interface links to, by its place among [`Machines`]: this machine's own first, then each machine it
/// pairs with, in the order its daemon lists them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Machine(usize);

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

/// What the interface calls the machine it runs on, beside the names it gave the machines it pairs with.
pub const THIS_MACHINE: &str = "this machine";

/// The machines the interface links to: this one, and each it pairs with, by the name it was paired under.
#[derive(Clone, Debug)]
pub struct Machines(Rc<[String]>);

impl Machines {
    /// This machine, and the machines it pairs with, `paired`, by their names.
    pub fn new(paired: impl IntoIterator<Item = String>) -> Self {
        Self([THIS_MACHINE.to_owned()].into_iter().chain(paired).collect())
    }

    /// This machine alone.
    #[cfg(test)]
    pub fn here_only() -> Self {
        Self::new([])
    }

    /// Every machine, this one first.
    pub fn all(&self) -> impl Iterator<Item = Machine> + use<> {
        (0..self.0.len()).map(Machine)
    }

    /// The machine paired under `name`, if this one pairs with one so named.
    pub fn named(&self, name: &str) -> Option<Machine> {
        self.0.iter().skip(1).position(|paired| paired == name).map(|at| Machine(at + 1))
    }

    /// The name of `machine`: the one it was paired under, or [`THIS_MACHINE`].
    pub fn name(&self, machine: Machine) -> &str {
        &self.0[machine.0]
    }

    /// The name `machine` was paired under, if it is another than this one.
    pub fn paired_name(&self, machine: Machine) -> Option<&str> {
        (machine != Machine::HERE).then(|| self.name(machine))
    }

    /// Whether there is more than this machine, so that what shows a thread or a project says which it is on.
    pub fn several(&self) -> bool {
        self.0.len() > 1
    }
}
