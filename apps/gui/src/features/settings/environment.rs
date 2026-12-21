//! A checkout's environment, shown in Settings in place of the projects page as the terminal shows it: its private
//! files, shared between the project's checkouts or kept on one, and a project secret saved into an ignored `.env`
//! file. What it holds, what each edit does and what it asks the checkout's daemon are the client library's
//! ([`lithium_client::settings::environment`]); this draws the rows, takes the keys, and sends.
//!
//! A file's path, a secret's name and its file are typed in a text field. The secret's value is not: it is typed or
//! pasted into [`lithium_client::review::secret::SecretInput`], as the request view's masked field is, which draws only
//! a dot for each character, is taken once as it is sent, and goes with the page, so that no field's undo, selection
//! or clipboard, no title, note or keys line, and nothing the app keeps ever holds it. Before it is saved, the page
//! says which file it goes in and which machines share that file.

use super::{Act, DesktopFit, Line, Settings};
use crate::daemons::Daemons;
use crate::dialog;
use crate::keys::{self, Hint};
use crate::look::{HAIRLINE, LINE, Look, MARGIN, UNIT, one_line};
use gpui::{
    AnyElement, App, AppContext, Context, Entity, FocusHandle, Focusable, IntoElement, Keystroke, ParentElement,
    Styled, Window, div,
};
use gpui_component::input::{Input, InputState};
use lithium_client::client::{Outcome, Ticket};
use lithium_client::machine::{Machine, ProjectAt};
use lithium_client::response::Response;
use lithium_client::settings::environment::{Asks, Edit, Environment, InputRow, Operation, Step};
use lithium_client::settings::projects::ProjectHeld;

pub struct Page {
    model: Environment<Ticket>,
    /// Where a path, a name or a file is typed.
    field: Entity<InputState>,
    /// What the field was last set up to take.
    asks: Option<Asks>,
}

/// The row under the cursor, where it is one of the environment's.
fn edit_of(cursor: Option<Act>) -> Option<Edit> {
    match cursor {
        Some(Act::Environment(edit)) => Some(edit),
        _ => None,
    }
}

/// What the page needs of the checkout's machine: whether the group still lists it, and whether the links to this
/// machine's daemon and its own are up.
fn reach(target: ProjectAt, cx: &App) -> (bool, bool) {
    let snapshot = Daemons::global(cx).snapshot();
    let listed = snapshot.roster().has(target.machine);
    (listed, listed && snapshot.up(Machine::HERE) && snapshot.up(target.machine))
}

/// The name of the checkout's machine, or none for this machine where the group gives it no name of its own.
fn machine_named(target: ProjectAt, cx: &App) -> Option<String> {
    let snapshot = Daemons::global(cx).snapshot();
    match target.machine {
        Machine::HERE => snapshot.machines_listed().and_then(|group| group.local_name),
        machine => Some(snapshot.roster().name(machine)),
    }
}

impl Page {
    /// Of the checkout at `target`, opened from the projects page's row of it. What it holds is asked by
    /// [`Edit::Open`].
    pub fn new(target: ProjectAt, window: &mut Window, cx: &mut App) -> Self {
        let field = cx.new(|cx| InputState::new(window, cx));
        Self { model: Environment::new(target, target, machine_named(target, cx)), field, asks: None }
    }

    /// Whether something is typed, or changed and not yet saved, as the terminal's environment counts it unsent.
    pub fn has_input(&self) -> bool {
        self.model.editing()
    }

    pub fn opened(&self) -> ProjectAt {
        self.model.opened()
    }

    /// It goes: the daemon's answer is no longer heard, and what was typed goes with it.
    pub fn put_away(self, cx: &App) {
        if let Some(ticket) = self.model.pending()
            && let Some(client) = Daemons::global(cx).client()
        {
            client.stop_hearing(ticket);
        }
    }

    pub fn title(&self, held: &[ProjectHeld]) -> String {
        self.model.title(held, &DesktopFit)
    }

    pub fn lines(&self, held: &[ProjectHeld]) -> Vec<Line> {
        self.model.lines(held, &DesktopFit)
    }

    pub fn hints(&self, cursor: Option<Act>) -> Vec<Hint> {
        self.model.hints(edit_of(cursor))
    }

    /// The field, while a path, a name or a file is typed in it.
    pub fn field_focus(&self, cx: &App) -> Option<FocusHandle> {
        matches!(self.asks, Some(Asks::Path | Asks::Name | Asks::File)).then(|| self.field.focus_handle(cx))
    }

