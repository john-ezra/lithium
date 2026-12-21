//! Launch options, shown in Settings in place of the providers' page as the terminal interface shows its accounts
//! dialog over Settings: each provider's presets of this machine's daemon, with their launch arguments, renamed, added,
//! edited and removed as the daemon takes the change. Lithium offers no sign-in: each provider's own program signs in.

use super::{Act, Line, Mark};
use crate::daemons::Daemons;
use crate::feature::Confirmation;
use crate::keys::Hint;
use gpui::{App, AppContext, Entity, FocusHandle, Focusable, Keystroke, Window};
use gpui_component::input::InputState;
use lithium_client::client::{Outcome, Ticket};
use lithium_client::data::{Account, AccountChange};
use lithium_client::limits;
use lithium_client::machine::Machine;
use lithium_client::models::provider_name;
use lithium_client::response::Response;
use lithium_client::settings::{LaunchAsk, removal_question};

/// A row of the page: an account, or its launch arguments, by the account's place as listed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    Account(usize),
    Arguments(usize),
}

pub struct Accounts {
    /// What is asked, and of which account by its id, or of which provider for a new preset.
    asking: Option<(LaunchAsk, String)>,
    /// The field the answer is typed in.
    field: Entity<InputState>,
    /// The changes asked, by ticket.
    changing: Vec<Ticket>,
    said: Option<String>,
    /// The account a removal was asked to confirm, by id.
    removing: Option<String>,
}

/// This machine's accounts, in the order shown.
fn accounts(cx: &App) -> Vec<Account> {
    let offer = Daemons::global(cx).snapshot().offer(Machine::HERE);
    limits::by_provider(offer.map(|offer| offer.accounts).unwrap_or_default())
}

impl Accounts {
    pub fn new(window: &mut Window, cx: &mut App) -> Self {
        let field = cx.new(|cx| InputState::new(window, cx));
        Self { asking: None, field, changing: Vec::new(), said: None, removing: None }
    }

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

    /// Whether something is typed where a launch option is asked.
    pub fn has_input(&self, cx: &App) -> bool {
        self.asking.is_some() && !self.field.read(cx).value().is_empty()
    }

    pub fn take_said(&mut self) -> Option<String> {
        self.said.take()
    }

    /// What is asked, and the field its answer is typed in, which has the keys while it is asked.
    pub fn prompt(&self, cx: &App) -> Option<(String, &Entity<InputState>)> {
        let (asking, id) = self.asking.as_ref()?;
        let accounts = accounts(cx);
        let account = accounts.iter().find(|account| account.id == *id);
        let of = match asking {
            LaunchAsk::NewName => provider_name(account.map_or(id.as_str(), |account| &account.provider)).to_owned(),
            _ => account.map_or_else(String::new, |account| account.name.clone()),
        };
        Some((asking.question(&of), &self.field))
    }

    /// The field's focus, while something is asked.
    pub fn field_focus(&self, cx: &App) -> Option<FocusHandle> {
        self.asking.as_ref().map(|_| self.field.read(cx).focus_handle(cx))
    }

    /// Asks it, with the answer as it stands typed in the field, which takes the keys.
    fn ask(&mut self, asking: LaunchAsk, of: String, typed: String, window: &mut Window, cx: &mut App) {
        self.asking = Some((asking, of));
        self.field.update(cx, |field, cx| field.set_value(typed, window, cx));
        window.focus(&self.field.focus_handle(cx), cx);
    }

    /// Enter on a row: its arguments are edited.
    pub fn chose(&mut self, row: Row, window: &mut Window, cx: &mut App) {
        if let Row::Arguments(at) = row
            && let Some(account) = accounts(cx).get(at).cloned()
        {
            let typed = account.arguments.unwrap_or_default();
            self.ask(LaunchAsk::Arguments, account.id, typed, window, cx);
        }
    }

    /// A letter on the row marked: `a` adds a preset of its provider, `r` renames it, `d` removes it, as confirmed.
    /// While something is asked, Enter answers it and Escape lets it go, and the field types every other key. Says
    /// whether it took the key, and what to confirm.
    pub fn key(
        &mut self,
        keystroke: &Keystroke,
        row: Option<Row>,
        window: &mut Window,
        cx: &mut App,
    ) -> (bool, Option<Confirmation>) {
        if let Some((asking, of)) = &self.asking {
            let plain = !keystroke.modifiers.modified();
            match keystroke.key.as_str() {
                "escape" if plain => self.asking = None,
                "enter" if plain => {
                    let (of, typed) = (of.clone(), self.field.read(cx).value().to_string());
                    let change = match asking {
                        LaunchAsk::NewName => AccountChange::Add { provider: of, name: typed },
                        LaunchAsk::Rename => AccountChange::Rename { account: of, name: typed },
                        LaunchAsk::Arguments => AccountChange::SetArguments { account: of, arguments: typed },
                    };
                    self.asking = None;
                    self.change(change, cx);
                }
                _ => return (false, None),
            }
            return (true, None);
        }
        let Some(Row::Account(at)) = row else { return (false, None) };
        let Some(account) = accounts(cx).get(at).cloned() else { return (false, None) };
        match keystroke.key.as_str() {
            "a" if account.arguments.is_some() => {
                self.ask(LaunchAsk::NewName, account.provider, String::new(), window, cx);
            }
            "r" => self.ask(LaunchAsk::Rename, account.id, account.name, window, cx),
            "d" if !account.is_first() => {
                self.removing = Some(account.id.clone());
                let provider = provider_name(&account.provider);
                let question = removal_question(provider, &account.name);
                let confirmation = Confirmation::new(question, "", ["Keep", "Remove"]);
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
            return vec![Hint::own("enter", "save"), Hint::own("esc", "cancel")];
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
