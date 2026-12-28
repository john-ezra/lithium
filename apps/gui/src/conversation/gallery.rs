//! The pictures shown together under an item, as the terminal hangs them: a message's own under its words, in a row of
//! their own; and under a step, those its call gave back of what the agent looked at or made. A run of steps shows those
//! of every call it gathers, each once, under its line while it is closed and under its last step while it is open. A
//! step gathered into a run shows none of its own.
//!
//! A reply's pictures show where it names them, each as large as a lone one, and its other images as the words they were
//! written with: the Markdown view draws them through [`Images`], and loads nothing itself.

use super::Conversation;
use super::choosing::Mark;
use super::folding::Folding;
use super::rows::{Drawing, Rows};
use crate::feature::{Ask, Enlarged, Opening};
use crate::look::{LINE, UNIT, one_line};
use crate::pictures;
use gpui::{
    AnyElement, App, Context, InteractiveElement, IntoElement, ParentElement, Pixels, SharedString,
    StatefulInteractiveElement, Styled, WeakEntity, Window, div,
};
use gpui_component::text::markdown_ast::Node;
use gpui_component::text::{InlineElement, InlineRenderContext, MarkdownNode, MarkdownParseContext, MarkdownPlugin};
use lithium_client::conversation::words::size_in_words;
use lithium_client::data::{Attachment, Item, ItemId, ItemKind, Thread};
use lithium_client::message_box::attach;
use lithium_client::pictures::{Hung, Source, pictured};

/// Where a set of pictures hangs: under the item, or of a run, under the step that leads it; in a reply, counted
/// among its sets as [`shared::said`] reads them; or on a message that waits to be sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Hangs {
    Under(ItemId),
    Said(ItemId, usize),
    Waiting(ItemId),
}

pub(super) struct Hanging {
    pub hangs: Hangs,
    pub hung: Hung,
    /// Each with its line of words.
    pub pictures: Vec<(Source, String)>,
}

/// Whether the item is one of the agent's steps, whose pictures are those its call gave back.
fn step(item: &Item) -> bool {
    matches!(item.kind, ItemKind::ToolCall | ItemKind::Thinking | ItemKind::Todos | ItemKind::Setup)
}

/// The pictures hung there, where there are any.
pub(super) fn of(hangs: Hangs, thread: &Thread, folding: &Folding, rows: &Rows) -> Option<Hanging> {
    let id = match hangs {
        Hangs::Under(id) => id,
        Hangs::Said(id, at) => {
            let row = rows.row(id)?;
            let reply = thread.items.get(row).filter(|item| item.id == id)?;
            let said_list = rows.said_pictures(row, reply)?;
            let said = said_list.get(at)?;
            let pictures = said.pictures.iter().map(|named| (named.source(id), one_line(named.label())));
            return Some(Hanging { hangs, hung: Hung::Said, pictures: pictures.collect() });
        }
        Hangs::Waiting(id) => {
            let message = thread.waiting.iter().find(|message| message.id == id)?;
            return hanging(hangs, Hung::Waiting, &message.attachments);
        }
    };
    let row = rows.row(id)?;
    let item = thread.items.get(row).filter(|item| item.id == id)?;
    let (hung, items): (Hung, Vec<&Item>) = match (step(item), folding.place(row).and_then(|place| place.run.as_ref()))
    {
        (false, _) => {
            if item.attachments.is_empty() {
                return None;
            }
            (Hung::Sent, vec![item])
        }
        (true, Some((run, _))) => {
            (Hung::Returned, run.steps.iter().filter_map(|step| rows.item(thread, *step)).collect())
        }
        (true, None) if folding.head(id).is_some() => return None,
        (true, None) => {
            if item.attachments.is_empty() {
                return None;
            }
            (Hung::Returned, vec![item])
        }
    };
    hanging(hangs, hung, items.into_iter().flat_map(|item| &item.attachments))
}

/// Whether `hangs` under an item holds at least one picture, without allocating.
fn has_under(id: ItemId, thread: &Thread, folding: &Folding, rows: &Rows) -> bool {
    let Some(row) = rows.row(id) else { return false };
    let Some(item) = thread.items.get(row).filter(|item| item.id == id) else { return false };
    let has_picture = |item: &Item| item.attachments.iter().any(|attachment| pictured(attachment).is_some());
    match (step(item), folding.place(row).and_then(|place| place.run.as_ref())) {
        (false, _) => has_picture(item),
        (true, Some((run, _))) => run.steps.iter().filter_map(|step| rows.item(thread, *step)).any(has_picture),
        (true, None) if folding.head(id).is_some() => false,
        (true, None) => has_picture(item),
    }
}

