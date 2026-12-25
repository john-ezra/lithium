//! A page of one machine's that shows in place of the providers' page: its launch options, or its CLIProxyAPI
//! connections. Settings lists the page's rows as it lists its own and hands it the keys; the page says what each row
//! does, asks for what is typed, and asks the machine's daemon for each change.
//!
//! What a page asks is typed in a text field, but for a secret, which is typed or pasted into [`SecretInput`], as the
//! request view's masked field is: only a dot for each character is drawn, and no field's undo, selection or
//! clipboard ever holds the value.

use super::{Act, Line, Settings};
use crate::daemons::Daemons;
use crate::feature::Confirmation;
use crate::keys::{self, Hint};
use gpui::{App, AppContext, Context, Div, Entity, FocusHandle, Focusable, Keystroke, Window};
use gpui_component::input::InputState;
use lithium_client::client::{Outcome, Ticket};
use lithium_client::machine::Machine;
use lithium_client::review::secret::SecretInput;
use lithium_client::settings::Choice;

pub(super) const UNREACHED: &str = "Cannot change it: the daemon could not be reached.";
pub(super) const DROPPED: &str = "Cannot change it: the connection dropped before the daemon answered.";

pub(super) trait MachinePage {
    /// The row of the providers' page that opened it, marked again as it goes.
    fn opened_by(&self) -> Choice;

    fn title(&self, cx: &App) -> String;

    fn lines(&self, cx: &App) -> Vec<Line>;

    /// How the row that does `act` is drawn: its name, with what is said beside it, and the lines under it.
    fn row(&self, act: Act, name: &str, said: &str, window: &Window, cx: &Context<Settings>) -> (Div, Vec<Div>);

    /// Enter, or a click, on the row that does `act`.
    fn chose(&mut self, act: Act, window: &mut Window, cx: &mut App);

    /// A key, with what the row marked does. While something is asked, Enter answers it and Escape lets it go; the
    /// field types every other key, but for a secret, typed here. Says whether it took the key, and what to confirm.
    fn key(
        &mut self,
        keystroke: &Keystroke,
        marked: Option<Act>,
        window: &mut Window,
        cx: &mut App,
    ) -> (bool, Option<Confirmation>);

    /// The keys of the row marked, or of what is asked.
    fn hints(&self, marked: Option<Act>, cx: &App) -> Vec<Hint>;

    /// Whether it asks for something to be typed.
    fn asks(&self) -> bool;

    /// What is asked, and what is typed in answer.
    fn prompt(&self, cx: &App) -> Option<Prompt<'_>>;

    /// The field's focus, while something is asked that is typed in it. Settings has the keys of a secret.
    fn field_focus(&self, cx: &App) -> Option<FocusHandle>;

    /// Whether something is typed in answer to what is asked.
    fn has_input(&self, cx: &App) -> bool;

    /// What the last choice or key came to that Settings is to say.
    fn take_said(&mut self) -> Option<String>;

    /// The removal asked to be confirmed was backed out of.
    fn forget_asked(&mut self);

    /// The removal asked to be confirmed is asked of the daemon.
    fn confirmed(&mut self, cx: &App);

    /// What to say of the daemon's answer, where it was to a change asked here.
    fn answered(&mut self, ticket: Ticket, outcome: &Outcome) -> Option<String>;
}

/// `title`, and whose machine's it is where the group has several.
pub(super) fn titled(title: &str, machine: Machine, cx: &App) -> String {
    let snapshot = Daemons::global(cx).snapshot();
    let on = snapshot.machines().into_iter().find(|state| state.machine == machine);
    match on.filter(|_| snapshot.several_machines()) {
        Some(state) => format!("{title} on {}", state.name),
        None => title.to_owned(),
    }
}

/// What a page asks, as Settings shows it over the rows.
pub(super) struct Prompt<'a> {
    pub question: String,
    pub typed: Typed<'a>,
    /// What is asked for, in a sentence under the question.
    pub about: Option<&'static str>,
}

/// What is typed in answer to what is asked.
pub(super) enum Typed<'a> {
    Field(&'a Entity<InputState>),
    /// A dot for each character of a secret.
    Masked(String),
}

/// What a key did to what is typed in answer.
pub(super) enum Keyed {
    /// Escape let it go.
    LetGo,
    /// Enter gave it, as it stood typed.
    Given(String),
    /// A secret took the key. Why what was pasted will not do, where it will not.
    Masked(Option<&'static str>),
    /// The field types it.
    Field,
}

/// Where the answer to what a page asks is typed. Whether it is a secret is the page's to say with each call, as
/// what it asks decides it.
pub(super) struct Typing {
    field: Entity<InputState>,
    /// What is typed of a secret, in place of the field.
    secret: SecretInput,
}

impl Typing {
    pub fn new(window: &mut Window, cx: &mut App) -> Self {
        Self { field: cx.new(|cx| InputState::new(window, cx)), secret: SecretInput::default() }
    }

    /// Afresh, with `typed` standing in the field.
    pub fn start(&mut self, typed: String, window: &mut Window, cx: &mut App) {
        self.secret.clear();
        self.field.update(cx, |field, cx| field.set_value(typed, window, cx));
    }

    pub fn has_input(&self, cx: &App) -> bool {
        !(self.field.read(cx).value().is_empty() && self.secret.is_empty())
    }

    /// Whether nothing but spaces is typed.
    pub fn is_blank(&self, secret: bool, cx: &App) -> bool {
        if secret { self.secret.is_blank() } else { self.field.read(cx).value().trim().is_empty() }
    }

    pub fn shown(&self, secret: bool) -> Typed<'_> {
        if secret { Typed::Masked(self.secret.masked(64)) } else { Typed::Field(&self.field) }
    }

    pub fn focus(&self, cx: &App) -> FocusHandle {
        self.field.read(cx).focus_handle(cx)
    }

    /// What stands typed in the field turns secret with it, or the answer turns plain and starts empty, so that
    /// nothing typed masked ever shows.
    pub fn turn(&mut self, secret: bool, window: &mut Window, cx: &mut App) {
        self.secret.clear();
        if secret {
            self.secret.paste(&self.field.read(cx).value());
        }
        self.field.update(cx, |field, cx| field.set_value("", window, cx));
    }

    /// A secret is taken as Enter gives it, and no longer held here.
    pub fn key(&mut self, keystroke: &Keystroke, secret: bool, cx: &App) -> Keyed {
        let plain = !keystroke.modifiers.modified();
        match keystroke.key.as_str() {
            "escape" if plain => {
                self.secret.clear();
                Keyed::LetGo
            }
            "enter" if plain && secret => Keyed::Given(self.secret.take().0),
            "enter" if plain => Keyed::Given(self.field.read(cx).value().to_string()),
            _ if secret => {
                let press = keys::typed(keystroke, false);
                if press.as_ref().is_some_and(|press| press.matches("ctrl+v")) {
                    if let Some(text) = cx.read_from_clipboard().and_then(|clipboard| clipboard.text()) {
                        self.secret.paste(&text);
                    }
                } else if let Some(press) = press {
                    self.secret.key(&press);
                }
                Keyed::Masked(self.secret.issue())
            }
            _ => Keyed::Field,
        }
    }
}
