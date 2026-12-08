//! A variable's value and an API key are typed as dots and never drawn: the view says only that one is set.

use crate::click::{Clicks, PointerAction, RowClick};
use crate::dialog;
use crate::dialogs::{Dialog, DialogOutcome, DialogSurroundings};
use crate::feature::{Answer, Context, Feature};
use crate::fit::{columns, cut_end, one_line, shown_reason};
use crate::frame::Room;
use crate::keys::Hint;
use crate::keys_line::KeysLine;
use crate::limits;
use crate::window::Window;
use lithium_client::daemons::{Offers, Ticket};
use lithium_client::data::{Account, AccountChange, SignIn};
use lithium_client::link::DROPPED;
use lithium_client::machine::Machine;
use lithium_client::response::Response;
use lithium_client::revision::Revision;
use opentui::input::{KeyCode, KeyEvent, KeyEventKind, Modifiers};
use opentui::native::WrapMode;
use opentui::prelude::*;
use opentui::style::Span;

#[derive(Debug, PartialEq, Eq)]
pub enum AccountsChoice {
    Change(AccountChange),
    Back,
}

/// Each holds its account's id, so that the cursor stays on its account as the daemon lists them again.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Row {
    Account(String),
    /// The account's id, then the variable's index among the account's.
    Variable(String, usize),
    Arguments(String),
    SignIn(String),
}

impl Row {
    fn account(&self) -> &str {
        match self {
            Self::Account(id) | Self::Variable(id, _) | Self::Arguments(id) | Self::SignIn(id) => id,
        }
    }
}

/// Each holds the account's id.
#[derive(Clone, Debug)]
enum AccountPrompt {
    /// The id of the provider's first account.
    NewName(String),
    Rename(String),
    VariableName(String),
    /// The account's id, and the variable's name.
    VariableValue(String, String),
    Arguments(String),
    Key(String),
    /// The account's name, and its provider's.
    Remove(String, String),
}

impl AccountPrompt {
    fn secret(&self) -> bool {
        matches!(self, Self::VariableValue(..) | Self::Key(_))
    }
}

/// `kind` is the id of the provider's first account.
pub fn provider_name(kind: &str) -> &str {
    match kind {
        "claude" => "Claude",
        "codex" => "Codex",
        "antigravity" => "Antigravity",
        other => other,
    }
}

fn sign_in_name(sign_in: SignIn) -> &'static str {
    match sign_in {
        SignIn::Login => "Google account",
        SignIn::ApiKey => "Gemini API key",
    }
}

/// Each provider's together, its first account first, so that the view heads each provider once.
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
    pub named: KeysLine,
    offers: Offers,
    /// `None` where the interface links to only one machine.
    machine: Option<String>,
    /// `None` while there are no accounts.
    cursor: Option<Row>,
    window: Window<Row>,
    /// What is asked, and what has been typed.
    asking: Option<(AccountPrompt, String)>,
    /// Seconds since the Unix epoch.
    now: Box<dyn Fn() -> u64>,
    room: Room,
    /// Whose daemon's accounts show.
    on: Machine,
    /// The tickets the changes asked are answered under.
    changing: Vec<Ticket>,
    /// The machine and the offers as it last drew them.
    drawn: (Machine, Revision),
}

impl Accounts {
    pub fn new(
        app: &App,
        room: &Room,
        named: KeysLine,
        clicks: &Clicks,
        now: Box<dyn Fn() -> u64>,
        offers: Offers,
    ) -> Self {
        let title = Text::new(app, "").wrap(WrapMode::None);
        let rows = View::new(app).column().overflow(Overflow::Hidden);
        let notice = Text::new(app, "").padding_x(1).wrap(WrapMode::None).visible(false);
        let prompt = Text::new(app, "").padding_x(1).wrap(WrapMode::None).visible(false);
        let keys = Text::new(app, "").wrap(WrapMode::None);
        let body = View::new(app).column().child(&rows).child(&notice).child(&prompt);
        let view = dialog::content(app, &title, None, &body, &keys);
        named.clicked_in(&keys);
        let window = Window::over(clicks, &view);
        let (cursor, asking) = (None, None);
        Self {
            view,
            title,
            rows,
            prompt,
            notice,
            keys,
            named,
            offers,
            machine: None,
            cursor,
            window,
            asking,
            now,
            room: room.clone(),
            on: Machine::HERE,
            changing: Vec::new(),
            drawn: (Machine::HERE, Revision::default()),
        }
    }

