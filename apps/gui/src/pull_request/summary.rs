//! The pull request summarized, as the terminal's pane lays it out top down: why it could not be read, its head, its
//! facts, its description, its checks, and its comments, newest first, each discussion a child of its own so that the
//! one marked can be brought into sight. Every word is the client library's [`words`]; prose is drawn as the
//! conversation draws a reply.
//!
//! Its head says how it stands in a pill, behind a drawing of that standing; each check is a line behind a mark for
//! how it went, the one that runs turning; and each discussion is a block, whose edge is lit while it is the one
//! marked.

use super::PullRequest;
use crate::look::{
    EMPHASIS, HAIRLINE, Look, MARGIN, READING, READING_LINE, SMALL, SMALL_CODE, UNIT, heading, one_line, round, tone,
};
use crate::parts::{self, Icon};
use crate::pictures;
use gpui::{
    AnyElement, App, Context, Div, HighlightStyle, InteractiveElement, IntoElement, ParentElement, Pixels,
    StatefulInteractiveElement, Styled, StyledText, div, prelude::FluentBuilder, px,
};
use gpui_component::text::TextView;
use lithium_client::data::{CheckStatus, Discussion, PullRequestDetail, PullRequestStanding, ThreadState};
use lithium_client::pictures::Hung;
use lithium_client::pull_request::prose::Block;
use lithium_client::pull_request::words::{self, Run};
use lithium_client::pull_request::{self as shared, PullRequestState};
use lithium_client::standing::ThreadStanding;

/// The width the name of a fact is given, as the terminal pads it to ten columns.
const FACT: Pixels = px(88.);

/// The children before the first discussion: why it could not be read, the head, the facts, the description, the
/// checks, the comments' heading, and the note that only part of them was read.
fn before_discussions(state: &PullRequestState, read: &PullRequestDetail) -> usize {
    usize::from(state.failed().is_some()) + 5 + usize::from(read.discussions_cut)
}

/// Which child of the summary the review thread is.
pub(super) fn child_of(state: &PullRequestState, thread: &str) -> Option<usize> {
    let read = state.read()?;
    let at = shared::shown(read, state.all()).position(|discussion| discussion.id.as_deref() == Some(thread))?;
    Some(before_discussions(state, read) + at)
}

pub(super) fn draw(pane: &PullRequest, cx: &mut Context<PullRequest>) -> impl IntoElement + use<> {
    let look = Look::global(cx);
    let (colors, tones) = (look.colors, look.tones);
    let state = &pane.state;
    let scroll = pane.scroll.clone();
    let width = scroll.bounds().size.width;
    let room = (width - MARGIN * 2.).max(UNIT);
    let mut children: Vec<AnyElement> = Vec::new();
    // What is said in place of the summary, or over one read before, stands at the margin the summary keeps.
    let instead = |said: &str, fault: bool, cx: &App| parts::instead(said.to_owned(), fault, cx).p_0();
    if let Some(failed) = state.failed() {
        children.push(instead(failed, true, cx).into_any_element());
    }
    match state.read() {
        None if state.failed().is_none() => children.push(instead(words::READING, false, cx).into_any_element()),
        None => {}
        Some(read) => {
            let now = crate::now_secs();
            children.push(head(read, pane.synced_lines(cx), now, cx).into_any_element());
            children.push(facts(read, cx).into_any_element());
            children.push(
                section(words::DESCRIPTION, None, cx)
                    .child(prose(pane, &state.prose.description, room, cx))
                    .into_any_element(),
            );
            children.push(section(words::CHECKS, None, cx).child(checks(read, cx)).into_any_element());
            let said = words::comments(read, state.all());
            let comments = section(&said.heading, said.hidden, cx)
                .when_some(said.none, |section, none| section.child(div().text_color(tones.note).child(none)));
            children.push(comments.into_any_element());
            if read.discussions_cut {
                let cut = div().text_size(SMALL).text_color(colors.warning).child(words::CUT);
                children.push(cut.into_any_element());
            }
            debug_assert_eq!(children.len(), before_discussions(state, read));
            for (at, discussion) in shared::shown(read, state.all()).enumerate() {
                children.push(self::discussion(discussion, at, pane, room, now, cx));
            }
        }
    }
    div()
        .when(!state.prose.images.is_empty(), |summary| {
            // Only layout knows the new width after the pane is resized or zoomed.
            summary.on_children_prepainted(move |_, window, _| {
                if width != scroll.bounds().size.width {
                    window.request_animation_frame();
                }
            })
        })
        .id("summary")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .track_scroll(&pane.scroll)
        .p(MARGIN)
        .flex()
        .flex_col()
        .gap(UNIT * 3.)
        .children(children)
}

impl PullRequest {
    /// The totals thread details show, drawn while the rest of a new reading is still on its way.
    fn synced_lines(&self, cx: &App) -> Option<(u64, u64)> {
        let snapshot = crate::daemons::Daemons::global(cx).snapshot();
        let of = super::shown(cx).and_then(|at| snapshot.thread(at))?;
        let thread = of.thread();
        let lines = self.state.id().in_thread(&thread)?.snapshot.as_ref()?.lines?;
        Some((lines.added, lines.removed))
    }
}

