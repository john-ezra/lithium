//! Find in the file, as the terminal's: a line along the foot of the pane that takes what is typed and says which
//! match of how many, each match marked where it reads in Source, and the one stepped to marked more strongly and
//! brought into sight. What is looked for, where, which match comes next and how the count reads are the library's.
//! Its line and its marks are the ones the conversation's find draws, in [`crate::find_line`].

use super::Viewer;
use crate::find_line::FindLine;
use crate::look::{HAIRLINE, Look, MARGIN};
use gpui::{App, Context, Div, FocusHandle, Styled, Window};
use lithium_client::viewer::{FileText, Finding};

pub(super) struct Find {
    line: FindLine,
    pub finding: Finding,
}

impl Find {
    pub fn new(window: &mut Window, cx: &mut Context<Viewer>) -> Self {
        // As the terminal's, it looks again at each change typed: a file is searched in one pass.
        let line = FindLine::new(None, window, cx, |viewer, cx| {
            viewer.search(cx);
            cx.notify();
        });
        Self { line, finding: Finding::default() }
    }

    pub fn focus(&self, cx: &App) -> FocusHandle {
        self.line.focus(cx)
    }

    /// Looks for what its line holds, from line `from`, counted from nothing.
    pub fn search(&mut self, file: &FileText, from: usize, cx: &App) {
        self.finding.query = self.line.query(cx);
        self.finding.search(file, from);
    }

    /// Its line, along the foot of the pane: what it asks, what is typed, and which match of how many.
    pub fn line(&self, cx: &App) -> Div {
        let line = self.line.line(self.finding.count(), cx);
        line.flex_none().px(MARGIN).border_t(HAIRLINE).border_color(Look::global(cx).colors.border)
    }
}
