//! What a pane says in place of what it shows.

use super::icons::{Icon, icon};
use crate::look::{LINE, Look, MARGIN, TEXT, UNIT};
use gpui::{App, Div, ParentElement, SharedString, Styled, div};

/// Words in place of what a pane shows, at the pane's margin, in the face the app is read in: quiet where they say it
/// is being read or that there is nothing to show, and where they say why it cannot be shown, `fault`, in the error
/// color behind a mark, so that a fault is not told by its color alone.
pub fn instead(said: impl Into<SharedString>, fault: bool, cx: &App) -> Div {
    let look = Look::global(cx);
    let color = if fault { look.colors.error } else { look.tones.note };
    // The mark stands level with the first line of the words, however many lines they run to.
    let mark = fault.then(|| div().flex_none().h(LINE).flex().items_center().child(icon(Icon::Failed, color)));
    div()
        .p(MARGIN)
        .flex()
        .items_start()
        .gap(UNIT * 2.)
        .font_family(look.sans.clone())
        .text_size(TEXT)
        .line_height(LINE)
        .text_color(color)
        .children(mark)
        .child(div().flex_1().min_w_0().child(said.into()))
}
