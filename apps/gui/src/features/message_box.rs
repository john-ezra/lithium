//! The message box, which takes what is typed to the agent. Its text input is `gpui-component`'s, drawn in Lithium's
//! palette; the block around it, with the line down its left that shows it has the keys, is Lithium's own.

use crate::feature::{Ask, Feature, Place, View};
use crate::keys::KeyContext;
use crate::look::{LANE, Look, MARGIN, UNIT};
use gpui::{
    App, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, ParentElement, Render, Styled,
    Window, div, px,
};
use gpui_component::input::{Textarea, TextareaState};

/// The block's line, as wide as the terminal's heavy bar.
const BAR: f32 = 3.;

pub struct MessageBox {
    input: Entity<TextareaState>,
}

impl EventEmitter<Ask> for MessageBox {}

impl View for MessageBox {
    fn focus(&self, cx: &App) -> Option<FocusHandle> {
        Some(self.input.focus_handle(cx))
    }

    fn context(&self, context: &mut KeyContext, keyed: bool, cx: &App) {
        context.composer = keyed;
        context.empty = self.input.read(cx).value().is_empty();
    }
}

impl Feature for MessageBox {
    const PLACE: Place = Place::MessageBox;

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| TextareaState::new(window, cx).placeholder("Message the agent").auto_grow(2, 12));
        Self { input }
    }
}

impl Render for MessageBox {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Look::global(cx).colors;
        let keyed = self.input.focus_handle(cx).is_focused(window);
        let block = div()
            .w_full()
            .max_w(LANE)
            .flex()
            .bg(colors.raised)
            .border_l(px(BAR))
            .border_color(if keyed { colors.accent } else { colors.border })
            .pl(MARGIN - px(BAR))
            .pr(MARGIN)
            .py(UNIT * 3.)
            .child(Textarea::new(&self.input).appearance(false));
        div().w_full().flex().justify_center().px(MARGIN * 2.).pb(MARGIN / 2.).child(block)
    }
}
