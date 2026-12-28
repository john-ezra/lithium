//! The pull request summarized, as the terminal's pane lays it out top down: why it could not be read, its head, its
//! facts, its description, its checks, and its comments, newest first, virtualized in a list so large PRs only lay out
//! the checks and discussions currently in sight. Every word is the client library's [`words`]; prose is drawn as the
//! conversation draws a reply.
//!
//! Its head says how it stands in a pill, behind a drawing of that standing; each check is a line behind a mark for
//! how it went, the one that runs turning; and each discussion is a block, whose edge is lit while it is the one
//! marked.

use super::{PullRequest, line};
use crate::look::{
    EMPHASIS, HAIRLINE, Look, MARGIN, READING, READING_LINE, SMALL, SMALL_CODE, UNIT, heading, round, tone,
};
use crate::parts::{self, Icon};
use gpui::{
    AnyElement, App, Context, Div, HighlightStyle, InteractiveElement, IntoElement, ParentElement, Pixels,
    StatefulInteractiveElement, Styled, StyledText, div, list, prelude::FluentBuilder, px,
};
use gpui_component::text::TextView;
use lithium_client::data::{
    CheckStatus, Discussion, PullRequestCheck, PullRequestDetail, PullRequestStanding, ThreadState,
};
use lithium_client::pull_request::words::{self, Run};
use lithium_client::pull_request::{self as shared, PullRequestState};
use lithium_client::standing::ThreadStanding;

/// The width the name of a fact is given, as the terminal pads it to ten columns.
const FACT: Pixels = px(88.);

/// One virtualized item of the pull request summary list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SummaryItem {
    Failed,
    Reading,
    Head,
    Facts,
    Description,
    ChecksHeading,
    Check(usize),
    CommentsHeading,
    DiscussionsCut,
    /// Original index in `read.discussions`.
    Discussion(usize),
}

/// Builds the flat item sequence for the virtualized summary list in O(checks + discussions).
pub(super) fn items(state: &PullRequestState) -> Vec<SummaryItem> {
    let mut items = Vec::new();
    if state.failed().is_some() {
        items.push(SummaryItem::Failed);
    }
    match state.read() {
        None if state.failed().is_none() => items.push(SummaryItem::Reading),
        None => {}
        Some(read) => {
            items.push(SummaryItem::Head);
            items.push(SummaryItem::Facts);
            items.push(SummaryItem::Description);
            items.push(SummaryItem::ChecksHeading);
            items.extend((0..read.checks.len()).map(SummaryItem::Check));
            items.push(SummaryItem::CommentsHeading);
            if read.discussions_cut {
                items.push(SummaryItem::DiscussionsCut);
            }
            let all = state.all();
            items.extend(
                read.discussions
                    .iter()
                    .enumerate()
                    .filter(|(_, discussion)| all || shared::kept(discussion))
                    .rev()
                    .map(|(held_at, _)| SummaryItem::Discussion(held_at)),
            );
        }
    }
    items
}

/// Which item of the virtualized summary the review thread is.
pub(super) fn item_of_thread(items: &[SummaryItem], state: &PullRequestState, thread: &str) -> Option<usize> {
    let read = state.read()?;
    items.iter().position(|item| match *item {
        SummaryItem::Discussion(held_at) => {
            read.discussions.get(held_at).and_then(|discussion| discussion.id.as_deref()) == Some(thread)
        }
        _ => false,
    })
}

pub(super) fn draw(pane: &PullRequest, cx: &mut Context<PullRequest>) -> impl IntoElement + use<> {
    let row = cx.processor(|pane: &mut PullRequest, at: usize, _window, cx| draw_item(pane, at, cx));
    list(pane.summary_list.clone(), move |at, window, cx| row(at, window, cx)).size_full()
}

