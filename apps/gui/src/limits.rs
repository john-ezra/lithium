//! A usage limit's window, as the details column and the usage dialog both draw it: in a row, or over a meter of its
//! own. And how much of anything is used, as a figure that says it is nearly spent or spent with a mark, which its
//! color alone would not tell.

use crate::look::{DETAIL, Look, SMALL_ICON, UNIT, tabular};
use crate::measure::Shaped;
use crate::parts::{self, Icon};
use gpui::{App, Div, FontWeight, Hsla, ParentElement, Pixels, SharedString, Styled, Window, div, px};
use lithium_client::limits::Gauge;
use lithium_client::measure::Measure;
use lithium_client::palette::Tone;

/// The mark before a figure in that tone, and what both are drawn in: none, in the color of text, until the tone
/// tells of something.
fn telling(tone: Tone, cx: &App) -> (Option<Icon>, Hsla) {
    let colors = Look::global(cx).colors;
    match tone {
        Tone::Warning => (Some(Icon::Near), colors.warning),
        Tone::Error => (Some(Icon::Spent), colors.error),
        _ => (None, colors.foreground),
    }
}

/// How much of something is used, at the right of the room it is given, its digits lining up under another's. One
/// that is nearly spent or spent has a mark before it.
pub fn figure(said: impl Into<SharedString>, tone: Tone, cx: &App) -> Div {
    let (mark, ink) = telling(tone, cx);
    div()
        .flex_none()
        .flex()
        .items_center()
        .justify_end()
        .gap(UNIT)
        .text_color(ink)
        .font_features(tabular())
        .children(mark.map(|mark| parts::small_icon(mark, ink)))
        .child(said.into())
}

/// A window's name, whole, in the color of text wherever it stands.
fn named(name: String, cx: &App) -> Div {
    div().flex_none().whitespace_nowrap().text_color(Look::global(cx).colors.foreground).child(name)
}

/// The window's name and when it resets, with how much of it is used at the right, over a meter as wide as they.
pub fn head(gauge: Gauge, cx: &App) -> Div {
    let used = gauge.figure().map(|(said, tone)| figure(said, tone, cx));
    let reset = gauge.reset.map(|reset| parts::aside(reset, cx).min_w_0().truncate());
    let said = div()
        .h(DETAIL)
        .flex()
        .items_center()
        .gap(UNIT * 2.)
        .child(named(gauge.name, cx))
        .children(reset)
        .child(div().flex_1())
        .children(used);
    let meter = gauge.used.map(|(used, tone)| div().pb(UNIT * 2.).child(parts::meter(used, tone, cx)));
    div().child(said).children(meter)
}

/// The columns that windows drawn in rows under one another share, so that their names, how much of each is used,
/// their meters and when they reset line up.
pub struct Columns {
    named: Pixels,
    figure: Pixels,
    reset: Pixels,
}

impl Columns {
    pub fn new<'a>(rows: impl IntoIterator<Item = &'a Gauge>, window: &Window, cx: &App) -> Self {
        let measure = Shaped::new(FontWeight::NORMAL, window, cx);
        let (mut named, mut reset, mut marked) = (0, px(0.), false);
        for gauge in rows {
            named = named.max(measure.width(&gauge.name));
            reset = reset.max(gauge.reset.as_deref().map_or(px(0.), |reset| parts::aside_wide(reset, window, cx)));
            marked |= gauge.figure().is_some_and(|(_, tone)| telling(tone, cx).0.is_some());
        }
        // Figures that line up are each as wide as the widest, which a nought is. Where any has a mark, all leave
        // its room.
        let mark = if marked { SMALL_ICON + UNIT } else { px(0.) };
        let figure = px(measure.width("000%") as f32) + mark;
        Self { named: px(named as f32), figure, reset: reset.ceil() }
    }

    /// In one row: the window's name, how much of it is used, a meter of that, and when it resets, which is cut short
    /// where the row is too narrow for them all.
    pub fn row(&self, gauge: Gauge, cx: &App) -> Div {
        let used = gauge.figure().map(|(said, tone)| figure(said, tone, cx));
        let meter = gauge.used.map(|(used, tone)| parts::meter(used, tone, cx));
        let reset = parts::aside(gauge.reset.unwrap_or_default(), cx);
        div()
            .h(DETAIL)
            .flex()
            .items_center()
            .child(named(gauge.name, cx).w(self.named))
            .child(div().w(self.figure).flex_none().ml(UNIT * 2.).children(used))
            .child(div().flex_1().min_w(px(0.)).px(UNIT * 3.).children(meter))
            .child(reset.w(self.reset).min_w_0().text_right().truncate())
    }
}
