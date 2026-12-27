//! What a dialog is drawn with, whichever it is: its frame, with its title and what is said at the right of its bar;
//! the heading of a group of rows; a row of a list, chosen or not, with its name and what is said at its right, such
//! as a key; and a row of buttons, one for each named choice. Square and flat, in the look's palette.

use crate::look::{HAIRLINE, LINE, Look, MARGIN, SMALL, UNIT};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, Context, Div, ElementId, FontWeight, InteractiveElement, IntoElement, ParentElement, Pixels, SharedString,
    Stateful, StatefulInteractiveElement, Styled, Window, div, px,
};

/// How wide a dialog of rows is.
pub const WIDE: Pixels = px(640.);

/// The panel, with its bar: the title, and what is said at the right of it. What the dialog shows goes under it.
pub fn frame(title: impl IntoElement, status: Option<impl IntoElement>, cx: &App) -> Div {
    let colors = Look::global(cx).colors;
    let status = status.map(|status| div().min_w_0().truncate().text_color(colors.muted).child(status));
    let bar = div()
        .px(MARGIN)
        .pt(MARGIN)
        .pb(UNIT * 2.)
        .flex()
        .justify_between()
        .gap(UNIT * 4.)
        .child(div().flex_none().font_weight(FontWeight::SEMIBOLD).line_height(LINE).child(title))
        .children(status);
    div()
        .w(WIDE)
        .max_w_full()
        .self_start()
        .flex()
        .flex_col()
        .bg(colors.surface)
        .border(HAIRLINE)
        .border_color(colors.border)
        .child(bar)
}

/// A text field under the bar, such as a filter over the rows, ruled off from them.
pub fn field(input: impl IntoElement, cx: &App) -> Div {
    div().px(MARGIN).pb(UNIT * 2.).border_b_1().border_color(Look::global(cx).colors.border).child(input)
}

/// Over a group of rows.
pub fn heading(text: impl Into<SharedString>) -> Div {
    div().px(MARGIN).pt(UNIT * 3.).pb(UNIT).font_weight(FontWeight::SEMIBOLD).line_height(LINE).child(text.into())
}

/// A row's name where the row is one of a setting's values: marked where it is the value in force, then its name,
/// and muted beside it what is said of it.
pub fn valued(in_force: bool, name: impl Into<SharedString>, said: impl Into<SharedString>, cx: &App) -> Div {
    let colors = Look::global(cx).colors;
    div()
        .flex()
        .gap(UNIT * 2.)
        .child(div().w(UNIT * 3.).flex_none().text_color(colors.accent).when(in_force, |mark| mark.child("●")))
        .child(div().flex_none().child(name.into()))
        .child(div().min_w_0().truncate().text_color(colors.muted).child(said.into()))
}

/// Said among the rows, muted, set in to where the names of [`valued`] rows begin.
pub fn note(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .pl(MARGIN + UNIT * 5.)
        .pr(MARGIN)
        .text_color(Look::global(cx).colors.muted)
        .line_height(LINE)
        .child(text.into())
}

/// A row of a list: what it is named, and muted at its right what is said beside it. The chosen row is marked by the
/// look's highlight. Lines under it, such as why a command cannot run, are added to it.
pub fn row(
    id: impl Into<ElementId>,
    chosen: bool,
    name: impl IntoElement,
    beside: Option<SharedString>,
    cx: &App,
) -> Stateful<Div> {
    let colors = Look::global(cx).colors;
    let beside =
        beside.map(|beside| div().flex_none().max_w(WIDE / 2.).truncate().text_color(colors.muted).child(beside));
    let first = div()
        .flex()
        .justify_between()
        .gap(UNIT * 4.)
        .line_height(LINE)
        .child(div().min_w_0().flex_1().truncate().child(name))
        .children(beside);
    div()
        .id(id)
        .px(MARGIN)
        .py(UNIT / 2.)
        .flex()
        .flex_col()
        .cursor_pointer()
        .when(chosen, |row| row.bg(colors.highlight))
        .child(first)
}

