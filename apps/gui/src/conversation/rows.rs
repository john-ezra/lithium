//! A row for each item of the thread, in its order, drawn as the terminal interface draws the item: the user's messages
//! on a bar, replies as Markdown, the agent's steps a line each that opens to the whole step, and notes on a bar of
//! their own. A row holds only what the item draws from between frames, a reply's parsed Markdown, which the kit's text
//! view keeps and adds to as the reply streams; the rest it draws from the thread each time it shows.

use super::Conversation;
use super::cards;
use super::choosing::Mark;
use super::finding::Find;
use super::folding::Folding;
use super::gallery;
use crate::find_line::marked;
use crate::look::{self, LINE, Look, SMALL, UNIT, one_line};
use crate::pictures::Pictures;
use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, AppContext, Context, Div, Entity, FontWeight, Hsla, ImageCacheError, ImageSource, InteractiveElement,
    IntoElement, ParentElement, Pixels, SharedString, StatefulInteractiveElement, StyleRefinement, Styled, StyledText,
    div, px,
};
use gpui_component::text::{TextView, TextViewState, TextViewStyle};
use lithium_client::comments;
use lithium_client::conversation::steps::{self, Fold, Run};
use lithium_client::conversation::waiting::Waiting;
use lithium_client::conversation::words::{self, size_in_words};
use lithium_client::conversation::{input, todos};
use lithium_client::data::{Attachment, Input, Item, ItemId, ItemKind, ItemState, Thread};
use lithium_client::machine::ThreadAt;
use lithium_client::review::{self, RowSaid, question};
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct Rows {
    rows: Vec<Row>,
    /// Only a rewind changes it, which draws the thread afresh.
    at: HashMap<ItemId, usize>,
}

#[derive(Default)]
struct Row {
    /// A reply's Markdown, or an opened thought's, with how many bytes of the item's text it holds.
    said: Option<(Entity<TextViewState>, usize)>,
}

/// What a row draws from beside its item.
pub(super) struct Drawing<'a> {
    pub at: ThreadAt,
    pub thread: &'a Thread,
    pub folding: &'a Folding,
    /// Milliseconds since the Unix epoch.
    pub now: u64,
    pub marked: Option<Mark>,
    pub pictures: &'a Pictures,
    /// As wide as a picture may be.
    pub room: Pixels,
    /// The message or code block last copied, while it is still the one marked.
    pub copied: Option<Mark>,
    pub find: &'a Find,
}

impl Drawing<'_> {
    /// The marked line's background, which shows where the choosing is.
    pub fn chosen(&self, mark: Mark, cx: &Context<Conversation>) -> Option<Hsla> {
        (self.marked == Some(mark)).then(|| Look::global(cx).colors.highlight)
    }
}

impl Rows {
    pub(super) fn len(&self) -> usize {
        self.rows.len()
    }

    pub(super) fn row(&self, id: ItemId) -> Option<usize> {
        self.at.get(&id).copied()
    }

    /// The Markdown a reply or an opened thought is drawn from.
    pub(super) fn said(&self, id: ItemId) -> Option<&Entity<TextViewState>> {
        self.rows.get(self.row(id)?)?.said.as_ref().map(|(said, _)| said)
    }

    /// The items the thread holds beyond the rows, each a row of its own.
    pub(super) fn add_new(&mut self, thread: &Thread, cx: &mut Context<Conversation>) {
        for item in &thread.items[self.rows.len().min(thread.items.len())..] {
            self.at.insert(item.id, self.rows.len());
            let said = (item.kind == ItemKind::AssistantText).then(|| markdown(&item.text, cx));
            self.rows.push(Row { said });
        }
    }

    /// What the row holds of the item, brought up to what the item holds now.
    pub(super) fn redraw(&mut self, thread: &Thread, id: ItemId, cx: &mut Context<Conversation>) -> Option<usize> {
        let at = *self.at.get(&id)?;
        let item = thread.items.get(at).filter(|item| item.id == id)?;
        if let Some((said, held)) = &mut self.rows[at].said
            && *held != item.text.len()
        {
            said.update(cx, |said, cx| said.set_text(&item.text, cx));
            *held = item.text.len();
        }
        Some(at)
    }

