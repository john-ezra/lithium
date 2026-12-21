//! The row under a new thread's box, saying where it will run, from the client library's
//! [`lithium_client::placement`], each part opening the chooser of what it says. And, as the terminal interface does,
//! the asking of where the new thread's folder stands in Git, which the row and the branch chooser read: at once when
//! the new thread is in another folder, and every two seconds while nothing is being asked, so that a branch changed
//! outside Lithium shows.

use super::{ChooserPage, MessageBox, chooser};
use crate::daemons::Daemons;
use crate::look::{LANE, Look, MARGIN, SMALL, UNIT};
use gpui::{App, Context, Div, ParentElement, Styled, Task, div};
use lithium_client::machine::FolderAt;
use lithium_client::message_box::RunSettings;
use lithium_client::placement::{self, Part};
use std::time::Duration;

const HEADS_EVERY: Duration = Duration::from_secs(2);

/// Asks where the new thread's folder stands: at once where it is not `asked`, the folder last asked of, and else
/// only with `again` while nothing is being asked. Its branches are asked once Git says it is in a repository.
pub(super) fn look(asked: &mut Option<FolderAt>, again: bool, cx: &App) {
    let daemons = Daemons::global(cx);
    let now = placement::folder(&ChooserPage::of(None, cx));
    let moved = now != *asked;
    asked.clone_from(&now);
    let (Some(at), Some(client)) = (now, daemons.client()) else { return };
    let snapshot = daemons.snapshot();
    if moved || (again && snapshot.head_unasked()) {
        client.ask_head(at.machine, at.folder.clone());
    }
    if placement::wants_branches(snapshot.head(at.clone()).as_ref(), snapshot.branches(at.clone()).as_ref()) {
        client.ask_branches(at.machine, at.folder);
    }
}

/// Looks again every two seconds, for as long as the box is.
pub(super) fn watch(cx: &mut Context<MessageBox>) -> Task<()> {
    cx.spawn(async move |message_box, cx| {
        loop {
            cx.background_executor().timer(HEADS_EVERY).await;
            if message_box.update(cx, |message_box, cx| look(&mut message_box.placed, true, cx)).is_err() {
                break;
            }
        }
    })
}

/// The row, where the page shows a new thread with a folder: its machine and workspace at the left, and its branch and
/// permission mode at the right, lined up with the text in the box.
pub(super) fn row(runs: Option<&RunSettings>, inset: gpui::Pixels, cx: &mut Context<MessageBox>) -> Option<Div> {
    let mode = runs.map(|runs| runs.mode.as_str());
    let row = placement::row(&ChooserPage::of(None, cx), mode)?;
    let colors = Look::global(cx).colors;
    let mut side = |parts: Vec<Part>, id: &'static str| {
        let mut drawn = div().flex().items_center().gap(UNIT * 2.).min_w_0().overflow_hidden().whitespace_nowrap();
        for (at, part) in parts.into_iter().enumerate() {
            if at > 0 {
                drawn = drawn.child(div().text_color(colors.border).child("│"));
            }
            drawn = drawn.child(chooser((id, at), part.said, colors.muted, part.opens, cx));
        }
        drawn
    };
    let (left, right) = (side(row.left, "placed-left"), side(row.right, "placed-right"));
    let row = div().w_full().max_w(LANE).flex().justify_between().gap(UNIT * 4.).text_size(SMALL);
    Some(row.pl(MARGIN + inset).pr(MARGIN).pt(UNIT * 2.).child(left).child(right))
}
