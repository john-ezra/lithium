//! The welcome: the providers of a machine to enable, chosen together and enabled at once, and, on the first launch,
//! then what to do first. It shows where a new thread has no provider to start on, where choosing a model is choosing
//! providers, and as Lithium first opens. What it lists, what a key does, what it sends and what it says are written
//! here once, and every app draws it.
//!
//! An app holds one, keyed by the tickets its own commands return, opens it, offers it each key it uses, sends what it
//! asks to, and hands it the answers.

use crate::daemons::DaemonOffer;
use crate::keys::{Command, Hint};
use crate::link::DROPPED;
use crate::machine::Machine;
use crate::models::provider_name;
use lithium_protocol::{Account, AccountChange};
use std::collections::BTreeSet;

/// What to do first, offered once the providers are chosen on the first launch.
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

/// A key the welcome takes, as the app reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Escape,
    Up,
    Down,
    Enter,
    /// Space, which enables or not the provider under the cursor.
    Toggle,
    /// `j`, which joins a group, where nothing is chosen yet on the first launch.
    Join,
}

/// What came of a key.
#[derive(Debug, PartialEq, Eq)]
pub enum Welcomed {
    /// Taken, and it shows on.
    Took,
    /// Not one it takes.
    Passed,
    Close,
    /// It goes, and the command runs.
    Run(Command),
}

/// How a change it sent was answered.
pub enum Answered {
    Done,
    Refused(String),
    Dropped,
}

/// A provider as it is listed.
pub struct Provider {
    pub name: String,
    /// Whether it is enabled, or chosen to be.
    pub on: bool,
    /// Whether it is installed, or else why it cannot be chosen.
    pub detail: String,
}

/// What shows under the rows: help, the reason a change failed, or that the changes are being made.
pub struct Note {
    pub said: String,
    pub fault: bool,
}

pub struct Welcome<T> {
    on: Machine,
    actions: &'static [Action],
    /// Whether it shows what to do first, the providers having been chosen.
    next: bool,
    cursor: usize,
    /// By provider.
    chosen: BTreeSet<String>,
    saving: Vec<T>,
    error: Option<String>,
}

impl<T> Default for Welcome<T> {
    fn default() -> Self {
        Self {
            on: Machine::HERE,
            actions: &[],
            next: false,
            cursor: 0,
            chosen: BTreeSet::new(),
            saving: Vec::new(),
            error: None,
        }
    }
}

/// The providers of the machine, by their first account, in the daemon's order.
pub fn accounts(offer: Option<&DaemonOffer>) -> Vec<Account> {
    offer.into_iter().flat_map(|offer| offer.accounts.iter()).filter(|account| account.is_first()).cloned().collect()
}

impl<T: PartialEq> Welcome<T> {
    /// For the providers of `on`; on the `first` launch it goes on to what to do first, which is joining a group only
    /// where the machine `hosts_projects` not.
    pub fn open(&mut self, on: Machine, first: bool, hosts_projects: bool) {
        self.on = on;
        self.actions = match (first, hosts_projects) {
            (false, _) => &[],
            (true, true) => &LOCAL_ACTIONS,
            (true, false) => &[CONNECT],
        };
        self.next = false;
        self.chosen.clear();
        self.saving.clear();
        self.error = None;
        self.cursor = 0;
    }

    /// As it shows, its cursor on the first provider that could be enabled.
    pub fn shown(&mut self, offer: Option<&DaemonOffer>) {
        let accounts = accounts(offer);
        self.cursor = accounts.iter().position(|a| !a.enabled && a.missing_programs.is_empty()).unwrap_or(0);
    }

    pub fn on(&self) -> Machine {
        self.on
    }

    pub fn first_launch(&self) -> bool {
        !self.actions.is_empty()
    }