    /// A thought opened shows whole, as Markdown, which it is parsed into only once it is first opened.
    pub(super) fn open_thought(&mut self, thread: &Thread, id: ItemId, cx: &mut Context<Conversation>) {
        let Some(at) = self.row(id) else { return };
        if let Some(item) = thread.items.get(at).filter(|item| item.kind == ItemKind::Thinking)
            && self.rows[at].said.is_none()
        {
            self.rows[at].said = Some(markdown(&item.text, cx));
        }
    }

    /// The row's blocks, each standing apart: a run's line where the item leads one, the item, the line of a fold under
    /// it, and the cards of tasks delegated after it.
    pub(super) fn draw(&self, at: usize, drawing: &Drawing, cx: &mut Context<Conversation>) -> AnyElement {
        let (Some(item), Some(place)) = (drawing.thread.items.get(at), drawing.folding.place(at)) else {
            return div().into_any_element();
        };
        let said = self.rows.get(at).and_then(|row| row.said.as_ref()).map(|(said, _)| said);
        let shown = !place.hidden && shows(item, drawing.thread);
        let mut blocks: Vec<AnyElement> = Vec::new();
        if let Some((run, opened)) = &place.run {
            let line = run_line(run, *opened, drawing, cx);
            let head = (*opened && shown).then(|| div().pl(UNIT * 4.).child(body(item, said, drawing, cx)));
            blocks.push(div().child(line).children(head).into_any_element());
        } else if shown && place.in_run {
            blocks.push(div().pl(UNIT * 4.).child(body(item, said, drawing, cx)).into_any_element());
        } else if shown {
            blocks.push(body(item, said, drawing, cx));
        }
        if let Some(hanging) = gallery::returned_at(at, drawing.thread, drawing.folding) {
            let indent = if place.last_in_run { UNIT * 11. } else { UNIT * 7. };
            let pictures = div().pl(indent).child(gallery::draw(&hanging, drawing, cx));
            let together = div().flex().flex_col().gap(UNIT * 2.).children(blocks.pop()).child(pictures);
            blocks.push(together.into_any_element());
        }
        if let Some((fold, opened)) = &place.fold {
            blocks.push(fold_line(fold, *opened, drawing, cx));
        }
        for (tasks, opened) in &place.cards {
            blocks.push(cards::group(tasks, *opened, drawing, cx));
        }
        if blocks.is_empty() {
            return div().into_any_element();
        }
        // The steps of an open run show together, one under another; anything else stands apart.
        let within_run = place.in_run && place.run.is_none() && !place.last_in_run;
        let row = div().flex().flex_col().gap(LINE).children(blocks);
        if within_run { row } else { row.pb(LINE) }.into_any_element()
    }
}

/// The conversation's foot: the messages waiting their turn, in the order they will go, each muted on its bar with the
/// word for how it waits under it, and the one the message box edits on the accent's bar.
pub(super) fn foot(waiting: &[Waiting], drawing: &Drawing, cx: &mut Context<Conversation>) -> AnyElement {
    if waiting.is_empty() {
        return div().into_any_element();
    }
    let colors = Look::global(cx).colors;
    let messages = waiting.iter().map(|waiting| {
        let carried = carried(&waiting.message.attachments, gallery::Hangs::Waiting(waiting.message.id), drawing, cx);
        let message = div()
            .border_l(px(2.))
            .border_color(if waiting.edited { colors.accent } else { colors.muted })
            .bg(colors.surface)
            .px(UNIT * 3.)
            .py(UNIT * 2.)
            .line_height(LINE)
            .text_color(colors.muted)
            .children((!waiting.said.is_empty()).then(|| div().child(waiting.said.clone())))
            .children(carried);
        let word = (!waiting.word.is_empty())
            .then(|| div().pl(UNIT * 3.).line_height(LINE).italic().text_color(colors.muted).child(waiting.word));
        div().child(message).children(word)
    });
    div().flex().flex_col().gap(LINE).pb(LINE).children(messages).into_any_element()
}

