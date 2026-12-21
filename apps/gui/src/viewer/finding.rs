//! Find in the file, as the terminal's: a line along the foot of the pane that takes what is typed and says which
//! match of how many, each match marked where it reads in Source, and the one stepped to marked more strongly and
//! brought into sight. What is looked for, where, which match comes next and how the count reads are the library's.
//!
//! Its line and its marks are drawn as the conversation's find draws its own, so that the two can share one part.

use super::Viewer;
use crate::look::{HAIRLINE, LINE, Look, MARGIN, UNIT, hsla};
use gpui::{
    App, AppContext, Context, Div, Entity, FocusHandle, Focusable, HighlightStyle, ParentElement, Styled, Subscription,
    Window, div,
};
use gpui_component::input::{Input, InputEvent, InputState};
use lithium_client::viewer::{FileText, Finding};

/// How strongly a match not stepped to is marked, as the terminal mixes the warning color into the background.
const FOUND: f32 = 0.3;

pub(super) struct Find {
    input: Entity<InputState>,
    pub finding: Finding,
    _typed: Subscription,
}

impl Find {
    pub fn new(window: &mut Window, cx: &mut Context<Viewer>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx));
        // As the terminal's, it looks again at each change typed: a file is searched in one pass.
        let typed = cx.subscribe(&input, |viewer: &mut Viewer, _, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                viewer.search(cx);
                cx.notify();
            }
        });
        Self { input, finding: Finding::default(), _typed: typed }
    }

    pub fn focus(&self, cx: &App) -> FocusHandle {
        self.input.read(cx).focus_handle(cx)
    }

    /// Looks for what its line holds, from line `from`, counted from nothing.
    pub fn search(&mut self, file: &FileText, from: usize, cx: &App) {
        self.finding.query = self.input.read(cx).value().to_string();
        self.finding.search(file, from);
    }

    /// Its line: what it asks, what is typed, and which match of how many.
    pub fn line(&self, cx: &App) -> Div {
        let colors = Look::global(cx).colors;
        let count = self.finding.count().map(|(said, none)| {
            div().flex_none().text_color(if none { colors.error } else { colors.muted }).child(said)
        });
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(UNIT * 2.)
            .px(MARGIN)
            .py(UNIT)
            .line_height(LINE)
            .bg(colors.surface)
            .border_t(HAIRLINE)
            .border_color(colors.border)
            .child(div().flex_none().text_color(colors.muted).child("Find"))
            .child(div().flex_1().min_w_0().child(Input::new(&self.input).appearance(false)))
            .children(count)
    }
}

/// How a match is marked: more strongly where it is the one stepped to.
pub(super) fn marked(active: bool, cx: &App) -> HighlightStyle {
    let look = Look::global(cx);
    let (background, color) = match active {
        true => (look.colors.warning, Some(look.colors.background)),
        false => (hsla(look.palette.background.mixed(look.palette.warning, FOUND)), None),
    };
    HighlightStyle { background_color: Some(background), color, ..HighlightStyle::default() }
}
