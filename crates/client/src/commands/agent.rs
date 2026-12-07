//! What the agents offer and run with: models, commands, accounts, and the writer.

use crate::daemons::{Daemons, NotSent, Ticket};
use crate::machine::{FolderAt, Machine};
use lithium_protocol::{AccountChange, ClientMessage, Writer};

impl Daemons {
    /// Asked even where the list is held or already asked for, unlike [`Daemons::ask_models`]: the daemon answers from
    /// what it holds, which it lists afresh once the agent's account changes. The answer is held in
    /// [`Daemons::models`].
    pub fn refresh_models(&self, machine: Machine, agent: String) -> Result<(), NotSent> {
        self.command(machine, ClientMessage::Models { agent }).map(drop)
    }

    /// The commands and skills the agent offers in the folder, held in [`Daemons::agent_commands`] once listed and
    /// whenever the daemon lists them again.
    pub fn list_commands(&self, at: FolderAt, agent: String) -> Result<(), NotSent> {
        let FolderAt { machine, folder } = at;
        self.tell(machine, ClientMessage::Commands { agent, folder })
    }

    /// Answered once the daemon's file of accounts holds the change, or refused when nothing changes. The accounts as
    /// changed are held in [`Daemons::offers`].
    pub fn change_account(&self, machine: Machine, change: AccountChange) -> Result<Ticket, NotSent> {
        self.command_read(machine, ClientMessage::ChangeAccount { change })
    }

    /// Kept on the machine and held, as the daemon tells it, in [`Daemons::offers`]. A writer whose agent cannot write
    /// changes nothing.
    pub fn set_writer(&self, machine: Machine, writer: Writer) -> Result<(), NotSent> {
        self.tell(machine, ClientMessage::SetWriter { writer })
    }
}
