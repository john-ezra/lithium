//! The pull request summarized, as the terminal's pane lays it out top down: why it could not be read, its head, its
//! facts, its description, its checks, and its comments, newest first, each discussion a child of its own so that the
//! one marked can be brought into sight. Every word is the client library's [`words`]; prose is drawn as the
//! conversation draws a reply.

use super::{Prose, PullRequest, line};
use crate::look::{LINE, Look, UNIT, heading, tone};
use gpui::{
    AnyElement, App, Context, Div, FontWeight, HighlightStyle, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, StyledText, div, prelude::FluentBuilder, px,
};
use gpui_component::text::TextView;
use lithium_client::data::{Discussion, PullRequestDetail};
use lithium_client::details;
use lithium_client::pull_request::words::{self, Run};
use lithium_client::pull_request::{self as shared, PullRequestState};

/// The width the name of a fact is given, as the terminal pads it to ten columns.
const FACT: gpui::Pixels = px(88.);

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
    let colors = Look::global(cx).colors;
    let state = &pane.state;
    let mut children: Vec<AnyElement> = Vec::new();
    if let Some(failed) = state.failed() {
        children.push(div().text_color(colors.error).child(failed.to_owned()).into_any_element());
    }
    match state.read() {
        None if state.failed().is_none() => {
            children.push(div().text_color(colors.muted).child(words::READING).into_any_element());
        }
        None => {}
        Some(read) => {
            let now = super::now();
            children.push(head(read, pane.synced_lines(cx), now, cx).into_any_element());
            children.push(facts(read, cx).into_any_element());
            children.push(
                section(words::DESCRIPTION, None, cx)
                    .children(prose(pane.prose.description.as_ref()))
                    .into_any_element(),
            );
            children.push(section(words::CHECKS, None, cx).child(checks(read, cx)).into_any_element());
            let said = words::comments(read, state.all());
            let comments = section(&said.heading, said.hidden, cx)
                .when_some(said.none, |section, none| section.child(div().text_color(colors.muted).child(none)));
            children.push(comments.into_any_element());
            if read.discussions_cut {
                children.push(div().text_color(colors.warning).child(words::CUT).into_any_element());
            }
            debug_assert_eq!(children.len(), before_discussions(state, read));
            let held =
                |shown: &Discussion| read.discussions.iter().position(|discussion| std::ptr::eq(discussion, shown));
            for discussion in shared::shown(read, state.all()) {
                let at = held(discussion).unwrap_or_default();
                children.push(self::discussion(discussion, at, &pane.prose, state, now, cx));
            }
        }
    }
    div()
        .id("summary")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .track_scroll(&pane.scroll)
        .px(UNIT * 2.)
        .pb(UNIT * 2.)
        .flex()
        .flex_col()
        .gap(LINE / 2.)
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
fn runs(runs: Vec<Run>, cx: &App) -> StyledText {
    let mut whole = String::new();
    let mut highlights = Vec::new();
    for run in runs {
        let start = whole.len();
        whole.push_str(&run.text);
        let weight = run.bold.then_some(FontWeight::SEMIBOLD);
        let style =
            HighlightStyle { color: Some(tone(run.tone, cx)), font_weight: weight, ..HighlightStyle::default() };
        highlights.push((start..whole.len(), style));
    }
    StyledText::new(whole).with_highlights(highlights)
}

/// Its standing, who opened it, when it last changed, where it merges, and how much it changes, which a click shows,
/// as C does.
fn head(read: &PullRequestDetail, synced: Option<(u64, u64)>, now: u64, cx: &mut Context<PullRequest>) -> Div {
    let colors = Look::global(cx).colors;
    let (added, removed) = synced.unwrap_or((read.additions, read.deletions));
    let (added, removed) = details::lines(added, removed);
    let size = div()
        .id("size")
        .flex()
        .gap(UNIT * 2.)
        .cursor_pointer()
        .on_click(cx.listener(|pane, _, window, cx| pane.click_size(window, cx)))
        .child(div().text_color(colors.muted).child(words::files(read)))
        .child(
            div()
                .flex()
                .gap(UNIT)
                .child(div().text_color(colors.success).child(added))
                .child(div().text_color(colors.error).child(removed)),
        );
    div()
        .pt(UNIT * 2.)
        .child(runs(words::head(read, now, &line), cx))
        .child(div().truncate().text_color(colors.muted).child(words::branches(read, &line)))
        .child(div().flex().child(size))
}

/// The checks as one, the reviewers, and the labels, each by its name.
fn facts(read: &PullRequestDetail, cx: &App) -> Div {
    let colors = Look::global(cx).colors;
    let rows = words::facts(read, &line).into_iter().map(|(name, said)| {
        div()
            .flex()
            .child(div().w(FACT).flex_none().text_color(colors.muted).child(name))
            .child(div().flex_1().min_w_0().child(runs(said, cx)))
    });
    div().flex().flex_col().children(rows.collect::<Vec<_>>())
}

fn section(name: &str, right: Option<String>, cx: &App) -> Div {
    let colors = Look::global(cx).colors;
    let right = right.map(|right| div().flex_none().text_color(colors.muted).child(right));
    let top = div()
        .flex()
        .justify_between()
        .gap(UNIT * 4.)
        .child(heading(name.to_owned()).min_w_0().truncate())
        .children(right);
    div().flex().flex_col().gap(UNIT * 2.).child(top)
}

fn prose(parsed: Option<&gpui::Entity<gpui_component::text::TextViewState>>) -> Option<TextView> {
    parsed.map(TextView::new)
}

/// Each check by its mark and name, with its word at the right, in its tone.
fn checks(read: &PullRequestDetail, cx: &App) -> Div {
    let colors = Look::global(cx).colors;
    if read.checks.is_empty() {
        return div().text_color(colors.muted).child(words::NO_CHECKS);
    }
    let rows = read.checks.iter().map(|check| {
        let (mark, said, toned) = words::check(check.status);
        let color = tone(toned, cx);
        div()
            .flex()
            .gap(UNIT * 2.)
            .child(div().flex_none().w(UNIT * 4.).text_color(color).child(mark))
            .child(div().flex_1().min_w_0().truncate().child(line(&check.name)))
            .child(div().flex_none().text_color(color).child(said))
    });
    div().flex().flex_col().children(rows.collect::<Vec<_>>())
}

/// A discussion, its replies set in under its first remark; a review thread can be clicked to mark it, and the one
/// marked has a bar at its left, in the place of the margin so that marking moves nothing.
fn discussion(
    discussion: &Discussion,
    held_at: usize,
    prose: &Prose,
    state: &PullRequestState,
    now: u64,
    cx: &mut Context<PullRequest>,
) -> AnyElement {
    let colors = Look::global(cx).colors;
    let marked = discussion.id.as_deref().is_some_and(|id| state.marked() == Some(id));
    let remarks = discussion.remarks.iter().enumerate().map(|(at, _)| {
        let body = prose.remarks.get(&(held_at, at)).map(TextView::new).map(|said| div().pl(UNIT * 4.).child(said));
        div()
            .when(at > 0, |remark| remark.pl(UNIT * 4.))
            .child(runs(words::remark_head(discussion, at, now, &line), cx))
            .children(body)
    });
    let more = discussion.more.then(|| div().pl(UNIT * 4.).text_color(colors.muted).child(words::MORE_REPLIES));
    let view = div()
        .border_l(px(2.))
        .border_color(if marked { colors.accent } else { gpui::transparent_black() })
        .pl(UNIT * 2.)
        .flex()
        .flex_col()
        .gap(UNIT)
        .children(remarks.collect::<Vec<_>>())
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
