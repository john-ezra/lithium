//! Settings and Help share a sidebar beside a page. A narrow window shows just the side taking the keys.

use super::line;
use crate::look::{HAIRLINE, HEAD, Look, MARGIN, READING, TEXT, TITLE_WEIGHT, UNIT};
use crate::parts::{self, Edge, Icon};
use gpui::prelude::FluentBuilder;
use gpui::{
    App, Div, ElementId, Entity, FocusHandle, InteractiveElement, IntoElement, ParentElement, Stateful, Styled, Window,
    div, px,
};
use gpui_component::input::{Input, InputState};

pub fn panel(window: &Window, focus: &FocusHandle) -> (Div, bool) {
    let size = window.viewport_size();
    let wide = size.width >= px(720.);
    let panel = div()
        .w(px(840.))
        .max_w_full()
        .h((size.height * 0.7).min(px(576.)))
        .min_h_0()
        .self_start()
        .flex()
        .when(!wide, |dialog| dialog.flex_col())
        .track_focus(focus)
        .text_size(TEXT);
    (panel, wide)
}

pub fn title(text: impl IntoElement) -> Div {
    div().min_w_0().truncate().font_weight(TITLE_WEIGHT).text_size(READING).child(text)
}

pub fn bar() -> Div {
    div().flex_none().h(HEAD + UNIT * 2.).px(MARGIN).flex().items_center().gap(UNIT * 2.)
}

pub fn sidebar(wide: bool, cx: &App) -> Div {
    div()
        .flex()
        .flex_col()
        .min_h_0()
        .when(wide, |nav| nav.w(px(216.)).flex_none().border_r(HAIRLINE).border_color(Look::global(cx).tones.line))
}

pub fn search(id: impl Into<ElementId>, field: &Entity<InputState>, enabled: bool, cx: &App) -> Stateful<Div> {
    let input = Input::new(field).appearance(false).disabled(!enabled).px_0().text_size(TEXT);
    line(Edge::Rest, cx)
        .id(id)
        .flex_none()
        .mx(UNIT * 3.)
        .mb(UNIT * 2.)
        .gap(UNIT * 2.)
        .child(parts::small_icon(Icon::Search, Look::global(cx).colors.muted))
        .child(div().flex_1().min_w_0().child(input))
}
