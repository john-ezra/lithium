//! Launch options, shown in Settings in place of the providers' page as the terminal interface shows its accounts
//! dialog over Settings: each provider's presets of this machine's daemon, with their launch arguments, renamed, added,
//! edited and removed as the daemon takes the change. Lithium offers no sign-in: each provider's own program signs in.

use super::{Act, Line, Mark};
use crate::daemons::Daemons;
use crate::feature::Confirmation;
use crate::keys::Hint;
use gpui::{App, Keystroke};
use lithium_client::client::{Outcome, Ticket};
use lithium_client::data::{Account, AccountChange};
use lithium_client::machine::Machine;
use lithium_client::names::provider_name;
use lithium_client::response::Response;
use lithium_client::settings::{self, LaunchAsk, removal_question};

/// A row of the page: an account, or its launch arguments, by the account's place as listed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    Account(usize),
    Arguments(usize),
}

#[derive(Default)]
pub struct Accounts {
    /// What is asked, of which account by its id, and what has been typed.
    asking: Option<(LaunchAsk, String, String)>,
    /// The changes asked, by ticket.
    changing: Vec<Ticket>,
    said: Option<String>,
    /// The account a removal was asked to confirm, by id.
    removing: Option<String>,
}

/// This machine's accounts, in the order shown.
fn accounts(cx: &App) -> Vec<Account> {
    let offer = Daemons::global(cx).snapshot().offer(Machine::HERE);
    settings::by_provider(offer.map(|offer| offer.accounts).unwrap_or_default())
}

impl Accounts {
    pub fn lines(&self, cx: &App) -> Vec<Line> {
        let mut lines = Vec::new();
        let mut provider = None;
        for (at, account) in accounts(cx).iter().enumerate() {
            if provider != Some(account.provider.clone()) {
                provider = Some(account.provider.clone());
                lines.push(Line::Heading(provider_name(&account.provider).to_owned()));
            }
            let row = |row, name: &str, said: String| Line::Choice {
                mark: Mark::Act(Act::Account(row)),
                name: name.to_owned(),
                said,
                chosen: false,
            };
            lines.push(row(Row::Account(at), &account.name, String::new()));
            if let Some(arguments) = &account.arguments {
                let said = if arguments.is_empty() { "none".to_owned() } else { arguments.clone() };
                lines.push(row(Row::Arguments(at), "Launch arguments", said));
            }
        }
        if lines.is_empty() {
            lines.push(Line::Said("No presets yet.".to_owned()));
        }
        lines
    }

    pub fn typing(&self) -> bool {
        self.asking.is_some()
    }

    pub fn take_said(&mut self) -> Option<String> {
        self.said.take()
    }

    /// What is asked, with what has been typed and where the next character goes.
    pub fn prompt(&self, cx: &App) -> Option<String> {
        let (asking, id, typed) = self.asking.as_ref()?;
        let accounts = accounts(cx);
        let account = accounts.iter().find(|account| account.id == *id);
        let of = match asking {
            LaunchAsk::NewName => provider_name(account.map_or(id.as_str(), |account| &account.provider)).to_owned(),
            _ => account.map_or_else(String::new, |account| account.name.clone()),
        };
        Some(format!("{}{typed}▏", asking.question(&of)))
    }

    /// Enter on a row: its arguments are edited.
    pub fn chose(&mut self, row: Row, cx: &App) {
        if let Row::Arguments(at) = row
            && let Some(account) = accounts(cx).get(at)
        {
            let typed = account.arguments.clone().unwrap_or_default();
            self.asking = Some((LaunchAsk::Arguments, account.id.clone(), typed));
        }
    }

    /// A letter on the row marked: `a` adds a preset of its provider, `r` renames it, `d` removes it, as confirmed.
    /// While something is asked, it takes what is typed. Says whether it took the key, and what to confirm.
    pub fn key(&mut self, keystroke: &Keystroke, row: Option<Row>, cx: &App) -> (bool, Option<Confirmation>) {
        if let Some((asking, id, typed)) = &mut self.asking {
            let held = &keystroke.modifiers;
            match keystroke.key.as_str() {
                "escape" => self.asking = None,
                "backspace" => drop(typed.pop()),
                "u" if held.control => typed.clear(),
                "enter" => {
                    let (account, name) = (id.clone(), typed.clone());
                    let change = match asking {
                        LaunchAsk::NewName => AccountChange::Add { provider: account, name },
                        LaunchAsk::Rename => AccountChange::Rename { account, name },
                        LaunchAsk::Arguments => AccountChange::SetArguments { account, arguments: name },
                    };
                    self.asking = None;
                    self.change(change, cx);
                }
                _ if !held.control && !held.alt && !held.platform => {
                    if let Some(typed_char) = &keystroke.key_char {
                        typed.extend(typed_char.chars().filter(|char| !char.is_control()));
                    } else if keystroke.key == "space" {
                        typed.push(' ');
                    }
                }
                _ => {}
            }
            return (true, None);
        }
        let Some(Row::Account(at)) = row else { return (false, None) };
        let Some(account) = accounts(cx).get(at).cloned() else { return (false, None) };
        match keystroke.key.as_str() {
            "a" if account.arguments.is_some() => {
                self.asking = Some((LaunchAsk::NewName, account.provider.clone(), String::new()));
            }
            "r" => self.asking = Some((LaunchAsk::Rename, account.id.clone(), account.name.clone())),
            "d" if !account.is_first() => {
                self.removing = Some(account.id.clone());
                let provider = provider_name(&account.provider);
                let question = removal_question(provider, &account.name);
                let confirmation = Confirmation { question, says: String::new(), go_on: "Remove".to_owned() };
                return (true, Some(confirmation));
            }
            _ => return (false, None),
        }
        (true, None)
    }

    /// The removal asked was confirmed.
    pub fn confirmed(&mut self, cx: &App) {
        if let Some(account) = self.removing.take() {
            self.change(AccountChange::Remove { account }, cx);
        }
    }

    fn change(&mut self, change: AccountChange, cx: &App) {
        let daemons = Daemons::global(cx);
        let up = daemons.snapshot().machines().first().is_some_and(|here| here.down.is_none());
        match daemons.client().filter(|_| up) {
            Some(client) => self.changing.push(client.change_account(Machine::HERE, change)),
            None => self.said = Some("Cannot change it: the daemon could not be reached.".to_owned()),
        }
    }

    pub fn answered(&mut self, ticket: Ticket, outcome: &Outcome) -> Option<String> {
        let at = self.changing.iter().position(|asked| *asked == ticket)?;
        self.changing.remove(at);
        match outcome {
            Outcome::Response(Response::Refused(why)) => Some(format!("Cannot change it: {why}")),
            Outcome::Dropped | Outcome::NotSent(_) => {
                Some("Cannot change it: the connection dropped before the daemon answered.".to_owned())
            }
            _ => None,
        }
    }

    /// The keys of the row marked, or of what is asked.
    pub fn hints(&self, row: Option<Row>, cx: &App) -> Vec<Hint> {
        if self.asking.is_some() {
            return vec![Hint::own("enter", "save"), Hint::own("esc", "cancel"), Hint::own("ctrl+u", "clear")];
        }
        let Some(Row::Account(at)) = row else { return Vec::new() };
        let Some(account) = accounts(cx).get(at).cloned() else { return Vec::new() };
        let mut keys = Vec::new();
        if account.arguments.is_some() {
            keys.push(Hint::own("a", "add preset"));
        }
        keys.push(Hint::own("r", "rename"));
        if !account.is_first() {
            keys.push(Hint::own("d", "remove"));
        }
        keys
    }
}
