//! A thread's terminals. Following one is answered with its screen, then each change, and last with its end, all under
//! the one ticket, until the app stops hearing it.

use super::{Client, Ticket};
use crate::commands::terminal::TerminalAt;
use lithium_protocol::{TerminalId, TerminalSize};

/// The commands, each as [`crate::daemons::Daemons`]' own says.
impl Client {
    pub fn open_terminal(&self, at: TerminalAt, size: TerminalSize) -> Ticket {
        self.ask(move |daemons| daemons.open_terminal(at, size))
    }

    pub fn follow_terminal(&self, at: TerminalAt, terminal: TerminalId, size: TerminalSize) -> Ticket {
        self.ask(move |daemons| daemons.follow_terminal(at, terminal, size))
    }

    pub fn close_terminal(&self, at: TerminalAt) -> Ticket {
        self.ask(move |daemons| daemons.close_terminal(at))
    }

    pub fn type_into_terminal(&self, at: TerminalAt, bytes: Vec<u8>) -> Ticket {
        self.ask(move |daemons| daemons.type_into_terminal(at, bytes))
    }

    pub fn answer_terminal(&self, at: TerminalAt, bytes: Vec<u8>) -> Ticket {
        self.ask(move |daemons| daemons.answer_terminal(at, bytes))
    }

    pub fn resize_terminal(&self, at: TerminalAt, size: TerminalSize) -> Ticket {
        self.ask(move |daemons| daemons.resize_terminal(at, size))
    }
}