/// Words in their tones, as one text that wraps.
fn runs(runs: impl IntoIterator<Item = Run>, cx: &App) -> StyledText {
    let mut whole = String::new();
    let mut highlights = Vec::new();
    for run in runs.into_iter().filter(|run| !run.text.is_empty()) {
        let start = whole.len();
        whole.push_str(&run.text);
        let weight = run.bold.then_some(EMPHASIS);
        let style =
            HighlightStyle { color: Some(tone(run.tone, cx)), font_weight: weight, ..HighlightStyle::default() };
        highlights.push((start..whole.len(), style));
    }
    StyledText::new(whole).with_highlights(highlights)
}

/// How it stands, in a pill behind a drawing of that standing, then who opened it and when it last changed; where it
/// merges; and how much it changes, which a click shows, as C does.
fn head(read: &PullRequestDetail, synced: Option<(u64, u64)>, now: u64, cx: &mut Context<PullRequest>) -> Div {
    let look = Look::global(cx);
    let (colors, tones, mono) = (look.colors, look.tones, look.mono.clone());
    let drawn = match read.standing() {
        PullRequestStanding::Open => Icon::PullRequest,
        PullRequestStanding::Draft => Icon::PullRequestDraft,
        PullRequestStanding::Merged => Icon::Merged,
        PullRequestStanding::Closed => Icon::PullRequestClosed,
    };
    // The library says its standing first, then the rest after a dot, which the pill's outline stands in for.
    let mut said = words::head(read, now, &one_line).into_iter();
    let standing = said.next().map(|standing| {
        let color = tone(standing.tone, cx);
        let word = div().text_color(color).font_weight(EMPHASIS).child(standing.text);
        parts::pill(cx).child(parts::small_icon(drawn, color)).child(word)
    });
    let mut rest: Vec<Run> = said.collect();
    if let Some(first) = rest.first_mut() {
        first.text = first.text.trim_start_matches(" · ").to_owned();
    }
    // As high as the pill, so that its first line reads level with the pill's word.
    let rest = div().flex_1().min_w_0().line_height(UNIT * 6.).child(runs(rest, cx));
    let (added, removed) = synced.unwrap_or((read.additions, read.deletions));
    let size = div()
        .id("size")
        .flex()
        .items_center()
        .gap(UNIT * 2.)
        .cursor_pointer()
        .on_click(cx.listener(|pane, _, window, cx| pane.click_size(window, cx)))
        .child(parts::aside(words::files(read), cx))
        .child(parts::counts(added, removed, cx));
    let branches = div().min_w_0().truncate().font_family(mono).text_size(SMALL_CODE).text_color(colors.muted);
    div()
        .flex()
        .flex_col()
        .gap(UNIT * 1.5)
        .child(div().flex().items_start().gap(UNIT * 2.5).children(standing).child(rest))
        .child(
            div()
                .flex()
                .items_center()
                .gap(UNIT * 1.5)
                .child(parts::small_icon(Icon::Branch, tones.note))
                .child(branches.child(words::branches(read, &one_line))),
        )
        .child(div().flex().child(size))
}

/// The checks as one, the reviewers, and the labels, each by its name.
fn facts(read: &PullRequestDetail, cx: &App) -> Div {
    let note = Look::global(cx).tones.note;
    let rows = words::facts(read, &one_line).into_iter().map(|(name, said)| {
        div()
            .flex()
            .child(div().w(FACT).flex_none().text_color(note).child(name))
            .child(div().flex_1().min_w_0().child(runs(said, cx)))
    });
    div().flex().flex_col().gap(UNIT / 2.).children(rows.collect::<Vec<_>>())
}

/// A part of the summary under its name, ruled off from what is over it, with what is said of it at the right.
fn section(name: &str, right: Option<String>, cx: &App) -> Div {
    let right = right.map(|right| parts::aside(right, cx).flex_none());
    let top = div()
        .flex()
        .items_center()
        .justify_between()
        .gap(UNIT * 4.)
        .child(heading(name.to_owned()).min_w_0().truncate())
        .children(right);
    div().flex().flex_col().gap(UNIT * 2.).child(parts::rule(cx)).child(top.pt(UNIT))
}

/// Only the cells of a comparison table share a line. Every other picture has the width of the prose.
fn prose(pane: &PullRequest, blocks: &[Block], room: Pixels, cx: &mut Context<PullRequest>) -> Div {
    let mut view = div()
        .flex()
        .flex_col()
        .flex_none()
        .min_w_0()
        .gap(UNIT * 2.)
        .font_weight(gpui::FontWeight::NORMAL)
        .text_size(READING)
        .line_height(READING_LINE);
    for block in blocks {
        view = match block {
            Block::Markdown(at) => view.child(TextView::new(&pane.prose.parsed[*at]).image_source(pictures::no_source)),
            Block::Image(at) => view.child(embedded(pane, *at, room, cx)),
            Block::Row(cells) => {
                let gap = UNIT * 2.;
                let width = ((room + gap) / cells.len().max(1) as f32 - gap).max(UNIT);
                let mut row = div().flex().flex_none().items_start().gap(gap);
                for cell in cells {
                    row = row.child(div().flex_1().min_w_0().child(prose(pane, cell, width, cx)));
                }
                view.child(row)
            }
        };
    }
    view
}

