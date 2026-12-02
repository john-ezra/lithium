//! The user's accounts with the providers, which Settings' Providers shows as a dialog, as T3 Code's provider settings
//! and its usage limits show them: each provider's accounts, each with its limits, the names of the environment
//! variables its program is started with, its launch arguments, and how it signs in, which the view's keys change. The
//! value of a variable and an API key are typed in as dots and never drawn: the view says only that one is set.

use crate::click::{Clicked, Clicks, Pointed};
use crate::dialog;
use crate::fit::{columns, cut_end, one_line, shown_reason};
use crate::frame::Room;
use crate::keys::Hint;
use crate::keys_line::KeysLine;
use crate::limits;
use crate::window::Window;
use lithium_protocol::{Account, AccountChange, SignIn};
use opentui::input::{KeyCode, KeyEvent, KeyEventKind, Modifiers};
use opentui::native::WrapMode;
use opentui::prelude::*;
use opentui::style::Span;

/// What the user chose in the view.
#[derive(Debug, PartialEq, Eq)]
pub enum Chosen {
    Change(AccountChange),
    Back,
}

/// A row of the view that the cursor can be on, each of the account at its index.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Row {
    Account(usize),
    /// A variable of the account, by its index among the account's.
    Variable(usize, usize),
    Arguments(usize),
    SignIn(usize),
}

impl Row {
    fn account(self) -> usize {
        match self {
            Self::Account(at) | Self::Variable(at, _) | Self::Arguments(at) | Self::SignIn(at) => at,
        }
    }
}

/// What the view asks the user to type, and for which account, by its id.
#[derive(Clone, Debug)]
enum Asking {
    /// The name of a new account of the provider whose first account this is.
    NewName(String),
    Rename(String),
    VariableName(String),
    /// The value of the variable of this name.
    VariableValue(String, String),
    Arguments(String),
    Key(String),
    /// Whether to remove the account, this its name and its provider's, which ctrl+y confirms.
    Remove(String, String),
}

impl Asking {
    /// Whether what is typed is a secret, which shows as dots.
    fn secret(&self) -> bool {
        matches!(self, Self::VariableValue(..) | Self::Key(_))
    }
}

/// The name of the provider whose first account is named `kind`.
pub fn provider_name(kind: &str) -> &str {
    match kind {
        "claude" => "Claude",
        "codex" => "Codex",
        "antigravity" => "Antigravity",
        other => other,
    }
}

/// How an account signs in, as T3 Code names Antigravity's methods.
fn sign_in_name(sign_in: SignIn) -> &'static str {
    match sign_in {
        SignIn::Login => "Google account",
        SignIn::ApiKey => "Gemini API key",
    }
}

/// `accounts`, each provider's together, in the order the providers first come, its first account first, so that the
/// view heads each provider once.
fn by_provider(mut accounts: Vec<Account>) -> Vec<Account> {
    let mut providers: Vec<String> = Vec::new();
    for account in &accounts {
        if !providers.contains(&account.provider) {
            providers.push(account.provider.clone());
        }
    }
    accounts.sort_by_key(|account| (providers.iter().position(|kind| *kind == account.provider), !account.is_first()));
    accounts
}

pub struct Accounts {
    pub view: View,
    title: Text,
    rows: View,
    prompt: Text,
    notice: Text,
    keys: Text,
    /// What the keys line names, which the keys view lists whole.
    pub named: KeysLine,
    accounts: Vec<Account>,
    /// The name of the machine whose accounts show, where the interface links to more than one.
    machine: Option<String>,
    cursor: Row,
    /// Which of the lines show.
    window: Window<Row>,
    /// What the user is asked to type, if anything, and what they have typed.
    asking: Option<(Asking, String)>,
    /// The time by the machine's clock, in seconds since the Unix epoch, for how long ago limits were heard.
    now: Box<dyn Fn() -> u64>,
    /// Where it draws.
    room: Room,
}