    /// In the order shown, as the daemon last listed them.
    fn accounts(&self) -> Vec<Account> {
        by_provider(self.offers.accounts(self.on))
    }

    fn first(&self) -> Option<Row> {
        Some(Row::Account(self.accounts().first()?.id.clone()))
    }

    fn account_on_cursor(&self) -> Option<Account> {
        let on = self.cursor.as_ref()?.account();
        self.accounts().into_iter().find(|account| account.id == on)
    }

    pub fn show(&mut self, app: &App, machine: Option<String>) {
        (self.machine, self.asking) = (machine, None);
        self.cursor = self.first();
        self.notice.visible(false);
        self.view.visible(true);
        self.draw(app);
        self.drawn = (self.on, self.offers.revision());
    }

    /// The cursor stays on its account, and on the account's own line where its row has gone; on the first where the
    /// account has gone.
    fn listed(&mut self, app: &App) {
        let rows = self.cursor_rows();
        self.cursor = match self.cursor.take() {
            Some(row) if rows.contains(&row) => Some(row),
            Some(row) if self.has(row.account()) => Some(Row::Account(row.account().to_owned())),
            _ => self.first(),
        };
        self.draw(app);
    }

    fn has(&self, account: &str) -> bool {
        self.accounts().iter().any(|listed| listed.id == account)
    }

    pub fn tell(&mut self, app: &App, reason: &str) {
        self.notice.set_text(format!("Cannot change it: {}", shown_reason(app, reason))).visible(true);
    }

    pub fn key(&mut self, app: &App, key: &KeyEvent, back: bool) -> Option<AccountsChoice> {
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
        let at = rows.iter().position(|row| Some(row) == self.cursor.as_ref()).unwrap_or(0);
        let (Some(account), Some(cursor)) = (self.account_on_cursor(), self.cursor.clone()) else {
            return (key.matches("escape") || back).then_some(AccountsChoice::Back);
        };
        let id = account.id.clone();
        match cursor {
            _ if key.matches("escape") || back => return Some(AccountsChoice::Back),
            _ if key.matches("up") => self.cursor = Some(rows[at.saturating_sub(1)].clone()),
            _ if key.matches("down") => self.cursor = Some(rows[(at + 1).min(rows.len() - 1)].clone()),
            Row::Account(_) if key.matches("a") => self.ask(AccountPrompt::NewName(account.provider.clone()), ""),
            Row::Account(_) if key.matches("r") => self.ask(AccountPrompt::Rename(id), &account.name),
            Row::Account(_) if key.matches("d") && !account.is_first() => {
                let provider = provider_name(&account.provider).to_owned();
                self.ask(AccountPrompt::Remove(account.name.clone(), provider), "");
            }
            Row::Account(_) if key.matches("v") => self.ask(AccountPrompt::VariableName(id), ""),
            Row::Variable(_, variable) if key.matches("enter") => {
                self.ask(AccountPrompt::VariableValue(id, account.variables[variable].clone()), "");
            }
            Row::Variable(_, variable) if key.matches("d") => {
                let name = account.variables[variable].clone();
                return Some(AccountsChoice::Change(AccountChange::UnsetVariable { account: id, name }));
            }
            Row::Arguments(_) if key.matches("enter") => {
                self.ask(AccountPrompt::Arguments(id), account.arguments.as_deref().unwrap_or_default());
            }
            Row::SignIn(_) if key.matches("enter") && account.sign_in == Some(SignIn::ApiKey) => {
                return Some(AccountsChoice::Change(AccountChange::SignInWithLogin { account: id }));
            }
            Row::SignIn(_) if key.matches("enter") || key.matches("k") => self.ask(AccountPrompt::Key(id), ""),
            _ => {}
        }
        self.draw(app);
        None
    }

