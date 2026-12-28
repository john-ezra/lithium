//! How a dialog that lists choices draws them, as the terminal interface's choosers draw theirs: under the dialog's
//! frame, rows of headings, words said in place of choices, and choices, the one under the cursor lit and the one in
//! force marked, each drawn with the parts of [`crate::dialog`]. What the rows are, and where the cursor is, is the
//! dialog's own, read from the client library; this only draws them, and tells the dialog which choice was clicked.

use crate::dialog;
use crate::look::{Look, UNIT};
use gpui::{AnyElement, Context, Div, IntoElement, ScrollHandle, Stateful, StatefulInteractiveElement, Styled, Window};
use gpui::{ParentElement as _, prelude::FluentBuilder as _};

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
        /// Said at the row's right, as which branch is the current one.
        beside: Option<String>,
        /// In force now: what the thread runs on.
        chosen: bool,
        on_cursor: bool,
    },
}

/// Draws a single choice row at `number` among choices, lit when under the cursor and marked when in force.
#[expect(clippy::too_many_arguments, reason = "fields of one choice row")]
pub fn choice_row<V: 'static>(
    number: usize,
    name: String,
    description: String,
    beside: Option<String>,
    chosen: bool,
    on_cursor: bool,
    clicked: impl Fn(&mut V, usize, &mut Window, &mut Context<V>) + 'static,
    cx: &mut Context<V>,
) -> Stateful<Div> {
    let name = dialog::valued(dialog::lit(on_cursor), chosen, name, description, cx);
    dialog::row(("choice", number), on_cursor, name, beside.map(Into::into), cx)
        .on_click(cx.listener(move |view, _, window, cx| clicked(view, number, window, cx)))
}

/// Draws one [`Line`] at row index `at`, using `choice_number` as the index passed to `clicked` for choice rows.
pub fn draw_line<V: 'static>(
    at: usize,
    choice_number: usize,
    line: Line,
    clicked: impl Fn(&mut V, usize, &mut Window, &mut Context<V>) + 'static,
    cx: &mut Context<V>,
) -> AnyElement {
    let colors = Look::global(cx).colors;
    match line {
        Line::Heading(heading) => dialog::heading(heading, cx).into_any_element(),
        // Its name in the tone of a label, set in to where the names of its rows begin.
        Line::Under(name) => dialog::heading(name, cx)
            .pl(dialog::set_in())
            .text_color(colors.muted)
            .when(at > 0, |under| under.pt(UNIT))
            .into_any_element(),
        Line::Said(said) => dialog::note(said, cx).py(UNIT).into_any_element(),
        Line::Refused(said) => dialog::note(said, cx).py(UNIT).text_color(colors.error).into_any_element(),
        Line::Choice { name, description, beside, chosen, on_cursor } => {
            choice_row(choice_number, name, description, beside, chosen, on_cursor, clicked, cx).into_any_element()
        }
    }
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
    let mut choice = 0;
    let mut cursor = None;
    let drawn: Vec<AnyElement> = lines
        .into_iter()
        .enumerate()
        .map(|(at, line)| {
            let number = choice;
            if let Line::Choice { on_cursor, .. } = &line {
                if *on_cursor {
                    cursor = Some(at);
                }
                choice += 1;
            }
            draw_line(at, number, line, clicked.clone(), cx)
        })
        .collect();
    if follow && let Some(at) = cursor {
        scroll.scroll_to_item(at);
    }
    dialog::list("rows", scroll).children(drawn)
}
