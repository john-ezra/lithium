//! Scheduled tasks.

use crate::daemons::{Daemons, NotSent, Ticket};
use crate::machine::Machine;
use crate::schedules::ScheduledTasks;
use lithium_protocol::{ClientMessage, ScheduleAct};

impl Daemons {
    /// Follows the machine's tasks from now on, each change told as [`crate::change::Change::Schedules`] and read with
    /// [`Daemons::schedules`]. Following again changes nothing.
    pub fn follow_schedules(&mut self, machine: Machine) -> Result<(), NotSent> {
        if self.schedules.follows(machine) {
            return Ok(());
        }
        self.tell(machine, ClientMessage::Schedules)?;
        self.schedules.follow(machine);
        Ok(())
    }

    /// The machine's tasks, once its daemon has told them.
    pub fn schedules(&self, machine: Machine) -> Option<&ScheduledTasks> {
        self.schedules.of(machine)
    }

    /// Adds a task, runs one now, turns one on or off, or deletes one, as `act` says.
    pub fn act_on_schedule(&self, machine: Machine, act: ScheduleAct) -> Result<Ticket, NotSent> {
        self.command_read(machine, ClientMessage::Schedule { act })
    }

    /// The new connection follows what the last one did.
    pub(crate) fn follow_schedules_again(&mut self, machine: Machine) {
        if self.schedules.follows(machine) {
            self.send(machine, ClientMessage::Schedules);
        }
    }
}