    /// Whether it shows what to do first, in place of the providers.
    pub fn next(&self) -> bool {
        self.next
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    fn can_join(&self) -> bool {
        self.first_launch() && !self.next && self.chosen.is_empty()
    }

    fn advance(&mut self) -> Welcomed {
        if !self.first_launch() {
            return Welcomed::Close;
        }
        self.next = true;
        self.cursor = 0;
        Welcomed::Took
    }

    /// The key, on the machine's `offer`, which is `up` or not. `send` sends a change and returns its ticket, or
    /// nothing where it could not be sent.
    pub fn key(
        &mut self,
        key: Key,
        offer: Option<&DaemonOffer>,
        up: bool,
        send: &mut dyn FnMut(AccountChange) -> Option<T>,
    ) -> Welcomed {
        if key == Key::Escape && self.saving.is_empty() {
            self.error = None;
            return if self.next { Welcomed::Close } else { self.advance() };
        }
        if !self.saving.is_empty() {
            return Welcomed::Took;
        }
        self.error = None;
        let count = if self.next { self.actions.len() } else { accounts(offer).len() };
        match key {
            Key::Up => self.cursor = self.cursor.saturating_sub(1),
            Key::Down => self.cursor = (self.cursor + 1).min(count.saturating_sub(1)),
            Key::Enter if self.next => {
                return self.actions.get(self.cursor).map_or(Welcomed::Took, |a| Welcomed::Run(a.command));
            }
            Key::Enter => return self.apply(offer, up, send),
            Key::Join if self.can_join() => return Welcomed::Run(Command::Pair),
            Key::Toggle if !self.next => {
                if let Some(account) = accounts(offer).get(self.cursor)
                    && !account.enabled
                    && !self.chosen.remove(&account.provider)
                    && account.missing_programs.is_empty()
                {
                    self.chosen.insert(account.provider.clone());
                }
            }
            _ => return Welcomed::Passed,
        }
        Welcomed::Took
    }

    /// The row clicked takes the cursor, and the key a click there is.
    pub fn point(&mut self, at: usize) -> Key {
        self.cursor = at;
        if self.next { Key::Enter } else { Key::Toggle }
    }

    fn apply(
        &mut self,
        offer: Option<&DaemonOffer>,
        up: bool,
        send: &mut dyn FnMut(AccountChange) -> Option<T>,
    ) -> Welcomed {
        if self.chosen.is_empty() {
            return self.advance();
        }
        if !up {
            self.error = Some(DROPPED.into());
            return Welcomed::Took;
        }
        // Send only new opt-ins. Another interface may have enabled a provider meanwhile.
        for account in accounts(offer) {
            if account.enabled || !self.chosen.contains(&account.provider) {
                continue;
            }
            let change = AccountChange::SetProviderEnabled { provider: account.provider, enabled: true };
            match send(change) {
                Some(ticket) => self.saving.push(ticket),
                None => self.error = Some(DROPPED.into()),
            }
        }
        if self.saving.is_empty() && self.error.is_none() {
            return self.advance();
        }
        Welcomed::Took
    }

    /// The answer, where the ticket is one of its own; [`Welcomed::Close`] once every change is made and it has
    /// nothing more to show.
    pub fn answered(&mut self, ticket: &T, answer: Answered) -> Option<Welcomed> {
        let index = self.saving.iter().position(|waiting| waiting == ticket)?;
        self.saving.swap_remove(index);
        match answer {
            Answered::Refused(reason) if reason.is_empty() => {
                self.error = Some("the reason given shows as nothing".to_owned());
            }
            Answered::Refused(reason) => self.error = Some(reason),
            Answered::Dropped => self.error = Some(DROPPED.into()),
            Answered::Done => {}
        }
        if self.saving.is_empty() && self.error.is_none() {
            return Some(self.advance());
        }
        Some(Welcomed::Took)
    }

    /// `machine` is the machine's name, where it is not this one.
    pub fn title(&self, machine: Option<&str>) -> String {
        match (self.next, machine) {
            (true, _) => "Get started".to_owned(),
            (false, None) => "Choose your providers".to_owned(),
            (false, Some(name)) => format!("Choose providers on {name}"),
        }
    }

    /// The providers, where it shows them.
    pub fn providers(&self, offer: Option<&DaemonOffer>) -> Vec<Provider> {
        let listed = |account: Account| Provider {
            name: provider_name(&account.provider).to_owned(),
            on: account.enabled || self.chosen.contains(&account.provider),
            detail: if !account.missing_programs.is_empty() {
                format!("Missing {}", account.missing_programs.join(", "))
            } else if account.enabled {
                "Enabled".to_owned()
            } else {
                "Detected".to_owned()
            },
        };
        if self.next { Vec::new() } else { accounts(offer).into_iter().map(listed).collect() }
    }

    /// What to do first, where it shows that.
    pub fn actions(&self) -> &'static [Action] {
        if self.next { self.actions } else { &[] }
    }

    /// `machine` is the machine's name, where it is not this one.
    pub fn note(&self, offer: Option<&DaemonOffer>, up: bool, machine: Option<&str>) -> Note {
        if !self.saving.is_empty() {
            return Note { said: "Enabling providers…".to_owned(), fault: false };
        }
        if let Some(reason) = &self.error {
            return Note { said: reason.clone(), fault: true };
        }
        let said = if self.next {
            self.actions.get(self.cursor).map_or("", |action| action.help).to_owned()
        } else {
            match accounts(offer).get(self.cursor) {
                _ if !up => DROPPED.to_owned(),
                None => "Waiting for providers…".to_owned(),
                Some(account) => {
                    let host = machine.unwrap_or("this machine");
                    let cli = if account.provider == "antigravity" { "agy" } else { &account.provider };
                    if account.missing_programs.is_empty() {
                        format!("Enable the agents you want to use. To sign in, run {cli} on {host}.")
                    } else {
                        let guides = (account.missing_programs.iter())
                            .map(|name| match name.as_str() {
                                "codex" => "developers.openai.com/codex/cli",
                                "claude" => "code.claude.com/docs/en/setup",
                                "node" => "nodejs.org/en/download",
                                "agy" => "antigravity.google/download",
                                _ => "",
                            })
                            .collect::<Vec<_>>()
                            .join(" · ");
                        format!(
                            "Install {} on {host}, then run {cli} to sign in. {guides}",
                            account.missing_programs.join(" and ")
                        )
                    }
                }
            }
        };
        Note { said, fault: false }
    }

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
