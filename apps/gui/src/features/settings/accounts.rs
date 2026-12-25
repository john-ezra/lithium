//! Launch options, shown in Settings in place of the providers' page as the terminal interface shows its accounts
//! dialog over Settings: each provider's presets of this machine's daemon, with their launch arguments, renamed, added,
//! edited and removed as the daemon takes the change, each account's row saying how much of its limits is used. Each
//! provider's own program signs in.

use super::{Act, Line, Mark, Settings};
use crate::conversation::now_ms;
use crate::daemons::Daemons;
use crate::feature::Confirmation;
use crate::keys::Hint;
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
use lithium_client::settings::{LaunchAsk, add_account, launch_label, removal_question};

/// A row of the page: an account, or its launch arguments, by the account's place as listed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    NewAccount(usize),
    Account(usize),
    Arguments(usize),
}

pub struct Accounts {
    pub(super) machine: Machine,
    /// What is asked, and of which account by its id, or of which provider for a new preset.
    asking: Option<(LaunchAsk, String)>,
    /// The field the answer is typed in.
    field: Entity<InputState>,
    /// The changes asked, by ticket.
    changing: Vec<Ticket>,
    said: Option<String>,
    /// The account a removal was asked to confirm, by id.
    removing: Option<String>,
    /// How wide an account's row has for its name and its limits, as last laid out.
    room: Pixels,
}

/// This machine's accounts, in the order shown.
fn accounts(machine: Machine, cx: &App) -> Vec<Account> {
    let offer = Daemons::global(cx).snapshot().offer(machine);
    limits::by_provider(offer.map(|offer| offer.accounts).unwrap_or_default())
}

impl Accounts {
    pub fn new(machine: Machine, window: &mut Window, cx: &mut App) -> Self {
        let field = cx.new(|cx| InputState::new(window, cx));
        Self { machine, asking: None, field, changing: Vec::new(), said: None, removing: None, room: px(0.) }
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
            let row = |row, name: &str, said: String| Line::Choice {
                mark: Mark::Act(Act::Account(row)),
                name: name.to_owned(),
                said,
                chosen: false,
            };
            if let Some(label) = add_account(account) {
                lines.push(row(Row::NewAccount(at), &label, String::new()));
            }
            lines.push(row(Row::Account(at), &launch_label(account), String::new()));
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
        self.asking.is_some() && !self.field.read(cx).value().is_empty()
    }

    pub fn take_said(&mut self) -> Option<String> {
        self.said.take()
    }

    /// What is asked, and the field its answer is typed in, which has the keys while it is asked.
    pub fn prompt(&self, cx: &App) -> Option<(String, &Entity<InputState>)> {
        let (asking, id) = self.asking.as_ref()?;
        let accounts = accounts(self.machine, cx);
        let account = accounts.iter().find(|account| account.id == *id);
        let of = match asking {
            LaunchAsk::NewName | LaunchAsk::NewAccount => {
                provider_name(account.map_or(id.as_str(), |account| &account.provider)).to_owned()
            }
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
        if let Row::NewAccount(at) = row
            && let Some(account) = accounts(self.machine, cx).get(at)
        {
            self.ask(LaunchAsk::NewAccount, account.provider.clone(), String::new(), window, cx);
        }
        if let Row::Arguments(at) = row
            && let Some(account) = accounts(self.machine, cx).get(at).cloned()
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
                    let change = asking.change(of, typed);
                    self.asking = None;
                    self.change(change, cx);
                }
                _ => return (false, None),
            }
            return (true, None);
        }
        let Some(Row::Account(at)) = row else { return (false, None) };
        let Some(account) = accounts(self.machine, cx).get(at).cloned() else { return (false, None) };
        match keystroke.key.as_str() {
            "a" if account.arguments.is_some() => {
                self.ask(LaunchAsk::NewName, account.provider, String::new(), window, cx);
            }
            "r" => self.ask(LaunchAsk::Rename, account.id, account.name, window, cx),
            "d" if !account.is_first() => {
                self.removing = Some(account.id.clone());
                let provider = provider_name(&account.provider);
                let question = removal_question(provider, &account.name, account.isolated);
                let confirmation = Confirmation::new(question, "", ["Keep", "Remove"]);
                return (true, Some(confirmation));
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
        if let Some(account) = self.removing.take() {
            self.change(AccountChange::Remove { account }, cx);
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
        if self.asking.is_some() {
            return vec![Hint::own("enter", "save"), Hint::own("esc", "cancel")];
        }
        let Some(Row::Account(at)) = row else { return Vec::new() };
        let Some(account) = accounts(self.machine, cx).get(at).cloned() else { return Vec::new() };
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