fn markdown(text: &str, cx: &mut Context<Conversation>) -> (Entity<TextViewState>, usize) {
    let held = text.to_owned();
    // It keeps where it painted its text, so that a click finds the file it lands on.
    (cx.new(|cx| TextViewState::markdown(&held, cx).hit_testable(true)), text.len())
}

/// Whether the item draws anything: a reply only once it says something, a message, a thought or a list only once it
/// holds something, and an approval about a call never, since it shows in the call's place.
pub(super) fn shows(item: &Item, thread: &Thread) -> bool {
    match item.kind {
        ItemKind::PermissionRequest
            if item.request.as_ref().and_then(|request| request.call).is_some_and(|call| {
                thread.items.iter().any(|item| item.id == call && item.kind == ItemKind::ToolCall)
            }) =>
        {
            false
        }
        ItemKind::Todos => !item.todos.is_empty(),
        ItemKind::UserMessage if !thread.is_wake(item.id) && !item.requests_compaction() => {
            !comments::shown(&item.text).is_empty() || !item.attachments.is_empty()
        }
        _ => steps::shows(item),
    }
}

fn body(
    item: &Item,
    said: Option<&Entity<TextViewState>>,
    drawing: &Drawing,
    cx: &mut Context<Conversation>,
) -> AnyElement {
    let colors = Look::global(cx).colors;
    let thread = drawing.thread;
    match item.kind {
        ItemKind::UserMessage if item.requests_compaction() => {
            note(words::note(item, one_line).unwrap_or_default(), colors.muted, colors.muted).into_any_element()
        }
        ItemKind::UserMessage if thread.is_wake(item.id) => {
            let woke = words::wake(thread, item.id, one_line).unwrap_or_default();
            note(woke, colors.muted, colors.muted).into_any_element()
        }
        ItemKind::UserMessage => {
            let from_parent = (thread.parent_task() == Some(item.id))
                .then(|| div().italic().text_color(colors.muted).child("Task from its parent"));
            let typed = comments::shown(&item.text);
            div()
                .border_l(px(2.))
                .border_color(colors.accent)
                .bg(drawing.chosen(Mark::Message(item.id), cx).unwrap_or(colors.surface))
                .px(UNIT * 3.)
                .py(UNIT * 2.)
                .line_height(LINE)
                .children(from_parent)
                .children((!typed.is_empty()).then(|| div().child(found_in(typed, item.id, drawing, cx))))
                .children(attached(item, drawing, cx))
                .into_any_element()
        }
        ItemKind::AssistantText => div()
            .id(("reply", item.id.0))
            .on_click({
                let id = item.id;
                cx.listener(move |conversation, click, _, cx| conversation.click_reply(id, click, cx))
            })
            .pl(UNIT * 3.)
            .when_some(drawing.chosen(Mark::Message(item.id), cx), |said, chosen| said.bg(chosen))
            .children(said.map(|said| reply(item, said, drawing, cx)))
            .children(attached(item, drawing, cx))
            .into_any_element(),
        ItemKind::Thinking => {
            let line = step_line(item.id, ("∴", colors.muted), &steps::opening(&item.text), colors.muted, drawing, cx);
            let opened = drawing.folding.opened(item.id);
            let whole = said.filter(|_| opened).map(|said| {
                div().pl(UNIT * 4.).text_color(colors.muted).child(markdown_view(said, gallery::Images::none()))
            });
            div().pl(UNIT * 3.).child(line).children(whole).into_any_element()
        }
        ItemKind::ToolCall => match open_request_about(thread, item.id) {
            Some(request) => div().pl(UNIT * 3.).child(request_line(request, thread, cx)).into_any_element(),
            None => div().pl(UNIT * 3.).child(call(item, drawing, cx)).into_any_element(),
        },
        ItemKind::Todos => div().pl(UNIT * 3.).child(todo_list(item, drawing, cx)).into_any_element(),
        ItemKind::Setup => div().pl(UNIT * 3.).child(setup(item, drawing, cx)).into_any_element(),
        // Answered where they are asked, in the request over the message box; here, what they ask and how it ended.
        ItemKind::PermissionRequest => quoted(item, thread, request_line(item, thread, cx), cx),
        ItemKind::Question => quoted(item, thread, questions(item, thread, cx), cx),
        ItemKind::Notice => note(item.text.clone(), colors.warning, colors.warning).into_any_element(),
        ItemKind::Failure => note(words::failure(&item.text), colors.error, colors.error).into_any_element(),
        ItemKind::Wake | ItemKind::Interruption | ItemKind::Compaction | ItemKind::Cleared | ItemKind::Switched => {
            let said = words::note(item, one_line).unwrap_or_else(|| item.text.clone());
            note(said, colors.muted, colors.muted).children(attached(item, drawing, cx)).into_any_element()
        }
    }
}

