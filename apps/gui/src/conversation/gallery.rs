//! The pictures shown together under an item, as the terminal hangs them: a message's own under its words, in a row of
//! their own; and under a step, those its call gave back of what the agent looked at or made. A run of steps shows those
//! of every call it gathers, each once, under its line while it is closed and under its last step while it is open, as
//! T3 Code shows a group's in a row under the group. A step gathered into a run shows none of its own.

use super::Conversation;
use super::choosing::Mark;
use super::folding::Folding;
use super::rows::{self, Drawing};
use crate::feature::{Ask, Enlarged, Opening};
use crate::look::{LINE, UNIT, one_line};
use crate::pictures;
use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled, div,
};
use lithium_client::conversation::words::size_in_words;
use lithium_client::data::{Attachment, Item, ItemId, ItemKind, Thread};
use lithium_client::message_box::attach;
use lithium_client::pictures::{Hung, Source, pictured};

/// Where a set of pictures hangs: under the item, or of a run, under the step that leads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Hangs {
    Under(ItemId),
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
pub(super) fn of(hangs: Hangs, thread: &Thread, folding: &Folding) -> Option<Hanging> {
    let Hangs::Under(id) = hangs;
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
    let mut pictures: Vec<(Source, String)> = Vec::new();
    for attachment in items.into_iter().flat_map(|item| &item.attachments) {
        if let Some(source) = pictured(attachment)
            && !pictures.iter().any(|(held, _)| *held == source)
        {
            pictures.push((source, label(attachment)));
        }
    }
    (!pictures.is_empty()).then_some(Hanging { hangs, hung, pictures })
}

/// The pictures of a step hung at the row, under what it draws of the item: a closed run's under its line, an open
/// run's under its last step, and a step's alone under it. A message hangs its own inside its bar, so has none here.
pub(super) fn returned_at(row: usize, thread: &Thread, folding: &Folding) -> Option<Hanging> {
    let (item, place) = (thread.items.get(row)?, folding.place(row)?);
    let hangs = match &place.run {
        Some((run, false)) => run.head(),
        Some((_, true)) => return None,
        None if place.last_in_run => folding.head(item.id)?,
        None if place.in_run || folding.head(item.id).is_some() => return None,
        None if place.hidden || !step(item) || !rows::shows(item, thread) => return None,
        None => item.id,
    };
    of(Hangs::Under(hangs), thread, folding)
}

/// Every set of pictures hung at the row, in the order they read.
pub(super) fn at(row: usize, thread: &Thread, folding: &Folding) -> Vec<Hanging> {
    let Some((item, place)) = thread.items.get(row).zip(folding.place(row)) else { return Vec::new() };
    let own = (!step(item) && !place.hidden && rows::shows(item, thread))
        .then(|| of(Hangs::Under(item.id), thread, folding))
        .flatten();
    own.into_iter().chain(returned_at(row, thread, folding)).collect()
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
        let Hangs::Under(id) = hangs;
        div()
            .id(("picture", (id.0 as usize) << 8 | at))
            .cursor_pointer()
            .child(picture)
            .on_click(cx.listener(move |conversation, _, _, cx| conversation.enlarge(hangs, at, cx)))
    });
    div().flex().flex_wrap().gap(UNIT * 2.).line_height(LINE).children(each).into_any_element()
}

impl Conversation {
    /// The pictures hung there shown large, from the one at `at`.
    pub(super) fn enlarge(&mut self, hangs: Hangs, at: usize, cx: &mut Context<Self>) {
        let Some(thread) = &self.thread else { return };
        let Some(hanging) = of(hangs, thread, &self.folding) else { return };
        let pictures = hanging.pictures.into_iter().map(|(source, label)| {
            let image = self.pictures.standing(&source).image();
            (label, image)
        });
        cx.emit(Ask::PutUp(Opening::Large(Enlarged { pictures: pictures.collect(), at, draft: None })));
    }
}
