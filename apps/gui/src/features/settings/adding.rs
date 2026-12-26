//! Adding a project to another machine, as the client library's page has it ([`lithium_client::settings::adding`]),
//! shown in Settings in place of the projects page. The folder is typed in a text field. The page outlives Settings
//! while the machine works.

use super::environment::field_rows;
use super::{Act, DesktopFit, Line, Settings};
use crate::daemons::Daemons;
use crate::feature::{Ask, SaidIn, Word};
use crate::keys::{self, Hint};
use crate::shown::Showing;
use gpui::{AnyElement, App, AppContext, Context, Entity, FocusHandle, Focusable, Keystroke, Window};
use gpui_component::input::InputState;
use lithium_client::client::{Outcome, Ticket};
use lithium_client::data::EnvironmentAction;
use lithium_client::machine::{FolderAt, ProjectAt};
use lithium_client::response::Response;
use lithium_client::settings::adding::{Add, Kept, Step};
use lithium_client::settings::projects::{ProjectHeld, ProjectRow};

const UNREACHED: &str = "Cannot reach this machine.";

#[derive(Default)]
pub struct Page {
    kept: Kept<Ticket>,
    /// Where the folder is typed, once it has been.
    field: Option<Entity<InputState>>,
}

/// The row under the cursor, where it is one of the page's.
fn add_of(cursor: Option<Act>) -> Option<Add> {
    match cursor {
        Some(Act::Adding(add)) => Some(add),
        _ => None,
    }
}

impl Page {
    pub fn shows(&self) -> bool {
        self.kept.page().is_some()
    }

    fn typing(&self) -> bool {
        self.kept.page().is_some_and(|page| page.typing())
    }

    pub fn has_input(&self) -> bool {
        self.typing()
    }

    /// Keeps the project's row while it is being added, as [`Kept::follow`] does.
    pub fn follow(&self, held: &mut [ProjectHeld]) {
        self.kept.follow(held);
    }

    pub fn title(&self) -> Option<String> {
        Some(self.kept.page()?.title())
    }

    pub fn lines(&self) -> Option<Vec<Line>> {
        Some(self.kept.page()?.lines(&DesktopFit))
    }

    pub fn hints(&self, cursor: Option<Act>) -> Option<Vec<Hint>> {
        Some(self.kept.page()?.hints(add_of(cursor)))
    }

    pub fn field_focus(&self, cx: &App) -> Option<FocusHandle> {
        self.field.as_ref().filter(|_| self.typing()).map(|field| field.focus_handle(cx))
    }

    /// Opens the page of the project, or says why it cannot.
    pub fn open(
        &mut self,
        project: ProjectAt,
        held: &[ProjectHeld],
        cursor: &mut Option<Act>,
        focus: &FocusHandle,
        window: &mut Window,
        cx: &mut Context<Settings>,
    ) -> Option<String> {
        if let Err(why) = self.kept.open(project, held) {
            return Some(why);
        }
        *cursor = None;
        self.step(Add::Open(project), cursor, focus, window, cx)
    }

