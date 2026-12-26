//! Launch options stay on the selected machine as conversations and connections change.
//!
//! A variable's sensitive value is the secret this page asks for, typed as [`Typing`] takes one.

use super::machine_page::{DROPPED, Keyed, MachinePage, Prompt, Typing, UNREACHED, titled};
use super::{Act, Line, Mark, Settings};
use crate::conversation::now_ms;
use crate::daemons::Daemons;
use crate::dialog;
use crate::feature::Confirmation;
use crate::keys::Hint;
use crate::look::{self, UNIT};
use crate::measure::Shaped;
use gpui::{
    App, Context, Div, FocusHandle, FontWeight, HighlightStyle, Keystroke, ParentElement, Pixels, Styled, StyledText,
    Window, canvas, div, px,
};
use lithium_client::client::{Outcome, Ticket};
use lithium_client::data::{Account, AccountChange};
use lithium_client::limits::{self, Form};
use lithium_client::machine::Machine;
use lithium_client::models::provider_name;
use lithium_client::response::Response;
use lithium_client::settings::Choice;
use lithium_client::settings::launch::{self, Action, LaunchAsk};
use std::cell::Cell;
use std::rc::Rc;

pub type Row = launch::Row<usize>;

pub struct Accounts {
    machine: Machine,
    options: launch::Options,
    /// What is asked, and of which account by its id, or of which provider for a new preset.
    asking: Option<(LaunchAsk, String)>,
    typing: Typing,
    /// The changes asked, by ticket.
    changing: Vec<Ticket>,
    said: Option<String>,
    /// The removal asked to be confirmed.
    removing: Option<AccountChange>,
    /// How wide an account's row has for its name and its limits, as last laid out.
    room: Rc<Cell<Pixels>>,
}

/// This machine's accounts, in the order shown.
fn accounts(machine: Machine, cx: &App) -> Vec<Account> {
    let offer = Daemons::global(cx).snapshot().offer(machine);
    limits::by_provider(offer.map(|offer| offer.accounts).unwrap_or_default())
}

/// The row marked, where it is one of the launch options.
fn row_of(marked: Option<Act>) -> Option<Row> {
    match marked {
        Some(Act::Account(row)) => Some(row),
        _ => None,
    }
}

impl Accounts {
    pub fn new(machine: Machine, window: &mut Window, cx: &mut App) -> Self {
        Self {
            machine,
            options: launch::Options::default(),
            asking: None,
            typing: Typing::new(window, cx),
            changing: Vec::new(),
            said: None,
            removing: None,
            room: Rc::new(Cell::new(px(0.))),
        }
    }

