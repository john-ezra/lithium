//! A new thread's project picker, as T3 Code's headline drops one down from the project it names.

use crate::click::{Clicks, PointerAction, RowClick};
use crate::dialog;
use crate::dialogs::{Dialog, DialogOutcome, DialogSurroundings};
use crate::feature::{Ask, Context, Feature, Model};
use crate::fit::{columns, cut_end, one_line};
use crate::frame::Room;
use crate::keys_line::KeysLine;
use crate::list::PickableProject;
use crate::theme::Themed;
use crate::window::Window;
use lithium_client::keys::{Command, DialogKind, Hint};
use lithium_client::project_picker::{self, Chosen, Key, NONE_FOUND, Row};
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;

pub struct ProjectPicker {
    pub view: View,
    title: Text,
    input: Input,
    rows: View,
    keys: Text,
    pub named: KeysLine,
    picking: project_picker::ProjectPicker,
    window: Window<Row>,
    room: Room,
}

impl ProjectPicker {
    pub fn new(app: &App, room: &Room, named: KeysLine, clicks: &Clicks) -> Self {
        let title = Text::new(app, "").wrap(WrapMode::None);
        let input = Input::new(app).placeholder(project_picker::ASKS).grow(1.0);
        let typing = View::new(app).row().padding_x(1).child(&input);
        let rows = View::new(app).column().overflow(Overflow::Hidden);
        let keys = Text::new(app, "").wrap(WrapMode::None);
        let body = View::new(app).column().child(&typing).child(&rows);
        let view = dialog::content(app, &title, None, &body, &keys);
        named.clicked_in(&keys);
        let window = Window::over(clicks, &view);
        Self { view, title, input, rows, keys, named, picking: Default::default(), window, room: room.clone() }
    }

    pub fn show(&mut self) {
        self.picking.afresh();
        self.input.set_value("");
        self.window.to_first();
        self.view.visible(true);
        self.input.focus();
    }

    pub fn on_typed(&self, mut typed: impl FnMut(&mut Cx<'_>) + 'static) {
        self.input.on_change(move |cx, _| typed(cx));
    }

    pub fn typed(&mut self) {
        self.picking.afresh();
        self.window.to_first();
    }

    pub fn key(&mut self, key: &KeyEvent, offered: &[PickableProject], back: bool) -> Option<Option<Chosen>> {
        let rows = project_picker::rows(&self.input.value(), offered);
        let keys = [("escape", Key::Escape), ("up", Key::Up), ("down", Key::Down), ("enter", Key::Enter)];
        let taken = keys.into_iter().find_map(|(named, taken)| key.matches(named).then_some(taken));
        let taken = if back { Some(Key::Escape) } else { taken };
        Some(self.picking.key(taken?, &rows))
    }

    pub fn draw(&mut self, app: &App, offered: &[PickableProject]) {
        let theme = app.theme();
        dialog::apply_theme(app, &self.title, None, &self.keys);
        self.input.in_theme(&theme);
        let (width, height) = self.room.size();
        let inside = usize::from(width).saturating_sub(2);
        self.title.set_text(cut_end(app, project_picker::TITLE, inside));
        self.keys.set_text(self.named.row(app, project_picker::KEYS.to_vec(), usize::from(width)));
        let rows = project_picker::rows(&self.input.value(), offered);
        let at = self.picking.at(&rows);
        self.rows.clear();
        // A blank row apart from the row typed in.
        self.rows.add(&View::new(app).height(1));
        if rows.is_empty() {
            let said = Text::new(app, cut_end(app, NONE_FOUND, inside)).fg(theme.muted).padding_x(1);
            self.rows.add(&said.wrap(WrapMode::None));
            return;
        }
        // The row typed in, the blank row apart from it, and the keys.
        let room = usize::from(height).saturating_sub(2 + self.named.rows());
        let shown = self.window.show(rows.len(), room, at.map(|at| (rows[at], at..at + 1)));
        for row in &rows[shown] {
            let on_cursor = Some(*row) == at.map(|at| rows[at]);
            let view = View::new(app).row().justify(Justify::SpaceBetween).padding_x(1).overflow(Overflow::Hidden);
            if on_cursor {
                view.bg(theme.highlight_bg);
            }
            let mark = if on_cursor { "› " } else { "  " };
            let Some((name, on)) = project_picker::named(*row, offered) else { continue };
            let (name, badge) = (one_line(app, &name), cut_end(app, &one_line(app, &on), inside / 2));
            let beside = if badge.is_empty() { 0 } else { columns(app, &badge) + 2 };
            let name = cut_end(app, &name, inside.saturating_sub(columns(app, mark) + beside));
            view.add(&Text::new(app, format!("{mark}{name}")).wrap(WrapMode::None));
            if !badge.is_empty() {
                view.add(&Text::new(app, badge).fg(theme.muted).shrink(0.0).wrap(WrapMode::None));
            }
            self.window.row(&view, *row);
            self.rows.add(&view);
        }
    }
}

fn offered(around: &dyn DialogSurroundings) -> Vec<PickableProject> {
    let current = around.here().2.or_else(|| around.new_project());
    around.list().pickable(around.on(), current)
}

impl Dialog for ProjectPicker {
    fn view(&self) -> &View {
        &self.view
    }

    fn keys(&self) -> (&'static str, Vec<Hint>) {
        ("Here, among the projects", self.named.all())
    }

    fn opened_by(&self) -> Option<Command> {
        Some(Command::Project)
    }

    fn about_the_thread(&self) -> bool {
        true
    }

    fn shown(&mut self, _: &App, _: &mut dyn DialogSurroundings) {
        self.show();
    }

    fn key(&mut self, _: &App, key: &KeyEvent, back: bool, around: &mut dyn DialogSurroundings) -> DialogOutcome {
        let Some(chose) = ProjectPicker::key(self, key, &offered(around), back) else { return DialogOutcome::Passed };
        match chose {
            None => DialogOutcome::Took,
            Some(Chosen::Back) => DialogOutcome::Close,
            Some(Chosen::Project(project)) => {
                around.close();
                if around.model().shown().is_some() {
                    if let Some(key) = around.list().key_of(project) {
                        around.queue(Ask::ResumeProject(key));
                    }
                } else if let Some(found) = around.model().project(project) {
                    around.queue(Ask::MoveNew { machine: project.machine, folder: found.folder });
                }
                DialogOutcome::Took
            }
            Some(Chosen::Add) => DialogOutcome::Run(Command::AddProject),
        }
    }

    fn point(&mut self, _: &App, row: RowClick) -> Option<PointerAction> {
        self.picking.point(self.window.pointed(row)?);
        Some(PointerAction::enter())
    }

    fn draw(&mut self, app: &App, around: &dyn DialogSurroundings) {
        ProjectPicker::draw(self, app, &offered(around));
    }
}

impl Feature for ProjectPicker {
    fn available(&self, _: &App, _: Command, model: &Model) -> bool {
        !model.unsent().starting()
    }

    /// With no project to choose, the headline adds one, as T3 Code's does.
    fn run(&mut self, _: &App, _: Command, cx: &mut dyn Context) {
        match cx.model().any_project() {
            true => cx.cover(DialogKind::Projects),
            false => cx.queue(Ask::Run(Command::AddProject)),
        }
    }
}
