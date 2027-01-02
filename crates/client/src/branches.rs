//! The branch picker: the branches of the new thread's folder, filtered by what is typed, to move the folder to, to
//! make, or to start the new thread's worktree from. What it lists, in what order, how it filters, what it marks and
//! what a choice takes are written here once, and every app draws it, holding what is typed in a field of its own.

use crate::chooser::Facts;
use crate::machine::Machine;
use lithium_protocol::{Branch, BranchList, GitStanding, Head};

pub const ASKS: &str = "Search branches...";

const KEYS: &[crate::keys::Hint] = &[
    crate::keys::Hint::own("enter", "choose"),
    crate::keys::Hint::own("esc", "back"),
    crate::keys::Hint::own("↑↓", "move"),
];

/// A row of the list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Row {
    Branch(String),
    /// A branch of the name typed, which none has.
    Create,
}

/// What a choice takes.
#[derive(Debug, PartialEq, Eq)]
pub enum Chosen {
    /// The new thread's worktree starts from the branch.
    Base(String),
    /// The folder moves to the branch, made first where `create`.
    Switch { branch: String, create: bool },
}

/// What the picker shows in place of rows, or above them.
#[derive(Debug, PartialEq, Eq)]
pub enum Said {
    Loading,
    /// Why the daemon would not list them.
    Unsaid(String),
    NoneFound,
}

impl Said {
    pub fn words(&self) -> &str {
        match self {
            Self::Loading => "Loading branches...",
            Self::Unsaid(reason) => reason,
            Self::NoneFound => "No branches found.",
        }
    }
}

/// What the picker shows and where its cursor is.
#[derive(Debug, Default)]
pub struct Branches {
    /// Whether it chooses the branch a new worktree starts from, rather than one to move the folder to.
    base: bool,
    cursor: Option<Row>,
    /// As typed, which filters the rows and names a branch to make.
    typed: String,
}

/// The folder of the new thread the page shows, once it has one.
pub fn folder(facts: &impl Facts) -> Option<String> {
    let new = facts.new_thread();
    (facts.shown().is_none() && !new.folder.is_empty()).then(|| new.folder.clone())
}

/// While the new thread the page shows is in a repository whose folder is not moving to another branch. One whose
/// branch Git could not say counts, as the list says why.
pub fn available(facts: &impl Facts) -> bool {
    let Some(folder) = folder(facts).filter(|_| facts.reachable() && !facts.starting()) else { return false };
    let at = crate::machine::FolderAt { machine: facts.on(), folder: folder.clone() };
    let in_repository = matches!(facts.head(&at), Some(GitStanding::At(_) | GitStanding::Unsaid));
    !facts.new_thread().isolated && facts.offers_worktree() && in_repository && facts.switching(&folder).is_none()
}

/// The branches of the folder, once its daemon has listed them.
pub fn listed(facts: &impl Facts) -> Option<BranchList> {
    folder(facts).and_then(|folder| facts.branches(&folder))
}

/// Whether the page still shows the folder a switch was asked of, on `machine`, so that its branches are listed again
/// and a refusal said.
pub fn still_shows(facts: &impl Facts, machine: Machine, switched: &str) -> bool {
    machine == facts.on() && folder(facts).as_deref() == Some(switched)
}

fn branches(listed: Option<&BranchList>) -> &[Branch] {
    match listed {
        Some(BranchList::Listed { branches }) => branches,
        _ => &[],
    }
}

/// The word beside the branch.
pub fn badge(branch: &Branch) -> Option<&'static str> {
    match () {
        () if branch.current => Some("current"),
        () if branch.remote.is_some() => Some("remote"),
        () if branch.default => Some("default"),
        () => None,
    }
}

