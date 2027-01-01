//! The pictures shown together under an item, as the terminal hangs them: a message's own under its words, in a row of
//! their own; and under a step, those its call gave back of what the agent looked at or made. A run of steps shows those
//! of every call it gathers, each once, under its line while it is closed and under its last step while it is open. A
//! step gathered into a run shows none of its own.
//!
//! A reply's pictures show where it names them, each as large as a lone one, and its other images as the words they were
//! written with: the Markdown view draws them through [`Images`], and loads nothing itself.

use super::Conversation;
use super::choosing::Mark;
use super::rows::{self, Drawing};
use crate::feature::{Ask, Enlarged, Opening};
use crate::look::{LINE, UNIT, one_line};
use crate::pictures;
use gpui::{
    AnyElement, App, Context, InteractiveElement, IntoElement, ParentElement, Pixels, SharedString,
    StatefulInteractiveElement, Styled, WeakEntity, Window, div,
};
use gpui_component::text::markdown_ast::Node;
use gpui_component::text::{InlineElement, InlineRenderContext, MarkdownNode, MarkdownParseContext, MarkdownPlugin};
use lithium_client::comments;
use lithium_client::conversation::folding::Folding;
use lithium_client::conversation::lines::shows;
use lithium_client::conversation::words::size_in_words;
use lithium_client::data::{Attachment, Item, ItemId, ItemKind, Thread};
use lithium_client::message_box::{attach, placing};
use lithium_client::pictures::{self as shared, Hung, Source, pictured};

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
    /// Each with its line of words, and the number its message's text names it by, where that text places any of the
    /// message's images.
    pub pictures: Vec<(Source, String, Option<usize>)>,
}

/// Whether the item is one of the agent's steps, whose pictures are those its call gave back.
fn step(item: &Item) -> bool {
    matches!(item.kind, ItemKind::ToolCall | ItemKind::Thinking | ItemKind::Todos | ItemKind::Setup)
}

/// The pictures hung there, where there are any.
pub(super) fn of(hangs: Hangs, thread: &Thread, folding: &Folding) -> Option<Hanging> {
    let id = match hangs {
        Hangs::Under(id) => id,
        Hangs::Said(id, at) => {
            let reply = rows::item(thread, id)?;
            let said = shared::said(&reply.text).into_iter().nth(at)?;
            let pictures = said.pictures.iter().map(|named| (named.source(id), one_line(named.label()), None));
            return Some(Hanging { hangs, hung: Hung::Said, pictures: pictures.collect() });
        }
        Hangs::Waiting(id) => {
            let message = thread.waiting.iter().find(|message| message.id == id)?;
            return hanging(hangs, Hung::Waiting, &message.attachments, &placing_words(hangs, thread));
        }
    };
    let row = thread.items.iter().rposition(|item| item.id == id)?;
    let item = &thread.items[row];
    let (hung, items): (Hung, Vec<&Item>) = match (step(item), folding.place(row).and_then(|place| place.run.as_ref()))
    {
        (false, _) => (Hung::Sent, vec![item]),
        (true, Some((run, _))) => {
            (Hung::Returned, run.steps.iter().filter_map(|step| rows::item(thread, *step)).collect())
        }
        (true, None) if folding.head(id).is_some() => return None,
        (true, None) => (Hung::Returned, vec![item]),
    };
    hanging(hangs, hung, items.into_iter().flat_map(|item| &item.attachments), &placing_words(hangs, thread))
}

/// The words that place what hangs there: those of the message it hangs on, sent or waiting, as the conversation
/// shows them. What an agent gave back is placed by none.
fn placing_words(hangs: Hangs, thread: &Thread) -> String {
    let words = match hangs {
        Hangs::Under(id) => {
            rows::item(thread, id).filter(|item| item.kind == ItemKind::UserMessage).map(|item| &item.text)
        }
        Hangs::Waiting(id) => thread.waiting.iter().find(|message| message.id == id).map(|message| &message.text),
        Hangs::Said(..) => None,
    };
    words.map(|text| comments::shown(text)).unwrap_or_default()
}