/// A reply as Markdown. Once it has ended, each code block at its top carries, beside its language, a word that copies
/// it, as choosing it and pressing enter does, which shows where the choosing rests on the block.
fn reply(item: &Item, said: &Entity<TextViewState>, drawing: &Drawing, cx: &mut Context<Conversation>) -> TextView {
    let conversation = cx.weak_entity();
    let view = markdown_view(said, gallery::Images::of(item, drawing, cx)).on_link_click(move |url, _, _, cx| {
        _ = conversation.update(cx, |conversation, cx| conversation.click_link(url, cx));
    });
    let starts: Vec<usize> = match item.state {
        ItemState::Open => Vec::new(),
        _ => words::code_blocks(&item.text).into_iter().map(|block| block.written.start).collect(),
    };
    if starts.is_empty() {
        return view;
    }
    let (id, marked, copied, colors) = (item.id, drawing.marked, drawing.copied, Look::global(cx).colors);
    let conversation = cx.weak_entity();
    // The room above the code the kit keeps for the language it names there, so that the first line stays clear.
    let corner = TextViewStyle::default().code_block(StyleRefinement::default().pt(px(28.)));
    view.style(corner).code_block_actions(move |block, _, _| {
        let at = block.span.and_then(|span| starts.iter().position(|start| *start == span.start));
        let copy = at.map(|at| {
            let mark = Mark::Code(id, at);
            let conversation = conversation.clone();
            div()
                .id(("copy", at))
                .px(UNIT)
                .cursor_pointer()
                .when(marked == Some(mark), |word| word.bg(colors.highlight).text_color(colors.foreground))
                .child(if copied == Some(mark) { "copied" } else { "copy" })
                .on_click(move |_, _, cx| {
                    _ = conversation.update(cx, |conversation, cx| conversation.copy_code(id, at, cx));
                })
        });
        let language = block.lang().filter(|language| !language.is_empty());
        div()
            .flex()
            .gap(UNIT * 2.)
            .text_size(SMALL)
            .text_color(colors.muted)
            .children(language)
            .children(copy)
            .into_any_element()
    })
}

/// A message's text, with what find found in it marked.
fn found_in(text: String, id: ItemId, drawing: &Drawing, cx: &Context<Conversation>) -> StyledText {
    let found = drawing.find.in_message(id);
    let marks = found.into_iter().map(|(range, stepped)| (range, marked(stepped, cx)));
    StyledText::new(text).with_highlights(marks.collect::<Vec<_>>())
}

/// The oldest request still open about the call, which shows in the call's place.
fn open_request_about(thread: &Thread, call: ItemId) -> Option<&Item> {
    let after = thread.items.iter().rposition(|item| item.id == call)?;
    thread.items[after + 1..].iter().find(|item| {
        item.state == ItemState::Open && item.request.as_ref().is_some_and(|request| request.call == Some(call))
    })
}

