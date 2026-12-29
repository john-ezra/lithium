//! A choice between a few values that all show, as a file's Source and its Preview.

use super::aside_wide;
use crate::look::{Look, SMALL, UNIT, round};
use gpui::{
    App, Div, InteractiveElement, ParentElement, Pixels, SharedString, Stateful, StatefulInteractiveElement, Styled,
    Window, div, px,
};

/// The room at each side of a value's words, and between two values.
const SIDE: Pixels = px(8.);
const BETWEEN: Pixels = px(2.);

/// Each value side by side, the one in force lit as the chosen row of a list is and the rest quiet until the pointer
/// is on them. A click on one that is not in force tells `clicked` which, counted from the first.
pub fn choice(
    values: &[String],
    in_force: usize,
    clicked: impl Fn(usize, &mut Window, &mut App) + Clone + 'static,
    cx: &App,
) -> Div {
    let look = Look::global(cx);
    let (colors, tones) = (look.colors, look.tones);
    let values = values.iter().enumerate().map(|(at, value)| -> Stateful<Div> {
        let value = div()
            .id(("choice", at))
            .flex_none()
            .h(UNIT * 6.)
            .px(SIDE)
            .flex()
            .items_center()
            .rounded(round::ROW)
            .text_size(SMALL)
            .whitespace_nowrap()
            .child(SharedString::from(value));
        if at == in_force {
            return value.bg(tones.chosen).text_color(colors.foreground);
        }
        let clicked = clicked.clone();
        value
            .text_color(tones.note)
            .cursor_pointer()
            .hover(|value| value.bg(tones.hover).text_color(colors.muted))
            .on_click(move |_, window, cx| clicked(at, window, cx))
    });
    div().flex_none().flex().items_center().gap(BETWEEN).children(values)
}

/// How wide [`choice`] draws those values.
pub fn choice_wide(values: &[String], window: &Window, cx: &App) -> Pixels {
    let words = values.iter().fold(px(0.), |wide, value| wide + aside_wide(value, window, cx));
    words + SIDE * 2. * values.len() as f32 + BETWEEN * values.len().saturating_sub(1) as f32
}
