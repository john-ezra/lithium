//! What the page asks of the daemons, through the client, and what it reads of the snapshot.

use lithium_client::client::{Client, Snapshot, Ticket};
use lithium_client::daemons::MachinesListed;
use lithium_client::data::Configure;
use lithium_client::machine::Machine;
use lithium_client::revision::Revision;
use lithium_client::settings::configuration::Configures;
use lithium_client::skills::Destination;
use std::path::PathBuf;

/// A new thread's page the page asked for, in the folder on the machine with the text in its box, which Settings opens
/// once it has gone.
pub struct Draft {
    pub machine: Machine,
    pub folder: String,
    pub text: String,
}

pub struct Reaching<'a> {
    pub client: &'a Client,
    pub snapshot: &'a Snapshot,
    pub drafted: Option<Draft>,
    /// The file of this machine the page asked to open in an editor, which the page opens once asked.
    pub edited: Option<PathBuf>,
}

impl Configures for Reaching<'_> {
    type Ticket = Ticket;

    fn configure_agents(&mut self, machine: Option<String>, action: Configure) -> Ticket {
        self.client.configure_agents(machine, action)
    }

    fn personal_skills(&mut self, machine: Option<String>) -> Ticket {
        self.client.personal_skills(machine)
    }

    fn machines_listed(&mut self) -> Option<MachinesListed> {
        self.snapshot.machines_listed()
    }

    fn has(&mut self, machine: Machine) -> bool {
        self.snapshot.roster().has(machine)
    }

    fn hosts_projects(&mut self, machine: Machine) -> bool {
        self.snapshot.roster().hosts_projects(machine)
    }

    fn up(&mut self, machine: Machine) -> bool {
        self.snapshot.up(machine)
    }

    fn skill_destinations(&mut self) -> Vec<Destination> {
        self.snapshot.skill_destinations()
    }

    fn group_told(&mut self) -> Revision {
        self.snapshot.group_told().0
    }

    fn configuration_revision(&mut self) -> Revision {
        self.snapshot.configuration_revision()
    }

    fn edit(&mut self, file: PathBuf) {
        self.edited = Some(file);
    }

    fn draft(&mut self, machine: Machine, folder: String, text: String) {
        self.client.connect(machine);
        self.drafted = Some(Draft { machine, folder, text });
    }
}
