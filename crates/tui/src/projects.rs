//! A new thread's project picker, as T3 Code's headline drops one down from the project it names.

use crate::click::{Clicks, PointerAction, RowClick};
use crate::dialog::{PickerKey, SearchPicker};
use crate::dialogs::{Dialog, DialogKind, DialogOutcome, DialogSurroundings};
use crate::feature::{Ask, Context, Feature, Model};
use crate::fit::{cut_end, one_line};
use crate::frame::Room;
use crate::keys::{Command, Hint};
use crate::keys_line::KeysLine;
use crate::list::PickableProject;
use lithium_client::group::GroupKey;
use lithium_client::machine::ProjectAt;
use opentui::input::KeyEvent;
use opentui::prelude::*;

const ASKS: &str = "Search projects...";

const KEYS: &[Hint] =
    &[Hint::own("enter", "choose"), Hint::own("esc", "back"), Hint::own("↑↓", "move"), Hint::own("ctrl+c", "quit")];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Row {
    Project(ProjectAt),
    Add,
}

pub struct ProjectPicker(SearchPicker<Row>);

impl ProjectPicker {
    pub fn new(app: &App, room: &Room, named: KeysLine, clicks: &Clicks) -> Self {
        Self(SearchPicker::new(app, room, named, clicks, ASKS))
    }

    pub fn on_typed(&self, typed: impl FnMut(&mut Cx<'_>) + 'static) {
        self.0.on_typed(typed);
    }

    pub fn typed(&mut self) {
        self.0.typed();
    }

    /// T3 Code's picker leaves out the folder of threads without a project, and offers adding one only while nothing is
    /// typed.
    fn rows_of(&self, offered: &[PickableProject]) -> Vec<Row> {
        let query = self.0.input.value().trim().to_lowercase();
        let found = offered
            .iter()
            .filter(|project| project.key != GroupKey::NoProject)
            .filter(|project| project.title.to_lowercase().contains(&query));
        let mut rows: Vec<Row> = found.map(|project| Row::Project(project.at)).collect();
        if query.is_empty() {
            rows.push(Row::Add);
        }
        rows
    }
}

impl Dialog for ProjectPicker {
    fn view(&self) -> &View {
        &self.0.view
    }

    fn keys(&self) -> (&'static str, Vec<Hint>) {
        ("Here, among the projects", self.0.named.all())
    }

    fn opened_by(&self) -> Option<Command> {
        Some(Command::Project)
    }

    fn about_the_thread(&self) -> bool {
        true
    }

    fn shown(&mut self, _: &App, _: &mut dyn DialogSurroundings) {
        self.0.show(None);
    }

    fn key(&mut self, _: &App, key: &KeyEvent, back: bool, around: &mut dyn DialogSurroundings) -> DialogOutcome {
        let offered = around.list().pickable(around.on(), around.new_project());
        let rows = self.rows_of(&offered);
        match self.0.navigate(key, &rows, back) {
            PickerKey::Passed => DialogOutcome::Passed,
            PickerKey::Back => DialogOutcome::Close,
            PickerKey::Moved => DialogOutcome::Took,
            PickerKey::Chose(Row::Project(project)) => {
                around.close();
                if let Some(found) = around.model().project(project) {
                    around.queue(Ask::MoveNew { machine: project.machine, folder: found.folder });
                }
                DialogOutcome::Took
            }
            PickerKey::Chose(Row::Add) => {
                around.close();
                around.queue(Ask::Run(Command::AddProject));
                DialogOutcome::Took
            }
        }
    }

    fn point(&mut self, _: &App, row: RowClick) -> Option<PointerAction> {
        self.0.point(row)
    }

    fn draw(&mut self, app: &App, around: &dyn DialogSurroundings) {
        let offered = around.list().pickable(around.on(), around.new_project());
        let rows = self.rows_of(&offered);
        let said = rows.is_empty().then(|| ("No matching projects.", app.theme().muted));
        self.0.draw(app, "Project", KEYS, &rows, said, |row, inside| match row {
            Row::Project(at) => offered
                .iter()
                .find(|project| project.at == *at)
                .map(|project| (one_line(app, &project.title), cut_end(app, &one_line(app, &project.on), inside / 2))),
            Row::Add => Some(("Add project".to_owned(), String::new())),
        });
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