    /// A removal is confirmed by ctrl+y alone, which is never text.
    fn typed(&mut self, key: &KeyEvent) -> Option<AccountsChoice> {
        let (asking, typed) = self.asking.as_mut()?;
        if let AccountPrompt::Remove(..) = asking {
            let account = self.account_on_cursor()?.id;
            self.asking = None;
            return key.matches("ctrl+y").then_some(AccountsChoice::Change(AccountChange::Remove { account }));
        }
        match key.code {
            KeyCode::Escape => self.asking = None,
            KeyCode::Backspace => drop(typed.pop()),
            _ if key.matches("ctrl+u") => typed.clear(),
            KeyCode::Char(char) if (key.modifiers.without_locks() & !Modifiers::SHIFT).is_empty() => typed.push(char),
            KeyCode::Enter => {
                let (asking, typed) = self.asking.take()?;
                let change = match asking {
                    AccountPrompt::NewName(provider) => AccountChange::Add { provider, name: typed },
                    AccountPrompt::Rename(account) => AccountChange::Rename { account, name: typed },
                    AccountPrompt::VariableName(account) => {
                        self.asking =
                            Some((AccountPrompt::VariableValue(account, typed.trim().to_owned()), String::new()));
                        return None;
                    }
                    AccountPrompt::VariableValue(account, name) => {
                        AccountChange::SetVariable { account, name, value: typed }
                    }
                    AccountPrompt::Arguments(account) => AccountChange::SetArguments { account, arguments: typed },
                    AccountPrompt::Key(account) => AccountChange::SignInWithApiKey { account, key: typed },
                    AccountPrompt::Remove(..) => unreachable!("a removal is confirmed before"),
                };
                return Some(AccountsChoice::Change(change));
            }
            _ => {}
        }
        None
    }

    fn ask(&mut self, asking: AccountPrompt, value: &str) {
        self.asking = Some((asking, value.to_owned()));
    }

    fn cursor_rows(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        for account in self.accounts() {
            let id = || account.id.clone();
            rows.push(Row::Account(id()));
            rows.extend((0..account.variables.len()).map(|variable| Row::Variable(id(), variable)));
            rows.extend(account.arguments.as_ref().map(|_| Row::Arguments(id())));
            rows.extend(account.sign_in.map(|_| Row::SignIn(id())));
        }
        rows
    }