/// A line under a row's first, muted and smaller.
pub fn under(text: impl IntoElement, cx: &App) -> Div {
    div().text_size(SMALL).line_height(LINE).truncate().text_color(Look::global(cx).colors.muted).child(text)
}

/// Said in place of rows, or under them.
pub fn said(text: impl Into<SharedString>, cx: &App) -> Div {
    div().px(MARGIN).py(UNIT * 2.).text_color(Look::global(cx).colors.muted).line_height(LINE).child(text.into())
}

/// How strongly the button of a value in force is filled, of the fill of the one chosen.
const IN_FORCE: f32 = 0.5;

/// A button for each choice, side by side and each outlined, so that it reads as one on any ground, the one `chosen`
/// filled in the accent apart from the rest, as the terminal fills the button Enter takes. A click on one tells `clicked` which, counted from the first.
pub fn buttons<V: 'static>(
    labels: impl IntoIterator<Item = impl Into<SharedString>>,
    chosen: Option<usize>,
    clicked: impl Fn(&mut V, usize, &mut Window, &mut Context<V>) + Clone + 'static,
    cx: &mut Context<V>,
) -> Div {
    values(labels, chosen, None, clicked, cx)
}

/// [`buttons`] that are a setting's values: the one `in_force`, if any is, is filled half as strongly, so that it
/// tells from the rest and from the one `chosen`.
pub fn values<V: 'static>(
    labels: impl IntoIterator<Item = impl Into<SharedString>>,
    chosen: Option<usize>,
    in_force: Option<usize>,
    clicked: impl Fn(&mut V, usize, &mut Window, &mut Context<V>) + Clone + 'static,
    cx: &mut Context<V>,
) -> Div {
    let colors = Look::global(cx).colors;
    let buttons = labels.into_iter().enumerate().map(|(at, label)| {
        let clicked = clicked.clone();
        let on = chosen == Some(at);
        let (ground, edge) = match () {
            () if on => (colors.fill, colors.fill),
            () if in_force == Some(at) => (colors.fill.opacity(IN_FORCE), gpui::transparent_black()),
            () => (colors.raised, colors.border),
        };
        div()
            .id(("button", at))
            .px(UNIT * 3.)
            .py(UNIT)
            .line_height(LINE)
            .cursor_pointer()
            .border(HAIRLINE)
            .border_color(edge)
            .bg(ground)
            .text_color(if on { colors.on_fill } else { colors.foreground })
            .child(label.into())
            .on_click(cx.listener(move |view, _, window, cx| clicked(view, at, window, cx)))
    });
    div().flex().flex_wrap().gap(UNIT * 2.).children(buttons)
}

/// The most a dialog's list runs down before it scrolls.
const LISTED: Pixels = px(480.);

/// A dialog that lists lines of text to choose one from, as Edit from here lists messages: its title, what choosing does,
/// and a line for each, the cursor's lit. Where `follow`, the cursor's line scrolls into view. A click on a line tells
/// `clicked` which.
pub fn listing<V: 'static>(
    title: &'static str,
    said: &'static str,
    lines: &[(impl Sized, String)],
    cursor: usize,
    (focus, scroll, follow): (&gpui::FocusHandle, &gpui::ScrollHandle, bool),
    clicked: impl Fn(&mut V, usize, &mut Window, &mut Context<V>) + Clone + 'static,
    cx: &mut Context<V>,
) -> Div {
    let rows = lines.iter().enumerate().map(|(at, (_, text))| {
        let clicked = clicked.clone();
        row(("line", at), at == cursor, crate::look::one_line(text), None, cx)
            .on_click(cx.listener(move |view, _, window, cx| clicked(view, at, window, cx)))
    });
    if follow {
        scroll.scroll_to_item(cursor);
    }
    let list =
        div().id("lines").max_h(LISTED).overflow_y_scroll().track_scroll(scroll).flex().flex_col().children(rows);
    frame(title, None::<SharedString>, cx)
        .track_focus(focus)
        .child(note(said, cx).pl(MARGIN).pb(UNIT * 2.))
        .child(list)
        .child(div().h(MARGIN))
}