impl Accounts {
    pub fn new(app: &App, room: &Room, named: KeysLine, clicks: &Clicks, now: Box<dyn Fn() -> u64>) -> Self {
        let title = Text::new(app, "").wrap(WrapMode::None);
        let rows = View::new(app).column().overflow(Overflow::Hidden);
        let notice = Text::new(app, "").padding_x(1).wrap(WrapMode::None).visible(false);
        let prompt = Text::new(app, "").padding_x(1).wrap(WrapMode::None).visible(false);
        let keys = Text::new(app, "").wrap(WrapMode::None);
        let body = View::new(app).column().child(&rows).child(&notice).child(&prompt);
        let view = dialog::content(app, &title, None, &body, &keys);
        named.clicked_in(&keys);
        let window = Window::over(clicks, &view);
        let (accounts, cursor, asking) = (Vec::new(), Row::Account(0), None);
        Self {
            view,
            title,
            rows,
            prompt,
            notice,
            keys,
            named,
            accounts,
            machine: None,
            cursor,
            window,
            asking,
            now,
            room: room.clone(),
        }
    }

    /// Shows `accounts`, those of the machine named `machine` where the interface links to more than one.
    pub fn show(&mut self, app: &App, accounts: Vec<Account>, machine: Option<String>) {
        (self.accounts, self.machine, self.cursor, self.asking) =
            (by_provider(accounts), machine, Row::Account(0), None);
        self.notice.visible(false);
        self.view.visible(true);
        self.draw(app);
    }

    pub fn hide(&mut self) {
        self.view.visible(false);
    }

    /// Takes `accounts` as the daemon now has them, keeping the cursor on the row it was on where that is still there.
    pub fn listed(&mut self, app: &App, accounts: Vec<Account>) {
        let on = self.accounts.get(self.cursor.account()).map(|account| account.id.clone());
        self.accounts = by_provider(accounts);
        let at = on.and_then(|id| self.accounts.iter().position(|account| account.id == id));
        self.cursor = match (at, self.cursor) {
            (Some(at), Row::Variable(_, variable)) => Row::Variable(at, variable),
            (Some(at), Row::Arguments(_)) => Row::Arguments(at),
            (Some(at), Row::SignIn(_)) => Row::SignIn(at),
            (Some(at), Row::Account(_)) => Row::Account(at),
            (None, _) => Row::Account(0),
        };
        let rows = self.cursor_rows();
        if !rows.contains(&self.cursor) {
            self.cursor = Row::Account(self.cursor.account().min(self.accounts.len().saturating_sub(1)));
        }
        self.draw(app);
    }

    /// Says, under the rows, why the daemon did not make a change.
    pub fn tell(&mut self, app: &App, reason: &str) {
        self.notice.set_text(format!("Cannot change it: {}", shown_reason(app, reason))).visible(true);
    }

    /// Takes `text`, pasted, as typed, if the view asks for something.
    pub fn paste(&mut self, app: &App, text: &str) {
        if let Some((asking, typed)) = &mut self.asking
            && !matches!(asking, Asking::Remove(..))
        {
            typed.extend(text.chars().filter(|char| !matches!(char, '\n' | '\r')));
            self.draw(app);
        }
    }

    /// Acts on `key`, and says what the user chose by it, if anything.
    pub fn key(&mut self, app: &App, key: &KeyEvent, back: bool) -> Option<Chosen> {
        if key.kind == KeyEventKind::Release {
            return None;
        }
        self.notice.visible(false);
        if self.asking.is_some() {
            let chosen = self.typed(key);
            self.draw(app);
            return chosen;
        }
        let rows = self.cursor_rows();
        let at = rows.iter().position(|row| *row == self.cursor).unwrap_or(0);
        let Some(account) = self.accounts.get(self.cursor.account()).cloned() else {
            return (key.matches("escape") || back).then_some(Chosen::Back);
        };
        let id = account.id.clone();
        match self.cursor {
            _ if key.matches("escape") || back => return Some(Chosen::Back),
            _ if key.matches("up") => self.cursor = rows[at.saturating_sub(1)],
            _ if key.matches("down") => self.cursor = rows[(at + 1).min(rows.len() - 1)],
            Row::Account(_) if key.matches("a") => self.ask(Asking::NewName(account.provider.clone()), ""),
            Row::Account(_) if key.matches("r") => self.ask(Asking::Rename(id), &account.name),
            Row::Account(_) if key.matches("d") && !account.is_first() => {
                let provider = provider_name(&account.provider).to_owned();
                self.ask(Asking::Remove(account.name.clone(), provider), "");
            }
            Row::Account(_) if key.matches("v") => self.ask(Asking::VariableName(id), ""),
            Row::Variable(_, variable) if key.matches("enter") => {
                self.ask(Asking::VariableValue(id, account.variables[variable].clone()), "");
            }
            Row::Variable(_, variable) if key.matches("d") => {
                let name = account.variables[variable].clone();
                return Some(Chosen::Change(AccountChange::UnsetVariable { account: id, name }));
            }
            Row::Arguments(_) if key.matches("enter") => {
                self.ask(Asking::Arguments(id), account.arguments.as_deref().unwrap_or_default());
            }
            Row::SignIn(_) if key.matches("enter") && account.sign_in == Some(SignIn::ApiKey) => {
                return Some(Chosen::Change(AccountChange::SignInWithLogin { account: id }));
            }
            Row::SignIn(_) if key.matches("enter") || key.matches("k") => self.ask(Asking::Key(id), ""),
            _ => {}
        }
        self.draw(app);
        None
    }

