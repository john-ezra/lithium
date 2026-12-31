//! The project picker lists the current project first. Choosing a project moves an unstarted draft there or
//! resumes work there from an existing conversation.

use crate::chooser::Facts;
use crate::group::{GroupKey, PickableProject};
use crate::keys::Hint;
use crate::machine::{Machine, ProjectAt};

pub const ASKS: &str = "Search projects...";
pub const TITLE: &str = "Project";
pub const NONE_FOUND: &str = "No matching projects.";
pub const ADD: &str = "Add project";
/// What asking where a project's folder went is called.
pub const LOCATE: &str = "Locate project folder";
pub const KEYS: &[Hint] = &[Hint::own("enter", "choose"), Hint::own("esc", "back"), Hint::own("↑↓", "move")];

pub fn available(page: &impl Facts) -> bool {
    !page.starting()
}

fn choosable(project: &PickableProject) -> bool {
    project.key != GroupKey::NoProject
}

/// Whether there is a project to choose.
pub fn any(offered: &[PickableProject]) -> bool {
    offered.iter().any(choosable)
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
    Resume {
        key: GroupKey,
        at: ProjectAt,
    },
    MoveNew {
        machine: Machine,
        folder: String,
    },
    /// A project is added, as the projects column adds one.
    Add,
}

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

    /// Resolve the choice against the projects still offered when the user confirms it.
    pub fn key(&mut self, key: Key, typed: &str, offered: &[PickableProject], page: &impl Facts) -> Option<Chosen> {
        let rows = rows(typed, offered);
        let at = self.at(&rows);
        match key {
            Key::Escape => return Some(Chosen::Back),
            Key::Up => self.cursor = at.map_or(rows.first(), |at| rows.get(at.saturating_sub(1))).copied(),
            Key::Down => {
                self.cursor = rows.get(at.map_or(0, |at| (at + 1).min(rows.len().saturating_sub(1)))).copied();
            }
            Key::Enter => {
                let Row::Project(at) = rows[at?] else { return Some(Chosen::Add) };
                let project = offered.iter().find(|project| project.at == at)?;
                return Some(match page.shown() {
                    Some(_) => Chosen::Resume { key: project.key, at },
                    None => Chosen::MoveNew { machine: at.machine, folder: project.folder.clone() },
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