impl Branches {
    /// Opened on the page: on the base of a new worktree where the new thread wants one, and else on the branch its
    /// folder is on.
    pub fn open(facts: &impl Facts) -> Self {
        let new = facts.new_thread();
        let at = crate::machine::FolderAt { machine: facts.on(), folder: new.folder.clone() };
        let chosen = match (new.worktree, facts.head(&at)) {
            (true, _) => facts.new_base(),
            (false, Some(GitStanding::At(Head::Branch(branch)))) => Some(branch),
            (false, _) => None,
        };
        Self { base: new.worktree, cursor: chosen.map(Row::Branch), typed: String::new() }
    }

    /// What is typed changed: the cursor goes back to the first row.
    pub fn typed(&mut self, typed: &str) {
        self.typed = typed.to_owned();
        self.cursor = None;
    }

    pub fn title(&self) -> &'static str {
        if self.base { "Base branch" } else { "Branch" }
    }

    pub fn hints(&self) -> Vec<crate::keys::Hint> {
        KEYS.to_vec()
    }

    /// A hyphen for each run of spaces, which Git refuses in a name.
    pub fn new_name(&self) -> String {
        let parts = self.typed.split(|char: char| char.is_ascii_whitespace()).filter(|part| !part.is_empty());
        parts.collect::<Vec<_>>().join("-")
    }

    /// Those whose names hold what is typed, in the daemon's order, and a row to make a branch of the name typed
    /// where none has it.
    pub fn rows(&self, listed: Option<&BranchList>) -> Vec<Row> {
        let query = self.new_name();
        let lower = query.to_lowercase();
        let branches = branches(listed);
        let found = branches.iter().filter(|branch| branch.name.to_lowercase().contains(&lower));
        let mut rows: Vec<Row> = found.map(|branch| Row::Branch(branch.name.clone())).collect();
        if !self.base && !query.is_empty() && !branches.iter().any(|branch| branch.name == query) {
            rows.push(Row::Create);
        }
        rows
    }

    /// Where the cursor is among the rows: on the first where it is on none.
    pub fn at(&self, rows: &[Row]) -> Option<usize> {
        let on = self.cursor.as_ref().and_then(|cursor| rows.iter().position(|row| row == cursor));
        on.or((!rows.is_empty()).then_some(0))
    }

    /// What shows in place of the rows, or above them.
    pub fn said(&self, listed: Option<&BranchList>) -> Option<Said> {
        match listed {
            None => Some(Said::Loading),
            Some(BranchList::Unsaid { reason }) => Some(Said::Unsaid(reason.clone())),
            Some(BranchList::Listed { .. }) if self.rows(listed).is_empty() => Some(Said::NoneFound),
            Some(BranchList::Listed { .. }) => None,
        }
    }

    /// The cursor goes a row up, or down.
    pub fn step(&mut self, listed: Option<&BranchList>, down: bool) {
        let rows = self.rows(listed);
        let at = self.at(&rows);
        self.cursor = match down {
            false => at.map_or(rows.first(), |at| rows.get(at.saturating_sub(1))),
            true => rows.get(at.map_or(0, |at| (at + 1).min(rows.len().saturating_sub(1)))),
        }
        .cloned();
    }

    pub fn point(&mut self, row: Row) {
        self.cursor = Some(row);
    }

    /// The row's name, and the word beside it.
    pub fn named(&self, row: &Row, listed: Option<&BranchList>) -> (String, Option<&'static str>) {
        match row {
            Row::Branch(name) => {
                let branch = branches(listed).iter().find(|branch| branch.name == *name);
                (name.clone(), branch.and_then(badge))
            }
            Row::Create => (format!("Create new branch \"{}\"", self.new_name()), None),
        }
    }

    /// What the row under the cursor takes.
    pub fn choose(&self, listed: Option<&BranchList>) -> Option<Chosen> {
        let rows = self.rows(listed);
        let row = &rows[self.at(&rows)?];
        match row {
            Row::Branch(name) => {
                let branch = branches(listed).iter().find(|branch| branch.name == *name)?.name.clone();
                Some(match self.base {
                    true => Chosen::Base(branch),
                    false => Chosen::Switch { branch, create: false },
                })
            }
            Row::Create => Some(Chosen::Switch { branch: self.new_name(), create: true }),
        }
    }
}
