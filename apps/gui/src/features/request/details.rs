//! An approval's details, as the terminal interface pages them: what each attachment holds, in a scroll area that
//! Ctrl+PageUp and Ctrl+PageDown move a page at a time. Where the daemon stored them cut short, with a preview, the
//! preview shows with a line under it saying so, and Ctrl+PageDown reads them whole from the thread's machine first.
//! What was read, when to page and what is said of loading are the client library's, in
//! [`lithium_client::review::details`].

use crate::daemons::Daemons;
use crate::look::{CODE, Look, SMALL_LINE, UNIT};
use crate::parts;
use gpui::{
    App, Div, InteractiveElement, ParentElement, Pixels, ScrollHandle, StatefulInteractiveElement, Styled, div, point,
    px,
};
use lithium_client::client::Notice;
use lithium_client::data::Item;
use lithium_client::machine::Machine;
use lithium_client::review::details;

/// How many lines of the details show before they scroll, which is also the page Ctrl+PageDown turns.
const LINES: f32 = 13.;

/// The room those lines take.
fn room() -> Pixels {
    SMALL_LINE * LINES
}

#[derive(Default)]
pub(super) struct Details {
    held: details::Details,
    scroll: ScrollHandle,
}

impl Details {
    /// Of another request: from the top.
    pub(super) fn reset(&mut self) {
        self.scroll.set_offset(point(px(0.), px(0.)));
    }

    /// Of another thread: what was read of the last one's is let go.
    pub(super) fn forget(&mut self) {
        self.held.forget();
        self.reset();
    }

    /// Whether the next page reads the full attachment and whether the details scroll.
    pub(super) fn paging(&self, item: &Item) -> (bool, bool) {
        (self.held.is_cut_short(item), self.scroll.max_offset().y > px(0.))
    }

    /// A page on or back; on, where they are stored cut short, reads them whole from `machine` instead. Says whether
    /// what shows changed.
    pub(super) fn page(&mut self, on: bool, item: &Item, machine: Machine, cx: &App) -> bool {
        if on && self.held.is_cut_short(item) {
            return self.held.read(Daemons::global(cx).client(), machine, item);
        }
        let (offset, most) = (self.scroll.offset(), self.scroll.max_offset());
        let by = if on { room() - SMALL_LINE } else { SMALL_LINE - room() };
        self.scroll.set_offset(point(offset.x, (offset.y - by).clamp(-most.y, px(0.))));
        true
    }

    /// What came of reading one whole, if it was one of these. Says whether it was.
    pub(super) fn heard(&mut self, notice: &Notice) -> bool {
        self.held.heard(notice)
    }

    /// Each attachment's text in a well sunk into the request, a stored one's whole once read, else its preview, and
    /// under the well a line saying how reading it whole stands while it is not.
    pub(super) fn drawn(&self, item: &Item, cx: &App) -> Option<Div> {
        if item.attachments.is_empty() {
            return None;
        }
        let look = Look::global(cx);
        let (colors, mono) = (look.colors, look.mono.clone());
        // What scrolls is a box of its own inside the well's padding, so that nothing of it shows past a corner.
        let text = div()
            .id("details")
            .max_h(room())
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .font_family(mono)
            .text_size(CODE)
            .line_height(SMALL_LINE)
            .text_color(colors.muted)
            .children(self.held.texts(item).into_iter().map(|part| div().child(part)));
        let well = parts::well(cx).px(UNIT * 3.).py(UNIT * 2.).child(text);
        let status = self.held.status(item).map(|status| parts::aside(status, cx));
        Some(div().flex().flex_col().gap(UNIT).child(well).children(status))
    }
}