    /// Does what the row or the key says, moving the cursor where it lands. Says what to say.
    pub fn step(
        &mut self,
        add: Add,
        cursor: &mut Option<Act>,
        focus: &FocusHandle,
        window: &mut Window,
        cx: &mut Context<Settings>,
    ) -> Option<String> {
        let was_typing = self.typing();
        let page = self.kept.page_mut()?;
        let mut at = add_of(*cursor);
        let before = at;
        let step = page.step(add, &mut at);
        if at != before {
            *cursor = at.map(Act::Adding);
        }
        let client = Daemons::global(cx).client();
        let said = match (step, client) {
            (Step::Inspect(from), Some(client)) => {
                let machine = Daemons::global(cx).snapshot().roster().paired_name(from.machine);
                page.sent(client.project_environment(machine, from.id, EnvironmentAction::Inspect));
                None
            }
            (Step::Send(machine, asked), Some(client)) => {
                page.sent(client.add_checkout(machine, *asked));
                None
            }
            (Step::Stop(machine, folder), Some(client)) => {
                client.stop_checkout(machine, folder);
                None
            }
            (Step::Inspect(_) | Step::Send(..) | Step::Stop(..), None) => Some(UNREACHED.to_owned()),
            (Step::Start(at), _) => {
                cx.emit(Ask::Close);
                let shows_new = Showing::global(cx).page().thread().is_none();
                let moves = shows_new && Daemons::global(cx).snapshot().new_thread().run_on.contains(&at);
                let FolderAt { machine, folder } = at;
                cx.emit(match moves {
                    true => Ask::MoveNew { machine, folder },
                    false => Ask::New { machine, folder, text: None },
                });
                None
            }
            (Step::Close, _) => {
                self.close(cursor, cx);
                None
            }
            (Step::Said(why), _) => Some(why.to_owned()),
            (Step::Anew | Step::Done, _) => None,
        };
        match (was_typing, self.typing()) {
            (false, true) => self.type_folder(window, cx),
            (true, false) => window.focus(focus, cx),
            _ => {}
        }
        said
    }

    /// The field takes the keys, holding the folder as it stands.
    fn type_folder(&mut self, window: &mut Window, cx: &mut Context<Settings>) {
        let folder = self.kept.page().map(|page| page.folder().to_owned()).unwrap_or_default();
        let field = self.field.get_or_insert_with(|| cx.new(|cx| InputState::new(window, cx)));
        field.update(cx, |field, cx| field.set_value(folder, window, cx));
        window.focus(&field.focus_handle(cx), cx);
    }

    pub fn close(&mut self, cursor: &mut Option<Act>, cx: &App) {
        let Some((from, unheard)) = self.kept.close() else { return };
        *cursor = Some(Act::Project(ProjectRow::Add(from)));
        if let Some(ticket) = unheard
            && let Some(client) = Daemons::global(cx).client()
        {
            client.stop_hearing(ticket);
        }
    }

    /// A key while the page shows. Says whether it took it, and what to say; `None` leaves it to Settings, which moves
    /// among the rows and chooses one.
    pub fn key(
        &mut self,
        keystroke: &Keystroke,
        cursor: &mut Option<Act>,
        focus: &FocusHandle,
        window: &mut Window,
        cx: &mut Context<Settings>,
    ) -> Option<(bool, Option<String>)> {
        let typing = self.typing();
        let page = self.kept.page_mut()?;
        let Some(press) = keys::typed(keystroke, false) else { return Some((!typing, None)) };
        let add = if typing {
            match () {
                () if press.matches("enter") => {
                    if let Some(field) = &self.field {
                        page.set_typed(&field.read(cx).value());
                    }
                    Add::Submit
                }
                () if press.matches("escape") => Add::Back,
                // The field types it.
                () => return Some((false, None)),
            }
        } else {
            page.key(&press, false)?
        };
        Some((true, self.step(add, cursor, focus, window, cx)))
    }

    /// A daemon's answer. Says whether it was the page's, or that of the one kept.
    pub fn answered(
        &mut self,
        ticket: Ticket,
        outcome: &Outcome,
        cursor: &mut Option<Act>,
        cx: &mut Context<Settings>,
    ) -> bool {
        if !self.kept.waiting_for(ticket) {
            return false;
        }
        let response: Option<&Response> = match outcome {
            Outcome::Response(response) => Some(response),
            _ => None,
        };
        let mut at = add_of(*cursor);
        let before = at;
        let ended = self.kept.heard(response, &DesktopFit, &mut at);
        if at != before {
            *cursor = at.map(Act::Adding);
        }
        if let Some(said) = ended {
            cx.emit(Ask::Say(Word::Say(SaidIn::Settings, said)));
        }
        true
    }

    /// The folder being typed, in place of the rows, while it is.
    pub fn body(&self, cx: &mut Context<Settings>) -> Option<AnyElement> {
        let rows = self.kept.page()?.asking()?;
        Some(field_rows(rows, self.field.as_ref()?, cx))
    }
}
