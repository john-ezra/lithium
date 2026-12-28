//! What a dialog is drawn with, whichever it is. The shell floats a dialog over the window on the look's floating
//! surface, with its keys named in that surface's foot ([`parts::float`]), as it floats a confirmation; what is here
//! is drawn on that surface: the bar with the dialog's title and what is said at its right; the field at its head
//! that finds among its rows; the box its rows scroll in; the heading of a group of rows; a row, lit where the keys
//! are on it, with its name and what is said at its right; and what is said in place of rows or among them.
//!
//! The surface is rounded and clips nothing, so what is drawn on it stands clear of its edge: a row a little in from
//! it, and everything else at the dialog's margin.

use crate::look::{
    self, CHOICE, EMPHASIS, FINDING, GIVES_WAY, HAIRLINE, ICON, LINE, Look, MARGIN, ROW, SMALL, SMALL_LINE, UNIT,
};
use crate::parts::{self, Edge, Icon, Lit};
use gpui::{
    AnyElement, App, Context, Div, ElementId, Entity, Hsla, InteractiveElement, IntoElement, ListAlignment, ListOffset,
    ListSizingBehavior, ListState, ParentElement, Pixels, ScrollHandle, ScrollStrategy, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Svg, UniformListScrollHandle, Window, div, px, relative,
};
use gpui_component::input::{Input, InputState};
use std::ops::Range;

/// How wide a dialog of rows is.
pub const WIDE: Pixels = px(640.);

/// The most a dialog's rows run down before they scroll.
pub const TALL: Pixels = px(480.);

/// How far a row stands in from the dialog's edge: with the room at a row's own sides, the dialog's margin, so that
/// a row's words begin where a heading's do.
const INSET: Pixels = px(8.);

/// What a dialog shows, under its bar: the title, small and quiet, and what is said at the right of it. As wide as
/// a dialog of rows, and as tall as what it holds; where the window has less room than that, what it holds in a
/// [`list`] gives way and scrolls, under the bar and over the foot.
pub fn frame(title: impl IntoElement, status: Option<impl IntoElement>, cx: &App) -> Div {
    let look = Look::global(cx);
    // Cut short where it is words too long for the bar, and left unclipped, since a title of boxes may hang one into
    // the margin to keep its words in line with what is under them.
    let title = div()
        .flex_1()
        .min_w_0()
        .whitespace_nowrap()
        .text_ellipsis()
        .font_weight(EMPHASIS)
        .text_color(look.colors.muted)
        .child(title);
    let status = status
        .map(|status| div().flex_none().max_w(relative(0.5)).truncate().text_color(look.tones.note).child(status));
    // As high as a pill, which what is said at its right may be.
    let bar = parts::float_head()
        .min_h(UNIT * 9.)
        .flex()
        .items_center()
        .gap(UNIT * 4.)
        .text_size(SMALL)
        .line_height(SMALL_LINE)
        .child(title)
        .children(status);
    div().w(WIDE).max_w_full().min_h_0().self_start().flex().flex_col().child(bar)
}

/// The field at a dialog's head, typed into to find among its rows: an icon for what it does, then what is typed, at
/// the size of what is found by typing, with no box of its own and a hairline under it that rules the head off.
pub fn field(icon: Icon, input: &Entity<InputState>, cx: &App) -> Div {
    let look = Look::global(cx);
    let typed = Input::new(input).appearance(false).px_0().text_size(FINDING);
    div()
        .flex_none()
        .h(UNIT * 12.)
        .px(MARGIN)
        .flex()
        .items_center()
        .gap(UNIT * 2.5)
        .border_b(HAIRLINE)
        .border_color(look.tones.line)
        .child(parts::icon(icon, look.colors.muted))
        .child(div().flex_1().min_w_0().child(typed))
}

/// What a dialog holds under its bar where that is not a list of rows: clear of the bar over it and of the foot under
/// it, and laid top down. Where the window has no room for all of it, it is cut off at the foot.
pub fn body() -> Div {
    div().min_h_0().overflow_hidden().pt(UNIT).pb(UNIT * 3.).flex().flex_col()
}

/// A line typed into in a dialog's body, such as a thread's new name: a text field at the dialog's margin, with the
/// edge of what has the keys while it does (`keyed`).
pub fn typed(input: &Entity<InputState>, keyed: bool, cx: &App) -> Div {
    let edge = if keyed { Edge::Keyed } else { Edge::Rest };
    line_field(edge, cx).child(div().flex_1().min_w_0().child(Input::new(input).appearance(false).px_0()))
}