    fn keys_now(&self) -> Vec<Hint> {
        let mut keys = match &self.asking {
            Some((AccountPrompt::Remove(..), _)) => {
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
        let account = self.account_on_cursor();
        match &self.cursor {
            None | Some(Row::Account(_)) => {
                keys.extend([Hint::own("a", "add account"), Hint::own("r", "rename")]);
                if account.is_some_and(|account| !account.is_first()) {
                    keys.push(Hint::own("d", "remove"));
                }
                keys.push(Hint::own("v", "add variable"));
            }
            Some(Row::Variable(..)) => keys.extend([Hint::own("enter", "set value"), Hint::own("d", "unset")]),
            Some(Row::Arguments(_)) => keys.push(Hint::own("enter", "edit")),
            Some(Row::SignIn(_)) if account.and_then(|account| account.sign_in) == Some(SignIn::ApiKey) => {
                keys.extend([Hint::own("enter", "use Google account"), Hint::own("k", "replace key")]);
            }
            Some(Row::SignIn(_)) => keys.push(Hint::own("enter", "use API key")),
        }
        keys.extend([Hint::own("esc", "back"), Hint::own("↑↓", "move"), Hint::own("ctrl+c", "quit")]);
        keys
    }

    fn asked(&self, app: &App) -> Option<String> {
        let (asking, typed) = self.asking.as_ref()?;
        let accounts = self.accounts();
        let name = |id: &str| accounts.iter().find(|account| account.id == id).map_or("", |a| a.name.as_str());
        let question = match asking {
            AccountPrompt::NewName(provider) => format!("Name of the new {} account: ", provider_name(provider)),
            AccountPrompt::Rename(id) => format!("New name for {}: ", name(id)),
            AccountPrompt::VariableName(id) => format!("Environment variable for {}: ", name(id)),
            AccountPrompt::VariableValue(_, variable) => format!("Value of {variable}: "),
            AccountPrompt::Arguments(id) => format!("Launch arguments for {}: ", name(id)),
            AccountPrompt::Key(id) => format!("Gemini API key for {}: ", name(id)),
            AccountPrompt::Remove(account, provider) => {
                return Some(format!("Remove the {provider} account {account}? Its saved settings will be removed."));
            }
        };
        let typed = if asking.secret() { "•".repeat(typed.chars().count()) } else { one_line(app, typed) };
        Some(format!("{question}{typed}▏"))
    }

    pub fn draw(&mut self, app: &App) {
        let theme = app.theme();
        dialog::apply_theme(app, &self.title, None, &self.keys);
        self.notice.fg(theme.error);
        self.prompt.fg(theme.foreground);
        let (width, height) = self.room.size();
        let inside = usize::from(width).saturating_sub(2);
        self.title
            .set_text(self.machine.as_ref().map_or_else(|| "Accounts".to_owned(), |on| format!("Accounts on {on}")));
        let asked = self.asked(app);
        self.prompt.visible(asked.is_some()).set_text(cut_end(app, asked.as_deref().unwrap_or_default(), inside));
        let named = match self.asking {
            Some((AccountPrompt::Remove(..), _)) => self.named.asked(app, &self.keys_now(), usize::from(width)),
            _ => self.named.row(app, self.keys_now(), usize::from(width)),
        };
        self.keys.set_text(named);
        self.rows.clear();
        let mut lines: Vec<(Option<Row>, View)> = Vec::new();
        let mut provider = None;
        let accounts = self.accounts();
        for account in &accounts {
            let at = || account.id.clone();
            if provider != Some(&account.provider) {
                if provider.is_some() {
                    lines.push((None, View::new(app).height(1)));
                }
                provider = Some(&account.provider);
                let heading = cut_end(app, provider_name(&account.provider), inside);
                lines.push((None, View::new(app).row().padding_x(1).child(&Text::new(app, heading).bold())));
            }
            lines.push((Some(Row::Account(at())), self.account_line(app, account, &Row::Account(at()), inside)));
            for (variable, name) in account.variables.iter().enumerate() {
                let row = Row::Variable(at(), variable);
                let line = self.detail(app, &row, "Variable", &format!("{} set", one_line(app, name)));
                lines.push((Some(row), line));
            }
            if let Some(arguments) = &account.arguments {
                let said = if arguments.is_empty() { "none".to_owned() } else { one_line(app, arguments) };
                lines.push((
                    Some(Row::Arguments(at())),
                    self.detail(app, &Row::Arguments(at()), "Launch arguments", &said),
                ));
            }
            if let Some(sign_in) = account.sign_in {
                let said = match sign_in {
                    SignIn::Login => sign_in_name(sign_in).to_owned(),
                    SignIn::ApiKey => format!("{}, set", sign_in_name(sign_in)),
                };
                lines.push((Some(Row::SignIn(at())), self.detail(app, &Row::SignIn(at()), "Sign-in", &said)));
            }
        }
        if lines.is_empty() {
            let none = Text::new(app, cut_end(app, "No accounts yet.", inside)).fg(theme.muted);
            lines.push((None, View::new(app).row().padding_x(1).child(&none)));
        }
        let room = usize::from(height).saturating_sub(1 + self.named.rows() + usize::from(asked.is_some()));
        let at = lines.iter().position(|(row, _)| row.is_some() && *row == self.cursor).unwrap_or(0);
        let shown = self.window.show(lines.len(), room, self.cursor.clone().map(|cursor| (cursor, at..at + 1)));
        for (row, line) in &lines[shown] {
            if let Some(row) = row {
                self.window.row(line, row.clone());
            }
            self.rows.add(line);
        }
    }

    fn account_line(&self, app: &App, account: &Account, row: &Row, inside: usize) -> View {
        let theme = app.theme();
        let view = self.line(app, row);
        let said = limits::text(&account.limits, (self.now)(), &theme);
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

    fn detail(&self, app: &App, row: &Row, label: &str, said: &str) -> View {
        let theme = app.theme();
        let view = self.line(app, row);
        let label = format!("    {label}  ");
        let room = usize::from(self.room.width()).saturating_sub(6 + columns(app, &label));
        view.add(&Text::new(app, label).fg(theme.muted).wrap(WrapMode::None));
        view.add(&Text::new(app, cut_end(app, said, room)).wrap(WrapMode::None));
        view
    }

    fn line(&self, app: &App, row: &Row) -> View {
        let theme = app.theme();
        let view = View::new(app).row().padding_x(1).overflow(Overflow::Hidden);
        let chosen = Some(row) == self.cursor.as_ref();
        if chosen {
            view.bg(theme.highlight_bg);
        }
        view.add(&Text::new(app, if chosen { "› " } else { "  " }).shrink(0.0).wrap(WrapMode::None));
        view
    }
}

impl Dialog for Accounts {
    fn view(&self) -> &View {
        &self.view
    }

    fn keys(&self) -> (&'static str, Vec<Hint>) {
        ("Here, in the accounts", self.named.all())
    }

    fn shown(&mut self, app: &App, around: &mut dyn DialogSurroundings) {
        self.on = around.on();
        let machine = around.machine_named(app, self.on);
        self.show(app, machine);
    }

    fn hide(&mut self) {
        self.view.visible(false);
    }

    fn key(&mut self, app: &App, key: &KeyEvent, back: bool, around: &mut dyn DialogSurroundings) -> DialogOutcome {
        match Accounts::key(self, app, key, back) {
            Some(AccountsChoice::Change(change)) => {
                let on = self.on;
                match around.up(on).then(|| around.daemons().change_account(on, change).ok()).flatten() {
                    Some(ticket) => {
                        around.hear(ticket);
                        self.changing.push(ticket);
                    }
                    None => {
                        self.tell(app, DROPPED);
                        Accounts::draw(self, app);
                    }
                }
                DialogOutcome::Took
            }
            Some(AccountsChoice::Back) => DialogOutcome::Settings(None),
            None => DialogOutcome::Took,
        }
    }

    /// Does nothing while the view asks for something, which enter would answer.
    fn point(&mut self, _: &App, row: RowClick) -> Option<PointerAction> {
        self.cursor = Some(self.window.pointed(row).filter(|_| self.asking.is_none())?);
        Some(PointerAction::enter())
    }

    fn paste(&mut self, app: &App, text: &str) -> DialogOutcome {
        if let Some((asking, typed)) = &mut self.asking
            && !matches!(asking, AccountPrompt::Remove(..))
        {
            typed.extend(text.chars().filter(|char| !matches!(char, '\n' | '\r')));
            Accounts::draw(self, app);
        }
        DialogOutcome::Took
    }

    fn draw(&mut self, app: &App, _: &dyn DialogSurroundings) {
        Accounts::draw(self, app);
    }

    fn feature(&self) -> Option<&dyn Feature> {
        Some(self)
    }

    fn feature_mut(&mut self) -> Option<&mut dyn Feature> {
        Some(self)
    }
}

/// It draws its machine's accounts as the daemon offers them, and hears whether the daemon took a change it asked,
/// saying why not where it still shows that machine's accounts.
impl Feature for Accounts {
    fn refresh(&mut self, app: &App, cx: &mut dyn Context) -> bool {
        let now = (self.on, self.offers.revision());
        if now == self.drawn || !cx.model().has_keys() {
            return false;
        }
        self.drawn = now;
        self.listed(app);
        true
    }

    fn heard(&mut self, app: &App, ticket: Ticket, machine: Machine, answer: Answer, _: &mut dyn Context) {
        let Some(at) = self.changing.iter().position(|asked| *asked == ticket) else { return };
        self.changing.remove(at);
        if let Answer::Response(Response::Refused(reason)) = answer
            && machine == self.on
        {
            self.tell(app, &reason);
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::screen::StartPage;
    use crate::testing::{in_settings, settled, starting};
    use lithium_protocol::request;
    use lithium_protocol::{Account, AccountChange, ClientMessage, Limits, SignIn, WorkspaceUpdate};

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

    #[test]
    fn a_variables_value_is_typed_as_dots_and_sent_as_typed() {
        let (app, sent) = starting(100, 20, StartPage::New { agent: None, folder: "/home/someone".to_owned() });
        let accounts = vec![account("claude", "claude", "Claude")];
        let agents = vec!["claude".to_owned()];
        app.proxy().send(WorkspaceUpdate::Accounts { agents: agents.clone(), choosing: agents, accounts }).unwrap();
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
        assert_eq!(sent.borrow().last(), Some(&ClientMessage::ChangeAccount(request::ChangeAccount { change })));
    }
}
