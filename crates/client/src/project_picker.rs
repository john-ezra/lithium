//! A new thread's project picker, as T3 Code's headline drops one down from the project it names: the projects a new
//! thread could start in, the one it is in first, filtered by what is typed, and, while nothing is typed, a row that
//! adds a project. What it lists, where its cursor goes and what a choice takes are written here once, and every app
//! draws it.

use crate::group::{GroupKey, PickableProject};
use crate::keys::Hint;
use crate::machine::ProjectAt;

pub const ASKS: &str = "Search projects...";
pub const TITLE: &str = "Project";
pub const NONE_FOUND: &str = "No matching projects.";
pub const ADD: &str = "Add project";
pub const KEYS: &[Hint] = &[Hint::own("enter", "choose"), Hint::own("esc", "back"), Hint::own("↑↓", "move")];

/// Whether the picker can open: on a new thread's page, while it is not starting.
pub fn available(shows_thread: bool, starting: bool) -> bool {
    !shows_thread && !starting
}

/// T3 Code's picker leaves out the folder of threads without a project.
fn choosable(project: &PickableProject) -> bool {
    project.key != GroupKey::NoProject
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    Project(ProjectAt),
    Add,
}

/// A key the picker takes, as the app reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Escape,
    Up,
    Down,
    Enter,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Chosen {
    Back,
    /// The new thread moves to the project.
    Project(ProjectAt),
    /// A project is added, as the projects column adds one.
    Add,
}

/// T3 Code's picker offers adding a project only while nothing is typed.
pub fn rows(typed: &str, offered: &[PickableProject]) -> Vec<Row> {
    let query = typed.trim().to_lowercase();
    let found = offered.iter().filter(|project| choosable(project));
    let found = found.filter(|project| project.title.to_lowercase().contains(&query));
    let mut rows: Vec<Row> = found.map(|project| Row::Project(project.at)).collect();
    if query.is_empty() {
        rows.push(Row::Add);
    }
    rows
}

/// What the row is called, and the machine it is on where that is said.
pub fn named(row: Row, offered: &[PickableProject]) -> Option<(String, String)> {
    match row {
        Row::Project(at) => offered.iter().find(|project| project.at == at).map(|p| (p.title.clone(), p.on.clone())),
        Row::Add => Some((ADD.to_owned(), String::new())),
    }
}

/// Where its cursor is, which is the first row until it moves.
#[derive(Default)]
pub struct ProjectPicker {
    cursor: Option<Row>,
}

impl ProjectPicker {
    /// As it opens, or as what is typed changes: the cursor goes back to the first row.
    pub fn afresh(&mut self) {
        self.cursor = None;
    }

    /// Of `rows`, the one under the cursor.
    pub fn at(&self, rows: &[Row]) -> Option<usize> {
        let on = self.cursor.and_then(|cursor| rows.iter().position(|row| *row == cursor));
        on.or((!rows.is_empty()).then_some(0))
    }

    /// The key, on `rows`; nothing where it only moved the cursor.
    pub fn key(&mut self, key: Key, rows: &[Row]) -> Option<Chosen> {
        let at = self.at(rows);
        match key {
            Key::Escape => return Some(Chosen::Back),
            Key::Up => self.cursor = at.map_or(rows.first(), |at| rows.get(at.saturating_sub(1))).copied(),
            Key::Down => {
                self.cursor = rows.get(at.map_or(0, |at| (at + 1).min(rows.len().saturating_sub(1)))).copied();
            }
            Key::Enter => {
                return at.map(|at| match rows[at] {
                    Row::Project(project) => Chosen::Project(project),
                    Row::Add => Chosen::Add,
                });
            }
        }
        None
    }

    /// The row clicked takes the cursor.
    pub fn point(&mut self, row: Row) {
        self.cursor = Some(row);
    }
}