/// A line typed out of sight, such as a key: a text field at the dialog's margin that has the keys and shows `shown`
/// in place of what is typed, in `tone`: its marks, what it asks for while it is empty, or why it was refused.
pub fn hidden(shown: impl Into<SharedString>, tone: Hsla, cx: &App) -> Div {
    line_field(Edge::Keyed, cx).child(div().min_w_0().truncate().text_color(tone).child(shown.into()))
}

/// How wide the insertion mark of [`typing`] is.
const INSERTION: Pixels = px(1.5);

/// A line typed where no text field holds what is typed, as a code, a name or a secret's marks are the library's: a
/// text field at the dialog's margin that has the keys and shows `typed` with the insertion mark after it, as a text
/// field's own. `label`, where the line has one, says before that what the line is, in the note tone.
pub fn typing(label: Option<&str>, typed: impl Into<SharedString>, cx: &App) -> Div {
    let look = Look::global(cx);
    let label = label.map(|label| div().flex_none().mr(UNIT * 3.).text_color(look.tones.note).child(label.to_owned()));
    let typed = div().min_w_0().truncate().text_color(look.colors.foreground).child(typed.into());
    let mark = div().flex_none().w(INSERTION).h(LINE - UNIT).bg(look.colors.accent);
    line_field(Edge::Keyed, cx).children(label).child(typed).child(mark)
}

/// A text field of one line as a dialog draws one: its height and the room inside it. Its place is the caller's.
pub fn line(edge: Edge, cx: &App) -> Div {
    parts::field(edge, cx).h(CHOICE).px(UNIT * 2.5).flex().items_center()
}

/// A [`line`] at the dialog's margin.
fn line_field(edge: Edge, cx: &App) -> Div {
    line(edge, cx).flex_none().mx(MARGIN)
}

/// The box a dialog's rows scroll in, between its head and its foot, which stay where they are: as tall as its rows
/// up to [`TALL`], and less where the window has less room for the dialog.
pub fn list(id: impl Into<ElementId>, scroll: &ScrollHandle) -> Stateful<Div> {
    div()
        .id(id)
        .min_h_0()
        .max_h(TALL)
        .overflow_y_scroll()
        .track_scroll(scroll)
        .pt(UNIT)
        .pb(UNIT * 1.5)
        .flex()
        .flex_col()
}

/// State for a virtualized variable-height dialog list: tracks row height shape to skip resets on cursor moves,
/// and defers cursor reveal past layout resets or zero viewport height so items are never scrolled off-screen.
pub struct VirtualList {
    list: ListState,
    shape: Vec<(u8, usize)>,
    follow: bool,
    reset_scroll: bool,
}

impl Default for VirtualList {
    fn default() -> Self {
        Self::new()
    }
}

impl VirtualList {
    pub fn new() -> Self {
        Self {
            list: ListState::new(0, ListAlignment::Top, TALL),
            shape: Vec::new(),
            follow: false,
            reset_scroll: false,
        }
    }

    pub fn state(&self) -> ListState {
        self.list.clone()
    }

    /// Requests revealing the cursor row once viewport bounds are current.
    pub fn follow(&mut self) {
        self.follow = true;
    }

    /// Resets scroll to the top on the next sync, optionally revealing the cursor row afterwards.
    pub fn reset(&mut self, follow: bool) {
        self.list.reset(0);
        self.shape.clear();
        self.reset_scroll = true;
        self.follow = follow;
    }

    /// Syncs `shape` into the underlying [`ListState`] and reveals `cursor` safely once viewport bounds are known.
    pub fn sync<V: 'static>(
        &mut self,
        shape: Vec<(u8, usize)>,
        cursor: Option<usize>,
        window: &mut Window,
        cx: &mut Context<V>,
    ) {
        let mut reset = false;
        if self.reset_scroll || shape != self.shape {
            self.list.reset_with_uniform_height(shape.len(), CHOICE);
            self.shape = shape;
            self.reset_scroll = false;
            reset = true;
        }
        if !self.follow {
            return;
        }
        let Some(at) = cursor else {
            self.follow = false;
            return;
        };
        if reset || self.list.viewport_bounds().size.height <= px(0.) {
            cx.on_next_frame(window, |_, _, cx| cx.notify());
            return;
        }
        self.follow = false;
        if at > self.list.logical_scroll_top().item_ix && self.list.bounds_for_item(at).is_none() {
            self.list.scroll_to(ListOffset { item_ix: at, offset_in_item: px(0.) });
        } else {
            self.list.scroll_to_reveal_item(at);
        }
    }
}

/// The inner width of a dialog frame inside the scrim padding and floating border.
fn inner_width(window: &Window) -> Pixels {
    WIDE.min((window.viewport_size().width - MARGIN * 2. - HAIRLINE * 2.).max(px(0.)))
}