    /// Does the edit, moving the cursor where it lands. Says whether the page closes, and what to say.
    pub fn step(
        &mut self,
        edit: Edit,
        cursor: &mut Option<Act>,
        focus: &FocusHandle,
        window: &mut Window,
        cx: &mut Context<Settings>,
    ) -> (bool, Option<String>) {
        if let Edit::Open(target) = edit {
            self.model = Environment::new(self.model.opened(), target, machine_named(target, cx));
            *cursor = Some(Act::Environment(Edit::Refresh));
        }
        let target = self.model.target();
        let (listed, up) = reach(target, cx);
        let mut at = edit_of(*cursor);
        let before = at;
        let step = self.model.step(edit, listed, up, &mut at);
        if at != before {
            *cursor = at.map(Act::Environment);
        }
        let done = match step {
            Step::Send(action) => {
                let operation = Operation::of(&action);
                let daemons = Daemons::global(cx);
                match daemons.client() {
                    Some(client) => {
                        let machine = daemons.snapshot().roster().paired_name(target.machine);
                        self.model.sent(client.project_environment(machine, target.id, action), operation);
                        (false, None)
                    }
                    None => (false, Some("Connection lost. Reopen this checkout after reconnecting.".to_owned())),
                }
            }
            Step::Anew | Step::Done => (false, None),
            Step::Close => (true, None),
            Step::Said(why) => (false, Some(why.to_owned())),
        };
        self.follow(focus, window, cx);
        done
    }

    /// The field is set up afresh for what is asked now, and has the keys where it is typed in; else Settings has
    /// them, and with them the masked value.
    fn follow(&mut self, focus: &FocusHandle, window: &mut Window, cx: &mut App) {
        let asks = self.model.asks();
        if asks == self.asks {
            return;
        }
        self.asks = asks;
        let placeholder = if asks == Some(Asks::File) { ".env" } else { "" };
        self.field.update(cx, |field, cx| {
            field.set_value("", window, cx);
            field.set_placeholder(placeholder, window, cx);
        });
        let to = match asks {
            Some(Asks::Path | Asks::Name | Asks::File) => self.field.focus_handle(cx),
            _ => focus.clone(),
        };
        window.focus(&to, cx);
    }

    /// A key while the page shows. Says whether it took it, whether the page closes, and what to say; `None` leaves it
    /// to Settings, which moves among the rows and chooses one.
    pub fn key(
        &mut self,
        keystroke: &Keystroke,
        cursor: &mut Option<Act>,
        focus: &FocusHandle,
        window: &mut Window,
        cx: &mut Context<Settings>,
    ) -> Option<(bool, bool, Option<String>)> {
        let Some(press) = keys::typed(keystroke, false) else { return Some((true, false, None)) };
        let edit = match self.asks {
            Some(Asks::Path | Asks::Name | Asks::File) => {
                if press.matches("enter") {
                    self.model.set_typed(&self.field.read(cx).value());
                    Edit::Submit
                } else if press.matches("escape") {
                    Edit::Back
                } else {
                    // The field types it.
                    return Some((false, false, None));
                }
            }
            Some(Asks::Value) => {
                if press.matches("ctrl+v") {
                    if let Some(text) = cx.read_from_clipboard().and_then(|clipboard| clipboard.text()) {
                        self.model.paste(&text);
                    }
                    return Some((true, false, None));
                }
                match self.model.key(&press, false, None) {
                    Some(edit) => edit,
                    None => return Some((true, false, None)),
                }
            }
            None => self.model.key(&press, false, edit_of(*cursor))?,
        };
        let (closed, said) = self.step(edit, cursor, focus, window, cx);
        Some((true, closed, said))
    }

    /// What is typed goes where a link the page needs dropped. Says whether it did.
    pub fn lost(&mut self, cx: &App) -> bool {
        let (_, up) = reach(self.model.target(), cx);
        self.model.lost(up)
    }

    /// The daemon's answer, where it is this page's. Says what to say of it.
    pub fn answered(&mut self, ticket: Ticket, outcome: &Outcome) -> Option<Option<String>> {
        if !self.model.waiting_for(ticket) {
            return None;
        }
        let response: Option<&Response> = match outcome {
            Outcome::Response(response) => Some(response),
            _ => None,
        };
        Some(self.model.heard(response, &DesktopFit))
    }

    /// What is asked to be typed, in place of the rows, while it is.
    pub fn body(&self, cx: &mut Context<Settings>) -> Option<AnyElement> {
        let rows = self.model.asking()?;
        let colors = Look::global(cx).colors;
        let drawn: Vec<AnyElement> = rows
            .into_iter()
            .map(|row| match row {
                InputRow::Heading(heading) => dialog::heading(one_line(&heading)).into_any_element(),
                InputRow::Named(named) => dialog::note(one_line(&named), cx).truncate().into_any_element(),
                InputRow::Help(help) => dialog::note(help, cx).into_any_element(),
                InputRow::Field { .. } => div()
                    .mx(MARGIN)
                    .my(UNIT)
                    .px(UNIT * 2.)
                    .py(UNIT)
                    .border(HAIRLINE)
                    .border_color(colors.accent)
                    .child(Input::new(&self.field).appearance(false))
                    .into_any_element(),
                InputRow::Value(value) => div()
                    .mx(MARGIN)
                    .my(UNIT)
                    .px(UNIT * 2.)
                    .py(UNIT)
                    .border(HAIRLINE)
                    .border_color(colors.accent)
                    .flex()
                    .gap(UNIT * 4.)
                    .line_height(LINE)
                    .child(div().flex_none().text_color(colors.muted).child("Value"))
                    .child(div().min_w_0().truncate().child(format!("{}▏", value.masked(64))))
                    .into_any_element(),
                InputRow::Gap => div().h(UNIT * 2.).into_any_element(),
            })
            .collect();
        Some(div().pb(UNIT * 2.).flex().flex_col().children(drawn).into_any_element())
    }
}
