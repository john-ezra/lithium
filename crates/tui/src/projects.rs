//! A new thread's project picker, as T3 Code's headline drops one down from the project it names.

use crate::click::{Clicks, PointerAction, RowClick};
use crate::dialog;
use crate::dialogs::{Dialog, DialogKind, DialogOutcome, DialogSurroundings};
use crate::feature::{Ask, Context, Feature, Model};
use crate::fit::{columns, cut_end, one_line};
use crate::frame::Room;
use crate::keys::{Command, Hint};
use crate::keys_line::KeysLine;
use crate::list::PickableProject;
use crate::theme::Themed;
use crate::window::Window;
use lithium_client::group::GroupKey;
use lithium_client::machine::ProjectAt;
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;

const ASKS: &str = "Search projects...";

/// T3 Code's picker leaves out the folder of threads without a project.
fn choosable(project: &PickableProject) -> bool {
    project.key != GroupKey::NoProject
}

const KEYS: &[Hint] =
    &[Hint::own("enter", "choose"), Hint::own("esc", "back"), Hint::own("↑↓", "move"), Hint::own("ctrl+c", "quit")];

#[derive(Debug, PartialEq, Eq)]
pub enum ProjectChoice {
    Back,
    Project(ProjectAt),
    Add,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Row {
    Project(ProjectAt),
    Add,
}

pub struct ProjectPicker {
    pub view: View,
    title: Text,
    input: Input,
    rows: View,
    keys: Text,
    pub named: KeysLine,
    cursor: Option<Row>,
    window: Window<Row>,
    room: Room,
}

impl ProjectPicker {
    pub fn new(app: &App, room: &Room, named: KeysLine, clicks: &Clicks) -> Self {
        let title = Text::new(app, "").wrap(WrapMode::None);
        let input = Input::new(app).placeholder(ASKS).grow(1.0);
        let typing = View::new(app).row().padding_x(1).child(&input);
        let rows = View::new(app).column().overflow(Overflow::Hidden);
        let keys = Text::new(app, "").wrap(WrapMode::None);
        let body = View::new(app).column().child(&typing).child(&rows);
        let view = dialog::content(app, &title, None, &body, &keys);
        named.clicked_in(&keys);
        let window = Window::over(clicks, &view);
        Self { view, title, input, rows, keys, named, cursor: None, window, room: room.clone() }
    }

    pub fn show(&mut self) {
        self.cursor = None;
        self.input.set_value("");
        self.window.to_first();
        self.view.visible(true);
        self.input.focus();
    }