    /// Puts the cursor on `row`, if it is one of the rows drawn, as a click on it does, which then does what enter does
    /// there; not while the view asks for something, which enter would answer.
    pub fn point(&mut self, row: Clicked) -> Option<Pointed> {
        self.cursor = self.window.pointed(row).filter(|_| self.asking.is_none())?;
        Some(Pointed::enter())
    }

    /// Acts on `key` while the view asks for something: enter takes what was typed, escape stops asking, and other keys
    /// type; a removal is confirmed by ctrl+y alone, which is never text, and any other key keeps the account.
    fn typed(&mut self, key: &KeyEvent) -> Option<Chosen> {
        let (asking, typed) = self.asking.as_mut()?;
        if let Asking::Remove(..) = asking {
            let account = self.accounts.get(self.cursor.account())?.id.clone();
            self.asking = None;
            return key.matches("ctrl+y").then_some(Chosen::Change(AccountChange::Remove { account }));
        }
        match key.code {
            KeyCode::Escape => self.asking = None,
            KeyCode::Backspace => drop(typed.pop()),
            _ if key.matches("ctrl+u") => typed.clear(),
            KeyCode::Char(char) if (key.modifiers.without_locks() & !Modifiers::SHIFT).is_empty() => typed.push(char),
            KeyCode::Enter => {
                let (asking, typed) = self.asking.take()?;
                let change = match asking {
                    Asking::NewName(provider) => AccountChange::Add { provider, name: typed },
                    Asking::Rename(account) => AccountChange::Rename { account, name: typed },
                    Asking::VariableName(account) => {
                        self.asking = Some((Asking::VariableValue(account, typed.trim().to_owned()), String::new()));
                        return None;
                    }
                    Asking::VariableValue(account, name) => AccountChange::SetVariable { account, name, value: typed },
                    Asking::Arguments(account) => AccountChange::SetArguments { account, arguments: typed },
                    Asking::Key(account) => AccountChange::SignInWithApiKey { account, key: typed },
                    Asking::Remove(..) => unreachable!("a removal is confirmed before"),
                };
                return Some(Chosen::Change(change));
            }
            _ => {}
        }
        None
    }

    fn ask(&mut self, asking: Asking, value: &str) {
        self.asking = Some((asking, value.to_owned()));
    }

    /// The rows the cursor can be on, in order.
    fn cursor_rows(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        for (at, account) in self.accounts.iter().enumerate() {
            rows.push(Row::Account(at));
            rows.extend((0..account.variables.len()).map(|variable| Row::Variable(at, variable)));
            rows.extend(account.arguments.as_ref().map(|_| Row::Arguments(at)));
            rows.extend(account.sign_in.map(|_| Row::SignIn(at)));
        }
        if rows.is_empty() {
            rows.push(Row::Account(0));
        }
        rows
    }

    /// The keys that work now, the most important first.
    fn keys_now(&self) -> Vec<Hint> {
        let mut keys = match &self.asking {
            Some((Asking::Remove(..), _)) => {
                return vec![Hint::own("ctrl+y", "remove"), Hint::own("any other key", "keeps it")];
            }
            Some(_) => {
                return vec![
                    Hint::own("enter", "save"),
                    Hint::own("esc", "cancel"),
                    Hint::own("ctrl+u", "clear"),
                    Hint::own("ctrl+c", "quit"),
                ];
            }
            None => Vec::new(),
        };
        let account = self.accounts.get(self.cursor.account());
        match self.cursor {
            Row::Account(_) => {
                keys.extend([Hint::own("a", "add account"), Hint::own("r", "rename")]);
                if account.is_some_and(|account| !account.is_first()) {
                    keys.push(Hint::own("d", "remove"));
                }
                keys.push(Hint::own("v", "add variable"));
            }
            Row::Variable(..) => keys.extend([Hint::own("enter", "set value"), Hint::own("d", "unset")]),
            Row::Arguments(_) => keys.push(Hint::own("enter", "edit")),
            Row::SignIn(_) if account.and_then(|account| account.sign_in) == Some(SignIn::ApiKey) => {
                keys.extend([Hint::own("enter", "use Google account"), Hint::own("k", "replace key")]);
            }
            Row::SignIn(_) => keys.push(Hint::own("enter", "use API key")),
        }
        keys.extend([Hint::own("esc", "back"), Hint::own("↑↓", "move"), Hint::own("ctrl+c", "quit")]);
        keys
    }

