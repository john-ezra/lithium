//! The dialog or confirmation above the workspace. A large picture covers the whole window.

use super::{DialogLayout, OVER_FROM, Shell};
use crate::frame;
use crate::keys::DialogKind;
use crate::look::{Look, MARGIN};
use crate::parts;
use gpui::{
    AnyElement, Context, IntoElement, ParentElement, StatefulInteractiveElement, Styled, Window, deferred, div,
    prelude::*,
};

impl Shell {
    /// The layer over everything: the confirmation asked, or else the dialog shown, over a scrim that dims what it
    /// covers and keeps the pointer from it. What floats on it stands clear of the window's edges, however small the
    /// window.
    pub(super) fn layer(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let shown: AnyElement = match self.confirmation(cx) {
            Some(confirmation) => confirmation.into_any_element(),
            None => self.dialog_view(self.dialog?)?.view.clone().into_any_element(),
        };
        let base = Look::global(cx).tones.base;
        let covers = self.dialog == Some(DialogKind::Large) && self.confirming.is_none();
        // A confirmation is as tall as its question. A scrolling dialog or update review gives way to the window.
        let shown = if covers {
            div().size_full().bg(base).pt(frame::top(window)).child(shown)
        } else {
            let fits = self.confirming.as_ref().is_none_or(|asking| asking.reviewing_updates());
            parts::float(cx).max_w_full().flex().flex_col().when(fits, |frame| frame.max_h_full()).child(shown)
        };
        let centered = self.confirming.is_none() && self.dialog_layout == DialogLayout::Centered;
        let layer = parts::shade("layer", shown, cx)
            .when(self.dialog_layout == DialogLayout::Welcome, |layer| layer.bg(base))
            .p(MARGIN)
            .map(|layer| if centered { layer.items_center() } else { layer.pt(OVER_FROM) })
            .when(covers, |layer| layer.p_0().items_stretch())
            .on_click(cx.listener(|shell, _, window, cx| {
                if shell.confirming.is_some() {
                    shell.decided(0, window, cx);
                } else {
                    shell.put_away_dialog(window, cx);
                    shell.give_keys(window, cx);
                }
            }));
        Some(deferred(layer).with_priority(1).into_any_element())
    }
}
