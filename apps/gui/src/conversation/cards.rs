//! The cards of the tasks the agent delegated, after the item that delegated them: each a card whose head says what
//! the task is and how it stands, by a mark and in words, over what it runs on and the opening of what it gave back.
//! Tasks delegated together show as one group, its line counting how they stand, that opens to their cards.

use super::Conversation;
use super::choosing::Mark;
use super::rows::{Drawing, Line, steps_side};
use crate::daemons::Daemons;
use crate::feature::Ask;
use crate::look::{EMPHASIS, LINE, Look, SMALL, SMALL_LINE, TEXT, UNIT, one_line};
use crate::parts::{self, Icon, Lit};
use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement, Pixels, StatefulInteractiveElement, Styled,
    div, px,
};
use lithium_client::agents::task_name;
use lithium_client::conversation::words;
use lithium_client::data::{Task, TaskStatus, ThreadState};
use lithium_client::standing::ThreadStanding;

pub(super) fn group(tasks: &[u32], opened: bool, drawing: &Drawing, cx: &mut Context<Conversation>) -> AnyElement {
    let held: Vec<&Task> = tasks.iter().filter_map(|id| drawing.thread.task(*id)).collect();
    let cards = opened.then(|| held.iter().map(|task| card(task, drawing, cx)).collect::<Vec<_>>());
    if held.len() < 2 {
        return div().children(cards.into_iter().flatten()).into_any_element();
    }
    let active = held.iter().any(|task| task.ended.is_none());
    let any_failed =
        held.iter().any(|task| task.ended.as_ref().is_some_and(|ended| ended.status == TaskStatus::Failed));
    let ran = words::ran_together(&held, drawing.now).map(words::elapsed);
    let heading = [Some(words::group_heading(&held)), ran].into_iter().flatten().collect::<Vec<_>>().join(" · ");
    let lead = tasks[0];
    let error = Look::global(cx).colors.error;
    let line = Line::new(drawing.lit(Mark::Group(lead)), opened || active, false, cx);
    let head = line
        .row(Line::fold(opened), cx)
        .child(line.said(&heading))
        .child(line.aside(format!("· {}", words::group_standing(&held))))
        // The line's own words count what failed; the icon draws the eye to them.
        .children((any_failed && !active).then(|| parts::small_icon(Icon::Failed, error)))
        .id(("cards", lead))
        .cursor_pointer()
        .on_click(cx.listener(move |conversation, _, _, cx| conversation.toggle_group(lead, cx)));
    let members = cards.map(|cards| div().flex().flex_col().gap(UNIT * 2.).children(cards));
    let head = div().px(steps_side()).child(head);
    div().flex().flex_col().gap(UNIT * 2.).child(head).children(members).into_any_element()
}

/// How a task stands, with the mark the list of agents gives one that stands so.
fn stands(task: &Task) -> ThreadStanding {
    match task.ended.as_ref().map(|ended| ended.status) {
        None => ThreadStanding::In(ThreadState::Working),
        Some(TaskStatus::Failed) => ThreadStanding::In(ThreadState::Failed),
        Some(TaskStatus::Completed) => ThreadStanding::Done,
        Some(TaskStatus::Cancelled | TaskStatus::Interrupted) => ThreadStanding::In(ThreadState::Idle),
    }
}

/// The least of a task's name that shows, however long what says how it stands: about eight letters.
const NAME_LEAST: Pixels = px(64.);

/// Clicked, the card opens the thread the task runs in, where it is known. Its name takes the room its head has left,
/// and is cut where that runs out; where even its least does not fit, what says how the task stands is cut too.
fn card(task: &Task, drawing: &Drawing, cx: &mut Context<Conversation>) -> AnyElement {
    let look = Look::global(cx);
    let (colors, tones) = (look.colors, look.tones);
    let on = drawing.at.machine;
    let snapshot = Daemons::global(cx).snapshot();
    let child = snapshot.child(on, task.clone());
    let model = task.selection.as_ref().and_then(|_| snapshot.child_model(on, task.clone()));
    let machine = snapshot.child_machine_name(on, task.clone());
    let runs_on = words::runs_on(task, model, machine.as_deref(), one_line);
    let detail = words::card_detail(task, one_line);
    let lit = drawing.lit(Mark::Card(task.id));
    // On the fill of the one the keys are on, its words are in the foreground and its notes in what reads there, as
    // a row's are.
    let (name, note) = (lit.ink(cx), lit.note(cx));
    let quiet = if lit == Lit::Marked { colors.foreground } else { colors.muted };
    let opens = child.map(|_| parts::small_icon(Icon::Folded, note));
    let head = parts::card_head(cx)
        .child(parts::mark(stands(task), cx))
        .child(
            div()
                .flex_1()
                .min_w(NAME_LEAST)
                .truncate()
                .text_size(TEXT)
                .font_weight(EMPHASIS)
                .text_color(name)
                .child(one_line(task_name(task))),
        )
        .child(div().min_w_0().truncate().text_color(note).child(words::card_standing(task, drawing.now)))
        .children(opens);
    let about = div().text_size(SMALL).line_height(SMALL_LINE).text_color(note).child(runs_on);
    let detail = (!detail.is_empty())
        .then(|| div().text_size(TEXT).line_height(LINE).text_color(quiet).child(detail.join("\n")));
    let under = div().px(UNIT * 3.).py(UNIT * 2.).flex().flex_col().gap(UNIT).child(about).children(detail);
    let card = parts::card(cx)
        .when(lit == Lit::Marked, |card| card.bg(colors.highlight))
        .child(head)
        .child(under)
        .id(("card", task.id));
    match child {
        Some(child) => card
            .cursor_pointer()
            .when(lit != Lit::Marked, |card| card.hover(|card| card.bg(tones.hover)))
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(Ask::Open(child))))
            .into_any_element(),
        None => card.into_any_element(),
    }
}