    /// What the view asks, and what has been typed, a secret as dots.
    fn asked(&self, app: &App) -> Option<String> {
        let (asking, typed) = self.asking.as_ref()?;
        let name = |id: &str| self.accounts.iter().find(|account| account.id == id).map_or("", |a| a.name.as_str());
        let question = match asking {
            Asking::NewName(provider) => format!("Name of the new {} account: ", provider_name(provider)),
            Asking::Rename(id) => format!("New name for {}: ", name(id)),
            Asking::VariableName(id) => format!("Environment variable for {}: ", name(id)),
            Asking::VariableValue(_, variable) => format!("Value of {variable}: "),
            Asking::Arguments(id) => format!("Launch arguments for {}: ", name(id)),
            Asking::Key(id) => format!("Gemini API key for {}: ", name(id)),
            Asking::Remove(account, provider) => {
                return Some(format!("Remove the {provider} account {account}? Its saved settings will be removed."));
            }
        };
        let typed = if asking.secret() { "•".repeat(typed.chars().count()) } else { one_line(app, typed) };
        Some(format!("{question}{typed}▏"))
    }

    pub fn draw(&mut self, app: &App) {
        let theme = app.theme();
        dialog::dress(app, &self.title, None, &self.keys);
        self.notice.fg(theme.error);
        self.prompt.fg(theme.foreground);
        let (width, height) = self.room.size();
        let inside = usize::from(width).saturating_sub(2);
        self.title
            .set_text(self.machine.as_ref().map_or_else(|| "Accounts".to_owned(), |on| format!("Accounts on {on}")));
        let asked = self.asked(app);
        self.prompt.visible(asked.is_some()).set_text(cut_end(app, asked.as_deref().unwrap_or_default(), inside));
        let named = match self.asking {
            Some((Asking::Remove(..), _)) => self.named.asked(app, &self.keys_now(), usize::from(width)),
            _ => self.named.row(app, self.keys_now(), usize::from(width)),
        };
        self.keys.set_text(named);
        self.rows.clear();
        let mut lines: Vec<(Option<Row>, View)> = Vec::new();
        let mut provider = None;
        for (at, account) in self.accounts.iter().enumerate() {
            if provider != Some(&account.provider) {
                if provider.is_some() {
                    lines.push((None, View::new(app).height(1)));
                }
                provider = Some(&account.provider);
                let heading = cut_end(app, provider_name(&account.provider), inside);
                lines.push((None, View::new(app).row().padding_x(1).child(&Text::new(app, heading).bold())));
            }
            lines.push((Some(Row::Account(at)), self.account_line(app, account, Row::Account(at), inside)));
            for (variable, name) in account.variables.iter().enumerate() {
                let row = Row::Variable(at, variable);
                lines.push((Some(row), self.detail(app, row, "Variable", &format!("{} set", one_line(app, name)))));
            }
            if let Some(arguments) = &account.arguments {
                let said = if arguments.is_empty() { "none".to_owned() } else { one_line(app, arguments) };
                lines.push((Some(Row::Arguments(at)), self.detail(app, Row::Arguments(at), "Launch arguments", &said)));
            }
            if let Some(sign_in) = account.sign_in {
                let said = match sign_in {
                    SignIn::Login => sign_in_name(sign_in).to_owned(),
                    SignIn::ApiKey => format!("{}, set", sign_in_name(sign_in)),
                };
                lines.push((Some(Row::SignIn(at)), self.detail(app, Row::SignIn(at), "Sign-in", &said)));
            }
        }
        if lines.is_empty() {
            let none = Text::new(app, cut_end(app, "No accounts yet.", inside)).fg(theme.muted);
            lines.push((None, View::new(app).row().padding_x(1).child(&none)));
        }
        let room = usize::from(height).saturating_sub(1 + self.named.rows() + usize::from(asked.is_some()));
        let at = lines.iter().position(|(row, _)| *row == Some(self.cursor)).unwrap_or(0);
        let shown = self.window.show(lines.len(), room, Some((self.cursor, at..at + 1)));
        for (row, line) in &lines[shown] {
            if let Some(row) = row {
                self.window.row(line, *row);
            }
            self.rows.add(line);
        }
    }

