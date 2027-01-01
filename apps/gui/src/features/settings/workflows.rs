//! A project's workflows, shown in Settings in place of the projects page as the terminal shows them. What the page
//! holds and what each row does are the client library's ([`lithium_client::settings::workflows`]); this draws it,
//! takes the keys, and sends.

use super::environment::field_rows;
use super::{Act, DesktopFit, Line, Settings};
use crate::daemons::Daemons;
use crate::feature::{Ask, Confirmation};
use crate::keys::{self, Hint};
use crate::look::{Look, MARGIN, SMALL_CODE, SMALL_LINE, UNIT};
use gpui::{
    AnyElement, App, AppContext, Context, Entity, FocusHandle, Focusable, IntoElement, Keystroke, ParentElement,
    Styled, Window, div,
};
use gpui_component::input::InputState;
use lithium_client::client::{Outcome, Ticket};
use lithium_client::machine::ProjectAt;
use lithium_client::settings::projects::ProjectHeld;
use lithium_client::settings::workflows::{Step, WorkflowRow, Workflows};

pub struct Page {
    model: Workflows<Ticket>,
    /// Where a path is typed.
    field: Entity<InputState>,
    /// Whether the field was set up for what is asked now.
    typing: bool,
    /// What the confirmation shown asks.
    confirming: Option<WorkflowRow>,
}

/// The row under the cursor, where it is one of the page's.
fn row_of(cursor: Option<Act>) -> Option<WorkflowRow> {
    match cursor {
        Some(Act::Workflow(row)) => Some(row),
        _ => None,
    }
}

impl Page {
    pub fn new(at: ProjectAt, window: &mut Window, cx: &mut App) -> Self {
        let field = cx.new(|cx| InputState::new(window, cx));
        Self { model: Workflows::new(at), field, typing: false, confirming: None }
    }

    pub fn project(&self) -> ProjectAt {
        self.model.project()
    }

    /// It goes: the daemon's answer is no longer heard.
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
        if self.model.reading().is_some() { Vec::new() } else { self.model.lines(held, &DesktopFit) }
    }

    pub fn hints(&self, cursor: Option<Act>) -> Vec<Hint> {
        self.model.hints(row_of(cursor))
    }

    pub fn reading(&self) -> bool {
        self.model.reading().is_some()
    }

    pub fn typing(&self) -> bool {
        self.typing
    }

    pub fn field_focus(&self, cx: &App) -> Option<FocusHandle> {
        self.typing.then(|| self.field.focus_handle(cx))
    }

    /// Does what the row says, moving the cursor where it lands. Says whether the page closes, and what to say.
    pub fn step(
        &mut self,
        row: WorkflowRow,
        held: &[ProjectHeld],
        cursor: &mut Option<Act>,
        cx: &mut Context<Settings>,
    ) -> (bool, Option<String>) {
        if let Some(goes_on) = row.confirmation()
            && self.confirming.take() != Some(row)
        {
            if let Some(asked) = self.model.question(row, held, &DesktopFit) {
                self.confirming = Some(row);
                cx.emit(Ask::Confirm(Confirmation::new(asked.question, asked.says, ["Cancel", goes_on])));
            }
            return (false, None);
        }
        let mut at = row_of(*cursor);
        let step = self.model.step(row, &mut at);
        *cursor = at.map(Act::Workflow);
        match step {
            Step::Send(ask) => match Daemons::global(cx).client() {
                Some(client) => {
                    self.model.sent(client.project_workflows(self.model.project(), ask));
                    (false, None)
                }
                None => (false, Some("Connection lost. Open this page again after reconnecting.".to_owned())),
            },
            Step::Anew | Step::Done => (false, None),
            Step::Close => (true, None),
            Step::Said(why) => (false, Some(why)),
        }
    }

    pub fn forget_asked(&mut self) {
        self.confirming = None;
    }

    pub fn confirming(&self) -> Option<WorkflowRow> {
        self.confirming
    }

    /// The field is set up afresh as a path is asked for, and has the keys until it no longer is.
    pub fn follow(&mut self, focus: &FocusHandle, window: &mut Window, cx: &mut App) {
        if self.model.typing() == self.typing {
            return;
        }
        self.typing = self.model.typing();
        if !self.typing {
            return window.focus(focus, cx);
        }
        let typed = self.model.typed().to_owned();
        self.field.update(cx, |field, cx| field.set_value(typed, window, cx));
        window.focus(&self.field.focus_handle(cx), cx);
    }

    /// What a key does: nothing but be taken, or the row to do. `None` leaves it to Settings, or to the field.
    pub fn key(&mut self, keystroke: &Keystroke, cx: &App) -> Option<Option<WorkflowRow>> {
        let press = keys::typed(keystroke, false)?;
        if self.typing {
            self.model.set_typed(&self.field.read(cx).value());
            return match () {
                () if press.matches("enter") => Some(Some(WorkflowRow::Submit)),
                () if press.matches("escape") => Some(Some(WorkflowRow::Back)),
                () => None,
            };
        }
        match self.model.key(&press, false) {
            Some(row) => Some(Some(row)),
            None => self.reading().then_some(None),
        }
    }

    /// The daemon's answer, where it is this page's. Says what to say of it.
    pub fn answered(&mut self, ticket: Ticket, outcome: &Outcome, cursor: &mut Option<Act>) -> Option<Option<String>> {
        if !self.model.waiting_for(ticket) {
            return None;
        }
        let response = match outcome {
            Outcome::Response(response) => Some(response),
            _ => None,
        };
        let mut at = row_of(*cursor);
        let said = self.model.heard(response, &DesktopFit, &mut at);
        *cursor = at.map(Act::Workflow);
        Some(said)
    }

    /// The path asked for, or the script being read, in place of the rows.
    pub fn body(&self, cx: &mut Context<Settings>) -> Option<AnyElement> {
        if let Some(script) = self.model.reading() {
            let mono = Look::global(cx).mono.clone();
            let script = div().font_family(mono).text_size(SMALL_CODE).line_height(SMALL_LINE).child(script);
            return Some(script.px(MARGIN).py(UNIT * 2.).into_any_element());
        }
        Some(field_rows(self.model.asking()?, &self.field, cx))
    }
}
