//! The branch picker, which alt+g, or a click on the branch in a new thread's strip, shows over a thread yet to start,
//! as T3 Code's branch picker: the branches of the folder's repository, in the daemon's order, searched by what is
//! typed, each marked as the folder's own, a remote's, or the default, as T3 Code marks them. In the folder's own
//! checkout choosing one moves the folder to it, and what is typed that names no branch offers to make one; in a new
//! worktree choosing one sets the branch the worktree starts from.

use crate::click::{Clicked, Clicks, Pointed};
use crate::dialog;
use crate::fit::{columns, cut_end, one_line};
use crate::frame::Room;
use crate::keys::Hint;
use crate::keys_line::KeysLine;
use crate::theme::Themed;
use crate::window::Window;
use lithium_protocol::{Branch, BranchList};
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;

/// What the picker asks for while nothing is typed, as T3 Code's "Search refs...".
const ASKS: &str = "Search branches...";

const KEYS: &[Hint] =
    &[Hint::own("enter", "choose"), Hint::own("esc", "back"), Hint::own("↑↓", "move"), Hint::own("ctrl+c", "quit")];

/// What the user chose in the picker.
#[derive(Debug, PartialEq, Eq)]
pub enum Chose {
    Back,
    Branch(Branch),
    /// A new branch of this name, to move the folder to.
    Create(String),
}

/// A row that can be chosen.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Row {
    /// The branch of this name.
    Branch(String),
    /// A new branch of the name typed.
    Create,
}

pub struct BranchPicker {
    pub view: View,
    title: Text,
    input: Input,
    rows: View,
    keys: Text,
    /// What its keys line names, which the keys view lists whole.
    pub named: KeysLine,
    /// Whether it chooses the branch a new worktree starts from, rather than one to move the folder to.
    base: bool,
    /// The row under the cursor, once it is on one.
    cursor: Option<Row>,
    window: Window<Row>,
    room: Room,
}

