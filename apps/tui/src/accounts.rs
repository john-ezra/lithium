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

type Row = launch::Row<String>;

#[derive(Clone, Debug)]
enum AccountPrompt {
    /// With the account's id, or the provider's for a new account.
    Edit(LaunchAsk, String),
    /// What is asked of the daemon once confirmed.
    Remove { change: AccountChange, question: String, choice: Confirm },
}

use crate::keys::press;
use crate::private_prompt::SecretInput;
use lithium_client::settings::launch::{self, Action, LaunchAsk};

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
    options: launch::Options,
    /// What is asked, and what has been typed.
    asking: Option<(AccountPrompt, String)>,
    /// What is typed of a variable's sensitive value, in place of the text beside what is asked. Only its mask reaches
    /// a widget.
    secret: SecretInput,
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
        let notice = Text::new(app, "").padding_x(1).wrap(WrapMode::Word).visible(false);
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
            options: launch::Options::default(),
            asking,
            secret: SecretInput::default(),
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
        self.accounts().into_iter().find(|account| account.id == *on)
    }

    pub fn show(&mut self, app: &App, machine: Option<String>) {
        self.machine = machine;
        self.stop_asking();
        self.options = launch::Options::default();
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
            let chosen = self.typed(app, key);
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
            _ if key.matches("r") && cursor.renames(&account) => {
                self.ask(AccountPrompt::Edit(LaunchAsk::Rename, id), &account.name)
            }
            _ if key.matches("d") => {
                if let Some((change, question)) = cursor.removal(&account) {
                    self.ask(AccountPrompt::Remove { change, question, choice: Confirm::new("Keep", "Remove") }, "");
                }
            }
            _ if key.kind != KeyEventKind::Repeat
                && (key.matches("enter") || matches!(cursor, Row::Preference(..)) && key.matches("r")) =>
            {
                match self.options.choose(&cursor, &account, key.matches("r")) {
                    Some(Action::Ask(ask, target, text)) => self.ask(AccountPrompt::Edit(ask, target), &text),
                    Some(Action::Change(change)) => return Some(AccountsChoice::Change(change)),
                    None => {}
                }
            }
            _ => {}
        }
        self.draw(app);
        None
    }

    fn typed(&mut self, app: &App, key: &KeyEvent) -> Option<AccountsChoice> {
        let (asking, typed) = self.asking.as_mut()?;
        let (ask, target) = match asking {
            AccountPrompt::Remove { change, choice, .. } => {
                let answer = choice.key(key)?;
                let change = change.clone();
                self.stop_asking();
                return (answer == 1).then_some(AccountsChoice::Change(change));
            }
            AccountPrompt::Edit(ask, target) => (ask, target),
        };
        match key.code {
            KeyCode::Escape => self.stop_asking(),
            KeyCode::Enter => {
                let answer = if ask.masked() { self.secret.take().0 } else { typed.clone() };
                match ask.answer(target.clone(), answer) {
                    Ok(Some(Action::Change(change))) => {
                        self.stop_asking();
                        return Some(AccountsChoice::Change(change));
                    }
                    Ok(Some(Action::Ask(next, target, text))) => self.ask(AccountPrompt::Edit(next, target), &text),
                    Ok(None) => self.stop_asking(),
                    Err(why) => self.tell(app, &why),
                }
            }
            KeyCode::Tab => match ask.turn() {
                // What stands typed turns sensitive with it. Nothing typed masked ever turns plain.
                Some(true) => self.secret.paste(&std::mem::take(typed)),
                Some(false) => self.secret.clear(),
                None => {}
            },
            _ if ask.masked() => self.secret.key(&press(key)),
            KeyCode::Backspace => drop(typed.pop()),
            _ if key.matches("ctrl+u") => typed.clear(),
            KeyCode::Char(char) if (key.modifiers.without_locks() & !Modifiers::SHIFT).is_empty() => typed.push(char),
            _ => {}
        }
        None
    }

    fn ask(&mut self, asking: AccountPrompt, value: &str) {
        self.secret.clear();
        self.asking = Some((asking, value.to_owned()));
    }

    fn stop_asking(&mut self) {
        self.secret.clear();
        self.asking = None;
    }

    /// Whether nothing but spaces is typed in answer to `ask`.
    fn blank(&self, ask: &LaunchAsk, typed: &str) -> bool {
        if ask.masked() { self.secret.is_blank() } else { typed.trim().is_empty() }
    }

    fn cursor_rows(&self) -> Vec<Row> {
        self.accounts()
            .iter()
            .flat_map(|account| self.options.lines(account, account.id.clone()))
            .map(|line| line.row)
            .collect()
    }

    fn keys_now(&self) -> Vec<Hint> {
        if let Some((AccountPrompt::Edit(ask, _), typed)) = &self.asking {
            let mut keys = vec![Hint::own("enter", ask.submit(self.blank(ask, typed))), Hint::own("esc", "cancel")];
            keys.extend(ask.turns().map(|turn| Hint::own("tab", turn)));
            keys.push(Hint::own("ctrl+u", "clear"));
            return keys;
        }
        let mut keys = self
            .cursor
            .as_ref()
            .zip(self.account_on_cursor())
            .map(|(row, account)| row.hints(&account))
            .unwrap_or_default();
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
            AccountPrompt::Edit(ask, id) if ask.masked() => {
                let question = ask.question(name(id));
                let room = usize::from(self.room.width()).saturating_sub(3 + columns(app, &question));
                return Some(format!("{question}{}▏", self.secret.masked(room)));
            }
            AccountPrompt::Edit(ask, id) => ask.question(name(id)),
            AccountPrompt::Remove { question, .. } => return Some(question.clone()),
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
            if provider != Some(&account.provider) {
                if provider.is_some() {
                    lines.push((None, View::new(app).height(1)));
                }
                provider = Some(&account.provider);
                let heading = cut_end(app, provider_name(&account.provider), inside);
                lines.push((None, View::new(app).row().padding_x(1).child(&Text::new(app, heading).bold())));
            }
            for launch::Line { row, name, said } in self.options.lines(account, account.id.clone()) {
                let view = match &row {
                    Row::NewAccount(_) => {
                        let view = self.line(app, &row);
                        view.add(&Text::new(app, cut_end(app, &name, inside.saturating_sub(2))).wrap(WrapMode::None));
                        view
                    }
                    Row::Account(_) => self.account_line(app, account, &row, &name, inside),
                    _ => self.detail(app, &row, &name, &one_line(app, &said)),
                };
                lines.push((Some(row), view));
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

    fn account_line(&self, app: &App, account: &Account, row: &Row, name: &str, inside: usize) -> View {
        let theme = app.theme();
        let view = self.line(app, row);
        let said = lithium_client::limits::text(&account.limits, (self.now)());
        let name = one_line(app, name);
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
        let indent = 2 + 2 * usize::from(row.depth());
        let label = format!("{:indent$}{label}  ", "");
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
        self.asking.as_ref().is_some_and(|(_, text)| !text.is_empty()) || !self.secret.is_empty()
    }

    fn hide(&mut self) {
        self.view.visible(false);
        self.stop_asking();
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
        if let Some((AccountPrompt::Edit(ask, _), typed)) = &mut self.asking {
            if ask.masked() {
                self.secret.paste(text);
                if let Some(issue) = self.secret.issue() {
                    self.tell(app, issue);
                }
            } else {
                typed.extend(text.chars().filter(|char| !matches!(char, '\n' | '\r')));
            }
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
