use crate::fit::columns;
use crate::frame::Room;
use crate::theme::{LEFT, RIGHT, Themed};
use opentui::native::WrapMode;
use opentui::prelude::*;

const SAYS: [&str; 3] = ["in a new worktree on branch ", "new worktree, branch ", "branch "];

const BRANCH_LEAST: usize = 20;

pub struct WorktreeChoice {
    pub view: View,
    says: Text,
    branch: Input,
    room: Room,
}

impl WorktreeChoice {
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
        Self { view, says, branch, room: room.clone() }
    }

    pub fn has_keyboard(&self) -> bool {
        self.branch.is_focused()
    }

    /// The row shows or goes, as the new thread wants a worktree or not, before the focus moves, so that the branch can
    /// take the keyboard.
    pub fn show(&self, on: bool, message: &Textarea) {
        self.view.visible(on);
        if on { self.branch.focus() } else { message.focus() }
    }

    pub fn switch(&self, message: &Textarea) {
        if self.has_keyboard() { message.focus() } else { self.branch.focus() }
    }

    /// Of each change to the branch as typed, which [`Self::lay_out`] showing the library's does not make.
    pub fn on_typed(&self, mut typed: impl FnMut(&mut Cx<'_>, &str) + 'static) {
        self.branch.on_change(move |cx, branch| typed(cx, branch));
    }

    /// In `rows`, showing the new thread's `branch` as the library holds it, so that the box never shows a name that
    /// is not the one sent.
    pub fn lay_out(&self, app: &App, rows: u16, branch: &str) {
        if rows > 0 && self.branch.value() != branch {
            self.branch.set_value(branch);
        }
        let theme = app.theme();
        self.says.fg(theme.muted);
        self.branch.in_theme(&theme);
        let room = usize::from(self.room.width().saturating_sub(LEFT + RIGHT));
        let says = SAYS.into_iter().find(|says| columns(app, says) + BRANCH_LEAST <= room).unwrap_or_default();
        // Empty, it would still take a column.
        self.says.set_text(says).visible(!says.is_empty());
        self.view.height(rows).visible(rows > 0);
    }
}
