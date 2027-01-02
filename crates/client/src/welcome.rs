//! First launch starts with where to work. The same agent picker also opens from a new thread or a linked
//! machine, leaving the current draft in place. Only choosing an installed agent asks the daemon to enable it.

use crate::daemons::DaemonOffer;
use crate::data::{Account, AccountChange};
use crate::home::LastProject;
use crate::keys::{Command, Hint};
use crate::link::DROPPED;
use crate::machine::{Machine, ProjectAt};
use crate::models::provider_name;
use crate::palette::Tone;
use crate::thread_list::ThreadList;

use serde::{Deserialize, Serialize};

/// The next unfinished step, shared between the terminal and desktop on this computer.
/// An existing preferences file with no step is also how an upgrade keeps a user's choices.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Setup {
    Welcome,
    /// Setup was dismissed, or the app was opened past it. The first new conversation still needs a permission choice.
    Later,
    /// A paired name survives a restart, while a Machine number does not.
    Workspace(Option<String>),
    /// An empty folder means the user chose to start without a project.
    Permissions(LastProject),
}

impl Setup {
    pub fn target(&self) -> Option<&str> {
        match self {
            Self::Workspace(name) => name.as_deref(),
            Self::Permissions(place) => place.machine.as_deref(),
            Self::Welcome | Self::Later => None,
        }
    }

    /// Resolve against the target's current listing. A saved folder cannot authorize reopening a removed project.
    pub fn permission_folder(&self, list: &ThreadList, on: Machine, offer: &DaemonOffer) -> Option<String> {
        let Self::Permissions(place) = self else { return None };
        if place.folder.is_empty() {
            return offer.scratch.clone();
        }
        list.project_in(on, &place.folder).map(|project| project.folder.clone())
    }
}

/// This machine, as its daemon first lists what it has while setup is yet to start.
pub struct FirstLaunch<'a> {
    /// Whether this machine is in no group and, in the terminal app, nothing but its home was asked for.
    pub plain: bool,
    /// Whether a dialog already shows.
    pub covered: bool,
    pub any_project: bool,
    /// On this machine, whatever its group holds.
    pub any_thread: bool,
    /// A machine that runs no work is set up by joining a group, which its home offers.
    pub runs_no_work: bool,
    /// What its daemon offers, where it has said.
    pub accounts: Option<&'a [Account]>,
}

impl FirstLaunch<'_> {
    /// The step setup starts at. Welcome opens only for an app opened plainly on a machine with nothing yet, whose
    /// daemon detects providers and has none enabled. Conversations already held here make the installation a
    /// returning user's, with nothing left to set up. However else the app was opened, the first new conversation
    /// still waits for a permission choice.
    pub fn begins(&self) -> Option<Setup> {
        let unchosen = self
            .accounts
            .is_some_and(|accounts| !accounts.is_empty() && !accounts.iter().any(|account| account.enabled));
        let empty = !self.any_project && !self.any_thread;
        if self.plain && !self.covered && empty && !self.runs_no_work && unchosen {
            Some(Setup::Welcome)
        } else if self.any_thread {
            None
        } else {
            Some(Setup::Later)
        }
    }
}

/// Where setup on the chosen machine continues after pairing or enabling a provider.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    Agent,
    Projects(Option<ProjectAt>),
    Folder,
    Unavailable,
}

/// Only a direct listing can say that a new machine is empty. A cached group catalogue may be incomplete.
pub fn next(on: Machine, list: &ThreadList, offer: Option<&DaemonOffer>, hosts_projects: bool) -> Option<Next> {
    if !list.listed.contains(&on) {
        return None;
    }
    if !hosts_projects {
        return Some(Next::Unavailable);
    }
    let offer = offer?;
    if offer.agent_names.is_empty() && !offer.accounts.is_empty() {
        return Some(Next::Agent);
    }
    let first = list.projects_on(on).first().map(|project| ProjectAt::new(on, project.id));
    let threads = list.threads.iter().any(|(at, thread)| at.machine == on && thread.place.archived.is_none());
    Some(if first.is_some() || threads { Next::Projects(first) } else { Next::Folder })
}

/// A relative path on another machine must never start at this app's working directory.
pub fn project_path(on: Machine) -> String {
    if on == Machine::HERE
        && let Ok(path) = std::env::current_dir()
        && path.parent().is_some()
        && let Some(folder) = path.to_str()
    {
        return format!("{folder}/");
    }
    crate::asking::ADD_FROM.to_owned()
}

/// A key the dialog takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Up,
    Down,
    Enter,
    Escape,
}