/// Whether the item is the request that asks now, of those the thread holds open.
fn asks_now(item: &Item, thread: &Thread) -> bool {
    review::asking(thread).is_some_and(|asking| asking.id == item.id)
}

/// A request on a bar, which stands out while it asks.
fn quoted(item: &Item, thread: &Thread, inside: Div, cx: &Context<Conversation>) -> AnyElement {
    let colors = Look::global(cx).colors;
    let bar = if asks_now(item, thread) { colors.warning } else { colors.muted };
    div().border_l(px(2.)).border_color(bar).pl(UNIT * 3.).child(inside).into_any_element()
}

/// An approval's line: its mark, what it asks, and how it stands; once answered, what it held.
fn request_line(request: &Item, thread: &Thread, cx: &Context<Conversation>) -> Div {
    let colors = Look::global(cx).colors;
    let said = review::approval_row(request, asks_now(request, thread));
    let line = said_line(&said, &request.text, cx);
    let held = if request.state == ItemState::Open { Vec::new() } else { attachments(request, colors.muted) };
    div().child(line).children(held)
}

/// Each question whole, with its reply under it; questions that ended without one say each was not answered.
fn questions(item: &Item, thread: &Thread, cx: &Context<Conversation>) -> Div {
    let colors = Look::global(cx).colors;
    let Some(asked) = &item.questions else { return div() };
    let asks = asks_now(item, thread);
    let each = asked.asked.iter().enumerate().map(|(at, question)| {
        let (said, reply) = review::question_row(item, at, asks);
        let reply = reply.map(|reply| {
            let words = question::reply_words(question, reply, one_line);
            div().pl(UNIT * 4.).line_height(LINE).text_color(colors.muted).child(words)
        });
        div().child(said_line(&said, &question.text, cx)).children(reply)
    });
    div().flex().flex_col().gap(UNIT).children(each)
}

/// A request's mark, bold in the warning color while it asks, then what it asks, and after it how it stands.
fn said_line(said: &RowSaid, text: &str, cx: &Context<Conversation>) -> Div {
    let colors = Look::global(cx).colors;
    let (mark, color) = if said.asks { (colors.warning, colors.foreground) } else { (colors.muted, colors.muted) };
    let after =
        (!said.after.is_empty()).then(|| div().flex_none().text_color(colors.muted).child(format!("· {}", said.after)));
    div()
        .flex()
        .gap(UNIT * 2.)
        .line_height(LINE)
        .child(
            div()
                .flex_none()
                .text_color(mark)
                .when(said.asks, |mark| mark.font_weight(FontWeight::BOLD))
                .child(said.mark),
        )
        .child(div().min_w_0().text_color(color).child(one_line(text)))
        .children(after)
}

/// On a bar of its color, as the terminal quotes a note.
pub(super) fn note(said: impl Into<SharedString>, bar: Hsla, color: Hsla) -> Div {
    div().border_l(px(2.)).border_color(bar).pl(UNIT * 3.).line_height(LINE).text_color(color).child(said.into())
}

/// What the item carries: each picture in a row of them where the first is, and the rest each a line of what it is.
fn attached(item: &Item, drawing: &Drawing, cx: &mut Context<Conversation>) -> Vec<AnyElement> {
    carried(&item.attachments, gallery::Hangs::Under(item.id), drawing, cx)
}

/// The attachments, each picture in a row of them hung there where the first is, and the rest each a line.
fn carried(
    attachments: &[Attachment],
    hangs: gallery::Hangs,
    drawing: &Drawing,
    cx: &mut Context<Conversation>,
) -> Vec<AnyElement> {
    let colors = Look::global(cx).colors;
    let hanging = gallery::of(hangs, drawing.thread, drawing.folding);
    let mut pictures = hanging.map(|hanging| gallery::draw(&hanging, drawing, cx));
    let mut attached = Vec::new();
    for attachment in attachments {
        match lithium_client::pictures::pictured(attachment) {
            Some(_) => {
                attached.extend(pictures.take().map(|pictures| div().py(UNIT).child(pictures).into_any_element()))
            }
            None => {
                let said = held(attachment).unwrap_or_else(|e| e);
                attached.push(div().text_color(colors.muted).child(said).into_any_element());
            }
        }
    }
    attached
}

