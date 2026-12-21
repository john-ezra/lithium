//! What a first launch offers, as the outline's provider and group setup asks: the providers this machine's daemon
//! detects, each off until chosen, with joining a group offered in their place, and then what to do first. The same
//! dialog, without what follows, chooses the providers of a machine whose new thread has none to start with. Each app
//! draws it, turns its own keys into a [`Key`], and sends what [`Welcome::key`] asks to enable.

use crate::data::{Account, AccountChange};
use crate::keys::{Command, Hint};
use crate::link::DROPPED;
use crate::machine::Machine;
use crate::models::provider_name;
use crate::palette::Tone;
use std::collections::BTreeSet;

/// What the user can do first, once providers are chosen.
pub struct Action {
    pub title: &'static str,
    pub help: &'static str,
    pub command: Command,
}

const CONNECT: Action = Action {
    title: "Connect another machine",
    help: "Join a group using Tailscale or a one-time code.",
    command: Command::Pair,
};
const LOCAL_ACTIONS: [Action; 3] = [
    Action { title: "Open a project", help: "Choose a folder to work in.", command: Command::AddProject },
    Action {
        title: "Start a conversation",
        help: "Start a thread without a project.",
        command: Command::NewWithoutProject,
    },
    CONNECT,
];

/// This machine, as its daemon first lists what it has on an app's first launch here.
pub struct FirstLaunch<'a> {
    /// Whether a dialog already shows.
    pub covered: bool,
    pub any_project: bool,
    pub any_thread: bool,
    /// A controller is set up by joining a group, which its home offers.
    pub controller: bool,
    /// What its daemon offers, where it has said.
    pub accounts: Option<&'a [Account]>,
}

impl FirstLaunch<'_> {
    /// Whether the dialog opens: on a machine with nothing yet, whose daemon detects providers and has none enabled.
    pub fn offers(&self) -> bool {
        let unchosen = self
            .accounts
            .is_some_and(|accounts| !accounts.is_empty() && !accounts.iter().any(|account| account.enabled));
        !self.covered && !self.any_project && !self.any_thread && !self.controller && unchosen
    }
}

/// A key the dialog takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Up,
    Down,
    Enter,
    Space,
    Join,
    Escape,
}

/// What follows a key, or an answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Not the dialog's key.
    Passed,
    Took,
    Close,
    /// The dialog goes, and the command runs.
    Run(Command),
}

/// A row: a provider, with whether it is or is to be enabled, or what to do first.
pub struct Row {
    /// Of a provider: whether it is enabled or chosen.
    pub checked: Option<bool>,
    pub name: String,
    /// Muted beside the name.
    pub detail: String,
}

/// The dialog, open on a machine, with the tickets of the changes it asked for and has not heard answered.
pub struct Welcome<T> {
    on: Machine,
    actions: &'static [Action],
    /// Whether it has gone on from the providers to what to do first.
    next: bool,
    cursor: usize,
    chosen: BTreeSet<String>,
    saving: Vec<T>,
    error: Option<String>,
}

impl<T: Copy + PartialEq> Default for Welcome<T> {
    fn default() -> Self {
        Self::open(Machine::HERE, false, false)
    }
}

impl<T: Copy + PartialEq> Welcome<T> {
    /// Open on the machine: on a first launch, offering what to do first once its providers are chosen, opening a
    /// project and starting a conversation only where it hosts projects.
    pub fn open(on: Machine, first: bool, hosts_projects: bool) -> Self {
        let actions: &[Action] = match (first, hosts_projects) {
            (false, _) => &[],
            (true, true) => &LOCAL_ACTIONS,
            (true, false) => &[CONNECT],
        };
        Self { on, actions, next: false, cursor: 0, chosen: BTreeSet::new(), saving: Vec::new(), error: None }
    }

    pub fn on(&self) -> Machine {
        self.on
    }

