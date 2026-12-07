//! Scheduled tasks.

use crate::daemons::Reading;
use crate::daemons::{Daemons, NotSent, Ticket};
use crate::machine::Machine;
use crate::response::Response;
use crate::response::schedule::ScheduleResponse;
use crate::schedules::ScheduledTasks;
use lithium_protocol::{ScheduleAct, ScheduleList, Streamed, request};

impl Daemons {
    /// Follows the machine's tasks from now on, each change told as [`crate::change::Change::Schedules`] and read with
    /// [`Daemons::schedules`]. Following again changes nothing.
    pub fn follow_schedules(&mut self, machine: Machine) -> Result<(), NotSent> {
        if self.schedules.follows(machine) {
            return Ok(());
        }
        self.ask_schedules(machine)?;
        self.schedules.follow(machine);
        Ok(())
    }

    /// The machine's tasks, once its daemon has told them.
    pub fn schedules(&self, machine: Machine) -> Option<&ScheduledTasks> {
        self.schedules.of(machine)
    }

    /// Adds a task, runs one now, turns one on or off, or deletes one, as `act` says.
    pub fn act_on_schedule(&self, machine: Machine, act: ScheduleAct) -> Result<Ticket, NotSent> {
        self.call(machine, request::Schedule { act }, |_, _, acted| {
            Some(Response::Schedule(ScheduleResponse::Acted(acted.map_err(|failure| failure.message))))
        })
    }

    /// The new connection follows what the last one did.
    pub(crate) fn follow_schedules_again(&mut self, machine: Machine) {
        if self.schedules.follows(machine) {
            let _ = self.ask_schedules(machine);
        }
    }

    /// The tasks as they stand, and again at each change after, until the connection ends.
    fn ask_schedules(&mut self, machine: Machine) -> Result<(), NotSent> {
        let quietly = Reading { told: false, held: true };
        let ticket = self.subscribing(machine, request::Schedules {}, quietly, move |daemons, _, said| {
            if let Streamed::Item(ScheduleList { tasks, time_zone }) = said {
                daemons.told_schedules(machine, &tasks, &time_zone);
            }
            None
        })?;
        self.following_schedules(ticket);
        Ok(())
    }
}
