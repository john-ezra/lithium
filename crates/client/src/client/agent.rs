//! What the agents offer and run with: what each daemon offers, the models each agent lists and the user's favorites
//! among them, the commands and skills each offers in a folder, the accounts, the writer, and how new threads start.

use super::snapshot::Read;
use super::{Client, Part, Snapshot, Ticket};
use crate::chooser;
use crate::daemons::{DaemonOffer, Daemons, Shown};
use crate::machine::{FolderAt, Machine};
use crate::models;
use crate::revision::Revision;
use lithium_protocol::{AccountChange, CommandList, Favorites, ModelList, ProxyChange, RuntimeMode, Writer};
use std::collections::{BTreeMap, HashMap};

/// The commands, each as [`Daemons`]' own says.
impl Client {
    /// Asked once, and only of an agent that takes the user's choice; the library also asks for those the app shows.
    pub fn ask_models(&self, machine: Machine, agent: String) {
        self.change(move |daemons| daemons.ask_models(machine, agent));
    }

    /// The models listed anew are read as [`Snapshot::models_listed_at`] moves.
    pub fn refresh_models(&self, machine: Machine, agent: String) -> Ticket {
        self.ask(move |daemons| daemons.refresh_models(machine, agent))
    }

    pub fn refresh_providers(&self, machine: Machine) -> Ticket {
        self.ask(move |daemons| daemons.refresh_providers(machine))
    }

    pub fn provider_sign_in(&self, machine: Machine, agent: String) -> Ticket {
        self.ask(move |daemons| daemons.provider_sign_in(machine, agent))
    }

    pub fn provider_login_status(&self, machine: Machine, agent: String) -> Ticket {
        self.ask(move |daemons| daemons.provider_login_status(machine, agent))
    }

    pub fn provider_login(&self, machine: Machine, agent: String) -> Ticket {
        self.ask(move |daemons| daemons.provider_login(machine, agent))
    }

    pub fn provider_login_input(&self, machine: Machine, session: lithium_protocol::SendId, bytes: Vec<u8>) -> Ticket {
        self.ask(move |daemons| daemons.provider_login_input(machine, session, bytes))
    }

    pub fn toggle_favorite(&self, machine: Machine, agent: String, id: String) {
        self.change(move |daemons| daemons.toggle_favorite(machine, &agent, &id));
    }

    /// Asked only where none are held or they are stale; read as [`Snapshot::agent_commands`].
    pub fn ask_commands(&self, at: FolderAt, agent: String) {
        self.change(move |daemons| daemons.ask_commands(at, agent));
    }

    pub fn change_account(&self, machine: Machine, change: AccountChange) -> Ticket {
        self.ask(move |daemons| daemons.change_account(machine, change))
    }

    pub fn change_proxy(&self, machine: Machine, change: ProxyChange) -> Ticket {
        self.ask(move |daemons| daemons.change_proxy(machine, change))
    }

    pub fn pooled_accounts(&self, machine: Machine, connection: String) -> Ticket {
        self.ask(move |daemons| daemons.pooled_accounts(machine, connection))
    }

    pub fn set_writer(&self, machine: Machine, writer: Option<Writer>) -> Ticket {
        self.ask(move |daemons| daemons.set_writer(machine, writer))
    }

    pub fn set_default_mode(&self, machine: Machine, mode: RuntimeMode) -> Ticket {
        self.ask(move |daemons| daemons.set_default_mode(machine, mode))
    }

    pub fn let_agents_start_fast(&self, machine: Machine, allowed: bool) -> Ticket {
        self.ask(move |daemons| daemons.let_agents_start_fast(machine, allowed))
    }

    pub fn set_keep_awake(&self, machine: Machine, enabled: bool) -> Ticket {
        self.ask(move |daemons| daemons.set_keep_awake(machine, enabled))
    }

    pub fn set_remove_worktrees_on_archive(&self, machine: Machine, enabled: bool) -> Ticket {
        self.ask(move |daemons| daemons.set_remove_worktrees_on_archive(machine, enabled))
    }
}

