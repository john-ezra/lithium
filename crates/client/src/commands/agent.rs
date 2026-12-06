//! What the agents on a machine offer and run with: the models and commands an agent lists, the accounts it signs in
//! with, and the agent that writes titles and branch names.

use crate::daemons::{Daemons, NotSent, Ticket};
use crate::machine::{FolderAt, Machine};
use lithium_protocol::{AccountChange, ClientMessage, Writer};

impl Daemons {
    /// Asked even where the list is held or already asked for, unlike [`Daemons::ask_models`]: the daemon answers from
    /// what it holds, which it lists afresh once the agent's account changes. The answer is held in
    /// [`Daemons::models`].
    pub fn refresh_models(&self, machine: Machine, agent: String) -> Result<(), NotSent> {
        self.send(machine, ClientMessage::Models { agent }).then_some(()).ok_or(NotSent::Down)
    }

    /// The commands and skills the agent offers in the folder, answered once.
    pub fn list_commands(&self, at: FolderAt, agent: String) -> Result<Ticket, NotSent> {
        let FolderAt { machine, folder } = at;
        self.request(machine, ClientMessage::Commands { agent, folder }).ok_or(NotSent::Down)
    }

    /// Answered once the daemon's file of accounts holds the change, or refused when nothing changes. The accounts as
    /// changed are held in [`Daemons::offers`].
    pub fn change_account(&self, machine: Machine, change: AccountChange) -> Result<Ticket, NotSent> {
        self.ask(machine, ClientMessage::ChangeAccount { change }).ok_or(NotSent::Down)
    }

    /// Kept on the machine and held, as the daemon tells it, in [`Daemons::offers`]. A writer whose agent cannot write
    /// changes nothing.
    pub fn set_writer(&self, machine: Machine, writer: Writer) -> Result<(), NotSent> {
        self.send(machine, ClientMessage::SetWriter { writer }).then_some(()).ok_or(NotSent::Down)
    }
}
