//! Scheduled tasks.

use crate::daemons::{Daemons, NotSent, Ticket};
use crate::machine::Machine;
use lithium_protocol::{ClientMessage, ScheduleAct};

impl Daemons {
    /// The machine's tasks are told now and again at each change. Following again changes nothing.
    pub fn follow_schedules(&self, machine: Machine) -> Result<(), NotSent> {
        self.send(machine, ClientMessage::Schedules).then_some(()).ok_or(NotSent::Down)
    }

    pub fn act_on_schedule(&self, machine: Machine, act: ScheduleAct) -> Result<Ticket, NotSent> {
        self.request(machine, ClientMessage::Schedule { act }).ok_or(NotSent::Down)
    }
}