fn embedded(pane: &PullRequest, at: usize, room: Pixels, cx: &mut Context<PullRequest>) -> AnyElement {
    let (source, label) = &pane.state.prose.images[at];
    let standing = pane.pictures.read(cx).peek(source);
    let drawing = pictures::drawn(standing, Hung::Said.shape(1), room, &one_line(label), false, None, cx);
    let (cache, source) = (pane.pictures.clone(), source.clone());
    div()
        .flex()
        .flex_none()
        .child(drawing)
        .on_children_prepainted(move |children, window, cx| {
            if children.first().is_some_and(|bounds| bounds.intersects(&window.content_mask().bounds))
                && let Some(thread) = super::shown(cx)
            {
                let cache = cache.read(cx);
                cache.standing(&source);
                if cache.wants() {
                    cache.ask(thread, cx);
                }
            }
        })
        .id(("pr-image", at))
        .cursor_pointer()
        .on_click(cx.listener(move |pane, _, _, cx| {
            cx.stop_propagation();
            pane.enlarge(at, cx);
        }))
        .into_any_element()
}

/// Each check by its mark and name, with its word at the right, in its tone.
fn checks(read: &PullRequestDetail, cx: &App) -> Div {
    let tones = Look::global(cx).tones;
    if read.checks.is_empty() {
        return div().text_color(tones.note).child(words::NO_CHECKS);
    }
    let rows = read.checks.iter().map(|check| {
        let (_, said, toned) = words::check(check.status);
        let color = tone(toned, cx);
        let drawn = |drawn: Icon| div().flex_none().child(parts::small_icon(drawn, color));
        let mark = match check.status {
            CheckStatus::Pending => parts::small_mark(ThreadStanding::In(ThreadState::Working), cx),
            CheckStatus::ActionRequired => drawn(Icon::Asking),
            CheckStatus::Success => drawn(Icon::Passed),
            CheckStatus::Failure => drawn(Icon::Failed),
            CheckStatus::Cancelled => drawn(Icon::Cancelled),
            CheckStatus::Skipped => drawn(Icon::Skipped),
            CheckStatus::Neutral => drawn(Icon::Neutral),
        };
        div()
            .h(UNIT * 6.)
            .flex()
            .items_center()
            .gap(UNIT * 2.)
            .child(mark)
            .child(div().flex_1().min_w_0().truncate().text_color(tones.rest).child(one_line(&check.name)))
            .child(div().flex_none().text_size(SMALL).text_color(color).child(said))
    });
    div().flex().flex_col().children(rows.collect::<Vec<_>>())
}

/// A discussion in a block, its replies set in under its first remark; a review thread can be clicked to mark it, and
/// the one marked has its edge lit, as what has the keys has, so that marking moves nothing.
fn discussion(
    discussion: &Discussion,
    held_at: usize,
    pane: &PullRequest,
    room: Pixels,
    now: u64,
    cx: &mut Context<PullRequest>,
) -> AnyElement {
    let tones = Look::global(cx).tones;
    let marked = discussion.id.as_deref().is_some_and(|id| pane.state.marked() == Some(id));
    let remarks = discussion.remarks.iter().enumerate().map(|(at, _)| {
        // The block gathers a remark's words under who said them, so only a reply steps in.
        div()
            .when(at > 0, |remark| remark.pl(UNIT * 4.))
            .child(runs(words::remark_head(discussion, at, now, &one_line), cx))
            .child(prose(
                pane,
                &pane.state.prose.remarks[&(held_at, at)],
                room - HAIRLINE * 2. - UNIT * if at > 0 { 10. } else { 6. },
                cx,
            ))
    });
    let remarks = remarks.collect::<Vec<_>>();
    let more = discussion.more.then(|| parts::aside(words::MORE_REPLIES, cx).pl(UNIT * 4.));
    // Rounded, it clips nothing, and what it holds keeps inside its padding.
    let view = div()
        .px(UNIT * 3.)
        .py(UNIT * 2.5)
        .rounded(round::BLOCK)
        .border(HAIRLINE)
        .border_color(if marked { tones.keyed } else { tones.line })
        .flex()
        .flex_col()
        .gap(UNIT * 2.)
        .children(remarks)
        .children(more);
    match discussion.id.clone() {
        Some(id) => view
            .id(gpui::SharedString::from(format!("thread {id}")))
            .cursor_pointer()
            .on_click(cx.listener(move |pane, _, window, cx| pane.click_thread(id.clone(), window, cx)))
            .into_any_element(),
        None => view.into_any_element(),
    }
}
