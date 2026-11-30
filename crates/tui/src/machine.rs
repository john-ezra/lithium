//! The machines whose threads the interface shows together, as T3 Code's sidebar shows every linked environment's:
//! this one, whose daemon it connects to, and each machine this one pairs with, whose daemon it reaches through this
//! one's. A thread's or a project's number names it only within one daemon's state, so the interface names each by
//! its machine as well.
//!
//! The machines this one pairs with change while the interface runs, as the user pairs with one or forgets one,
//! here or elsewhere, or switches one off, which the interface then links to no more than to one forgotten, as T3
//! Code shows nothing of an environment switched off, so a machine is known by a number the interface gives it as it
//! first learns of it, which no other machine is given while the interface runs, not by its place among the others:
//! what is held of a machine forgotten names it alone, and nothing of it can be taken for another machine's, one
//! paired later under the same name included.
//!
//! A machine stays the one it was only while the daemon lists it under the same name at the same addresses. The
//! daemon tells a machine apart by its key, but lists no key to its clients, as `lithium pair --list` shows none, so
//! the name and the addresses are all of what it records that a client sees. And the daemon lists only its latest
//! lists, so a machine forgotten and another paired under its name may be heard of as one change: a machine of the
//! same name at other addresses is taken for a machine of its own, whose link starts anew.

use lithium_protocol::machines::{Linked, Reached};
use lithium_protocol::{ProjectId, ThreadId};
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

/// The machines the interface links to, of `linked`, those the daemon lists: each this machine reaches that is
/// switched on.
pub fn linked_to(linked: &[Linked]) -> impl Iterator<Item = Reached> {
    linked.iter().filter_map(|linked| linked.reaches.clone()).filter(|reached| !reached.off)
}

/// What the interface calls the machine it runs on, beside the names it gave the machines it pairs with.
pub const THIS_MACHINE: &str = "this machine";

/// The machines the interface links to: this one, and each it pairs with now, as the daemon lists it, by the name it
/// was paired under, which the daemon keeps one machine to, and where it is reached.
#[derive(Clone, Debug)]
pub struct Machines {
    named: Rc<[(Machine, Reached)]>,
    /// The number the next machine learned of is given.
    next: u32,
}

/// What a change to the machines this one pairs with did to [`Machines`].
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Changed {
    /// The machines newly paired with, each with the name it was paired under.
    pub came: Vec<(Machine, String)>,
    /// The machines no longer paired with, each with the name it was paired under.
    pub went: Vec<(Machine, String)>,
}

impl Machines {
    /// This machine, and the machines it pairs with, `paired`, as its daemon lists them.
    pub fn new(paired: impl IntoIterator<Item = Reached>) -> Self {
        let here = Reached { name: THIS_MACHINE.to_owned(), addresses: Vec::new(), off: false, agent_link: false };
        let mut machines = Self { named: Rc::new([(Machine::HERE, here)]), next: 1 };
        machines.pair_with(paired);
        machines
    }

    /// This machine alone.
    #[cfg(test)]
    pub fn here_only() -> Self {
        Self::new([])
    }

    /// Takes the machines this one pairs with to be `paired` now, as its daemon lists them: a machine listed by the
    /// name and at the addresses it was stays the machine it was, whatever else of it changed, as its agent link, any
    /// other is a machine of its own, and one no longer listed so is no longer paired with. Says what changed.
    pub fn pair_with(&mut self, paired: impl IntoIterator<Item = Reached>) -> Changed {
        let mut paired: Vec<Reached> = paired.into_iter().collect();
        let same = |held: &Reached, reached: &Reached| held.name == reached.name && held.addresses == reached.addresses;
        let (mut named, mut came, mut went) = (Vec::new(), Vec::new(), Vec::new());
        for (machine, held) in self.named.iter().cloned() {
            match paired.iter().position(|reached| same(&held, reached)) {
                _ if machine == Machine::HERE => named.push((machine, held)),
                Some(at) => named.push((machine, paired.remove(at))),
                None => went.push((machine, held.name)),
            }
        }
        for reached in paired {
            let machine = Machine(self.next);
            self.next += 1;
            came.push((machine, reached.name.clone()));
            named.push((machine, reached));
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

    /// The machine paired under `name`, if this one pairs with one so named.
    pub fn named(&self, name: &str) -> Option<Machine> {
        self.named.iter().skip(1).find(|(_, paired)| paired.name == name).map(|(machine, _)| *machine)
    }

    /// The name of `machine`: the one it was paired under, or [`THIS_MACHINE`], or nothing for one no longer paired
    /// with.
    pub fn name(&self, machine: Machine) -> &str {
        self.named.iter().find(|(held, _)| *held == machine).map_or("", |(_, reached)| &reached.name)
    }

    /// The name `machine` was paired under, if it is another than this one.
    pub fn paired_name(&self, machine: Machine) -> Option<&str> {
        (machine != Machine::HERE).then(|| self.name(machine))
    }

    /// Whether there is more than this machine, so that what shows a thread or a project says which it is on.
    pub fn several(&self) -> bool {
        self.named.len() > 1
    }
}