    pub fn on_typed(&self, mut typed: impl FnMut(&mut Cx<'_>) + 'static) {
        self.input.on_change(move |cx, _| typed(cx));
    }

    pub fn typed(&mut self) {
        self.cursor = None;
        self.window.to_first();
    }

    pub fn key(&mut self, key: &KeyEvent, offered: &[PickableProject], back: bool) -> Option<Option<ProjectChoice>> {
        let rows = self.rows_of(offered);
        let at = self.at(&rows);
        let chose = match () {
            () if key.matches("escape") || back => Some(ProjectChoice::Back),
            () if key.matches("up") => {
                self.cursor = at.map_or(rows.first(), |at| rows.get(at.saturating_sub(1))).copied();
                None
            }
            () if key.matches("down") => {
                self.cursor = rows.get(at.map_or(0, |at| (at + 1).min(rows.len().saturating_sub(1)))).copied();
                None
            }
            () if key.matches("enter") => at.map(|at| match rows[at] {
                Row::Project(project) => ProjectChoice::Project(project),
                Row::Add => ProjectChoice::Add,
            }),
            () => return None,
        };
        Some(chose)
    }

    /// T3 Code's picker offers adding a project only while nothing is typed.
    fn rows_of(&self, offered: &[PickableProject]) -> Vec<Row> {
        let query = self.input.value().trim().to_lowercase();
        let found = offered.iter().filter(|project| choosable(project));
        let found = found.filter(|project| project.title.to_lowercase().contains(&query));
        let mut rows: Vec<Row> = found.map(|project| Row::Project(project.at)).collect();
        if query.is_empty() {
            rows.push(Row::Add);
        }
        rows
    }

    fn at(&self, rows: &[Row]) -> Option<usize> {
        let on = self.cursor.and_then(|cursor| rows.iter().position(|row| *row == cursor));
        on.or((!rows.is_empty()).then_some(0))
    }

    pub fn draw(&mut self, app: &App, offered: &[PickableProject]) {
        let theme = app.theme();
        dialog::apply_theme(app, &self.title, None, &self.keys);
        self.input.in_theme(&theme);
        let (width, height) = self.room.size();
        let inside = usize::from(width).saturating_sub(2);
        self.title.set_text(cut_end(app, "Project", inside));
        self.keys.set_text(self.named.row(app, KEYS.to_vec(), usize::from(width)));
        let rows = self.rows_of(offered);
        let at = self.at(&rows);
        self.cursor = at.map(|at| rows[at]);
        self.rows.clear();
        // A blank row apart from the row typed in.
        self.rows.add(&View::new(app).height(1));
        if rows.is_empty() {
            let said = Text::new(app, cut_end(app, "No matching projects.", inside)).fg(theme.muted).padding_x(1);
            self.rows.add(&said.wrap(WrapMode::None));
            return;
        }
        // The row typed in, the blank row apart from it, and the keys.
        let room = usize::from(height).saturating_sub(2 + self.named.rows());
        let shown = self.window.show(rows.len(), room, at.map(|at| (rows[at], at..at + 1)));
        for row in &rows[shown] {
            let on_cursor = Some(*row) == self.cursor;
            let view = View::new(app).row().justify(Justify::SpaceBetween).padding_x(1).overflow(Overflow::Hidden);
            if on_cursor {
                view.bg(theme.highlight_bg);
            }
            let mark = if on_cursor { "› " } else { "  " };
            let (name, badge) = match row {
                Row::Project(at) => match offered.iter().find(|project| project.at == *at) {
                    Some(project) => {
                        (one_line(app, &project.title), cut_end(app, &one_line(app, &project.on), inside / 2))
                    }
                    None => continue,
                },
                Row::Add => ("Add project".to_owned(), String::new()),
            };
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

    fn hide(&mut self) {
        self.view.visible(false);
    }

    fn key(&mut self, _: &App, key: &KeyEvent, back: bool, around: &mut dyn DialogSurroundings) -> DialogOutcome {
        let offered = around.list().pickable(around.on(), around.new_project());
        let Some(chose) = ProjectPicker::key(self, key, &offered, back) else { return DialogOutcome::Passed };
        match chose {
            None => DialogOutcome::Took,
            Some(ProjectChoice::Back) => DialogOutcome::Close,
            Some(ProjectChoice::Project(project)) => {
                around.close();
                if let Some(found) = around.model().project(project) {
                    around.queue(Ask::MoveNew { machine: project.machine, folder: found.folder });
                }
                DialogOutcome::Took
            }
            Some(ProjectChoice::Add) => DialogOutcome::Run(Command::AddProject),
        }
    }

    fn point(&mut self, _: &App, row: RowClick) -> Option<PointerAction> {
        self.cursor = Some(self.window.pointed(row)?);
        Some(PointerAction::enter())
    }

    fn draw(&mut self, app: &App, around: &dyn DialogSurroundings) {
        let offered = around.list().pickable(around.on(), around.new_project());
        ProjectPicker::draw(self, app, &offered);
    }

    fn feature(&self) -> Option<&dyn Feature> {
        Some(self)
    }

    fn feature_mut(&mut self) -> Option<&mut dyn Feature> {
        Some(self)
    }
}

impl Feature for ProjectPicker {
    fn available(&self, _: &App, _: Command, model: &Model) -> bool {
        model.shown().is_none() && !model.unsent().starting()
    }

    /// With no project to choose, the headline adds one, as T3 Code's does.
    fn run(&mut self, _: &App, _: Command, cx: &mut dyn Context) {
        match cx.model().any_project() {
            true => cx.cover(DialogKind::Projects),
            false => cx.queue(Ask::Run(Command::AddProject)),
        }
    }
}
