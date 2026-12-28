//! An approval's details, as the terminal interface pages them: what each attachment holds, in a scroll area that
//! Ctrl+PageUp and Ctrl+PageDown move a page at a time. Where the daemon stored them cut short, with a preview, the
//! preview shows with a line under it saying so, and Ctrl+PageDown reads them whole from the thread's machine first.
//! When to page and what is said of loading are the client library's, in [`lithium_client::review`].

use crate::conversation::held;
use crate::daemons::Daemons;
use crate::look::{CODE, HAIRLINE, Look, SMALL_LINE, UNIT, round};
use crate::parts;
use gpui::{
    App, Div, InteractiveElement, ParentElement, Pixels, ScrollHandle, StatefulInteractiveElement, Styled, div, point,
    px,
};
use lithium_client::client::{Notice, Outcome, Ticket};
use lithium_client::data::{Attachment, ContentHash, Item};
use lithium_client::link::DROPPED;
use lithium_client::machine::Machine;
use lithium_client::response::Response;
use lithium_client::response::files::FilesResponse;
use lithium_client::review::{LOADING, PREVIEW_ONLY, load_failed};
use std::collections::HashMap;

/// How many lines of the details show before they scroll, which is also the page Ctrl+PageDown turns.
const LINES: f32 = 13.;

/// The room those lines take.
fn room() -> Pixels {
    SMALL_LINE * LINES
}

/// Reading a stored attachment whole.
enum Whole {
    Reading(Ticket),
    Read(String),
    /// In words for the user.
    Failed(String),
}

#[derive(Default)]
pub(super) struct Details {
    read: HashMap<ContentHash, Whole>,
    scroll: ScrollHandle,
    /// They run past their room, as last laid out.
    longer: bool,
}

impl Details {
    /// Of another request: from the top.
    pub(super) fn reset(&mut self) {
        self.scroll.set_offset(point(px(0.), px(0.)));
    }

    /// Of another thread: what was read of the last one's is let go.
    pub(super) fn forget(&mut self) {
        self.read.clear();
        self.reset();
    }

    /// The attachment stored cut short whose whole text has not been read, the last of them, as the terminal loads.
    fn cut_short(&self, item: &Item) -> Option<ContentHash> {
        item.attachments.iter().rev().find_map(|attachment| match attachment {
            Attachment::Stored { sha256, preview: Some(_), .. }
                if !matches!(self.read.get(sha256), Some(Whole::Read(_))) =>
            {
                Some(*sha256)
            }
            _ => None,
        })
    }

    /// Whether the keys line names Ctrl+PageDown as loading them whole, and whether they page.
    pub(super) fn paging(&self, item: &Item) -> (bool, bool) {
        (self.cut_short(item).is_some(), self.longer)
    }

    /// A page on or back; on, where they are stored cut short, reads them whole from `machine` instead. Says whether
    /// what shows changed.
    pub(super) fn page(&mut self, on: bool, item: &Item, machine: Machine, cx: &App) -> bool {
        if on && let Some(sha256) = self.cut_short(item) {
            if matches!(self.read.get(&sha256), Some(Whole::Reading(_))) {
                return false;
            }
            let read = match Daemons::global(cx).client() {
                Some(client) => Whole::Reading(client.read_attachment(machine, sha256)),
                None => Whole::Failed(lithium_client::daemons::NotSent::Down.to_string()),
            };
            self.read.insert(sha256, read);
            return true;
        }
        let (offset, most) = (self.scroll.offset(), self.scroll.max_offset());
        let by = if on { room() - SMALL_LINE } else { SMALL_LINE - room() };
        self.scroll.set_offset(point(offset.x, (offset.y - by).clamp(-most.y, px(0.))));
        true
    }

    /// What came of reading one whole, if it was one of these. Says whether it was.
    pub(super) fn heard(&mut self, notice: &Notice) -> bool {
        let Notice::Answered { ticket, outcome, .. } = notice else { return false };
        let reading = self.read.iter().find_map(|(sha256, read)| match read {
            Whole::Reading(asked) if asked == ticket => Some(*sha256),
            _ => None,
        });
        let Some(sha256) = reading else { return false };
        let read = match outcome {
            Outcome::Response(Response::Files(FilesResponse::Content { read: Ok(bytes), .. })) => {
                Whole::Read(String::from_utf8_lossy(&bytes.0).into_owned())
            }
            Outcome::Response(Response::Files(FilesResponse::Content { read: Err(why), .. }))
            | Outcome::Response(Response::Refused(why)) => Whole::Failed(why.clone()),
            Outcome::NotSent(not_sent) => Whole::Failed(not_sent.to_string()),
            Outcome::Dropped => Whole::Failed(DROPPED.to_owned()),
            _ => return false,
        };
        self.read.insert(sha256, read);
        true
    }

    /// Whether they run past their room, as just laid out. Says whether that changed.
    pub(super) fn measured(&mut self) -> bool {
        let longer = self.scroll.max_offset().y > px(0.);
        std::mem::replace(&mut self.longer, longer) != longer
    }

    /// Each attachment's text in a well sunk into the request, a stored one's whole once read, else its preview, and
    /// under the well a line saying how reading it whole stands while it is not.
    pub(super) fn drawn(&self, item: &Item, cx: &App) -> Option<Div> {
        if item.attachments.is_empty() {
            return None;
        }
        let look = Look::global(cx);
        let (colors, tones, mono) = (look.colors, look.tones, look.mono.clone());
        let parts = item.attachments.iter().map(|attachment| match attachment {
            Attachment::Stored { sha256, preview: Some(preview), .. } => match self.read.get(sha256) {
                Some(Whole::Read(whole)) => whole.clone(),
                _ => preview.clone(),
            },
            attachment => held(attachment).unwrap_or_else(|instead| instead),
        });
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
            .children(parts.map(|part| div().child(part)));
        let well = div().px(UNIT * 3.).py(UNIT * 2.).rounded(round::BLOCK).border(HAIRLINE);
        let well = well.border_color(tones.line).bg(tones.well).child(text);
        let status = self.cut_short(item).map(|sha256| match self.read.get(&sha256) {
            Some(Whole::Reading(_)) => LOADING.to_owned(),
            Some(Whole::Failed(why)) => load_failed(why),
            _ => PREVIEW_ONLY.to_owned(),
        });
        let status = status.map(|status| parts::aside(status, cx));
        Some(div().flex().flex_col().gap(UNIT).child(well).children(status))
    }
}