/// What follows a key, or an answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Not the dialog's key.
    Passed,
    Took,
    Close,
    Enabled(Machine),
    /// The dialog goes, and the command runs.
    Run(Command),
}

pub(crate) const FORM_HELP: &str = "Already use Lithium on one machine? Choose which machine will be the hub.";
pub(crate) const JOIN_HELP: &str = "Bring this machine into a group that already has a hub.";

pub struct Row {
    pub name: String,
    pub detail: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Welcome,
    FirstAgent,
    Agent,
}

#[derive(Clone, Copy)]
enum Choice<'a> {
    Here,
    Form,
    Join,
    Agent(&'a Account),
    Skip,
}

impl Choice<'_> {
    fn row(self, hosts_projects: bool) -> Row {
        let plain = |name: &str| Row { name: name.to_owned(), detail: String::new() };
        match self {
            Self::Here if hosts_projects => plain("Start working on this machine"),
            Self::Here => plain("Set up agents on this machine"),
            Self::Form => plain("Form a group with another machine"),
            Self::Join => plain("Join an existing group"),
            Self::Skip => plain("Skip for now"),
            Self::Agent(account) => {
                let name = provider_name(&account.provider).to_owned();
                let detail = if !account.missing_programs.is_empty() {
                    format!("Missing {}", account.missing_programs.join(", "))
                } else if account.enabled {
                    "Enabled".to_owned()
                } else {
                    "Installed · Enable".to_owned()
                };
                Row { name, detail }
            }
        }
    }
}

pub struct Welcome<T> {
    on: Machine,
    hosts_projects: bool,
    page: Page,
    cursor: usize,
    saving: Option<T>,
    error: Option<String>,
}

impl<T: Copy + PartialEq> Default for Welcome<T> {
    fn default() -> Self {
        Self::open(Machine::HERE, false, false)
    }
}

impl<T: Copy + PartialEq> Welcome<T> {
    pub fn open(on: Machine, first: bool, hosts_projects: bool) -> Self {
        let page = if first { Page::Welcome } else { Page::Agent };
        Self { on, hosts_projects, page, cursor: 0, saving: None, error: None }
    }

    pub fn on(&self) -> Machine {
        self.on
    }

