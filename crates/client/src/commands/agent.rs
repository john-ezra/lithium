//! What the agents offer and run with: models, commands, accounts, and the writer.

use crate::daemons::{Daemons, NotSent, Ticket};
use crate::machine::{FolderAt, Machine};
use crate::response::agent::AgentResponse;
use crate::response::{self, Response};
use lithium_protocol::{AccountChange, CommandList, Failure, ModelList, Writer, request};

impl Daemons {
    /// Asked even where the list is held or already asked for, unlike [`Daemons::ask_models`]: the daemon answers from
    /// what it holds, which it lists afresh once the agent's account changes. The answer is held in
    /// [`Daemons::models`].
    pub fn refresh_models(&self, machine: Machine, agent: String) -> Result<(), NotSent> {
        let agent_named = agent.clone();
        let listed = move |daemons: &mut Daemons, _, models: Result<ModelList, Failure>| {
            if let Ok(models) = models {
                daemons.listed_models(machine, agent_named, models);
            }
        };
        self.call_quietly(machine, request::Models { agent }, listed).map(drop)
    }

    /// The commands and skills the agent offers in the folder, held in [`Daemons::agent_commands`] once listed and
    /// whenever the daemon lists them again.
    pub fn list_commands(&self, at: FolderAt, agent: String) -> Result<(), NotSent> {
        let asked = request::Commands { agent: agent.clone(), folder: at.folder.clone() };
        let machine = at.machine;
        let listed = move |daemons: &mut Daemons, _, commands: Result<CommandList, Failure>| {
            if let Ok(commands) = commands {
                daemons.listed_commands(at, agent, commands);
            }
        };
        self.call_quietly(machine, asked, listed).map(drop)
    }

    /// Answered once the daemon's file of accounts holds the change, or refused when nothing changes. The accounts as
    /// changed are held in [`Daemons::offers`].
    pub fn change_account(&self, machine: Machine, change: AccountChange) -> Result<Ticket, NotSent> {
        self.call(machine, request::ChangeAccount { change }, |_, _, changed| {
            Some(response::read(changed, |_| Response::Agent(AgentResponse::AccountChanged)))
        })
    }

    /// Kept on the machine and held, as the daemon tells it, in [`Daemons::offers`]. A writer whose agent cannot write
    /// changes nothing.
    pub fn set_writer(&self, machine: Machine, writer: Writer) -> Result<(), NotSent> {
        self.tell(machine, request::SetWriter { writer })
    }
}