    pub fn first_launch(&self) -> bool {
        !self.actions.is_empty()
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// Whether it waits for the daemon to answer what it asked, taking every key meanwhile.
    pub fn waiting(&self) -> bool {
        !self.saving.is_empty()
    }

    /// Of what the machine's daemon offers, the providers listed: each one's first account.
    pub fn listed(accounts: &[Account]) -> Vec<Account> {
        accounts.iter().filter(|account| account.is_first()).cloned().collect()
    }

    /// As it shows: the cursor on the first provider that can be enabled.
    pub fn shown(&mut self, accounts: &[Account]) {
        let enables = |account: &Account| !account.enabled && account.missing_programs.is_empty();
        self.cursor = accounts.iter().position(enables).unwrap_or(0);
    }

    fn can_join(&self) -> bool {
        self.first_launch() && !self.next && self.chosen.is_empty()
    }

    fn advance(&mut self) -> Step {
        if !self.first_launch() {
            return Step::Close;
        }
        self.next = true;
        self.cursor = 0;
        Step::Took
    }

    /// Of the listed `accounts`, on a machine whose link is `up` or not, with `send` asking the daemon for a change
    /// and giving its ticket, or nothing where it could not be sent.
    pub fn key(
        &mut self,
        key: Key,
        accounts: &[Account],
        up: bool,
        mut send: impl FnMut(AccountChange) -> Option<T>,
    ) -> Step {
        if key == Key::Escape && self.saving.is_empty() {
            self.error = None;
            return if self.next { Step::Close } else { self.advance() };
        }
        if !self.saving.is_empty() {
            return Step::Took;
        }
        self.error = None;
        let count = if self.next { self.actions.len() } else { accounts.len() };
        match key {
            Key::Up => self.cursor = self.cursor.saturating_sub(1),
            Key::Down => self.cursor = (self.cursor + 1).min(count.saturating_sub(1)),
            Key::Enter if self.next => return Step::Run(self.actions[self.cursor].command),
            Key::Enter => return self.apply(accounts, up, &mut send),
            Key::Join if self.can_join() => return Step::Run(Command::Pair),
            Key::Space if !self.next => {
                if let Some(account) = accounts.get(self.cursor)
                    && !account.enabled
                    && !self.chosen.remove(&account.provider)
                    && account.missing_programs.is_empty()
                {
                    self.chosen.insert(account.provider.clone());
                }
            }
            Key::Join | Key::Space | Key::Escape => return Step::Passed,
        }
        Step::Took
    }

    /// The row clicked takes the cursor, and the key a click is: choosing what to do first, or checking a provider.
    pub fn point(&mut self, at: usize) -> Key {
        self.cursor = at;
        if self.next { Key::Enter } else { Key::Space }
    }

    fn apply(&mut self, accounts: &[Account], up: bool, send: &mut impl FnMut(AccountChange) -> Option<T>) -> Step {
        if self.chosen.is_empty() {
            return self.advance();
        }
        if !up {
            self.error = Some(DROPPED.into());
            return Step::Took;
        }
        // Only what is newly chosen: another app may have enabled a provider meanwhile.
        for account in accounts {
            if account.enabled || !self.chosen.contains(&account.provider) {
                continue;
            }
            let change = AccountChange::SetProviderEnabled { provider: account.provider.clone(), enabled: true };
            match send(change) {
                Some(ticket) => self.saving.push(ticket),
                None => self.error = Some(DROPPED.into()),
            }
        }
        if self.saving.is_empty() && self.error.is_none() {
            return self.advance();
        }
        Step::Took
    }

    /// A change it asked for was answered: `refused` with why, as the app shows it, or with the link dropped.
    pub fn heard(&mut self, ticket: T, refused: Option<String>) -> Step {
        let Some(index) = self.saving.iter().position(|&waiting| waiting == ticket) else { return Step::Passed };
        self.saving.swap_remove(index);
        if let Some(refused) = refused {
            self.error = Some(refused);
        }
        if self.saving.is_empty() && self.error.is_none() { self.advance() } else { Step::Took }
    }

    /// Its title, with the machine's name where the app shows more than this one.
    pub fn title(&self, name: Option<&str>) -> String {
        match name {
            _ if self.next => "Get started".to_owned(),
            Some(name) => format!("Choose providers on {name}"),
            None => "Choose your providers".to_owned(),
        }
    }

    pub fn rows(&self, accounts: &[Account]) -> Vec<Row> {
        if self.next {
            let action = |action: &Action| Row { checked: None, name: action.title.to_owned(), detail: String::new() };
            return self.actions.iter().map(action).collect();
        }
        let row = |account: &Account| {
            let detail = match () {
                () if !account.missing_programs.is_empty() => {
                    format!("Missing {}", account.missing_programs.join(", "))
                }
                () if account.enabled => "Enabled".to_owned(),
                () => "Detected".to_owned(),
            };
            let checked = account.enabled || self.chosen.contains(&account.provider);
            Row { checked: Some(checked), name: provider_name(&account.provider).to_owned(), detail }
        };
        accounts.iter().map(row).collect()
    }

    /// What is said under the rows, and its tone: help with the row under the cursor, what is being done, or why it
    /// could not be. `host` is the machine's name, "this machine" for this one.
    pub fn said(&self, accounts: &[Account], up: bool, host: &str) -> (String, Tone) {
        if !self.saving.is_empty() {
            return ("Enabling providers…".to_owned(), Tone::Muted);
        }
        if let Some(error) = &self.error {
            return (error.clone(), Tone::Error);
        }
        if self.next {
            return (self.actions[self.cursor].help.to_owned(), Tone::Muted);
        }
        let help = match accounts.get(self.cursor) {
            _ if !up => DROPPED.to_owned(),
            None => "Waiting for providers…".to_owned(),
            Some(account) => {
                let cli = if account.provider == "antigravity" { "agy" } else { &account.provider };
                if account.missing_programs.is_empty() {
                    format!("Enable the agents you want to use. To sign in, run {cli} on {host}.")
                } else {
                    let guides = account.missing_programs.iter().map(|name| install_guide(name));
                    let guides = guides.collect::<Vec<_>>().join(" · ");
                    let missing = account.missing_programs.join(" and ");
                    format!("Install {missing} on {host}, then run {cli} to sign in. {guides}")
                }
            }
        };
        (help, Tone::Muted)
    }

    /// Its keys, none while it waits for the daemon.
    pub fn hints(&self) -> Vec<Hint> {
        if !self.saving.is_empty() {
            return Vec::new();
        }
        let mut hints = vec![Hint::own("↑↓", "move")];
        if self.next {
            hints.push(Hint::own("enter", "choose"));
        } else {
            hints.push(Hint::own("space", "toggle"));
            hints.push(Hint::own("enter", if self.first_launch() { "continue" } else { "done" }));
            if self.can_join() {
                hints.push(Hint::own("j", "join a group"));
            }
        }
        hints.push(Hint::own("esc", if self.first_launch() { "skip" } else { "cancel" }));
        hints
    }
}

/// Where a program a provider needs is installed from.
fn install_guide(program: &str) -> &'static str {
    match program {
        "codex" => "developers.openai.com/codex/cli",
        "claude" => "code.claude.com/docs/en/setup",
        "node" => "nodejs.org/en/download",
        "agy" => "antigravity.google/download",
        _ => "",
    }
}