/// A reply's Markdown, or a thought's, whose images show as `images` draws them. The view loads none itself, from
/// Markdown or from HTML: GPUI would load one from what the reply names, which may be on the web.
fn markdown_view(said: &Entity<TextViewState>, images: gallery::Images) -> TextView {
    let none = |_: &gpui::SharedUri| {
        ImageSource::Custom(std::sync::Arc::new(|_, _| Some(Err(ImageCacheError::Asset("not loaded".into())))))
    };
    TextView::new(said).image_source(none).plugin(images)
}

fn attachments(item: &Item, color: Hsla) -> Vec<Div> {
    item.attachments
        .iter()
        .map(|attachment| div().text_color(color).child(held(attachment).unwrap_or_else(|e| e)))
        .collect()
}

/// What an attachment holds, where it is held here, and else what says what it is.
pub(crate) fn held(attachment: &Attachment) -> Result<String, String> {
    match attachment {
        Attachment::Inline { text, .. } => Ok(text.clone()),
        Attachment::Stored { media_type, size, preview, .. } => {
            let label = format!("{media_type} · {}", size_in_words(*size));
            Err(preview.as_ref().map_or_else(|| label.clone(), |preview| format!("{preview}\n… {label}")))
        }
        Attachment::File { name, media_type, size, .. } => {
            Err(format!("{} · {media_type} · {}", one_line(name), size_in_words(*size)))
        }
    }
}

