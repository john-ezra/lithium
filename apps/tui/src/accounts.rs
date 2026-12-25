use crate::click::{Clicks, PointerAction, RowClick};
use crate::confirm::Confirm;
use crate::dialog;
use crate::dialogs::{Dialog, DialogOutcome, DialogSurroundings};
use crate::feature::{Answer, Context, Feature};
use crate::fit::{Columns, columns, cut_end, one_line, shown_reason, wrapped};
use crate::frame::Room;
use crate::keys_line::KeysLine;
use crate::limits;
use crate::window::Window;
use lithium_client::daemons::{Offers, Ticket};
use lithium_client::data::{Account, AccountChange};
use lithium_client::keys::Hint;
pub use lithium_client::limits::by_provider;
use lithium_client::link::DROPPED;
use lithium_client::machine::Machine;
pub use lithium_client::models::provider_name;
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
    Arguments(String),
    NewAccount(String),
}

impl Row {
    fn account(&self) -> &str {
        match self {
            Self::Account(id) | Self::Arguments(id) | Self::NewAccount(id) => id,
        }
    }
}

/// Each holds the account's id.
#[derive(Clone, Debug)]
enum AccountPrompt {
    Edit(LaunchAsk, String),
    /// The account's name, and its provider's.
    Remove {
        id: String,
        name: String,
        provider: String,
        isolated: bool,
        choice: Confirm,
    },
}