fn draw_item(pane: &mut PullRequest, at: usize, cx: &mut Context<PullRequest>) -> AnyElement {
    let Some(&item) = pane.summary_items.get(at) else { return div().into_any_element() };
    let last = at + 1 == pane.summary_items.len();
    let look = Look::global(cx);
    let (colors, tones) = (look.colors, look.tones);
    // What is said in place of the summary, or over one read before, stands at the margin the summary keeps.
    let instead = |said: &str, fault: bool, cx: &App| parts::instead(said.to_owned(), fault, cx).p_0();
    let content: AnyElement = match item {
        SummaryItem::Failed => pane
            .state
            .failed()
            .map_or_else(|| div().into_any_element(), |failed| instead(failed, true, cx).into_any_element()),
        SummaryItem::Reading => instead(words::READING, false, cx).into_any_element(),
        SummaryItem::Head => match pane.state.read() {
            Some(read) => head(read, pane.synced_lines(cx), super::now(), cx).into_any_element(),
            None => div().into_any_element(),
        },
        SummaryItem::Facts => match pane.state.read() {
            Some(read) => facts(read, cx).into_any_element(),
            None => div().into_any_element(),
        },
        SummaryItem::Description => {
            section(words::DESCRIPTION, None, cx).children(prose(pane.prose.description())).into_any_element()
        }
        SummaryItem::ChecksHeading => match pane.state.read() {
            Some(read) => section(words::CHECKS, None, cx)
                .when(read.checks.is_empty(), |sec| sec.child(div().text_color(tones.note).child(words::NO_CHECKS)))
                .into_any_element(),
            None => div().into_any_element(),
        },
        SummaryItem::Check(index) => match pane.state.read().and_then(|read| read.checks.get(index)) {
            Some(check) => check_row(check, cx).into_any_element(),
            None => div().into_any_element(),
        },
        SummaryItem::CommentsHeading => match pane.state.read() {
            Some(read) => {
                let said = words::comments(read, pane.state.all());
                section(&said.heading, said.hidden, cx)
                    .when_some(said.none, |sec, none| sec.child(div().text_color(tones.note).child(none)))
                    .into_any_element()
            }
            None => div().into_any_element(),
        },
        SummaryItem::DiscussionsCut => {
            div().text_size(SMALL).text_color(colors.warning).child(words::CUT).into_any_element()
        }
        SummaryItem::Discussion(held_at) => discussion_item(pane, held_at, super::now(), cx),
    };
    let top_gap = match (at, item) {
        (0, _) => MARGIN,
        (_, SummaryItem::Check(0)) => UNIT * 2.,
        (_, SummaryItem::Check(_)) => px(0.),
        _ => UNIT * 3.,
    };
    div().w_full().px(MARGIN).pt(top_gap).when(last, |row| row.pb(MARGIN)).child(content).into_any_element()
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
    let mut said = words::head(read, now, &line).into_iter();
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
                .child(branches.child(words::branches(read, &line))),
        )
        .child(div().flex().child(size))
}

/// The checks as one, the reviewers, and the labels, each by its name.
fn facts(read: &PullRequestDetail, cx: &App) -> Div {
    let note = Look::global(cx).tones.note;
    let rows = words::facts(read, &line).into_iter().map(|(name, said)| {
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

/// Prose at the size a reply is read at.
fn prose(parsed: Option<&gpui::Entity<gpui_component::text::TextViewState>>) -> Option<Div> {
    parsed.map(|parsed| div().text_size(READING).line_height(READING_LINE).child(TextView::new(parsed)))
}

/// One check by its mark and name, with its word at the right, in its tone.
fn check_row(check: &PullRequestCheck, cx: &App) -> Div {
    let tones = Look::global(cx).tones;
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
        .child(div().flex_1().min_w_0().truncate().text_color(tones.rest).child(line(&check.name)))
        .child(div().flex_none().text_size(SMALL).text_color(color).child(said))
}

/// A discussion in a block, its replies set in under its first remark; a review thread can be clicked to mark it, and
/// the one marked has its edge lit, as what has the keys has, so that marking moves nothing.
fn discussion_item(pane: &mut PullRequest, held_at: usize, now: u64, cx: &mut Context<PullRequest>) -> AnyElement {
    let Some(discussion): Option<&Discussion> = pane.state.read().and_then(|read| read.discussions.get(held_at)) else {
        return div().into_any_element();
    };
    let marked = discussion.id.as_deref().is_some_and(|id| pane.state.marked() == Some(id));
    let id = discussion.id.clone();
    let more = discussion.more;
    // Prepare heads and lazily materialize markdown TextViewStates only for this visible discussion.
    let remark_count = discussion.remarks.len();
    let mut prepared = Vec::with_capacity(remark_count);
    for at in 0..remark_count {
        let head = words::remark_head(discussion, at, now, &line);
        let body = discussion.remarks[at].body.clone();
        prepared.push((head, body));
    }
    let remarks: Vec<Div> = prepared
        .into_iter()
        .enumerate()
        .map(|(at, (head, body))| {
            let parsed = pane.prose.remark(held_at, at, &body, cx);
            // The block gathers a remark's words under who said them, so only a reply steps in.
            div().when(at > 0, |remark| remark.pl(UNIT * 4.)).child(runs(head, cx)).children(prose(parsed.as_ref()))
        })
        .collect();
    let tones = Look::global(cx).tones;
    let more = more.then(|| parts::aside(words::MORE_REPLIES, cx).pl(UNIT * 4.));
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
    match id {
        Some(id) => view
            .id(gpui::SharedString::from(format!("thread {id}")))
            .cursor_pointer()
            .on_click(cx.listener(move |pane, _, window, cx| pane.click_thread(id.clone(), window, cx)))
            .into_any_element(),
        None => view.into_any_element(),
    }
}
