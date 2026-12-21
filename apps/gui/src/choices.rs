//! How a dialog that lists choices draws them, as the terminal interface's choosers draw theirs: a panel with its title,
//! and under it rows of headings, words said in place of choices, and choices, the one under the cursor lit and the one
//! in force marked. What the rows are, and where the cursor is, is the dialog's own, read from the client library; this
//! only draws them, and tells the dialog which choice was clicked.

use crate::look::{self, HAIRLINE, LINE, Look, MARGIN, UNIT};
use gpui::{
    AnyElement, Context, Div, InteractiveElement, IntoElement, ParentElement, ScrollHandle, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
};

/// A dialog's width, which holds a model's name and what it is beside it.
pub const WIDE: gpui::Pixels = px(600.);
/// The most the rows run down before they scroll.
const TALL: gpui::Pixels = px(480.);

/// A row of the list, top down.
pub enum Line {
    Heading(String),
    /// A heading under a heading, as an agent's name over its models.
    Under(String),
    /// Said in place of choices.
    Said(String),
    /// Why there are none to choose from, as the daemon would not list them.
    Refused(String),
    Choice {
        name: String,
        description: String,
        /// In force now: what the thread runs on.
        chosen: bool,
        on_cursor: bool,
    },
}

/// The dialog's frame, with its title over what it holds.
pub fn panel(title: impl Into<SharedString>, cx: &gpui::App) -> Div {
    let colors = Look::global(cx).colors;
    div()
        .w(WIDE)
        .self_start()
        .p(MARGIN)
        .flex()
        .flex_col()
        .gap(UNIT * 2.)
        .bg(colors.surface)
        .border(HAIRLINE)
        .border_color(colors.border)
        .child(look::heading(title.into()))
}

/// The rows, scrolling once they run longer than the dialog holds. Where `follow`, the row under the cursor scrolls
/// into view. A click on a choice tells `clicked` which choice it is, counted among the choices alone.
pub fn rows<V: 'static>(
    lines: Vec<Line>,
    scroll: &ScrollHandle,
    follow: bool,
    clicked: impl Fn(&mut V, usize, &mut Window, &mut Context<V>) + Clone + 'static,
    cx: &mut Context<V>,
) -> Stateful<Div> {
    let colors = Look::global(cx).colors;
    let mut choice = 0;
    let mut cursor = None;
    let drawn: Vec<AnyElement> = lines
        .into_iter()
        .enumerate()
        .map(|(at, line)| match line {
            Line::Heading(heading) => {
                let apart = if at > 0 { LINE / 2. } else { px(0.) };
                look::heading(heading).pt(apart).into_any_element()
            }
            Line::Under(name) => look::note(name, cx).pl(UNIT * 2.).into_any_element(),
            Line::Said(said) => look::note(said, cx).into_any_element(),
            Line::Refused(said) => look::note(said, cx).text_color(colors.error).into_any_element(),
            Line::Choice { name, description, chosen, on_cursor } => {
                let number = choice;
                choice += 1;
                if on_cursor {
                    cursor = Some(at);
                }
                let clicked = clicked.clone();
                let mark =
                    div().w(UNIT * 4.).flex_none().text_color(colors.accent).child(if chosen { "●" } else { "" });
                let name = div().w_2_5().flex_none().truncate().child(name);
                let description = div().flex_1().min_w_0().truncate().text_color(colors.muted).child(description);
                div()
                    .id(("choice", number))
                    .flex()
                    .items_center()
                    .h(LINE + UNIT * 2.)
                    .px(UNIT * 2.)
                    .gap(UNIT * 2.)
                    .cursor_pointer()
                    .when(on_cursor, |row| row.bg(colors.highlight))
                    .on_click(cx.listener(move |view, _, window, cx| clicked(view, number, window, cx)))
                    .child(mark)
                    .child(name)
                    .child(description)
                    .into_any_element()
            }
        })
        .collect();
    if follow && let Some(at) = cursor {
        scroll.scroll_to_item(at);
    }
    div()
        .id("rows")
        .max_h(TALL)
        .overflow_y_scroll()
        .track_scroll(scroll)
        .flex()
        .flex_col()
        .text_size(look::TEXT)
        .children(drawn)
}