/// The pictures of the attachments, each once.
fn hanging<'a>(hangs: Hangs, hung: Hung, attachments: impl IntoIterator<Item = &'a Attachment>) -> Option<Hanging> {
    let mut pictures: Vec<(Source, String)> = Vec::new();
    for attachment in attachments {
        if let Some(source) = pictured(attachment)
            && !pictures.iter().any(|(held, _)| *held == source)
        {
            pictures.push((source, label(attachment)));
        }
    }
    (!pictures.is_empty()).then_some(Hanging { hangs, hung, pictures })
}

/// The step or run head whose returned pictures hang at `row`, if any.
fn returned_id_at(row: usize, thread: &Thread, folding: &Folding, rows: &Rows) -> Option<ItemId> {
    let (item, place) = (thread.items.get(row)?, folding.place(row)?);
    match &place.run {
        Some((run, false)) => Some(run.head()),
        Some((_, true)) => None,
        None if place.last_in_run => folding.head(item.id),
        None if place.in_run || folding.head(item.id).is_some() => None,
        None if place.hidden || !step(item) || !rows.shows(item, thread) => None,
        None => Some(item.id),
    }
}

/// The pictures of a step hung at the row, under what it draws of the item: a closed run's under its line, an open
/// run's under its last step, and a step's alone under it. A message hangs its own inside its block, so has none here.
pub(super) fn returned_at(row: usize, thread: &Thread, folding: &Folding, rows: &Rows) -> Option<Hanging> {
    let hangs = returned_id_at(row, thread, folding, rows)?;
    of(Hangs::Under(hangs), thread, folding, rows)
}

/// Whether `row` holds any picture (inline in a reply, attached, or returned by a step/run), without allocating.
pub(super) fn has_at(row: usize, thread: &Thread, folding: &Folding, rows: &Rows) -> bool {
    let Some((item, place)) = thread.items.get(row).zip(folding.place(row)) else { return false };
    if step(item) || place.hidden || !rows.shows(item, thread) {
        return returned_id_at(row, thread, folding, rows).is_some_and(|id| has_under(id, thread, folding, rows));
    }
    if item.kind == ItemKind::AssistantText && rows.said_pictures(row, item).is_some() {
        return true;
    }
    if has_under(item.id, thread, folding, rows) {
        return true;
    }
    returned_id_at(row, thread, folding, rows).is_some_and(|id| has_under(id, thread, folding, rows))
}

/// Every set of pictures hung at the row, in the order they read.
pub(super) fn at(row: usize, thread: &Thread, folding: &Folding, rows: &Rows) -> Vec<Hanging> {
    let Some((item, place)) = thread.items.get(row).zip(folding.place(row)) else { return Vec::new() };
    if step(item) || place.hidden || !rows.shows(item, thread) {
        return returned_at(row, thread, folding, rows).into_iter().collect();
    }
    let mut found = Vec::new();
    if item.kind == ItemKind::AssistantText
        && let Some(said_list) = rows.said_pictures(row, item)
    {
        for (index, said) in said_list.iter().enumerate() {
            let pictures = said.pictures.iter().map(|named| (named.source(item.id), one_line(named.label())));
            found.push(Hanging { hangs: Hangs::Said(item.id, index), hung: Hung::Said, pictures: pictures.collect() });
        }
    }
    if !item.attachments.is_empty()
        && let Some(under) = of(Hangs::Under(item.id), thread, folding, rows)
    {
        found.push(under);
    }
    if let Some(returned) = returned_at(row, thread, folding, rows) {
        found.push(returned);
    }
    found
}

/// What a picture's line says, where the picture has yet to come or cannot be shown.
pub(super) fn label(attachment: &Attachment) -> String {
    match attachment {
        Attachment::File { name, media_type, size, pasted, .. } => {
            attach::label(&one_line(name), media_type, *size, *pasted)
        }
        Attachment::Stored { media_type, size, .. } => format!("{media_type} · {}", size_in_words(*size)),
        Attachment::Inline { text, .. } => one_line(text),
    }
}