/// A line that gives way at its end, led by a mark.
pub(super) fn mark_line(mark: (&'static str, Hsla), text: &str, color: Hsla) -> Div {
    div()
        .flex()
        .gap(UNIT * 2.)
        .line_height(LINE)
        .child(div().flex_none().text_color(mark.1).child(mark.0))
        .child(div().flex_1().min_w_0().truncate().text_color(color).child(one_line(text)))
}

/// A step's line, which opens the step whole when clicked, and closes it again.
fn step_line(
    id: ItemId,
    mark: (&'static str, Hsla),
    text: &str,
    color: Hsla,
    drawing: &Drawing,
    cx: &mut Context<Conversation>,
) -> AnyElement {
    mark_line(mark, text, color)
        .when_some(drawing.chosen(Mark::Step(id), cx), |line, chosen| line.bg(chosen))
        .id(("step", id.0))
        .cursor_pointer()
        .on_click(cx.listener(move |conversation, _, _, cx| conversation.toggle_step(id, cx)))
        .into_any_element()
}

/// A finished run says in a line what its steps did; a live one shows the step at hand, and under it the opening of
/// what the agent last thought.
fn run_line(run: &Run, opened: bool, drawing: &Drawing, cx: &mut Context<Conversation>) -> AnyElement {
    let colors = Look::global(cx).colors;
    let steps: Vec<&Item> = run.steps.iter().filter_map(|step| item(drawing.thread, *step)).collect();
    let line = if !run.live {
        let last_call = steps.iter().rfind(|step| step.kind == ItemKind::ToolCall);
        let failed = last_call.is_some_and(|call| call.state == ItemState::Failed);
        let mark = (if opened { "▾" } else { "▸" }, if failed { colors.error } else { colors.muted });
        mark_line(mark, &steps::summary(&steps), colors.muted)
    } else {
        let Some(now) = steps::now(&steps) else { return div().into_any_element() };
        let thought = steps::last_thought(&steps).filter(|_| !opened).map(steps::preview);
        let (lead, under) = match now.kind {
            ItemKind::Thinking => {
                (mark_line(("∴", colors.muted), thought.as_deref().unwrap_or("Thought"), colors.muted), None)
            }
            _ => (mark_line(call_mark(now.state, cx), &now.text, colors.foreground), thought),
        };
        let under = under.map(|under| {
            div().pl(UNIT * 4.).line_clamp(THOUGHT_ROWS).line_height(LINE).text_color(colors.muted).child(under)
        });
        div().child(lead).children(under)
    };
    let head = run.head();
    div()
        .pl(UNIT * 3.)
        .child(line.when_some(drawing.chosen(Mark::Run(head), cx), |line, chosen| line.bg(chosen)))
        .id(("run", head.0))
        .cursor_pointer()
        .on_click(cx.listener(move |conversation, _, _, cx| conversation.toggle_run(head, cx)))
        .into_any_element()
}

/// As many rows of a thought as a live run shows under its line.
const THOUGHT_ROWS: usize = 2;

fn fold_line(fold: &Fold, opened: bool, drawing: &Drawing, cx: &mut Context<Conversation>) -> AnyElement {
    let colors = Look::global(cx).colors;
    let under = fold.under;
    let line = mark_line((if opened { "▾" } else { "▸" }, colors.muted), &fold.label(), colors.muted);
    div()
        .pl(UNIT * 3.)
        .child(line.when_some(drawing.chosen(Mark::Fold(under), cx), |line, chosen| line.bg(chosen)))
        .id(("fold", under.0))
        .cursor_pointer()
        .on_click(cx.listener(move |conversation, _, _, cx| conversation.toggle_fold(under, cx)))
        .into_any_element()
}

fn call_mark(state: ItemState, cx: &Context<Conversation>) -> (&'static str, Hsla) {
    let colors = Look::global(cx).colors;
    match state {
        ItemState::Open => ("○", colors.muted),
        ItemState::Complete => ("✓", colors.success),
        ItemState::Failed => ("✗", colors.error),
    }
}

/// A call's line, and opened, the whole of it: what it was given and what it gave back.
fn call(item: &Item, drawing: &Drawing, cx: &mut Context<Conversation>) -> AnyElement {
    let look = Look::global(cx);
    let (colors, mono) = (look.colors, look.mono.clone());
    let mark = call_mark(item.state, cx);
    if !drawing.folding.opened(item.id) {
        let color = if item.state == ItemState::Open { colors.foreground } else { colors.muted };
        return step_line(item.id, mark, &item.text, color, drawing, cx);
    }
    let output_color = if item.state == ItemState::Failed { colors.error } else { colors.muted };
    let given = item.input.as_ref().map(|given| input::lines(given, &drawing.thread.folder, held));
    let given = given.into_iter().flatten().map(|input::Line { muted, rest }| {
        div().flex().child(div().text_color(colors.muted).child(muted)).child(div().child(rest))
    });
    let mut output: Vec<String> =
        item.attachments.iter().map(|attachment| held(attachment).unwrap_or_else(|e| e)).collect();
    if output.is_empty() {
        output.push("No output.".to_owned());
    }
    let id = item.id;
    let whole = div()
        .flex()
        .gap(UNIT * 2.)
        .line_height(LINE)
        .child(div().flex_none().text_color(mark.1).child(mark.0))
        .child(div().flex_1().min_w_0().child(item.text.clone()))
        .when_some(drawing.chosen(Mark::Step(id), cx), |line, chosen| line.bg(chosen))
        .id(("step", id.0))
        .cursor_pointer()
        .on_click(cx.listener(move |conversation, _, _, cx| conversation.toggle_step(id, cx)));
    let unfolded = div()
        .pl(UNIT * 4.)
        .font_family(mono)
        .text_size(SMALL)
        .line_height(LINE)
        .children(given)
        .child(div().text_color(output_color).child(output.join("\n")));
    div().child(whole).child(unfolded).into_any_element()
}

/// As T3 Code's row for the list: how many are done and the one at hand, opening to every one.
fn todo_list(item: &Item, drawing: &Drawing, cx: &mut Context<Conversation>) -> AnyElement {
    let colors = Look::global(cx).colors;
    let list = &item.todos;
    let mut said = format!("{} {}/{}", todos::HEADING, todos::done(list), list.len());
    if let Some(current) = todos::current(list) {
        said = format!("{said} · {}", current.text);
    }
    let line = step_line(item.id, ("≡", colors.muted), &said, colors.muted, drawing, cx);
    let every = drawing.folding.opened(item.id).then(|| {
        div().pl(UNIT * 4.).line_height(LINE).children(list.iter().map(|todo| {
            let (mark, mark_tone) = todos::mark(todo.state);
            let (mark_color, color) = (look::tone(mark_tone, cx), look::tone(todos::tone(todo.state), cx));
            div()
                .flex()
                .gap(UNIT * 2.)
                .child(div().flex_none().text_color(mark_color).child(mark))
                .child(div().flex_1().min_w_0().text_color(color).child(one_line(&todo.text)))
        }))
    });
    div().child(line).children(every).into_any_element()
}

/// Shown as T3 Code's setup card shows it: what is running, the last lines it printed while it runs, and why it failed
/// where it did. Opened once it has ended, it shows the command and all it printed.
fn setup(item: &Item, drawing: &Drawing, cx: &mut Context<Conversation>) -> AnyElement {
    let look = Look::global(cx);
    let (colors, mono) = (look.colors, look.mono.clone());
    let command = match &item.input {
        Some(Input::Command { command: Attachment::Inline { text, .. } }) => text.trim(),
        _ => "",
    };
    // A running one has nothing kept to show whole yet, so it shows what it prints as it runs.
    let whole = drawing.folding.opened(item.id) && item.state != ItemState::Open;
    let mut line = if command.is_empty() || whole { item.text.clone() } else { format!("{} · {command}", item.text) };
    let failed = if item.state == ItemState::Failed { colors.error } else { colors.muted };
    let (under, color): (Vec<String>, Hsla) = match item.state {
        _ if whole => {
            (item.attachments.iter().map(|attachment| held(attachment).unwrap_or_else(|e| e)).collect(), failed)
        }
        ItemState::Open => {
            line = format!("{line} · running");
            let printed = drawing.thread.setup_printed.iter().filter(|printed| !printed.trim().is_empty());
            (printed.cloned().collect(), colors.muted)
        }
        // As T3 Code's card shows the end of what a failed setup printed. Where that was kept apart, the daemon gives
        // its end with why it failed.
        ItemState::Failed => {
            // The last says why, in full.
            let why = item.attachments.len().saturating_sub(1);
            let ended = item.attachments.iter().enumerate().flat_map(|(at, attachment)| match attachment {
                Attachment::Inline { text, .. } => {
                    let printed: Vec<&str> = text.lines().filter(|line| !line.trim().is_empty()).collect();
                    let from = if at == why { 0 } else { printed.len().saturating_sub(SETUP_LINES) };
                    printed[from..].iter().map(|line| (*line).to_owned()).collect()
                }
                Attachment::Stored { size, .. } => vec![format!("… {}", size_in_words(*size))],
                Attachment::File { .. } => Vec::new(),
            });
            (ended.collect(), colors.error)
        }
        ItemState::Complete => (Vec::new(), colors.muted),
    };
    let color_of_line = if item.state == ItemState::Complete { colors.muted } else { colors.foreground };
    let line = step_line(item.id, call_mark(item.state, cx), &line, color_of_line, drawing, cx);
    let under = (!under.is_empty()).then(|| {
        let printed = div().pl(UNIT * 4.).font_family(mono).text_size(SMALL).line_height(LINE);
        printed.text_color(color).child(under.join("\n"))
    });
    div().child(line).children(under).into_any_element()
}

/// As many as T3 Code's setup card shows.
const SETUP_LINES: usize = 4;

pub(super) fn item(thread: &Thread, id: ItemId) -> Option<&Item> {
    // Searched from the end: almost always one of the newest.
    thread.items.iter().rev().find(|item| item.id == id)
}
