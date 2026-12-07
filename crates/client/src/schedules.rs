//! Each machine's scheduled tasks, as its daemon last told them, of the machines whose tasks were asked to be followed.

use crate::machine::Machine;
use lithium_protocol::ScheduledTask;
use std::collections::HashMap;

/// A machine's tasks and the time zone they run in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScheduledTasks {
    /// Newest first.
    pub tasks: Vec<ScheduledTask>,
    /// The IANA name of the machine's time zone, which a task's time of day is in.
    pub time_zone: String,
}

/// Followed from the first asking until the machine is forgotten, its link dropping and coming back included.
#[derive(Default)]
pub(crate) struct Schedules(HashMap<Machine, Option<ScheduledTasks>>);

impl Schedules {
    pub(crate) fn follows(&self, machine: Machine) -> bool {
        self.0.contains_key(&machine)
    }

    pub(crate) fn follow(&mut self, machine: Machine) {
        self.0.entry(machine).or_default();
    }

    /// `None` until the machine's daemon has told them.
    pub(crate) fn of(&self, machine: Machine) -> Option<&ScheduledTasks> {
        self.0.get(&machine)?.as_ref()
    }

    /// Whether they changed.
    pub(crate) fn told(&mut self, machine: Machine, tasks: &[ScheduledTask], time_zone: &str) -> bool {
        let held = self.0.entry(machine).or_default();
        let same = held.as_ref().is_some_and(|held| held.tasks == tasks && held.time_zone == time_zone);
        if !same {
            *held = Some(ScheduledTasks { tasks: tasks.to_vec(), time_zone: time_zone.to_owned() });
        }
        !same
    }

    pub(crate) fn forget(&mut self, machine: Machine) {
        self.0.remove(&machine);
    }
}
