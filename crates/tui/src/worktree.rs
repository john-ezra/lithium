//! The choice, on a new thread's page, to start the thread in a new worktree of its folder's repository, which the
//! daemon makes, and the name of the new branch the worktree is to be on.

use crate::fit::columns;
use crate::frame::Room;
use crate::theme::{LEFT, RIGHT, Themed};
use lithium_protocol::NewWorktree;
use opentui::native::WrapMode;
use opentui::prelude::*;

/// What the choice's row says before the branch, the longest that fits first.
const SAYS: [&str; 3] = ["in a new worktree on branch ", "new worktree, branch ", "branch "];

/// The columns the branch keeps beside what the row says, enough for its placeholder.
const BRANCH_LEAST: usize = 20;

/// Whether the new thread is to start in a new worktree, and on which branch: a row of its own while it is.
pub struct Choice {
    pub view: View,
    says: Text,
    branch: Input,
    on: bool,
    /// Where it draws.
    room: Room,
}

impl Choice {
    /// A choice not made, hidden, whose branch hands the keyboard to `message` on enter.
    pub fn new(app: &App, room: &Room, message: &Textarea) -> Self {
        let says = Text::new(app, SAYS[0]).shrink(0.0).wrap(WrapMode::None);
        let branch = Input::new(app).placeholder("named by the daemon").grow(1.0);
        branch.on_submit({
            let message = message.clone();
            move |_, _| message.focus()
        });
        let view = View::new(app)
            .row()
            .padding_edge(Edge::Left, LEFT)
            .padding_edge(Edge::Right, RIGHT)
            .overflow(Overflow::Hidden)
            .child(&says)
            .child(&branch);
        view.visible(false);
        Self { view, says, branch, on: false, room: room.clone() }
    }

    pub fn is_on(&self) -> bool {
        self.on
    }

    /// Whether the branch is being typed.
    pub fn has_keyboard(&self) -> bool {
        self.branch.is_focused()
    }

    /// Makes the choice, with the branch to type, or takes it back, with `message` to type in. The row shows or goes
    /// at once, so that the branch can take the keyboard.
    pub fn toggle(&mut self, message: &Textarea) {
        self.on = !self.on;
        self.view.visible(self.on);
        if self.on { self.branch.focus() } else { message.focus() }
    }

    /// Hands the keyboard between the branch and `message`.
    pub fn switch(&self, message: &Textarea) {
        if self.has_keyboard() { message.focus() } else { self.branch.focus() }
    }

    /// The worktree to start the thread in, if any: on the branch typed, or on one the daemon names if none is.
    pub fn wanted(&self) -> Option<NewWorktree> {
        let branch = self.branch.value().trim().to_owned();
        self.on.then(|| NewWorktree { branch: Some(branch).filter(|branch| !branch.is_empty()), base: None })
    }

    /// Takes the choice back and forgets the branch, for another new thread.
    pub fn reset(&mut self) {
        self.on = false;
        self.branch.set_value("");
        self.view.visible(false);
    }

    /// Shows the row in `rows` rows, none hiding it, saying as much before the branch as leaves the branch its room, in
    /// the theme in force.
    pub fn lay_out(&self, app: &App, rows: u16) {
        let theme = app.theme();
        self.says.fg(theme.muted);
        self.branch.in_theme(&theme);
        // The row's margins.
        let room = usize::from(self.room.width().saturating_sub(LEFT + RIGHT));
        let says = SAYS.into_iter().find(|says| columns(app, says) + BRANCH_LEAST <= room).unwrap_or_default();
        // Empty, it would still take a column.
        self.says.set_text(says).visible(!says.is_empty());
        self.view.height(rows).visible(rows > 0);
    }
}
