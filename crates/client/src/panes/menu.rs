//! The pane menu, as every app offers it: the rows it lists for the pane with the keys, the lists each row leads to,
//! how typing narrows a list and the keys move through it, and resizing by key, which one of its rows begins.

use super::offers::{Aside, Offer};
use super::{Adjustment, Arrangement, Companion, Pane};
use crate::data::TerminalNumber;
use crate::keys::{Command, Key, KeyCode, Modifiers, PaneDirection, Press};

/// How many columns or rows an edge moves at a time with Shift held, and by its command.
pub const RESIZE_STEP: u16 = 5;

/// What the menu says while resizing by key.
pub const RESIZING: &str = "Resize   ← ↑ ↓ →   shift ×5   enter done   esc cancel";

/// Said where typing leaves no row.
pub const NO_MATCHES: &str = "No matches";

/// What a row does, or the list it leads to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Runs the command, where it works.
    Run(Command),
    /// Leads to the edges the pane with the keys can move to.
    Move,
    /// Leads to the panes it can change places with.
    Swap,
    /// Begins resizing by key.
    Resize,
    Arrange(Adjustment),
    Undo,
    /// Leads to the panes a view can open in.
    Choose,
    /// Leads to what the pane can show instead.
    Destination(Companion),
    /// The pane shows the second in place of the first.
    Replace(Companion, Companion),
    /// As [`Action::Replace`], the terminal replaced running on.
    Keep(Companion, Companion),
    /// As [`Action::Replace`], once the user says the terminal replaced is to end.
    End(Companion, Companion),
    /// The terminal's pane closes, its shell running on.
    Hide(Companion),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub label: String,
    /// The key of the command it runs, where it has one.
    pub key: Option<String>,
    pub action: Action,
}

impl Row {
    fn of(label: &str, action: Action) -> Self {
        Self { label: label.to_owned(), key: None, action }
    }
}

/// A list of the menu's, narrowed by what is typed, with a row marked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Menu {
    title: &'static str,
    rows: Vec<Row>,
    filter: String,
    mark: usize,
}

/// What a key did in a list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pressed {
    /// The row marked was chosen.
    Chose(Action),
    /// The list goes, and the keys go back to the pane.
    Back,
    /// The list took it, and stays.
    Took,
}

impl Menu {
    pub fn new(title: &'static str, rows: Vec<Row>) -> Self {
        Self { title, rows, filter: String::new(), mark: 0 }
    }

    /// Its first line: its title, and what is typed or how to type.
    pub fn heading(&self) -> String {
        match self.filter.is_empty() {
            true => format!("{}   ·   type to filter", self.title),
            false => format!("{}   / {}", self.title, self.filter),
        }
    }

    /// The rows what is typed leaves, in order.
    pub fn found(&self) -> Vec<&Row> {
        let query = self.filter.to_lowercase();
        self.rows.iter().filter(|row| row.label.to_lowercase().contains(&query)).collect()
    }

    /// The row marked among those found, where any is.
    pub fn marked(&self) -> Option<usize> {
        let found = self.found().len();
        (found > 0).then(|| self.mark.min(found - 1))
    }

    /// What the row found at `at` does, as a click chooses it.
    pub fn at(&self, at: usize) -> Option<Action> {
        self.found().get(at).map(|row| row.action)
    }

    /// Escape goes back, Enter chooses the row marked, the arrows and Tab move the mark round the rows found, and a
    /// character typed narrows them; every other key is taken and does nothing, so nothing under the menu hears it.
    pub fn pressed(&mut self, press: &Press) -> Pressed {
        let is = |name: &str| Key::parse(name).is_some_and(|key| press.is(key));
        if is("escape") {
            return Pressed::Back;
        }
        let count = self.found().len();
        self.mark = self.marked().unwrap_or_default();
        if is("enter") {
            return self.at(self.mark).map_or(Pressed::Took, Pressed::Chose);
        }
        let count = count.max(1);
        if is("up") || is("shift+tab") {
            self.mark = (self.mark + count - 1) % count;
        } else if is("down") || is("tab") {
            self.mark = (self.mark + 1) % count;
        } else if is("backspace") {
            self.filter.pop();
            self.mark = 0;
        } else if let KeyCode::Char(typed) = press.code
            && !press.modifiers.contains(Modifiers::CTRL)
            && !press.modifiers.contains(Modifiers::ALT)
        {
            self.filter.push(typed);
            self.mark = 0;
        }
        Pressed::Took
    }
}

/// What the menu is made from, as the app stands.
pub struct Facts<'a> {
    pub panes: &'a Arrangement,
    /// The page's thread can show views beside it.
    pub views: bool,
    /// The panes can be resized by key, as the command to can run.
    pub resize: bool,
    /// A row that runs the command, with the command's title and key as the app names them.
    pub command: &'a dyn Fn(Command) -> Row,
    /// Text as the app shows it on one line.
    pub line: &'a dyn Fn(&str) -> String,
    /// What the pane with the keys could show instead, as a new pane offers it.
    pub offers: &'a dyn Fn() -> Vec<Offer>,
    /// Whether the terminal of that number may still be running, so that replacing it asks whether it is to end.
    pub runs: &'a dyn Fn(TerminalNumber) -> bool,
}

