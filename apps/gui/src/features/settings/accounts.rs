//! Launch options stay on the selected machine as conversations and connections change.
//!
//! What is asked is typed in a text field, but for a variable's sensitive value, which is typed or pasted into
//! [`SecretInput`], as the request view's masked field is: only a dot for each character is drawn, and no field's
//! undo, selection or clipboard ever holds the value.

use super::{Act, Line, Mark, Settings};
use crate::conversation::now_ms;
use crate::daemons::Daemons;
use crate::feature::Confirmation;
use crate::keys::{self, Hint};
use crate::look::{self, UNIT};
use crate::measure::Shaped;
use gpui::{
    App, AppContext, Context, Div, Entity, FocusHandle, Focusable, FontWeight, HighlightStyle, Keystroke,
    ParentElement, Pixels, Styled, StyledText, Window, canvas, div, px,
};
use gpui_component::input::InputState;
use lithium_client::client::{Outcome, Ticket};
use lithium_client::data::{Account, AccountChange};
use lithium_client::limits::{self, Form};
use lithium_client::machine::Machine;
use lithium_client::models::provider_name;
use lithium_client::response::Response;
use lithium_client::review::secret::SecretInput;
use lithium_client::settings::launch::{self, Action, LaunchAsk};

pub type Row = launch::Row<usize>;

pub struct Accounts {
    pub(super) machine: Machine,
    options: launch::Options,
    /// What is asked, and of which account by its id, or of which provider for a new preset.
    asking: Option<(LaunchAsk, String)>,
    /// The field the answer is typed in.
    field: Entity<InputState>,
    /// What is typed of a variable's sensitive value, in place of the field.
    secret: SecretInput,
    /// The changes asked, by ticket.
    changing: Vec<Ticket>,
    said: Option<String>,
    /// The removal asked to be confirmed.
    removing: Option<AccountChange>,
    /// How wide an account's row has for its name and its limits, as last laid out.
    room: Pixels,
}

/// What is typed in answer to what is asked.
pub enum Typed<'a> {
    Field(&'a Entity<InputState>),
    /// A dot for each character of a sensitive value.
    Masked(String),
}

/// This machine's accounts, in the order shown.
fn accounts(machine: Machine, cx: &App) -> Vec<Account> {
    let offer = Daemons::global(cx).snapshot().offer(machine);
    limits::by_provider(offer.map(|offer| offer.accounts).unwrap_or_default())
}

impl Accounts {
    pub fn new(machine: Machine, window: &mut Window, cx: &mut App) -> Self {
        let field = cx.new(|cx| InputState::new(window, cx));
        Self {
            machine,
            options: launch::Options::default(),
            asking: None,
            field,
            secret: SecretInput::default(),
            changing: Vec::new(),
            said: None,
            removing: None,
            room: px(0.),
        }
    }

    pub fn title(&self, cx: &App) -> String {
        let snapshot = Daemons::global(cx).snapshot();
        if snapshot.several_machines()
            && let Some(state) = snapshot.machines().into_iter().find(|state| state.machine == self.machine)
        {
            return format!("Launch options on {}", state.name);
        }
        "Launch options".to_owned()
    }

    pub fn lines(&self, cx: &App) -> Vec<Line> {
        let mut lines = Vec::new();
        let mut provider = None;
        for (at, account) in accounts(self.machine, cx).iter().enumerate() {
            if provider != Some(account.provider.clone()) {
                provider = Some(account.provider.clone());
                lines.push(Line::Heading(provider_name(&account.provider).to_owned()));
            }
            lines.extend(self.options.lines(account, at).into_iter().map(|launch::Line { row, name, said }| {
                Line::Choice { mark: Mark::Act(Act::Account(row)), name, said, chosen: false }
            }));
        }
        if lines.is_empty() {
            lines.push(Line::Said("No presets yet.".to_owned()));
        }
        lines
    }