/// A virtualized dialog list for variable-height rows, sizing to its content up to [`TALL`] before scrolling.
/// Constrains each item to the dialog's inner width so wrapping rows measure at their real wrap width under
/// [`ListSizingBehavior::Infer`].
pub fn virtual_list(
    state: ListState,
    window: &Window,
    mut render_item: impl FnMut(usize, &mut Window, &mut App) -> AnyElement + 'static,
) -> gpui::List {
    let width = inner_width(window);
    gpui::list(state, move |at, window, cx| {
        let item = render_item(at, window, cx);
        if width > px(0.) { div().w(width).max_w_full().flex().flex_col().child(item).into_any_element() } else { item }
    })
    .with_sizing_behavior(ListSizingBehavior::Infer)
    .w_full()
    .min_h_0()
    .max_h(TALL)
    .pt(UNIT)
    .pb(UNIT * 1.5)
}

/// A virtualized dialog list for uniform-height rows, sizing to its content up to [`TALL`] before scrolling.
pub fn uniform_rows<R: IntoElement>(
    id: impl Into<ElementId>,
    count: usize,
    scroll: &UniformListScrollHandle,
    render_range: impl 'static + Fn(Range<usize>, &mut Window, &mut App) -> Vec<R>,
) -> gpui::UniformList {
    gpui::uniform_list(id, count, render_range)
        .track_scroll(scroll)
        .with_sizing_behavior(ListSizingBehavior::Infer)
        .w_full()
        .min_h_0()
        .max_h(TALL)
        .pt(UNIT)
        .pb(UNIT * 1.5)
}

/// The share of the window's height a page's rows run down before they scroll: what shows as many rows, now that a
/// row is a sixth higher, as the three fifths a page had before.
const PAGE: f32 = 0.7;

/// A [`list`] for what is read whole and not chosen from, as a page of Settings or the usage is: its rows run down
/// to a share of the window, and not to [`TALL`], so that a higher window shows more of them.
pub fn page(id: impl Into<ElementId>, scroll: &ScrollHandle, window: &Window) -> Stateful<Div> {
    list(id, scroll).max_h(window.viewport_size().height * PAGE)
}

/// Over a group of rows: a quiet label.
pub fn heading(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .flex_none()
        .h(ROW)
        .px(MARGIN)
        .pt(UNIT * 2.)
        .truncate()
        .text_size(SMALL)
        .line_height(SMALL_LINE)
        .font_weight(EMPHASIS)
        .text_color(Look::global(cx).tones.note)
        .child(text.into())
}

/// A group's [`heading`] where another group stands over it: ruled off from that one, at the dialog's margin.
pub fn ruled(heading: Div, cx: &App) -> Div {
    div().flex_none().pt(UNIT * 2.).child(parts::rule(cx).mx(MARGIN)).child(heading)
}

/// What is said of a row lit so on it, beside its name or at its right: small, and in the tone that reads on the
/// row.
pub fn beside(text: impl Into<SharedString>, on: Lit, cx: &App) -> Div {
    div().text_size(SMALL).text_color(on.note(cx)).child(text.into())
}

/// What a row holds beside its name, which gives way first where the two do not fit the row.
pub fn giving_way(beside: Div) -> Div {
    beside.min_w_0().flex_shrink(GIVES_WAY).truncate()
}

/// What a row holds beside its name that the name gives way to, up to half a dialog's width: what tells the row from
/// another of the same name.
pub fn kept(beside: Div) -> Div {
    beside.flex_none().max_w(WIDE / 2.).truncate()
}

/// A row's name where the row, lit so, is one of a setting's values: marked where it is the value in force, then
/// its name, and beside it what is said of it, which gives way first where the two do not fit.
pub fn valued(on: Lit, in_force: bool, name: impl Into<SharedString>, said: impl Into<SharedString>, cx: &App) -> Div {
    let accent = Look::global(cx).colors.accent;
    led(in_force.then(|| parts::icon(Icon::InForce, accent)), on, name, said, cx)
}

/// A row's name behind the room of a mark, which holds `mark` where the row has one: the mark of the value in force,
/// or an icon for what the row opens, which may bring more room with it. Then its name, and beside it what is said
/// of it, as [`valued`] lays them.
pub fn led(mark: Option<Svg>, on: Lit, name: impl Into<SharedString>, said: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .flex()
        .items_center()
        .gap(UNIT)
        .child(div().flex_none().min_w(ICON).h(ICON).children(mark))
        .child(div().min_w_0().truncate().child(name.into()))
        .child(giving_way(beside(said, on, cx).pl(UNIT * 1.5)))
}

/// How far in from the dialog's edge the name of a [`valued`] row begins, past the mark of the value in force.
pub fn set_in() -> Pixels {
    MARGIN + ICON + UNIT
}

