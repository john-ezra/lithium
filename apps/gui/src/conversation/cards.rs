//! The cards of the tasks the agent delegated, after the item that delegated them, as the terminal interface shows
//! them: each on a bar, saying how it stands, what it is and what it runs on, and the opening of what it gave back.
//! Tasks delegated together show as one group, its line counting how they stand, that opens to their cards.

use super::Conversation;
use super::choosing::Mark;
use super::rows::{Drawing, mark_line};
use crate::daemons::Daemons;
use crate::feature::Ask;
use crate::look::{LINE, Look, UNIT, one_line};
use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled, div, px,
};
use lithium_client::agents::task_name;
use lithium_client::conversation::words;
use lithium_client::data::{Task, TaskStatus};

pub(super) fn group(tasks: &[u32], opened: bool, drawing: &Drawing, cx: &mut Context<Conversation>) -> AnyElement {
    let colors = Look::global(cx).colors;
    let held: Vec<&Task> = tasks.iter().filter_map(|id| drawing.thread.task(*id)).collect();
    let cards = opened.then(|| held.iter().map(|task| card(task, drawing, cx)).collect::<Vec<_>>());
    if held.len() < 2 {
        return div().pl(UNIT * 3.).children(cards.into_iter().flatten()).into_any_element();
    }
    let active = held.iter().any(|task| task.ended.is_none());
    let failed = held.iter().any(|task| task.ended.as_ref().is_some_and(|ended| ended.status == TaskStatus::Failed));
    let ran = words::ran_together(&held, drawing.now).map(words::elapsed);
    let heading = [Some(words::group_heading(&held)), ran].into_iter().flatten().collect::<Vec<_>>().join(" · ");
    let color = match (active, failed) {
        (true, _) => colors.accent,
        (false, true) => colors.error,
        (false, false) => colors.muted,
    };
    let lead = tasks[0];
    let head = div()
        .border_l(px(2.))
        .border_color(colors.muted)
        .pl(UNIT * 3.)
        .child(mark_line((if opened { "▾" } else { "▸" }, colors.muted), &heading, colors.muted))
        .child(div().pl(UNIT * 4.).line_height(LINE).text_color(color).child(words::group_standing(&held)))
        .when_some(drawing.chosen(Mark::Group(lead), cx), |head, chosen| head.bg(chosen))
        .id(("cards", lead))
        .cursor_pointer()
        .on_click(cx.listener(move |conversation, _, _, cx| conversation.toggle_group(lead, cx)));
    let members = cards.map(|cards| div().pl(UNIT * 4.).flex().flex_col().gap(LINE).children(cards));
    div().pl(UNIT * 3.).flex().flex_col().gap(LINE).child(head).children(members).into_any_element()
}

/// Clicked, the card opens the thread the task runs in, where it is known.
fn card(task: &Task, drawing: &Drawing, cx: &mut Context<Conversation>) -> AnyElement {
    let colors = Look::global(cx).colors;
    let on = drawing.at.machine;
    let snapshot = Daemons::global(cx).snapshot();
    let child = snapshot.child(on, task.clone());
    let model = task.selection.as_ref().and_then(|_| snapshot.child_model(on, task.clone()));
    let machine = snapshot.child_machine_name(on, task.clone());
    let runs_on = words::runs_on(task, model, machine.as_deref(), one_line);
    let detail = words::card_detail(task, one_line);
    let standing = div()
        .flex()
        .child(div().flex_1().child(words::card_standing(task, drawing.now)))
        .children(child.map(|_| div().text_color(colors.muted).child("›")));
    let card = div()
        .border_l(px(2.))
        .border_color(colors.muted)
        .pl(UNIT * 3.)
        .line_height(LINE)
        .child(standing)
        .child(div().child(one_line(task_name(task))))
        .child(div().child(runs_on))
        .children((!detail.is_empty()).then(|| div().text_color(colors.muted).child(detail.join("\n"))))
        .when_some(drawing.chosen(Mark::Card(task.id), cx), |card, chosen| card.bg(chosen))
        .id(("card", task.id));
    match child {
        Some(child) => {
            card.cursor_pointer().on_click(cx.listener(move |_, _, _, cx| cx.emit(Ask::Open(child)))).into_any_element()
        }
        None => card.into_any_element(),
    }
}