/// The pictures side by side, as many to a line as fit, each opening large where it is clicked.
pub(super) fn draw(hanging: &Hanging, drawing: &Drawing, cx: &mut Context<Conversation>) -> AnyElement {
    let shape = hanging.hung.shape(hanging.pictures.len());
    let hangs = hanging.hangs;
    let each = hanging.pictures.iter().enumerate().map(|(at, (source, label))| {
        let standing = drawing.pictures.standing(source);
        let marked = drawing.marked == Some(Mark::Picture(hangs, at));
        let picture = pictures::drawn(standing, shape, drawing.room, label, marked, cx);
        div()
            .id(("picture", at))
            .cursor_pointer()
            .child(picture)
            .on_click(cx.listener(move |conversation, _, _, cx| conversation.enlarge(hangs, at, cx)))
    });
    // Named by where it hangs, so that a picture's own name, its place in the row, is not another row's too.
    let row = div().id(SharedString::from(format!("{hangs:?}"))).flex().flex_wrap().gap(UNIT * 2.);
    row.line_height(LINE).children(each).into_any_element()
}

impl Conversation {
    /// The pictures hung there shown large, from the one at `at`.
    pub(super) fn enlarge(&mut self, hangs: Hangs, at: usize, cx: &mut Context<Self>) {
        let Some(thread) = &self.thread else { return };
        let Some(hanging) = of(hangs, thread, &self.folding, &self.rows) else { return };
        let pictures = hanging.pictures.into_iter().map(|(source, label)| {
            let image = self.pictures.standing(&source).image();
            (label, image)
        });
        cx.emit(Ask::PutUp(Opening::Large(Enlarged { pictures: pictures.collect(), at, draft: None })));
    }
}

/// How the Markdown view of a reply or a thought draws its images: a reply's pictures as pictures where it names them,
/// and every other image as its alt text.
pub(super) struct Images {
    /// Of a reply that names pictures.
    said: Option<Said>,
}

struct Said {
    conversation: WeakEntity<Conversation>,
    reply: ItemId,
    /// Where each picture is written in the reply, with its set and its place in it.
    written: Vec<(usize, Source, String, usize, usize)>,
    marked: Option<(usize, usize)>,
    room: Pixels,
}

/// Where an image of the Markdown is written in it, by which a reply's picture is known.
struct Written(usize);

impl Images {
    /// Of a thought, whose images all show as their alt text.
    pub fn none() -> Self {
        Self { said: None }
    }

    pub fn of(row: usize, reply: &Item, drawing: &Drawing, cx: &Context<Conversation>) -> Self {
        let Some(said) = drawing.rows.said_pictures(row, reply) else {
            return Self::none();
        };
        let written = said.iter().enumerate().flat_map(|(set, said)| {
            said.pictures
                .iter()
                .enumerate()
                .map(move |(at, named)| (named.written.start, named.source(reply.id), one_line(named.label()), set, at))
        });
        let marked = match drawing.marked {
            Some(Mark::Picture(Hangs::Said(id, set), at)) if id == reply.id => Some((set, at)),
            _ => None,
        };
        let (conversation, reply, room) = (cx.weak_entity(), reply.id, drawing.room);
        Self { said: Some(Said { conversation, reply, written: written.collect(), marked, room }) }
    }
}

impl MarkdownPlugin for Images {
    fn name(&self) -> &str {
        "lithium-image"
    }

    fn parse(&self, node: &Node, cx: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
        let (alt, at) = match node {
            Node::Image(image) => (&image.alt, image.position.as_ref()?.start.offset),
            Node::ImageReference(image) => (&image.alt, image.position.as_ref()?.start.offset),
            _ => return None,
        };
        Some(MarkdownNode::new(self.name().to_owned(), Written(cx.offset() + at)).text(alt.clone()))
    }

    fn render_inline(
        &self,
        node: &MarkdownNode,
        _: &InlineRenderContext,
        _: &mut Window,
        cx: &mut App,
    ) -> Option<InlineElement> {
        let said = self.said.as_ref()?;
        let Written(written) = node.data::<Written>()?;
        let (_, source, label, set, at) = said.written.iter().find(|(start, ..)| start == written)?;
        let conversation = said.conversation.upgrade()?;
        let pictures = &conversation.read(cx).pictures;
        let standing = pictures.standing(source);
        if pictures.wants() {
            let conversation = said.conversation.clone();
            cx.defer(move |cx| {
                _ = conversation.update(cx, |conversation, cx| conversation.pictures.ask(conversation.at, cx));
            });
        }
        let (marked, shape) = (said.marked == Some((*set, *at)), Hung::Said.shape(1));
        let picture = pictures::drawn(standing, shape, said.room, label, marked, cx);
        let (hangs, at, conversation) = (Hangs::Said(said.reply, *set), *at, said.conversation.clone());
        let clicked = div().id(("said", *written)).cursor_pointer().child(picture).on_click(move |_, _, cx| {
            _ = conversation.update(cx, |conversation, cx| conversation.enlarge(hangs, at, cx));
        });
        Some(InlineElement::new(clicked))
    }
}