impl BranchPicker {
    /// A picker, hidden.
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
        Self { view, title, input, rows, keys, named, base: false, cursor: None, window, room: room.clone() }
    }

    /// Shows the picker with nothing typed, to choose the branch a new worktree starts from if `base`, and else one to
    /// move the folder to, the cursor on `chosen`, the branch the strip names, and gives it the keyboard.
    pub fn show(&mut self, base: bool, chosen: Option<String>) {
        self.base = base;
        self.cursor = chosen.map(Row::Branch);
        self.input.set_value("");
        self.window.to_first();
        self.view.visible(true);
        self.input.focus();
    }

    pub fn hide(&mut self) {
        self.view.visible(false);
    }

    /// Whether it chooses the branch a new worktree starts from.
    pub fn chooses_base(&self) -> bool {
        self.base
    }

    /// Has `typed` run whenever what is typed changes.
    pub fn on_typed(&self, mut typed: impl FnMut(&mut Cx<'_>) + 'static) {
        self.input.on_change(move |cx, _| typed(cx));
    }

    /// Takes it that what is typed has changed, which puts the cursor on the first row that matches, as T3 Code's
    /// picker highlights it.
    pub fn typed(&mut self) {
        self.cursor = None;
        self.window.to_first();
    }

    /// Acts on `key`, among the branches `listed`, and says what the user chose by it, if anything: up and down move
    /// among the rows, enter chooses the one under the cursor, and escape, or the key that shows the picker, which
    /// `back` says it is, goes back. Every other key is what is typed.
    pub fn key(&mut self, key: &KeyEvent, listed: Option<&BranchList>, back: bool) -> Option<Option<Chose>> {
        let rows = self.rows_of(listed);
        let at = self.at(&rows);
        let chose = match () {
            () if key.matches("escape") || back => Some(Chose::Back),
            () if key.matches("up") => {
                self.cursor = at.map_or(rows.first(), |at| rows.get(at.saturating_sub(1))).cloned();
                None
            }
            () if key.matches("down") => {
                self.cursor = rows.get(at.map_or(0, |at| (at + 1).min(rows.len().saturating_sub(1)))).cloned();
                None
            }
            () if key.matches("enter") => at.and_then(|at| self.take(&rows[at], listed)),
            () => return None,
        };
        Some(chose)
    }

    /// Puts the cursor on `row`, if it is one of the rows drawn, as a click on it does, which then does what enter
    /// does there.
    pub fn point(&mut self, row: Clicked) -> Option<Pointed> {
        self.cursor = Some(self.window.pointed(row)?);
        Some(Pointed::enter())
    }

    /// What choosing `row` comes to.
    fn take(&self, row: &Row, listed: Option<&BranchList>) -> Option<Chose> {
        match row {
            Row::Branch(name) => {
                branches(listed).iter().find(|branch| branch.name == *name).cloned().map(Chose::Branch)
            }
            Row::Create => Some(Chose::Create(self.new_name())),
        }
    }

    /// The name of the branch that what is typed would make, as T3 Code makes it: without the spaces around it, and
    /// with a hyphen for each run of spaces in it, which Git refuses in a name.
    fn new_name(&self) -> String {
        let value = self.input.value();
        let parts = value.split(|char: char| char.is_ascii_whitespace()).filter(|part| !part.is_empty());
        parts.collect::<Vec<_>>().join("-")
    }

    /// The rows of `listed` that what is typed matches, in its order, as T3 Code's picker finds them: each whose name
    /// holds what is typed, whatever the case, as a new branch's name would have it; and, in the folder's own
    /// checkout, after them, one to make a branch of that name, where none has it.
    fn rows_of(&self, listed: Option<&BranchList>) -> Vec<Row> {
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

    /// Where the cursor is among `rows`: on its row, or else on the first.
    fn at(&self, rows: &[Row]) -> Option<usize> {
        let on = self.cursor.as_ref().and_then(|cursor| rows.iter().position(|row| row == cursor));
        on.or((!rows.is_empty()).then_some(0))
    }

    /// Draws the picker as it stands, of the branches `listed`, once the daemon has listed them.
    pub fn draw(&mut self, app: &App, listed: Option<&BranchList>) {
        let theme = app.theme();
        dialog::dress(app, &self.title, None, &self.keys);
        self.input.in_theme(&theme);
        let (width, height) = self.room.size();
        let inside = usize::from(width).saturating_sub(2);
        let title = if self.base { "Base branch" } else { "Branch" };
        self.title.set_text(cut_end(app, title, inside));
        self.keys.set_text(self.named.row(app, KEYS.to_vec(), usize::from(width)));
        let rows = self.rows_of(listed);
        let at = self.at(&rows);
        self.cursor = at.map(|at| rows[at].clone());
        self.rows.clear();
        // A row apart from the row typed in.
        self.rows.add(&View::new(app).height(1));
        let said = match listed {
            None => Some(("Loading branches...", theme.muted)),
            Some(BranchList::Unsaid { reason }) => Some((reason.as_str(), theme.error)),
            Some(BranchList::Listed { .. }) if rows.is_empty() => Some(("No branches found.", theme.muted)),
            Some(BranchList::Listed { .. }) => None,
        };
        if let Some((said, color)) = said {
            let said = Text::new(app, cut_end(app, &one_line(app, said), inside)).fg(color).padding_x(1);
            self.rows.add(&said.wrap(WrapMode::None));
            if rows.is_empty() {
                return;
            }
        }
        // The row typed in, the row apart from it, and the keys.
        let room = usize::from(height).saturating_sub(2 + self.named.rows());
        let shown = self.window.show(rows.len(), room, at.map(|at| (rows[at].clone(), at..at + 1)));
        let all = branches(listed);
        for row in &rows[shown] {
            let on_cursor = Some(row) == self.cursor.as_ref();
            let view = View::new(app).row().justify(Justify::SpaceBetween).padding_x(1).overflow(Overflow::Hidden);
            if on_cursor {
                view.bg(theme.highlight_bg);
            }
            let mark = if on_cursor { "› " } else { "  " };
            let (name, badge) = match row {
                Row::Branch(name) => {
                    let branch = all.iter().find(|branch| branch.name == *name);
                    (one_line(app, name), branch.and_then(badge).unwrap_or_default())
                }
                Row::Create => (format!("Create new branch \"{}\"", one_line(app, &self.new_name())), ""),
            };
            let beside = if badge.is_empty() { 0 } else { columns(app, badge) + 2 };
            let name = cut_end(app, &name, inside.saturating_sub(columns(app, mark) + beside));
            view.add(&Text::new(app, format!("{mark}{name}")).wrap(WrapMode::None));
            if !badge.is_empty() {
                view.add(&Text::new(app, badge).fg(theme.muted).shrink(0.0).wrap(WrapMode::None));
            }
            self.window.row(&view, row.clone());
            self.rows.add(&view);
        }
    }
}

/// The branches of `listed`, once the daemon has listed them.
fn branches(listed: Option<&BranchList>) -> &[Branch] {
    match listed {
        Some(BranchList::Listed { branches }) => branches,
        _ => &[],
    }
}

/// What marks `branch` in the list, as T3 Code marks a ref: the folder's own, a remote's, or the default branch.
fn badge(branch: &Branch) -> Option<&'static str> {
    match () {
        () if branch.current => Some("current"),
        () if branch.remote.is_some() => Some("remote"),
        () if branch.default => Some("default"),
        () => None,
    }
}
