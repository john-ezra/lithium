//! Skills & Instructions' rules are the client library's, in [`lithium_client::settings::configuration`]; this carries
//! what they ask to this interface's daemons, opens a file in the user's editor, and types the folder asked for.

use super::{Act, Context, SettingsChoice};
use crate::feature::Ask;
use lithium_client::daemons::{MachinesListed, Ticket};
use lithium_client::data::Configure;
use lithium_client::machine::Machine;
use lithium_client::revision::Revision;
use lithium_client::settings::configuration::{Action, Configures, FolderInput};
use lithium_client::skills::Destination;
use opentui::input::{KeyCode, KeyEvent, Modifiers};
use opentui::prelude::App;
use std::path::PathBuf;

pub use lithium_client::settings::configuration::STOP_SHARING;

pub type AgentSettings = lithium_client::settings::configuration::AgentSettings<Ticket>;

/// What the page asks of the daemons, through the interface's own.
pub struct Configuring<'a> {
    pub app: &'a App,
    pub cx: &'a mut dyn Context,
}

impl Configures for Configuring<'_> {
    type Ticket = Ticket;

    fn configure_agents(&mut self, machine: Option<String>, action: Configure) -> Ticket {
        let ticket = self.cx.daemons().configure_agents(machine, action);
        self.cx.hear(ticket);
        ticket
    }

    fn personal_skills(&mut self, machine: Option<String>) -> Ticket {
        let ticket = self.cx.daemons().personal_skills(machine);
        self.cx.hear(ticket);
        ticket
    }

    fn machines_listed(&mut self) -> Option<MachinesListed> {
        self.cx.daemons().machines_listed().cloned()
    }

    fn has(&mut self, machine: Machine) -> bool {
        self.cx.daemons().machines().has(machine)
    }

    fn hosts_projects(&mut self, machine: Machine) -> bool {
        self.cx.daemons().machines().hosts_projects(machine)
    }

    fn up(&mut self, machine: Machine) -> bool {
        self.cx.model().up(machine)
    }

    fn skill_destinations(&mut self) -> Vec<Destination> {
        self.cx.daemons().skill_destinations()
    }

    fn group_told(&mut self) -> Revision {
        self.cx.daemons().group_told().0
    }

    fn configuration_revision(&mut self) -> Revision {
        self.cx.daemons().configuration_revision()
    }

    fn cannot_edit(&mut self) -> Option<String> {
        None
    }

    fn edit(&mut self, file: PathBuf) {
        crate::opener::edit(self.app, file, 1);
    }

    fn draft(&mut self, machine: Machine, folder: String, text: String) {
        self.cx.close();
        self.cx.queue(Ask::New { machine, folder, text: Some(text) });
    }
}

/// A key while a folder is asked for: typed into it, or Enter to go on with it, or Escape to let it go.
pub(super) fn typed(input: &mut Option<FolderInput>, key: &KeyEvent, back: bool) -> Option<SettingsChoice> {
    let typed = &mut input.as_mut()?.path;
    match key.code {
        _ if back || key.matches("escape") => *input = None,
        KeyCode::Backspace => drop(typed.pop()),
        _ if key.matches("ctrl+u") => typed.clear(),
        KeyCode::Char(c) if (key.modifiers.without_locks() & !Modifiers::SHIFT).is_empty() => typed.push(c),
        KeyCode::Enter if !typed.is_empty() => {
            return Some(SettingsChoice::Act(Act::Configure(Action::Submit)));
        }
        _ => {}
    }
    None
}