/// Said among the rows, set in to where the names of [`valued`] rows begin.
pub fn note(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .flex_none()
        .pl(set_in())
        .pr(MARGIN)
        .text_color(Look::global(cx).colors.muted)
        .line_height(LINE)
        .child(text.into())
}

/// A row of a list: what it is named, and at its right what is said beside it. The row the keys are on is lit
/// (`true`, or how [`lit`] says a row is), and one that does nothing as things stand is quiet. Lines under it, such
/// as why a command cannot run, are added to it.
pub fn row(
    id: impl Into<ElementId>,
    on: impl Into<Lit>,
    name: impl IntoElement,
    said: Option<SharedString>,
    cx: &App,
) -> Stateful<Div> {
    let on = on.into();
    let said = said.map(|said| kept(beside(said, on, cx)));
    let first = div()
        .h(CHOICE)
        .flex()
        .items_center()
        .justify_between()
        .gap(UNIT * 4.)
        .child(div().min_w_0().flex_1().truncate().child(name))
        .children(said);
    let row = parts::entry(on, cx).id(id).flex_none().mx(INSET).child(first);
    if on == Lit::Off { row } else { row.cursor_pointer() }
}

/// How a [`row`] is lit: the one the keys are on, or as the rest.
pub fn lit(chosen: bool) -> Lit {
    chosen.into()
}

/// A line under the first of a row lit so, small and quiet, close under the row's name.
pub fn under(text: impl IntoElement, on: Lit, cx: &App) -> Div {
    div()
        .mt(-UNIT)
        .pb(UNIT * 1.5)
        .text_size(SMALL)
        .line_height(SMALL_LINE)
        .truncate()
        .text_color(on.note(cx))
        .child(text)
}

/// Said in place of rows, or under them.
pub fn said(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .flex_none()
        .px(MARGIN)
        .py(UNIT * 2.)
        .text_color(Look::global(cx).colors.muted)
        .line_height(LINE)
        .child(text.into())
}

/// A dialog that lists lines of text to choose one from, as Edit from here lists messages: its title, what choosing does,
/// and a line for each, the cursor's lit. Where `follow`, the cursor's line scrolls into view. A click on a line tells
/// `clicked` which.
pub fn listing<V: 'static>(
    title: &'static str,
    says: &'static str,
    lines: &[(impl Sized, String)],
    cursor: usize,
    (focus, scroll, follow): (&gpui::FocusHandle, &ScrollHandle, bool),
    clicked: impl Fn(&mut V, usize, &mut Window, &mut Context<V>) + Clone + 'static,
    cx: &mut Context<V>,
) -> Div {
    let rows = lines.iter().enumerate().map(|(at, (_, text))| {
        let clicked = clicked.clone();
        row(("line", at), at == cursor, look::one_line(text), None, cx)
            .on_click(cx.listener(move |view, _, window, cx| clicked(view, at, window, cx)))
    });
    if follow {
        scroll.scroll_to_item(cursor);
    }
    frame(title, None::<SharedString>, cx)
        .track_focus(focus)
        .child(said(says, cx).pb_0())
        .child(list("lines", scroll).children(rows))
}

/// Virtualized version of [`listing`] for uniform-height rows, constructing elements only for the visible range.
#[expect(
    clippy::too_many_arguments,
    reason = "mirrors listing with a zero-copy row accessor and uniform scroll handle"
)]
pub fn uniform_listing<V: 'static>(
    title: &'static str,
    says: &'static str,
    count: usize,
    line_at: impl Fn(&V, usize) -> Option<&str> + 'static,
    cursor: usize,
    (focus, scroll, follow): (&gpui::FocusHandle, &UniformListScrollHandle, bool),
    clicked: impl Fn(&mut V, usize, &mut Window, &mut Context<V>) + Clone + 'static,
    cx: &mut Context<V>,
) -> Div {
    if follow && count > 0 {
        scroll.scroll_to_item(cursor.min(count - 1), ScrollStrategy::Nearest);
    }
    let rows = uniform_rows(
        "lines",
        count,
        scroll,
        cx.processor(move |view: &mut V, shown: Range<usize>, _window, cx| {
            shown
                .filter_map(|at| {
                    let text = line_at(view, at)?;
                    let clicked = clicked.clone();
                    Some(
                        row(("line", at), at == cursor, look::one_line(text), None, cx)
                            .on_click(cx.listener(move |view, _, window, cx| clicked(view, at, window, cx))),
                    )
                })
                .collect()
        }),
    );
    frame(title, None::<SharedString>, cx).track_focus(focus).child(said(says, cx).pb_0()).child(rows)
}