    pub fn first_launch(&self) -> bool {
        self.page != Page::Agent
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn waiting(&self) -> bool {
        self.saving.is_some()
    }

    /// Of what the machine's daemon offers, the providers listed: each one's first account.
    pub fn listed(accounts: &[Account]) -> Vec<Account> {
        accounts.iter().filter(|account| account.is_first()).cloned().collect()
    }

    pub fn shown(&mut self, accounts: &[Account]) {
        if self.page != Page::Welcome {
            let enables = |account: &Account| !account.enabled && account.missing_programs.is_empty();
            self.cursor = accounts.iter().position(enables).unwrap_or(0);
        }
    }

    fn choices<'a>(&self, accounts: &'a [Account]) -> Vec<Choice<'a>> {
        if self.page == Page::Welcome {
            return vec![Choice::Here, Choice::Form, Choice::Join];
        }
        let mut choices: Vec<_> = accounts.iter().map(Choice::Agent).collect();
        if self.first_launch() {
            choices.push(Choice::Skip);
        }
        choices
    }

    pub fn point(&mut self, at: usize) {
        if !self.waiting() {
            self.cursor = at;
        }
    }

    pub fn key(
        &mut self,
        key: Key,
        accounts: &[Account],
        up: bool,
        mut send: impl FnMut(AccountChange) -> Option<T>,
    ) -> Step {
        if self.waiting() {
            return Step::Took;
        }
        self.error = None;
        let choices = self.choices(accounts);
        match key {
            Key::Escape if self.page == Page::FirstAgent => {
                self.page = Page::Welcome;
                self.cursor = 0;
            }
            Key::Escape => return Step::Close,
            Key::Up => self.cursor = self.cursor.saturating_sub(1),
            Key::Down => self.cursor = (self.cursor + 1).min(choices.len().saturating_sub(1)),
            Key::Enter => match choices.get(self.cursor) {
                Some(Choice::Here) => {
                    self.page = Page::FirstAgent;
                    self.shown(accounts);
                }
                Some(Choice::Form) => return Step::Run(Command::FormGroup),
                Some(Choice::Join) => return Step::Run(Command::JoinGroup),
                Some(Choice::Skip) => return Step::Close,
                Some(Choice::Agent(account)) if up && account.missing_programs.is_empty() => {
                    // Another interface may have enabled it while the picker was open.
                    if account.enabled {
                        return self.enabled();
                    }
                    let provider = account.provider.clone();
                    self.saving = send(AccountChange::SetProviderEnabled { provider, enabled: true });
                    if self.saving.is_none() {
                        self.error = Some(DROPPED.into());
                    }
                }
                _ => {}
            },
        }
        Step::Took
    }

    fn enabled(&mut self) -> Step {
        // A machine that runs no threads can only take work from another machine.
        if self.first_launch() && !self.hosts_projects {
            self.page = Page::Welcome;
            self.cursor = 1;
            Step::Took
        } else {
            Step::Enabled(self.on)
        }
    }

    pub fn heard(&mut self, ticket: T, refused: Option<String>) -> Step {
        if self.saving != Some(ticket) {
            return Step::Passed;
        }
        self.saving = None;
        self.error = refused;
        if self.error.is_some() { Step::Took } else { self.enabled() }
    }

    pub fn title(&self, name: Option<&str>) -> String {
        match name {
            _ if self.page == Page::Welcome => "Welcome to Lithium".to_owned(),
            Some(name) => format!("Choose an agent on {name}"),
            None => "Choose an agent".to_owned(),
        }
    }

    pub fn rows(&self, accounts: &[Account]) -> Vec<Row> {
        self.choices(accounts).into_iter().map(|choice| choice.row(self.hosts_projects)).collect()
    }

    pub fn said(&self, accounts: &[Account], up: bool, host: &str) -> (String, Tone) {
        if self.waiting() {
            return ("Enabling agent…".to_owned(), Tone::Muted);
        }
        if let Some(error) = &self.error {
            return (error.clone(), Tone::Error);
        }
        let help = match self.choices(accounts).get(self.cursor) {
            Some(Choice::Here) if self.hosts_projects => "Choose an agent to start a conversation.".to_owned(),
            Some(Choice::Here) => "Choose an agent to run tasks from another machine.".to_owned(),
            Some(Choice::Form) => FORM_HELP.to_owned(),
            Some(Choice::Join) => JOIN_HELP.to_owned(),
            Some(Choice::Skip) => "You can enable agents later in Settings > This machine > Providers.".to_owned(),
            _ if !up => DROPPED.to_owned(),
            None => "Waiting for agents…".to_owned(),
            Some(Choice::Agent(account)) => agent_help(account, host),
        };
        (help, Tone::Muted)
    }

    pub fn hints(&self, accounts: &[Account]) -> Vec<Hint> {
        if self.waiting() {
            return Vec::new();
        }
        let mut hints = vec![Hint::own("↑↓", "move")];
        match self.choices(accounts).get(self.cursor) {
            Some(Choice::Agent(account)) if !account.missing_programs.is_empty() => {}
            Some(Choice::Agent(account)) if !account.enabled => hints.push(Hint::own("enter", "enable")),
            Some(_) => hints.push(Hint::own("enter", "choose")),
            None => {}
        }
        let escape = match self.page {
            Page::Welcome => "skip",
            Page::FirstAgent => "back",
            Page::Agent => "cancel",
        };
        hints.push(Hint::control("esc", escape));
        hints
    }
}

fn agent_help(account: &Account, host: &str) -> String {
    let cli = if account.provider == "antigravity" { "agy" } else { &account.provider };
    if account.missing_programs.is_empty() {
        format!("If you need to sign in, run {cli} in a terminal on {host}.")
    } else {
        let guides = account.missing_programs.iter().map(|name| install_guide(name)).collect::<Vec<_>>().join(" · ");
        let missing = account.missing_programs.join(" and ");
        format!("Install {missing} on {host}, then run {cli} to sign in.\n{guides}")
    }
}

/// Where a program a provider needs is installed from.
fn install_guide(program: &str) -> &'static str {
    match program {
        "codex" => "developers.openai.com/codex/cli",
        "claude" => "code.claude.com/docs/en/setup",
        "agy" => "antigravity.google/download",
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::Limits;

    #[test]
    fn first_launch_waits_for_an_agent_choice_even_when_only_one_is_installed() {
        let accounts = [Account {
            id: "codex".into(),
            provider: "codex".into(),
            name: "Codex".into(),
            enabled: false,
            isolated: false,
            preferences: Vec::new(),
            missing_programs: Vec::new(),
            arguments: None,
            through: None,
            limits: Limits::NoSource { pool: None },
            pooled: None,
        }];
        let mut setup = Welcome::open(Machine::HERE, true, true);
        setup.shown(&accounts);
        let mut choose = || {
            let mut requests = Vec::new();
            setup.key(Key::Enter, &accounts, true, |change| {
                requests.push(change);
                Some(())
            });
            requests
        };
        assert!(choose().is_empty());
        assert_eq!(choose(), [AccountChange::SetProviderEnabled { provider: "codex".into(), enabled: true }]);
    }
}