    /// The row of the account listed `at`, named `name`: as much of how much of its limits is used as fits beside its
    /// whole name, at the row's right, in the client library's order of forms, as the terminal interface's row says it.
    fn account(&self, at: usize, name: &str, window: &Window, cx: &Context<Settings>) -> Div {
        let gap = UNIT * 4.;
        let measure = Shaped::new(FontWeight::NORMAL, window, cx);
        let room = f32::from(self.room.get() - gap).max(0.) as usize;
        let name = look::one_line(name);
        let said = accounts(self.machine, cx).get(at).map(|account| limits::text(&account.limits, now_ms() / 1000));
        let form = said.as_ref().and_then(|said| said.beside(&name, room, &measure));
        let (held, settings) = (self.room.clone(), cx.entity().downgrade());
        // Measured as the window draws, when a notice to draw again goes unheard, so it is sent once the frame is done.
        let measured = canvas(
            move |bounds, _, cx| {
                if held.replace(bounds.size.width) != bounds.size.width {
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

    /// Asks it, with the answer as it stands typed in the field.
    fn ask(&mut self, asking: LaunchAsk, of: String, typed: String, window: &mut Window, cx: &mut App) {
        self.asking = Some((asking, of));
        self.typing.start(typed, window, cx);
    }

    fn choose(&mut self, row: Row, inherit: bool, window: &mut Window, cx: &mut App) {
        let accounts = accounts(self.machine, cx);
        let Some(account) = accounts.get(*row.account()) else { return };
        match self.options.choose(&row, account, inherit) {
            Some(Action::Ask(ask, target, text)) => self.ask(ask, target, text, window, cx),
            Some(Action::Change(change)) => self.change(change, cx),
            None => {}
        }
    }

    fn change(&mut self, change: AccountChange, cx: &App) {
        let daemons = Daemons::global(cx);
        let up = daemons.snapshot().machines().iter().any(|host| host.machine == self.machine && host.down.is_none());
        match daemons.client().filter(|_| up) {
            Some(client) => self.changing.push(client.change_account(self.machine, change)),
            None => self.said = Some(UNREACHED.to_owned()),
        }
    }
}

impl MachinePage for Accounts {
    fn opened_by(&self) -> Choice {
        Choice::Accounts(self.machine)
    }

    fn title(&self, cx: &App) -> String {
        titled("Launch options", self.machine, cx)
    }

    fn lines(&self, cx: &App) -> Vec<Line> {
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

    fn row(&self, act: Act, name: &str, said: &str, window: &Window, cx: &Context<Settings>) -> (Div, Vec<Div>) {
        let name = match act {
            Act::Account(Row::Account(of)) => self.account(of, name, window, cx),
            Act::Account(row) => {
                dialog::valued(false, name.to_owned(), said.to_owned(), cx).pl(UNIT * 5. * f32::from(row.depth()))
            }
            _ => dialog::valued(false, name.to_owned(), said.to_owned(), cx),
        };
        (name, Vec::new())
    }

    fn chose(&mut self, act: Act, window: &mut Window, cx: &mut App) {
        if let Act::Account(row) = act {
            self.choose(row, false, window, cx);
        }
    }

    /// A letter on the row marked: `a` adds a preset of its provider, `r` renames it, `d` removes it or the variable,
    /// as confirmed. While a variable's value is asked, Tab turns it sensitive or plain.
    fn key(
        &mut self,
        keystroke: &Keystroke,
        marked: Option<Act>,
        window: &mut Window,
        cx: &mut App,
    ) -> (bool, Option<Confirmation>) {
        if let Some((mut asking, of)) = self.asking.take() {
            if keystroke.key == "tab" && !keystroke.modifiers.modified() && asking.turns().is_some() {
                self.typing.turn(asking.turn() == Some(true), window, cx);
                self.asking = Some((asking, of));
                return (true, None);
            }
            match self.typing.key(keystroke, asking.masked(), cx) {
                Keyed::LetGo => {}
                Keyed::Given(typed) => match asking.answer(of.clone(), typed) {
                    Ok(Some(Action::Change(change))) => self.change(change, cx),
                    Ok(Some(Action::Ask(next, of, typed))) => self.ask(next, of, typed, window, cx),
                    Ok(None) => {}
                    Err(why) => (self.said, self.asking) = (Some(why), Some((asking, of))),
                },
                Keyed::Masked(issue) => (self.said, self.asking) = (issue.map(str::to_owned), Some((asking, of))),
                Keyed::Field => {
                    self.asking = Some((asking, of));
                    return (false, None);
                }
            }
            return (true, None);
        }
        let row = row_of(marked);
        if let Some(row @ Row::Preference(..)) = row
            && keystroke.key == "r"
            && !keystroke.modifiers.modified()
        {
            self.choose(row, true, window, cx);
            return (true, None);
        }
        let Some(row) = row else { return (false, None) };
        let Some(account) = accounts(self.machine, cx).get(*row.account()).cloned() else { return (false, None) };
        match (row, keystroke.key.as_str()) {
            (Row::Account(_), "a") if account.arguments.is_some() => {
                self.ask(LaunchAsk::NewName, account.provider, String::new(), window, cx);
            }
            (row, "r") if row.renames(&account) => {
                self.ask(LaunchAsk::Rename, account.id, account.name, window, cx);
            }
            (_, "d") => {
                let Some((change, question)) = row.removal(&account) else { return (false, None) };
                self.removing = Some(change);
                return (true, Some(Confirmation::new(question, "", ["Keep", "Remove"])));
            }
            _ => return (false, None),
        }
        (true, None)
    }

    fn hints(&self, marked: Option<Act>, cx: &App) -> Vec<Hint> {
        if let Some((ask, _)) = &self.asking {
            let blank = self.typing.is_blank(ask.masked(), cx);
            let mut hints = vec![Hint::own("enter", ask.submit(blank)), Hint::own("esc", "cancel")];
            hints.extend(ask.turns().map(|turn| Hint::own("tab", turn)));
            return hints;
        }
        let Some(row) = row_of(marked) else { return Vec::new() };
        accounts(self.machine, cx).get(*row.account()).map(|account| row.hints(account)).unwrap_or_default()
    }

    fn asks(&self) -> bool {
        self.asking.is_some()
    }

    fn prompt(&self, cx: &App) -> Option<Prompt<'_>> {
        let (asking, id) = self.asking.as_ref()?;
        let accounts = accounts(self.machine, cx);
        let account = accounts.iter().find(|account| account.id == *id);
        let of = match asking {
            LaunchAsk::NewName | LaunchAsk::NewAccount => {
                provider_name(account.map_or(id.as_str(), |account| &account.provider)).to_owned()
            }
            _ => account.map_or_else(String::new, |account| account.name.clone()),
        };
        Some(Prompt { question: asking.question(&of), typed: self.typing.shown(asking.masked()), about: None })
    }

    fn field_focus(&self, cx: &App) -> Option<FocusHandle> {
        let (asking, _) = self.asking.as_ref()?;
        (!asking.masked()).then(|| self.typing.focus(cx))
    }

    fn has_input(&self, cx: &App) -> bool {
        self.asking.is_some() && self.typing.has_input(cx)
    }

    fn take_said(&mut self) -> Option<String> {
        self.said.take()
    }

    fn forget_asked(&mut self) {
        self.removing = None;
    }

    fn confirmed(&mut self, cx: &App) {
        if let Some(change) = self.removing.take() {
            self.change(change, cx);
        }
    }

    fn answered(&mut self, ticket: Ticket, outcome: &Outcome) -> Option<String> {
        let at = self.changing.iter().position(|asked| *asked == ticket)?;
        self.changing.remove(at);
        match outcome {
            Outcome::Response(Response::Refused(why)) => Some(format!("Cannot change it: {why}")),
            Outcome::Dropped | Outcome::NotSent(_) => Some(DROPPED.to_owned()),
            _ => None,
        }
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