/// The menu for the pane with the keys: splitting it and opening in it, where the thread can show views; moving,
/// swapping, resizing, rotating, equalizing and zooming, where there are panes to arrange; undo, where there is
/// something to undo; and changing what the pane shows, hiding a terminal or closing the pane.
pub fn pane_menu(facts: &Facts) -> Menu {
    let Facts { panes, views, resize, command, .. } = *facts;
    let mut rows = Vec::new();
    if views {
        rows.extend([Command::SplitRight, Command::SplitDown, Command::SplitLeft, Command::SplitUp].map(command));
        rows.push(Row::of("Open in…", Action::Choose));
    }
    if panes.has_companions() {
        rows.extend([Row::of("Move to edge…", Action::Move), Row::of("Swap with…", Action::Swap)]);
        if resize {
            rows.push(Row::of("Resize", Action::Resize));
        }
        rows.extend([
            Row::of("Rotate split", Action::Arrange(Adjustment::Rotate)),
            Row::of("Equalize panes", Action::Arrange(Adjustment::Equalize)),
            command(Command::ZoomPane),
        ]);
    }
    if panes.can_undo() {
        rows.push(Row::of("Undo arrangement", Action::Undo));
    }
    if let Pane::Companion(old) = panes.keys() {
        if views && !matches!(old, Companion::Launcher(_)) {
            rows.push(Row::of("Change contents…", Action::Destination(old)));
        }
        if matches!(old, Companion::Terminal(_)) {
            rows.push(Row::of("Hide terminal", Action::Hide(old)));
            rows.push(command(Command::TerminalClose));
        } else {
            rows.push(command(Command::ClosePane));
        }
    }
    Menu::new("Pane", rows)
}

/// What choosing a row comes to: another list, or something done.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Then {
    List(Menu),
    Do(Action),
}

/// Choosing the row's action: the list it leads to, or the action itself to carry out.
pub fn then(action: Action, facts: &Facts) -> Then {
    let panes = facts.panes;
    match action {
        Action::Move => Then::List(Menu::new(
            "Move to edge",
            vec![
                Row::of("Left", Action::Arrange(Adjustment::Edge(PaneDirection::Left))),
                Row::of("Right", Action::Arrange(Adjustment::Edge(PaneDirection::Right))),
                Row::of("Top", Action::Arrange(Adjustment::Edge(PaneDirection::Up))),
                Row::of("Bottom", Action::Arrange(Adjustment::Edge(PaneDirection::Down))),
            ],
        )),
        Action::Swap | Action::Choose => {
            let open = panes.tree().panes().into_iter().enumerate();
            let mut rows: Vec<Row> = open
                .filter_map(|(at, pane)| {
                    let act = match (action, pane) {
                        (Action::Swap, _) if pane != panes.keys() => Action::Arrange(Adjustment::Exchange(pane)),
                        (Action::Choose, Pane::Companion(old)) => Action::Destination(old),
                        _ => return None,
                    };
                    Some(Row::of(&format!("{}   {}", at + 1, (facts.line)(&pane.name())), act))
                })
                .collect();
            if action == Action::Choose {
                rows.push(Row::of("New pane to the right", Action::Run(Command::SplitRight)));
                rows.push(Row::of("New pane below", Action::Run(Command::SplitDown)));
            }
            Then::List(Menu::new(if action == Action::Swap { "Swap with" } else { "Open in" }, rows))
        }
        Action::Destination(old) => {
            let rows = (facts.offers)().into_iter().map(|offer| {
                let label = match offer.aside {
                    Aside::Kind(kind) => format!("{} · {kind}", offer.name),
                    Aside::Letter(_) => offer.name,
                };
                Row { label, key: None, action: Action::Replace(old, offer.companion) }
            });
            Then::List(Menu::new("Show in this pane", rows.collect()))
        }
        Action::Replace(old @ Companion::Terminal(number), new) if (facts.runs)(number) => Then::List(Menu::new(
            "Replace terminal",
            vec![Row::of("Keep running", Action::Keep(old, new)), Row::of("End terminal…", Action::End(old, new))],
        )),
        action => Then::Do(action),
    }
}

/// What a key does while resizing by key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resizing {
    /// The panes stay as resized.
    Done,
    /// The panes go back to how they were before resizing began.
    Cancel,
    /// The edge moves this many steps toward that side.
    Step(PaneDirection, u16),
}

/// Enter keeps the panes as resized, Escape puts them back, and an arrow moves the edge a step, or five with Shift.
/// Every other key does nothing.
pub fn resizing(press: &Press) -> Option<Resizing> {
    if press.is(Key::new(KeyCode::Enter, Modifiers::NONE)) {
        return Some(Resizing::Done);
    }
    if press.is(Key::new(KeyCode::Escape, Modifiers::NONE)) {
        return Some(Resizing::Cancel);
    }
    let toward = match press.code {
        KeyCode::Left => PaneDirection::Left,
        KeyCode::Right => PaneDirection::Right,
        KeyCode::Up => PaneDirection::Up,
        KeyCode::Down => PaneDirection::Down,
        _ => return None,
    };
    Some(Resizing::Step(toward, if press.modifiers.contains(Modifiers::SHIFT) { RESIZE_STEP } else { 1 }))
}