    /// The row of the account listed `at`, named `name`: as much of how much of its limits is used as fits beside its
    /// whole name, at the row's right, in the client library's order of forms, as the terminal interface's row says it.
    pub fn account(&self, at: usize, name: &str, window: &Window, cx: &Context<Settings>) -> Div {
        let gap = UNIT * 4.;
        let measure = Shaped::new(FontWeight::NORMAL, window, cx);
        let room = f32::from(self.room - gap).max(0.) as usize;
        let name = look::one_line(name);
        let said = accounts(self.machine, cx).get(at).map(|account| limits::text(&account.limits, now_ms() / 1000));
        let form = said.as_ref().and_then(|said| said.beside(&name, room, &measure));
        let settings = cx.entity().downgrade();
        // Measured as the window draws, when a notice to draw again goes unheard, so it is sent once the frame is done.
        let measured = canvas(
            move |bounds, _, cx| {
                let moved = settings.update(cx, |settings, _| match &mut settings.accounts {
                    Some(accounts) if accounts.room != bounds.size.width => {
                        accounts.room = bounds.size.width;
                        true
                    }
                    _ => false,
                });
                if moved.unwrap_or(false) {
                    cx.defer(move |cx| _ = settings.update(cx, |_, cx| cx.notify()));
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();
        let row = div()
            .relative()
            .flex_1()
            .min_w_0()
            .flex()
            .justify_between()
            .gap(gap)
            .child(measured)
            .child(div().min_w_0().truncate().child(name))
            .children(form.map(|form| div().flex_none().whitespace_nowrap().child(toned(form, cx))));
        // Set in as the names of rows that are a setting's values are, past where those mark the value in force.
        div().w_full().flex().gap(UNIT * 2.).child(div().w(UNIT * 3.).flex_none()).child(row)
    }

    pub fn typing(&self) -> bool {
        self.asking.is_some()
    }

    /// Whether something is typed where a launch option is asked.
    pub fn has_input(&self, cx: &App) -> bool {
        self.asking.is_some() && !(self.field.read(cx).value().is_empty() && self.secret.is_empty())
    }

    pub fn take_said(&mut self) -> Option<String> {
        self.said.take()
    }

    /// What is asked, and what is typed in answer: in the field, which has the keys while it is asked, or masked.
    pub fn prompt(&self, cx: &App) -> Option<(String, Typed<'_>)> {
        let (asking, id) = self.asking.as_ref()?;
        let accounts = accounts(self.machine, cx);
        let account = accounts.iter().find(|account| account.id == *id);
        let of = match asking {
            LaunchAsk::NewName | LaunchAsk::NewAccount => {
                provider_name(account.map_or(id.as_str(), |account| &account.provider)).to_owned()
            }
            _ => account.map_or_else(String::new, |account| account.name.clone()),
        };
        let typed = if asking.masked() { Typed::Masked(self.secret.masked(64)) } else { Typed::Field(&self.field) };
        Some((asking.question(&of), typed))
    }

    /// The field's focus, while something is asked that is typed in it. Settings has the keys of a sensitive value.
    pub fn field_focus(&self, cx: &App) -> Option<FocusHandle> {
        let (asking, _) = self.asking.as_ref()?;
        (!asking.masked()).then(|| self.field.read(cx).focus_handle(cx))
    }

    /// Asks it, with the answer as it stands typed in the field.
    fn ask(&mut self, asking: LaunchAsk, of: String, typed: String, window: &mut Window, cx: &mut App) {
        self.secret.clear();
        self.asking = Some((asking, of));
        self.field.update(cx, |field, cx| field.set_value(typed, window, cx));
    }

    /// Whether nothing but spaces is typed in answer to `asking`.
    fn blank(&self, asking: &LaunchAsk, cx: &App) -> bool {
        if asking.masked() { self.secret.is_blank() } else { self.field.read(cx).value().trim().is_empty() }
    }

    pub fn chose(&mut self, row: Row, inherit: bool, window: &mut Window, cx: &mut App) {
        let accounts = accounts(self.machine, cx);
        let Some(account) = accounts.get(*row.account()) else { return };
        match self.options.choose(&row, account, inherit) {
            Some(Action::Ask(ask, target, text)) => self.ask(ask, target, text, window, cx),
            Some(Action::Change(change)) => self.change(change, cx),
            None => {}
        }
    }

    /// A letter on the row marked: `a` adds a preset of its provider, `r` renames it, `d` removes it or the variable,
    /// as confirmed. While something is asked, Enter answers it, Escape lets it go, and Tab turns a variable's value
    /// sensitive or plain; the field types every other key, but for a sensitive value, typed here. Says whether it
    /// took the key, and what to confirm.
    pub fn key(
        &mut self,
        keystroke: &Keystroke,
        row: Option<Row>,
        window: &mut Window,
        cx: &mut App,
    ) -> (bool, Option<Confirmation>) {
        if let Some((mut asking, of)) = self.asking.take() {
            let plain = !keystroke.modifiers.modified();
            let masked = asking.masked();
            match keystroke.key.as_str() {
                "escape" if plain => self.secret.clear(),
                "enter" if plain => {
                    let typed = if masked { self.secret.take().0 } else { self.field.read(cx).value().to_string() };
                    match asking.answer(of.clone(), typed) {
                        Ok(Some(Action::Change(change))) => self.change(change, cx),
                        Ok(Some(Action::Ask(next, of, typed))) => self.ask(next, of, typed, window, cx),
                        Ok(None) => {}
                        Err(why) => (self.said, self.asking) = (Some(why), Some((asking, of))),
                    }
                }
                "tab" if plain && asking.turns().is_some() => {
                    // What stands typed turns sensitive with it. Nothing typed masked ever turns plain.
                    self.secret.clear();
                    if asking.turn() == Some(true) {
                        self.secret.paste(&self.field.read(cx).value());
                    }
                    self.field.update(cx, |field, cx| field.set_value("", window, cx));
                    self.asking = Some((asking, of));
                }
                _ if masked => {
                    if keys::typed(keystroke, false).is_some_and(|press| press.matches("ctrl+v")) {
                        if let Some(text) = cx.read_from_clipboard().and_then(|clipboard| clipboard.text()) {
                            self.secret.paste(&text);
                        }
                    } else if let Some(press) = keys::typed(keystroke, false) {
                        self.secret.key(&press);
                    }
                    self.said = self.secret.issue().map(str::to_owned);
                    self.asking = Some((asking, of));
                }
                _ => {
                    self.asking = Some((asking, of));
                    return (false, None);
                }
            }
            return (true, None);
        }
        if let Some(row @ Row::Preference(..)) = row
            && keystroke.key == "r"
            && !keystroke.modifiers.modified()
        {
            self.chose(row, true, window, cx);
            return (true, None);
        }
        let Some(row) = row else { return (false, None) };
        let Some(account) = accounts(self.machine, cx).get(*row.account()).cloned() else { return (false, None) };
        match (row, keystroke.key.as_str()) {
            (Row::Account(_), "a") if account.arguments.is_some() => {
                self.ask(LaunchAsk::NewName, account.provider, String::new(), window, cx);
            }
            (Row::Account(_), "r") => self.ask(LaunchAsk::Rename, account.id, account.name, window, cx),
            (_, "d") => {
                let Some((change, question)) = row.removal(&account) else { return (false, None) };
                self.removing = Some(change);
                return (true, Some(Confirmation::new(question, "", ["Keep", "Remove"])));
            }
            _ => return (false, None),
        }
        (true, None)
    }

    /// The removal asked was confirmed.
    pub fn forget_asked(&mut self) {
        self.removing = None;
    }

    pub fn confirmed(&mut self, cx: &App) {
        if let Some(change) = self.removing.take() {
            self.change(change, cx);
        }
    }

    fn change(&mut self, change: AccountChange, cx: &App) {
        let daemons = Daemons::global(cx);
        let up = daemons.snapshot().machines().iter().any(|host| host.machine == self.machine && host.down.is_none());
        match daemons.client().filter(|_| up) {
            Some(client) => self.changing.push(client.change_account(self.machine, change)),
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
        if let Some((ask, _)) = &self.asking {
            let mut hints = vec![Hint::own("enter", ask.submit(self.blank(ask, cx))), Hint::own("esc", "cancel")];
            hints.extend(ask.turns().map(|turn| Hint::own("tab", turn)));
            return hints;
        }
        let Some(row) = row else { return Vec::new() };
        accounts(self.machine, cx).get(*row.account()).map(|account| row.hints(account)).unwrap_or_default()
    }
}

/// Each part of `form` in its tone.
fn toned(Form(parts): &Form, cx: &App) -> StyledText {
    let mut text = String::new();
    let mut tones = Vec::new();
    for (part, tone) in parts {
        let start = text.len();
        text.push_str(part);
        tones.push((
            start..text.len(),
            HighlightStyle { color: Some(look::tone(*tone, cx)), ..HighlightStyle::default() },
        ));
    }
    StyledText::new(text).with_highlights(tones)
}