use lithium_client::settings::{LaunchAsk, add_account, launch_label, removal_question};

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
    opening: Option<Machine>,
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
            opening: None,
            changing: Vec::new(),
            drawn: (Machine::HERE, Revision::default()),
        }
    }

    pub fn on_machine(&mut self, machine: Machine) {
        self.opening = Some(machine);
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
            Row::Account(_) if key.matches("a") && account.arguments.is_some() => {
                self.ask(AccountPrompt::Edit(LaunchAsk::NewName, account.provider), "")
            }
            Row::Account(_) if key.matches("r") => self.ask(AccountPrompt::Edit(LaunchAsk::Rename, id), &account.name),
            Row::Account(_) if key.matches("d") && !account.is_first() => {
                let provider = provider_name(&account.provider).to_owned();
                self.ask(
                    AccountPrompt::Remove {
                        id,
                        name: account.name.clone(),
                        provider,
                        isolated: account.isolated,
                        choice: Confirm::new("Keep", "Remove"),
                    },
                    "",
                );
            }
            Row::NewAccount(_) if key.matches("enter") => {
                self.ask(AccountPrompt::Edit(LaunchAsk::NewAccount, account.provider), "");
            }
            Row::Arguments(_) if key.matches("enter") => {
                self.ask(
                    AccountPrompt::Edit(LaunchAsk::Arguments, id),
                    account.arguments.as_deref().unwrap_or_default(),
                );
            }
            _ => {}
        }
        self.draw(app);
        None
    }

    fn typed(&mut self, key: &KeyEvent) -> Option<AccountsChoice> {
        let (asking, typed) = self.asking.as_mut()?;
        if let AccountPrompt::Remove { id, choice, .. } = asking {
            let answer = choice.key(key)?;
            let account = id.clone();
            self.asking = None;
            return (answer == 1).then_some(AccountsChoice::Change(AccountChange::Remove { account }));
        }
        match key.code {
            KeyCode::Escape => self.asking = None,
            KeyCode::Backspace => drop(typed.pop()),
            _ if key.matches("ctrl+u") => typed.clear(),
            KeyCode::Char(char) if (key.modifiers.without_locks() & !Modifiers::SHIFT).is_empty() => typed.push(char),
            KeyCode::Enter => {
                let (asking, typed) = self.asking.take()?;
                let change = match asking {
                    AccountPrompt::Edit(ask, target) => ask.change(target, typed),
                    AccountPrompt::Remove { .. } => unreachable!("a removal is confirmed before"),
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
            if add_account(&account).is_some() {
                rows.push(Row::NewAccount(id()));
            }
            rows.push(Row::Account(id()));
            rows.extend(account.arguments.as_ref().map(|_| Row::Arguments(id())));
        }
        rows
    }

    fn keys_now(&self) -> Vec<Hint> {
        let mut keys = match &self.asking {
            Some(_) => {
                return vec![Hint::own("enter", "save"), Hint::own("esc", "cancel"), Hint::own("ctrl+u", "clear")];
            }
            None => Vec::new(),
        };
        let account = self.account_on_cursor();
        match &self.cursor {
            None | Some(Row::Account(_)) => {
                if account.as_ref().is_some_and(|account| account.arguments.is_some()) {
                    keys.push(Hint::own("a", "add preset"));
                }
                keys.push(Hint::own("r", "rename"));
                if account.is_some_and(|account| !account.is_first()) {
                    keys.push(Hint::own("d", "remove"));
                }
            }
            Some(Row::NewAccount(_)) => keys.push(Hint::own("enter", "add")),
            Some(Row::Arguments(_)) => keys.push(Hint::own("enter", "edit")),
        }
        keys.extend([Hint::own("esc", "back"), Hint::own("↑↓", "move")]);
        keys
    }

    fn asked(&self, app: &App) -> Option<String> {
        let (asking, typed) = self.asking.as_ref()?;
        let accounts = self.accounts();
        let name = |id: &str| accounts.iter().find(|account| account.id == id).map_or("", |a| a.name.as_str());
        let question = match asking {
            AccountPrompt::Edit(ask @ (LaunchAsk::NewName | LaunchAsk::NewAccount), provider) => {
                ask.question(provider_name(provider))
            }
            AccountPrompt::Edit(ask, id) => ask.question(name(id)),
            AccountPrompt::Remove { name: account, provider, isolated, .. } => {
                return Some(removal_question(provider, account, *isolated));
            }
        };
        let typed = one_line(app, typed);
        Some(format!("{question}{typed}▏"))
    }

    pub fn draw(&mut self, app: &App) {
        let theme = app.theme();
        dialog::apply_theme(app, &self.title, None, &self.keys);
        self.notice.fg(theme.error);
        self.prompt.fg(theme.foreground);
        let (width, height) = self.room.size();
        let inside = usize::from(width).saturating_sub(2);
        self.title.set_text(
            self.machine.as_ref().map_or_else(|| "Launch options".to_owned(), |on| format!("Launch options on {on}")),
        );
        let asked = self.asked(app);
        let prompt = match (&self.asking, &asked) {
            (Some((AccountPrompt::Remove { .. }, _)), Some(text)) => wrapped(app, text, inside),
            (_, Some(text)) => vec![cut_end(app, text, inside)],
            _ => Vec::new(),
        };
        self.prompt.visible(!prompt.is_empty()).set_text(prompt.join("\n"));
        let named = match &self.asking {
            Some((AccountPrompt::Remove { choice, .. }, _)) => {
                choice.draw(app, &self.named, usize::from(width), usize::from(height).saturating_sub(1 + prompt.len()))
            }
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
            if let Some(label) = add_account(account) {
                let row = Row::NewAccount(at());
                let view = self.line(app, &row);
                view.add(&Text::new(app, cut_end(app, &label, inside.saturating_sub(2))).wrap(WrapMode::None));
                lines.push((Some(row), view));
            }
            lines.push((Some(Row::Account(at())), self.account_line(app, account, &Row::Account(at()), inside)));
            if let Some(arguments) = &account.arguments {
                let said = if arguments.is_empty() { "none".to_owned() } else { one_line(app, arguments) };
                lines.push((
                    Some(Row::Arguments(at())),
                    self.detail(app, &Row::Arguments(at()), "Launch arguments", &said),
                ));
            }
        }
        if lines.is_empty() {
            let none = Text::new(app, cut_end(app, "No presets yet.", inside)).fg(theme.muted);
            lines.push((None, View::new(app).row().padding_x(1).child(&none)));
        }
        let room = usize::from(height).saturating_sub(1 + self.named.rows() + prompt.len());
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
        let said = lithium_client::limits::text(&account.limits, (self.now)());
        let name = one_line(app, &launch_label(account));
        let room = inside.saturating_sub(4);
        let measure = Columns(app);
        let fits = said.beside(&name, room.saturating_sub(2), &measure);
        let right: Vec<Span<'static>> = fits.map(|form| limits::spans(form, &theme)).unwrap_or_default();
        let taken = fits.map_or(0, |form| form.width(&measure) + 2);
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
    fn shown_again(&mut self, _: &App) {
        if let Some((AccountPrompt::Remove { choice, .. }, _)) = &mut self.asking {
            choice.reset();
        }
    }

    fn has_input(&self) -> bool {
        self.asking.as_ref().is_some_and(|(_, text)| !text.is_empty())
    }

    fn view(&self) -> &View {
        &self.view
    }

    fn keys(&self) -> (&'static str, Vec<Hint>) {
        ("Here, in launch options", self.named.all())
    }

    fn shown(&mut self, app: &App, around: &mut dyn DialogSurroundings) {
        self.on = self.opening.take().unwrap_or_else(|| around.on());
        let machine = around.machine_named(app, self.on);
        self.show(app, machine);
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

    fn paste(&mut self, app: &App, text: &str, _: &mut dyn DialogSurroundings) -> DialogOutcome {
        if let Some((asking, typed)) = &mut self.asking
            && !matches!(asking, AccountPrompt::Remove { .. })
        {
            typed.extend(text.chars().filter(|char| !matches!(char, '\n' | '\r')));
            Accounts::draw(self, app);
        }
        DialogOutcome::Took
    }

    fn draw(&mut self, app: &App, _: &dyn DialogSurroundings) {
        Accounts::draw(self, app);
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