impl Snapshot {
    /// `None` until anything is known of the machine's daemon.
    pub fn offer(&self, machine: Machine) -> Option<DaemonOffer> {
        self.offers.of.get(&machine).cloned()
    }

    /// The models the agent lists on the machine, once it has listed them.
    pub fn models(&self, machine: Machine, agent: String) -> Option<ModelList> {
        self.models.lists.get(&(machine, agent)).cloned()
    }

    /// Where the agent's models were last listed, whether or not they differ from those before, as a view that waits for
    /// them to be listed again compares.
    pub fn models_listed_at(&self, machine: Machine, agent: String) -> Option<Revision> {
        self.models.listed_at.get(&(machine, agent)).copied()
    }

    /// The model's name as the agent lists it, or its id where it does not, or has not yet.
    pub fn model_name(&self, machine: Machine, agent: String, id: String) -> String {
        models::name_in(self.models.lists.get(&(machine, agent.clone())), &agent, &id)
    }

    pub fn favorite(&self, machine: Machine, agent: String, id: String) -> bool {
        models::favorite_in(&self.models.favorites, self.offers.of.get(&machine), &agent, &id)
    }

    /// As the daemon last listed them, or why it would not, once asked with [`Client::ask_commands`] or told.
    pub fn agent_commands(&self, at: FolderAt, agent: String) -> Option<CommandList> {
        self.commands.lists.get(&(at, agent)).cloned()
    }
}

/// What each machine's daemon offers.
#[derive(Clone, Debug, Default)]
pub(super) struct Offers {
    revision: Revision,
    of: HashMap<Machine, DaemonOffer>,
}

impl Read for Offers {
    const PART: Part = Part::Offers;

    fn read(daemons: &Daemons, _: &Shown, before: &Self) -> Option<Self> {
        let offers = daemons.offers();
        (offers.revision() != before.revision).then(|| Self { revision: offers.revision(), of: offers.every() })
    }
}

/// The models each agent lists, by machine and agent, and the user's favorites among them.
#[derive(Clone, Debug, Default)]
pub(super) struct Models {
    revision: Revision,
    lists: BTreeMap<(Machine, String), ModelList>,
    listed_at: BTreeMap<(Machine, String), Revision>,
    favorites: Favorites,
}

impl Read for Models {
    const PART: Part = Part::Models;

    fn read(daemons: &Daemons, _: &Shown, before: &Self) -> Option<Self> {
        let catalog = daemons.models();
        (catalog.revision() != before.revision).then(|| Self {
            revision: catalog.revision(),
            lists: catalog.every(),
            listed_at: catalog.every_listed_at(),
            favorites: catalog.favorites(),
        })
    }
}

/// The commands and skills each agent offers, by folder and agent.
#[derive(Clone, Debug, Default)]
pub(super) struct Commands {
    revision: Revision,
    lists: HashMap<(FolderAt, String), CommandList>,
}

impl Read for Commands {
    const PART: Part = Part::Commands;

    fn read(daemons: &Daemons, _: &Shown, before: &Self) -> Option<Self> {
        let revision = daemons.commands_revision();
        (revision != before.revision).then(|| Self { revision, lists: daemons.every_agent_commands() })
    }
}

/// The chooser reads the models as the snapshot holds them.
impl chooser::Models for Snapshot {
    fn revision(&self) -> Revision {
        self.models.revision
    }

    fn list(&self, machine: Machine, agent: &str) -> Option<ModelList> {
        self.models.lists.get(&(machine, agent.to_owned())).cloned()
    }

    fn listed_at(&self, machine: Machine, agent: &str) -> Option<Revision> {
        self.models.listed_at.get(&(machine, agent.to_owned())).copied()
    }

    fn favorite(&self, machine: Machine, agent: &str, id: &str) -> bool {
        models::favorite_in(&self.models.favorites, self.offers.of.get(&machine), agent, id)
    }
}
