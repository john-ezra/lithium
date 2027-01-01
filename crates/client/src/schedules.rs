//! Each machine's scheduled tasks, as its daemon last told them, of the machines whose tasks were asked to be followed,
//! and how every app lists them and makes a new one: [`Tasks`] and [`Form`].

mod form;
mod tasks;

pub use form::{ALL_FIELDS, Field, Form, FormKey, Offered, Repeats, Typed, WEEKDAYS};
use tasks::WHEN_FORMAT;
pub use tasks::{Chosen, DELETE_CHOICES, Tasks, delete_question, last_run, not_done, under, when};

use crate::machine::Machine;
use crate::revision::Revision;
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
pub(crate) struct Schedules {
    of: HashMap<Machine, Option<ScheduledTasks>>,
    revision: Revision,
}

impl Schedules {
    pub(crate) fn follows(&self, machine: Machine) -> bool {
        self.of.contains_key(&machine)
    }

    pub(crate) fn follow(&mut self, machine: Machine) {
        self.of.entry(machine).or_default();
    }

    /// `None` until the machine's daemon has told them.
    pub(crate) fn of(&self, machine: Machine) -> Option<&ScheduledTasks> {
        self.of.get(&machine)?.as_ref()
    }

    /// Of every machine whose daemon has told them.
    pub(crate) fn every(&self) -> HashMap<Machine, ScheduledTasks> {
        self.of.iter().filter_map(|(machine, tasks)| Some((*machine, tasks.clone()?))).collect()
    }

    pub(crate) fn told(&mut self, machine: Machine, tasks: &[ScheduledTask], time_zone: &str) {
        let tasks = ScheduledTasks { tasks: tasks.to_vec(), time_zone: time_zone.to_owned() };
        self.of.insert(machine, Some(tasks));
        self.revision.bump();
    }

    pub(crate) fn forget(&mut self, machine: Machine) {
        self.of.remove(&machine);
        self.revision.bump();
    }

    pub(crate) fn revision(&self) -> Revision {
        self.revision
    }
}
