//! Scheduled tasks.

use crate::daemons::{Daemons, NotSent, Ticket};
use crate::machine::Machine;
use lithium_protocol::{ClientMessage, ScheduleAct};

impl Daemons {
    /// The machine's tasks, answered now and again at each change. Following again changes nothing.
    pub fn follow_schedules(&self, machine: Machine) -> Result<Ticket, NotSent> {
        self.command(machine, ClientMessage::Schedules)
    }

    /// Adds a task, runs one now, turns one on or off, or deletes one, as `act` says.
    pub fn act_on_schedule(&self, machine: Machine, act: ScheduleAct) -> Result<Ticket, NotSent> {
        self.command_read(machine, ClientMessage::Schedule { act })
    }
}
