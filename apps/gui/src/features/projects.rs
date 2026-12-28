//! The project picker for a conversation or a new thread. The client library decides what each choice does.

use super::chooser::Page;
use crate::choices::{self, Line};
use crate::daemons::Daemons;
use crate::dialog;
use crate::feature::{Ask, Feature, Heard, KeyState, Opening, Place, View};
use crate::keys::{Command, DialogKind, Hint, Owner};
use crate::listing::Listed;
use crate::look::one_line;
use crate::parts::Icon;
use gpui::{
    App, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, Keystroke, ParentElement,
    Render, ScrollHandle, Subscription, Window,
};
use gpui_component::input::{InputEvent, InputState};
use lithium_client::client::{Notice, Part};
use lithium_client::group::PickableProject;
use lithium_client::project_picker::{self, ASKS, Chosen, Key, NONE_FOUND, ProjectPicker, Row, TITLE};

pub struct Projects {
    input: Entity<InputState>,
    picking: ProjectPicker,
    scroll: ScrollHandle,
    _typed: Subscription,
}

fn offered_now(cx: &App) -> Vec<PickableProject> {
    let read = Listed::of(cx);
    read.pickable_from(read.current_group(cx))
}

impl Projects {
    fn rows(&self, offered: &[PickableProject], cx: &App) -> Vec<Row> {
        project_picker::rows(&self.input.read(cx).value(), offered)
    }

    fn take(&mut self, key: Key, cx: &mut Context<Self>) {
        let typed = self.input.read(cx).value();
        match self.picking.key(key, &typed, &offered_now(cx), &Page::of(None, cx)) {
            None => {}
            Some(Chosen::Back) => cx.emit(Ask::Close),
            Some(Chosen::Resume { at, .. }) => {
                cx.emit(Ask::Close);
                cx.emit(Ask::Enter(at));
            }
            Some(Chosen::MoveNew { machine, folder }) => {
                cx.emit(Ask::Close);
                cx.emit(Ask::MoveNew { machine, folder });
            }
            Some(Chosen::Add) => cx.emit(Ask::Run(Command::AddProject)),
        }
        cx.notify();
    }
}

impl EventEmitter<Ask> for Projects {}

impl View for Projects {
    const OWNERS: &[Owner] = &[Owner::Dialog(DialogKind::Projects)];

    fn available(&self, _command: Command, cx: &App) -> bool {
        project_picker::available(&Page::of(None, cx))
    }

    fn run(&mut self, _command: Command, _window: &mut Window, cx: &mut Context<Self>) {
        match Daemons::global(cx).snapshot().any_project() {
            true => cx.emit(Ask::PutUp(Opening::Plain(DialogKind::Projects))),
            false => cx.emit(Ask::Run(Command::AddProject)),
        }
    }

    fn key(&mut self, keystroke: &Keystroke, _window: &mut Window, cx: &mut Context<Self>) -> bool {
        if keystroke.modifiers.modified() {
            return false;
        }
        let key = match keystroke.key.as_str() {
            "escape" => Key::Escape,
            "up" => Key::Up,
            "down" => Key::Down,
            "enter" => Key::Enter,
            _ => return false,
        };
        self.take(key, cx);
        true
    }

    fn hints(&self, _cx: &App) -> Vec<Hint> {
        project_picker::KEYS.to_vec()
    }

    /// Its key puts it away again.
    fn key_state(&self, _cx: &App) -> KeyState {
        KeyState { opened_by: Some(Command::Project), ..KeyState::default() }
    }

    fn focus(&self, cx: &App) -> Option<FocusHandle> {
        Some(self.input.focus_handle(cx))
    }

    /// Drawn again as the projects are listed anew.
    fn heard(&mut self, heard: Heard, _window: &mut Window, cx: &mut Context<Self>) {
        if let Heard::Notice(Notice::Changed(Part::List | Part::Machines | Part::NewThread)) = heard {
            cx.notify();
        }
    }

    fn opened(&mut self, _opening: &Opening, window: &mut Window, cx: &mut Context<Self>) {
        self.picking.afresh();
        self.input.update(cx, |input, cx| input.set_value("", window, cx));
        self.scroll = ScrollHandle::new();
        cx.notify();
    }
}

impl Feature for Projects {
    const PLACE: Place = Place::Dialog;

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(ASKS));
        let typed = cx.subscribe(&input, |projects: &mut Self, _, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                projects.picking.afresh();
                cx.notify();
            }
        });
        Self { input, picking: ProjectPicker::default(), scroll: ScrollHandle::new(), _typed: typed }
    }
}

impl Render for Projects {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let offered = offered_now(cx);
        let rows = self.rows(&offered, cx);
        let at = self.picking.at(&rows);
        let mut lines: Vec<Line> = rows
            .iter()
            .enumerate()
            .filter_map(|(number, row)| {
                let (name, on) = project_picker::named(*row, &offered)?;
                let beside = Some(one_line(&on)).filter(|on| !on.is_empty());
                let on_cursor = Some(number) == at;
                Some(Line::Choice {
                    name: one_line(&name),
                    description: String::new(),
                    beside,
                    chosen: false,
                    on_cursor,
                })
            })
            .collect();
        if lines.is_empty() {
            lines.push(Line::Said(NONE_FOUND.to_owned()));
        }
        let clicked = |projects: &mut Self, number: usize, _: &mut Window, cx: &mut Context<Self>| {
            let offered = offered_now(cx);
            let Some(row) = projects.rows(&offered, cx).into_iter().nth(number) else { return };
            projects.picking.point(row);
            projects.take(Key::Enter, cx);
        };
        let field = dialog::field(Icon::Search, &self.input, cx);
        let rows = choices::rows(lines, &self.scroll, true, clicked, cx);
        dialog::frame(TITLE, None::<&str>, cx).child(field).child(rows)
    }
}