/// The number each of the `attachments` hung there carries, as [`placing::numbers`] says of the message they are of.
pub(super) fn numbers(hangs: Hangs, thread: &Thread, attachments: &[Attachment]) -> Vec<Option<usize>> {
    placing::numbers(&placing_words(hangs, thread), attachments.iter().map(Attachment::media_type))
}

/// The pictures of the attachments, each once, with the number the `text` of the message they are of gives it.
fn hanging<'a>(
    hangs: Hangs,
    hung: Hung,
    attachments: impl IntoIterator<Item = &'a Attachment>,
    text: &str,
) -> Option<Hanging> {
    let attachments: Vec<&Attachment> = attachments.into_iter().collect();
    let numbers = placing::numbers(text, attachments.iter().map(|held| held.media_type()));
    let mut pictures: Vec<(Source, String, Option<usize>)> = Vec::new();
    for (attachment, number) in attachments.into_iter().zip(numbers) {
        if let Some(source) = pictured(attachment)
            && !pictures.iter().any(|(held, ..)| *held == source)
        {
            pictures.push((source, label(attachment), number));
        }
    }
    (!pictures.is_empty()).then_some(Hanging { hangs, hung, pictures })
}

/// The pictures of a step hung at the row, under what it draws of the item: a closed run's under its line, an open
/// run's under its last step, and a step's alone under it. A message hangs its own inside its block, so has none here.
pub(super) fn returned_at(row: usize, thread: &Thread, folding: &Folding) -> Option<Hanging> {
    let (item, place) = (thread.items.get(row)?, folding.place(row)?);
    let hangs = match &place.run {
        Some((run, false)) => run.head(),
        Some((_, true)) => return None,
        None if place.last_in_run => folding.head(item.id)?,
        None if place.in_run || folding.head(item.id).is_some() => return None,
        None if place.hidden || !step(item) || !shows(item, thread) => return None,
        None => item.id,
    };
    of(Hangs::Under(hangs), thread, folding)
}

/// Every set of pictures hung at the row, in the order they read.
pub(super) fn at(row: usize, thread: &Thread, folding: &Folding) -> Vec<Hanging> {
    let Some((item, place)) = thread.items.get(row).zip(folding.place(row)) else { return Vec::new() };
    if step(item) || place.hidden || !shows(item, thread) {
        return returned_at(row, thread, folding).into_iter().collect();
    }
    let said = match item.kind {
        ItemKind::AssistantText => shared::said(&item.text).len(),
        _ => 0,
    };
    let said = (0..said).filter_map(|at| of(Hangs::Said(item.id, at), thread, folding));
    said.chain(of(Hangs::Under(item.id), thread, folding)).chain(returned_at(row, thread, folding)).collect()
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
    let each = hanging.pictures.iter().enumerate().map(|(at, (source, label, number))| {
        let standing = drawing.pictures.standing(source);
        let marked = drawing.marked == Some(Mark::Picture(hangs, at));
        let picture = pictures::drawn(standing, shape, drawing.room, label, marked, *number, cx);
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
        let Some(hanging) = of(hangs, thread, &self.folding) else { return };
        let pictures = hanging.pictures.into_iter().map(|(source, label, _)| {
            let image = self.pictures.standing(&source).image();
            (label, image)
        });
        cx.emit(Ask::PutUp(Opening::Large(Enlarged::Ready { pictures: pictures.collect(), at, draft: None })));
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

    pub fn of(reply: &Item, drawing: &Drawing, cx: &Context<Conversation>) -> Self {
        let said = shared::said(&reply.text);
        if said.is_empty() {
            return Self::none();
        }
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
        let picture = pictures::drawn(standing, shape, said.room, label, marked, None, cx);
        let (hangs, at, conversation) = (Hangs::Said(said.reply, *set), *at, said.conversation.clone());
        let clicked = div().id(("said", *written)).cursor_pointer().child(picture).on_click(move |_, _, cx| {
            _ = conversation.update(cx, |conversation, cx| conversation.enlarge(hangs, at, cx));
        });
        Some(InlineElement::new(clicked))
    }
}
