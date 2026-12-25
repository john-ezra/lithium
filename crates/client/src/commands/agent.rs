//! What the agents offer and run with: models, accounts, and the writer.

use crate::daemons::{Daemons, NotSent, Ticket};
use crate::machine::Machine;
use crate::response::agent::AgentResponse;
use crate::response::{self, Response};
use lithium_protocol::{AccountChange, Failure, ModelList, RuntimeMode, Writer, request};

impl Daemons {
    pub fn toggle_favorite(&self, machine: Machine, agent: &str, id: &str) {
        let favorites = self.models().toggle(machine, agent, id);
        let _ = self.tell(Machine::HERE, request::MergeFavorites { favorites });
    }

    /// Asked even where the list is held or already asked for, unlike [`Daemons::ask_models`]: the daemon answers from
    /// what it holds until the provider is refreshed or the account changes. The answer is held in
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

    pub fn provider_sign_in(&self, machine: Machine, agent: String) -> Result<Ticket, NotSent> {
        self.call(machine, request::ProviderSignIn { agent }, |_, _, reply| {
            Some(response::read(reply, |status| Response::Agent(AgentResponse::SignIn(status))))
        })
    }

    /// Recheck this machine's providers. The workspace carries each new model list and limit reading.
    pub fn refresh_providers(&self, machine: Machine) -> Result<Ticket, NotSent> {
        self.call(machine, request::RefreshProviders {}, |_, _, refreshed| {
            Some(response::read(refreshed, |unavailable| {
                Response::Agent(AgentResponse::ProvidersRefreshed { unavailable })
            }))
        })
    }

    /// Answered once the daemon's file of accounts holds the change, or refused when nothing changes. The accounts as
    /// changed are held in [`Daemons::offers`].
    pub fn change_account(&self, machine: Machine, change: AccountChange) -> Result<Ticket, NotSent> {
        self.call(machine, request::ChangeAccount { change }, |_, _, changed| {
            Some(response::read(changed, |_| Response::Agent(AgentResponse::AccountChanged)))
        })
    }

    /// Wait for the host to accept the default before considering first-run setup complete.
    pub fn set_default_mode(&self, machine: Machine, mode: RuntimeMode) -> Result<Ticket, NotSent> {
        self.call(machine, request::SetDefaultMode { mode }, |_, _, changed| {
            Some(response::read(changed, |_| Response::Agent(AgentResponse::DefaultModeSet)))
        })
    }

    /// Only the daemon's confirmed choice in [`Daemons::offers`] should be shown as saved.
    pub fn set_writer(&self, machine: Machine, writer: Option<Writer>) -> Result<Ticket, NotSent> {
        self.call(machine, request::SetWriter { writer }, |_, _, changed| {
            Some(response::read(changed, |_| Response::Agent(AgentResponse::WriterSet)))
        })
    }
}
