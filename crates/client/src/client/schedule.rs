//! Scheduled tasks: following a machine's, and acting on them.

use super::snapshot::Read;
use super::{Client, Part, Snapshot, Ticket};
use crate::daemons::{Daemons, Shown};
use crate::machine::Machine;
use crate::revision::Revision;
use crate::schedules::ScheduledTasks;
use lithium_protocol::ScheduleAct;
use std::collections::HashMap;

/// The commands, each as [`Daemons`]' own says.
impl Client {
    /// Read as [`Snapshot::schedules`] from then on.
    pub fn follow_schedules(&self, machine: Machine) -> Ticket {
        self.ask(move |daemons| daemons.follow_schedules(machine))
    }

    pub fn act_on_schedule(&self, machine: Machine, act: ScheduleAct) -> Ticket {
        self.ask(move |daemons| daemons.act_on_schedule(machine, act))
    }
}

impl Snapshot {
    /// The machine's tasks, once its daemon has told them.
    pub fn schedules(&self, machine: Machine) -> Option<ScheduledTasks> {
        self.schedules.of.get(&machine).cloned()
    }
}

#[derive(Clone, Debug, Default)]
pub(super) struct Schedules {
    revision: Revision,
    of: HashMap<Machine, ScheduledTasks>,
}

impl Read for Schedules {
    const PART: Part = Part::Schedules;

    fn read(daemons: &Daemons, _: &Shown, before: &Self) -> Option<Self> {
        let revision = daemons.schedules.revision();
        (revision != before.revision).then(|| Self { revision, of: daemons.schedules.every() })
    }
}