    /// The row of `account`, with its limits on the right as far as they fit.
    fn account_line(&self, app: &App, account: &Account, row: Row, inside: usize) -> View {
        let theme = app.theme();
        let view = self.line(app, row);
        let said = limits::said(&account.limits, (self.now)(), &theme);
        let name = one_line(app, &account.name);
        let room = inside.saturating_sub(4);
        let fits =
            said.fuller.iter().chain(&said.kept).find(|form| columns(app, &name) + 2 + form.columns(app) <= room);
        let right: Vec<Span<'static>> = fits.map(|form| form.0.clone()).unwrap_or_default();
        let taken = fits.map_or(0, |form| form.columns(app) + 2);
        view.add(&Text::new(app, cut_end(app, &name, room.saturating_sub(taken))).grow(1.0).wrap(WrapMode::None));
        view.add(&Text::new(app, right).wrap(WrapMode::None));
        view
    }

    /// The row of a detail of an account, `label` and what it says.
    fn detail(&self, app: &App, row: Row, label: &str, said: &str) -> View {
        let theme = app.theme();
        let view = self.line(app, row);
        let label = format!("    {label}  ");
        let room = usize::from(self.room.width()).saturating_sub(6 + columns(app, &label));
        view.add(&Text::new(app, label).fg(theme.muted).wrap(WrapMode::None));
        view.add(&Text::new(app, cut_end(app, said, room)).wrap(WrapMode::None));
        view
    }

    /// A line of the view for `row`, marked where the cursor is.
    fn line(&self, app: &App, row: Row) -> View {
        let theme = app.theme();
        let view = View::new(app).row().padding_x(1).overflow(Overflow::Hidden);
        let chosen = row == self.cursor;
        if chosen {
            view.bg(theme.highlight_bg);
        }
        view.add(&Text::new(app, if chosen { "› " } else { "  " }).shrink(0.0).wrap(WrapMode::None));
        view
    }
}

#[cfg(test)]
mod tests {
    use crate::screen::Start;
    use crate::testing::{in_settings, settled, starting};
    use lithium_protocol::{Account, AccountChange, ClientMessage, DaemonMessage, Limits, SignIn};

    fn account(id: &str, provider: &str, name: &str) -> Account {
        Account {
            id: id.to_owned(),
            provider: provider.to_owned(),
            name: name.to_owned(),
            variables: Vec::new(),
            arguments: (provider != "antigravity").then(String::new),
            sign_in: (provider == "antigravity").then_some(SignIn::Login),
            limits: if provider == "antigravity" { Limits::NoSource } else { Limits::NotYetKnown },
        }
    }

    /// The value of a variable shows as dots as it is typed, and never after, and goes to the daemon as typed.
    #[test]
    fn a_variables_value_is_typed_as_dots_and_sent_as_typed() {
        let (app, sent) = starting(100, 20, Start::New { agent: None, folder: "/home/someone".to_owned() });
        let accounts = vec![account("claude", "claude", "Claude")];
        let agents = vec!["claude".to_owned()];
        app.proxy().send(DaemonMessage::Accounts { agents: agents.clone(), choosing: agents, accounts }).unwrap();
        settled(&app);

        in_settings(&app, &["Providers", "Accounts"]);
        app.press("v");
        app.type_text("ANTHROPIC_API_KEY");
        app.press("enter");
        app.paste("sk-secret");
        let typing = settled(&app);
        app.press("enter");

        assert!(typing.contains("Value of ANTHROPIC_API_KEY: •••••••••"), "{typing}");
        assert!(!typing.contains("sk-secret"), "{typing}");
        let change = AccountChange::SetVariable {
            account: "claude".to_owned(),
            name: "ANTHROPIC_API_KEY".to_owned(),
            value: "sk-secret".to_owned(),
        };
        assert_eq!(sent.borrow().last(), Some(&ClientMessage::ChangeAccount { change }));
    }
}
