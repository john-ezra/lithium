//! What the client library's links hear reaches the screen as the app's own messages, in the order heard, so that the
//! screen hands each to the library on the app's thread.

use lithium_client::link::{Heard, Hearing, Listener, Reconnected};
use lithium_client::machine::Machine;
use opentui::app::{AppProxy, ProxyError};

/// For this machine's daemon the app is told `said` bare.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FromMachine<M> {
    pub machine: Machine,
    pub said: M,
}

pub struct AppListener(pub AppProxy);

impl AppListener {
    fn send<M: Send + 'static>(&self, machine: Machine, said: M) -> Result<(), ProxyError> {
        match machine {
            Machine::HERE => self.0.send(said),
            machine => self.0.send(FromMachine { machine, said }),
        }
    }
}

impl Listener for AppListener {
    fn hear(&self, machine: Machine, heard: Heard) -> Hearing {
        let sent = match heard {
            Heard::Said(message) => self.send(machine, *message),
            Heard::Dropped(disconnected) => self.send(machine, disconnected),
            Heard::Reconnected => self.send(machine, Reconnected),
            Heard::Machines(reply) => self.0.send(reply),
        };
        match sent {
            Ok(()) => Hearing::Taken,
            Err(ProxyError::Full) => Hearing::Full,
            Err(ProxyError::Closed) => Hearing::Ended,
        }
    }
}
