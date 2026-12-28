//! A row for each item of the thread, in its order: the user's messages each in a block of its own, replies as Markdown
//! with their code in cards, the agent's steps a line each that opens to the whole step, and what the thread says of
//! itself as quiet notes. A row holds only what the item draws from between frames, a reply's parsed Markdown, which the
//! kit's text view keeps and adds to as the reply streams; the rest it draws from the thread each time it shows.

use super::Conversation;
use super::cards;
use super::choosing::Mark;
use super::code;
use super::finding::Find;
use super::folding::Folding;
use super::gallery;
use crate::find_line::marked;
use crate::look::{
    self, CODE, EMPHASIS, GIVES_WAY, HAIRLINE, ICON, INSET, LINE, Look, MARGIN, READING_CODE, SMALL, SMALL_CODE,
    SMALL_LINE, TEXT, UNIT, one_line, round,
};
use crate::parts::{self, Icon, Lit, ROW_SIDE, ROW_WORDS};
use crate::pictures::Pictures;
use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, AppContext, Context, Div, Entity, HighlightStyle, Hsla, ImageCacheError, ImageSource,
    InteractiveElement, IntoElement, ParentElement, Pixels, Rems, SharedString, StatefulInteractiveElement,
    StyleRefinement, Styled, StyledText, div, px, rems,
};
use gpui_base::text::CodeBlock;
use gpui_component::text::{TextView, TextViewState, TextViewStyle};
use lithium_client::comments;
use lithium_client::conversation::steps::{self, Fold, Run};
use lithium_client::conversation::waiting::Waiting;
use lithium_client::conversation::words::{self, size_in_words};
use lithium_client::conversation::{input, todos};
use lithium_client::data::{Attachment, Input, Item, ItemId, ItemKind, ItemState, Thread, ThreadState, TodoState};
use lithium_client::machine::ThreadAt;
use lithium_client::review::{self, RowSaid, question};
use lithium_client::standing::ThreadStanding;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

/// Maximum number of materialized Markdown views kept at rest while scrolling through long threads. Visible rows,
/// streaming rows, rows with active selection, and rows with active find/link highlights stay pinned above this cap.
pub(super) const MAX_MATERIALIZED: usize = 64;

#[derive(Default)]
pub(super) struct Rows {
    rows: Vec<Row>,
    /// Only a rewind changes it, which draws the thread afresh.
    at: HashMap<ItemId, usize>,
    /// Oldest open permission request strictly after each tool call, for O(1) lookup when drawing calls.
    open_requests: HashMap<ItemId, usize>,
    /// Row indices whose `said` is currently `Some`, so LRU eviction scans only materialized rows.
    materialized: Vec<usize>,
    /// Monotonic access tick for LRU eviction.
    touch_clock: u64,
    /// Current render frame, and the last frame on which any row rendered.
    render_frame: u64,
    last_drawn_frame: u64,
}

type CodeBlocks = Arc<[words::CodeBlock]>;
type SaidPictures = Arc<[lithium_client::pictures::Said]>;

struct Row {
    /// A reply's Markdown, or an opened thought's, materialized lazily, with how many bytes of the item's text it
    /// holds.
    said: Option<(Entity<TextViewState>, usize)>,
    /// Top-level code blocks of a completed reply, cached by text length so neither drawing nor Steps re-parses it.
    code_blocks: RefCell<Option<(usize, CodeBlocks)>>,
    /// Pictures named in a reply, cached by text length (`None` inside means no pictures).
    said_pictures: RefCell<Option<(usize, Option<SaidPictures>)>>,
    kind: ItemKind,
    state: ItemState,
    was_showing: bool,
    attachments_len: usize,
    touched: u64,
    rendered_frame: u64,
}

/// What [`Rows::redraw`] found for an updated item.
pub(super) struct Redrawn {
    pub row: usize,
    /// True only when an existing open reply or thought stayed visible and only its text changed.
    pub open_text_only: bool,
}

/// What a row draws from beside its item.
pub(super) struct Drawing<'a> {
    pub at: ThreadAt,
    pub thread: &'a Thread,
    pub rows: &'a Rows,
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
    /// How what `mark` names is lit: as the one the keys are on, while the choosing rests on it.
    pub fn lit(&self, mark: Mark) -> Lit {
        if self.marked == Some(mark) { Lit::Marked } else { Lit::No }
    }
}

impl Rows {
    pub(super) fn len(&self) -> usize {
        self.rows.len()
    }

    pub(super) fn index(&self) -> &HashMap<ItemId, usize> {
        &self.at
    }

    pub(super) fn row(&self, id: ItemId) -> Option<usize> {
        self.at.get(&id).copied()
    }

    pub(super) fn item<'a>(&self, thread: &'a Thread, id: ItemId) -> Option<&'a Item> {
        let row = self.row(id)?;
        thread.items.get(row).filter(|item| item.id == id)
    }

    /// The Markdown a reply or an opened thought is drawn from, where already materialized.
    pub(super) fn said(&self, id: ItemId) -> Option<&Entity<TextViewState>> {
        self.rows.get(self.row(id)?)?.said.as_ref().map(|(said, _)| said)
    }

    pub(super) fn materialized_count(&self) -> usize {
        self.materialized.len()
    }

    pub(super) fn begin_frame(&mut self) {
        self.render_frame += 1;
    }

    /// Drops the oldest unpinned `TextViewState`s once the materialized count exceeds [`MAX_MATERIALIZED`].
    pub(super) fn evict(
        &mut self,
        thread: &Thread,
        pinned: impl Fn(ItemId, &Entity<TextViewState>, &App) -> bool,
        cx: &App,
    ) {
        let excess = self.materialized.len().saturating_sub(MAX_MATERIALIZED);
        if excess == 0 {
            return;
        }
        let mut candidates: Vec<(usize, u64)> = Vec::new();
        for &row_ix in &self.materialized {
            let Some(row) = self.rows.get(row_ix) else { continue };
            let Some((said, _)) = &row.said else { continue };
            if row.state == ItemState::Open || row.rendered_frame == self.last_drawn_frame {
                continue;
            }
            let Some(item) = thread.items.get(row_ix) else { continue };
            if pinned(item.id, said, cx) {
                continue;
            }
            candidates.push((row_ix, row.touched));
        }
        if candidates.is_empty() {
            return;
        }
        candidates.sort_unstable_by_key(|&(_, touched)| touched);
        for (row_ix, _) in candidates.into_iter().take(excess) {
            self.rows[row_ix].said = None;
        }
        self.materialized.retain(|&row_ix| self.rows.get(row_ix).is_some_and(|row| row.said.is_some()));
    }

    /// The items the thread holds beyond the rows, each a row of its own. Markdown views are created lazily when a row
    /// renders or is searched.
    pub(super) fn add_new(&mut self, thread: &Thread) {
        for item in &thread.items[self.rows.len().min(thread.items.len())..] {
            let row = self.rows.len();
            self.at.insert(item.id, row);
            if item.kind == ItemKind::PermissionRequest
                && item.state == ItemState::Open
                && let Some(call) = item.request.as_ref().and_then(|request| request.call)
                && self.row(call).is_some_and(|call_row| row > call_row)
            {
                self.open_requests.entry(call).or_insert(row);
            }
            self.rows.push(Row {
                said: None,
                code_blocks: RefCell::new(None),
                said_pictures: RefCell::new(None),
                kind: item.kind,
                state: item.state,
                was_showing: steps::shows(item),
                attachments_len: item.attachments.len(),
                touched: 0,
                rendered_frame: 0,
            });
        }
    }

    /// What the row holds of the item, brought up to what the item holds now.
    pub(super) fn redraw(&mut self, thread: &Thread, id: ItemId, cx: &mut Context<Conversation>) -> Option<Redrawn> {
        let at = *self.at.get(&id)?;
        let item = thread.items.get(at).filter(|item| item.id == id)?;
        let now_showing = steps::shows(item);
        let row = &mut self.rows[at];
        let open_text_only = row.kind == item.kind
            && matches!(item.kind, ItemKind::AssistantText | ItemKind::Thinking)
            && row.state == ItemState::Open
            && item.state == ItemState::Open
            && row.was_showing
            && now_showing
            && row.attachments_len == item.attachments.len()
            && item.request.is_none()
            && item.questions.is_none();
        row.kind = item.kind;
        row.state = item.state;
        row.was_showing = now_showing;
        row.attachments_len = item.attachments.len();
        if let Some((said, held)) = &mut row.said
            && *held != item.text.len()
        {
            said.update(cx, |said, cx| said.set_text(&item.text, cx));
            *held = item.text.len();
        }
        if item.kind == ItemKind::PermissionRequest {
            self.sync_open_request(at, item, thread);
        }
        Some(Redrawn { row: at, open_text_only })
    }

    fn sync_open_request(&mut self, at: usize, item: &Item, thread: &Thread) {
        let Some(call) = item.request.as_ref().and_then(|request| request.call) else { return };
        let Some(call_row) = self.row(call) else { return };
        if item.state == ItemState::Open {
            if at > call_row {
                self.open_requests.entry(call).and_modify(|oldest| *oldest = (*oldest).min(at)).or_insert(at);
            }
        } else if self.open_requests.get(&call) == Some(&at) {
            self.open_requests.remove(&call);
            if let Some(offset) = thread.items[at + 1..].iter().position(|other| {
                other.state == ItemState::Open
                    && other.request.as_ref().is_some_and(|request| request.call == Some(call))
            }) {
                self.open_requests.insert(call, at + 1 + offset);
            }
        }
    }

    /// Materializes the Markdown view for `at` if not already held, syncing its text if stale. Returns the entity and
    /// whether it was newly created.
    pub(super) fn ensure_said_at(
        &mut self,
        at: usize,
        item: &Item,
        cx: &mut Context<Conversation>,
    ) -> (Entity<TextViewState>, bool) {
        self.touch_clock += 1;
        let touched = self.touch_clock;
        let row = &mut self.rows[at];
        row.touched = touched;
        if let Some((said, held)) = &mut row.said {
            if *held != item.text.len() {
                said.update(cx, |said, cx| said.set_text(&item.text, cx));
                *held = item.text.len();
            }
            return (said.clone(), false);
        }
        let (said, len) = markdown(&item.text, cx);
        row.said = Some((said.clone(), len));
        self.materialized.push(at);
        (said, true)
    }

    /// Materializes the Markdown view for an `AssistantText` item by id, returning the entity and whether it was newly
    /// created.
    pub(super) fn ensure_said(
        &mut self,
        thread: &Thread,
        id: ItemId,
        cx: &mut Context<Conversation>,
    ) -> Option<(Entity<TextViewState>, bool)> {
        let at = self.row(id)?;
        let item = thread.items.get(at).filter(|item| item.id == id && item.kind == ItemKind::AssistantText)?;
        Some(self.ensure_said_at(at, item, cx))
    }

    /// Materializes `said` for a row about to be drawn and pins it to the current frame. Returns true if a new
    /// `TextViewState` was just created.
    pub(super) fn prepare_row(
        &mut self,
        at: usize,
        thread: &Thread,
        folding: &Folding,
        cx: &mut Context<Conversation>,
    ) -> bool {
        let (Some(item), Some(place)) = (thread.items.get(at), folding.place(at)) else { return false };
        let shown = !place.hidden && self.shows(item, thread);
        let draws_body = match &place.run {
            Some((_, opened)) => *opened && shown,
            None => shown,
        };
        let needs_said = draws_body
            && match item.kind {
                ItemKind::AssistantText => true,
                ItemKind::Thinking => folding.opened(item.id),
                _ => false,
            };
        if !needs_said {
            return false;
        }
        let (_, created) = self.ensure_said_at(at, item, cx);
        let frame = self.render_frame;
        self.rows[at].rendered_frame = frame;
        self.last_drawn_frame = frame;
        created
    }

    /// Whether the item draws anything: a reply only once it says something, a message, a thought or a list only once
    /// it holds something, and an approval about a call never, since it shows in the call's place.
    pub(super) fn shows(&self, item: &Item, thread: &Thread) -> bool {
        match item.kind {
            ItemKind::PermissionRequest
                if item.request.as_ref().and_then(|request| request.call).is_some_and(|call| {
                    self.item(thread, call).is_some_and(|item| item.kind == ItemKind::ToolCall)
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

    /// Top-level code blocks of a reply, cached per row so neither drawing nor Steps re-parses Markdown.
    pub(super) fn code_blocks(&self, row: usize, item: &Item) -> CodeBlocks {
        let Some(slot) = self.rows.get(row) else {
            return Arc::from(words::code_blocks(&item.text));
        };
        let mut cache = slot.code_blocks.borrow_mut();
        if let Some((len, blocks)) = cache.as_ref()
            && *len == item.text.len()
        {
            return blocks.clone();
        }
        let blocks: CodeBlocks = Arc::from(words::code_blocks(&item.text));
        *cache = Some((item.text.len(), blocks.clone()));
        blocks
    }

    pub(super) fn code_blocks_for(&self, item: &Item) -> CodeBlocks {
        match self.row(item.id) {
            Some(row) => self.code_blocks(row, item),
            None => Arc::from(words::code_blocks(&item.text)),
        }
    }

    /// Pictures named in a reply, cached per row with a fast-path skip when the reply has no `"!["`.
    pub(super) fn said_pictures(&self, row: usize, item: &Item) -> Option<SaidPictures> {
        let Some(slot) = self.rows.get(row) else {
            if !item.text.contains("![") {
                return None;
            }
            let found = lithium_client::pictures::said(&item.text);
            return (!found.is_empty()).then(|| Arc::from(found));
        };
        let mut cache = slot.said_pictures.borrow_mut();
        if let Some((len, cached)) = cache.as_ref()
            && *len == item.text.len()
        {
            return cached.clone();
        }
        let parsed = if item.text.contains("![") {
            let found = lithium_client::pictures::said(&item.text);
            (!found.is_empty()).then(|| Arc::from(found))
        } else {
            None
        };
        *cache = Some((item.text.len(), parsed.clone()));
        parsed
    }

    /// The oldest request still open about the call, which shows in the call's place.
    fn open_request_about<'a>(&self, thread: &'a Thread, call: ItemId) -> Option<&'a Item> {
        let row = *self.open_requests.get(&call)?;
        thread.items.get(row).filter(|item| {
            item.state == ItemState::Open && item.request.as_ref().is_some_and(|request| request.call == Some(call))
        })
    }

    /// The row's blocks, each standing apart: a run's line where the item leads one, the item, the line of a fold under
    /// it, and the cards of tasks delegated after it.
    pub(super) fn draw(&self, at: usize, drawing: &Drawing, cx: &mut Context<Conversation>) -> AnyElement {
        let (Some(item), Some(place)) = (drawing.thread.items.get(at), drawing.folding.place(at)) else {
            return div().into_any_element();
        };
        let said = self.rows.get(at).and_then(|row| row.said.as_ref()).map(|(said, _)| said);
        let shown = !place.hidden && self.shows(item, drawing.thread);
        let mut blocks: Vec<AnyElement> = Vec::new();
        if let Some((run, opened)) = &place.run {
            let line = run_line(run, *opened, drawing, cx);
            let head =
                (*opened && shown).then(|| div().pl(under_run()).child(body(at, item, said, false, drawing, cx)));
            blocks.push(div().child(line).children(head).into_any_element());
        } else if shown && place.in_run {
            blocks.push(div().pl(under_run()).child(body(at, item, said, true, drawing, cx)).into_any_element());
        } else if shown {
            blocks.push(body(at, item, said, false, drawing, cx));
        }
        if let Some(hanging) = gallery::returned_at(at, drawing.thread, drawing.folding, self) {
            let indent = steps_side() + ROW_WORDS + if place.in_run { under_run() } else { px(0.) };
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
        let within_run = place.in_run && !place.last_in_run;
        let row = div().flex().flex_col().gap(MARGIN).children(blocks);
        if within_run { row } else { row.pb(MARGIN) }.into_any_element()
    }
}

/// How far the lines of the agent's steps stand in from the lane's edge: a row's side short of [`INSET`], so that
/// their icons stand in line with what is read above and under them.
pub(super) fn steps_side() -> Pixels {
    INSET - ROW_SIDE
}

/// How far the steps of an open run stand in under its line: their icons under its words.
fn under_run() -> Pixels {
    ROW_WORDS - ROW_SIDE
}

/// The block a message of the user's is read in: where typing goes, in a hairline. `edited`, its edge is that of what
/// has the keys, since the message box holds it.
fn message(lit: Lit, edited: bool, cx: &App) -> Div {
    let look = Look::global(cx);
    let (colors, tones) = (look.colors, look.tones);
    let block = parts::card(cx).px(INSET).py(UNIT * 2.25);
    let block = block.bg(if lit == Lit::Marked { colors.highlight } else { tones.field });
    block.when(edited, |block| block.border_color(tones.keyed))
}

/// Notifications keep their place among the messages waiting their turn.
pub(super) fn foot(waiting: &[Waiting], drawing: &Drawing, cx: &mut Context<Conversation>) -> AnyElement {
    if waiting.is_empty() {
        return div().into_any_element();
    }
    let look = Look::global(cx);
    let (muted, quiet) = (look.colors.muted, look.tones.note);
    let messages = waiting.iter().map(|waiting| {
        if waiting.wake {
            return note(waiting.said.clone(), None, cx);
        }
        let carried = carried(&waiting.message.attachments, gallery::Hangs::Waiting(waiting.message.id), drawing, cx);
        let word = (!waiting.word.is_empty())
            .then(|| div().text_size(SMALL).line_height(SMALL_LINE).text_color(quiet).child(waiting.word));
        message(Lit::No, waiting.edited, cx)
            .text_color(muted)
            .children(waiting.sent_by.clone().map(|sender| sent_by(sender, Lit::No, cx)))
            .children((!waiting.said.is_empty()).then(|| div().child(waiting.said.clone())))
            .children(carried)
            .children(word)
    });
    div().flex().flex_col().gap(MARGIN).pb(MARGIN).children(messages).into_any_element()
}

fn markdown(text: &str, cx: &mut Context<Conversation>) -> (Entity<TextViewState>, usize) {
    let held = text.to_owned();
    // It keeps where it painted its text, so that a click finds the file it lands on.
    (cx.new(|cx| TextViewState::markdown(&held, cx).hit_testable(true)), text.len())
}

/// `joined` is whether the item is a step that follows another of its run, which a rail joins it to.
fn body(
    at: usize,
    item: &Item,
    said: Option<&Entity<TextViewState>>,
    joined: bool,
    drawing: &Drawing,
    cx: &mut Context<Conversation>,
) -> AnyElement {
    let look = Look::global(cx);
    let (colors, tones) = (look.colors, look.tones);
    let thread = drawing.thread;
    let step = |line: AnyElement| div().px(steps_side()).child(line).into_any_element();
    match item.kind {
        ItemKind::UserMessage if item.requests_compaction() => {
            note(words::note(item, one_line).unwrap_or_default(), None, cx).into_any_element()
        }
        ItemKind::UserMessage if thread.is_wake(item.id) => {
            note(words::wake(thread, item.id, one_line).unwrap_or_default(), None, cx).into_any_element()
        }
        ItemKind::UserMessage => {
            let lit = drawing.lit(Mark::Message(item.id));
            let sender = words::sent_by(thread, item, one_line).map(|sender| sent_by(sender, lit, cx));
            let typed = comments::shown(&item.text);
            message(lit, false, cx)
                .children(sender)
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
            .px(INSET)
            .rounded(round::BLOCK)
            .when(drawing.lit(Mark::Message(item.id)) == Lit::Marked, |said| said.bg(colors.highlight))
            .children(said.map(|said| reply(at, item, said, drawing, cx)))
            .children(attached(item, drawing, cx))
            .into_any_element(),
        ItemKind::Thinking => {
            let opened = drawing.folding.opened(item.id);
            let line = Line::new(drawing.lit(Mark::Step(item.id)), opened, joined, cx);
            let row = line.row(Icon::Thought, cx).child(line.said(&steps::opening(&item.text)));
            let row = row.children(opened.then(|| line.opened()));
            let whole = said.filter(|_| opened).map(|said| {
                // Only attach the image plugin when Markdown image syntax is present, avoiding a first-render re-parse.
                let images = item.text.contains("![").then(gallery::Images::none);
                // The view takes its words' tone itself: given a style, it follows none its container sets.
                let thought = read(markdown_view(said, images), Lit::No, cx)
                    .text_color(colors.muted)
                    .code_block_actions(|block, _, cx| code::across(code::head(language(block), None::<Div>, cx)));
                div().pl(ROW_WORDS).pt(UNIT).pb(UNIT * 2.).text_size(TEXT).line_height(LINE).child(thought)
            });
            step(div().child(toggles_step(row, item.id, cx)).children(whole).into_any_element())
        }
        ItemKind::ToolCall => match drawing.rows.open_request_about(thread, item.id) {
            Some(request) => div().px(INSET).child(request_line(request, thread, cx)).into_any_element(),
            None => step(call(item, joined, drawing, cx)),
        },
        ItemKind::Todos => step(todo_list(item, joined, drawing, cx)),
        ItemKind::Setup => step(setup(item, joined, drawing, cx)),
        // Answered where they are asked, in the request over the message box; here, what they ask and how it ended.
        ItemKind::PermissionRequest => div().px(INSET).child(request_line(item, thread, cx)).into_any_element(),
        ItemKind::Question => div().px(INSET).child(questions(item, thread, cx)).into_any_element(),
        ItemKind::Notice => note(item.text.clone(), Some((Icon::Blocked, colors.warning)), cx).into_any_element(),
        ItemKind::Failure => {
            note(words::failure(thread, item), Some((Icon::Failed, colors.error)), cx).into_any_element()
        }
        ItemKind::Wake | ItemKind::Interruption | ItemKind::Compaction | ItemKind::Cleared | ItemKind::Switched => {
            let said = words::note(item, one_line).unwrap_or_else(|| item.text.clone());
            let carried = div().px(INSET).children(attached(item, drawing, cx));
            div().child(note(said, None, cx).text_color(tones.note)).child(carried).into_any_element()
        }
    }
}

/// What is said over a message no person typed into the thread, the message lit as `lit`.
fn sent_by(sender: String, lit: Lit, cx: &App) -> Div {
    div().text_size(SMALL).line_height(SMALL_LINE).italic().text_color(lit.note(cx)).child(sender)
}

/// The room between two paragraphs of what is read, as the kit takes it.
const PARAGRAPHS: Rems = rems(0.625);

/// The Markdown of a reply or a thought as the look reads it: paragraphs a little apart, code in a line of text on a
/// chip, a block of code as a card, a list's marks and a quote quiet, and a table in a block's corners. `lit` is how
/// what it is read in is lit, whose fill its quiet marks have to read on.
fn read(view: TextView, lit: Lit, cx: &App) -> TextView {
    let look = Look::global(cx);
    let (colors, tones) = (look.colors, look.tones);
    let chip = HighlightStyle { background_color: Some(tones.chosen), ..HighlightStyle::default() };
    let style = TextViewStyle::default()
        .paragraph_gap(PARAGRAPHS)
        .heading_font_size(|level, _| look::reading_heading(level))
        .code_block(code::block(cx))
        .inline_code(chip)
        .table(StyleRefinement::default().rounded(round::BLOCK).border_color(tones.line))
        .table_head(StyleRefinement::default().bg(tones.hover).text_color(colors.muted).font_weight(EMPHASIS))
        .table_cell(StyleRefinement::default().px(UNIT * 3.).py(UNIT * 1.5));
    let code = StyleRefinement::default().px(UNIT * 1.25).rounded(round::CHIP).text_size(READING_CODE);
    view.style(style)
        .inline_code_style(code)
        .list_style(StyleRefinement::default().text_color(lit.note(cx)))
        .blockquote_style(StyleRefinement::default().border_color(tones.edge).text_color(colors.muted))
}

/// A reply as Markdown. Each block of code has a head, which names its language; once the reply has ended, the head
/// of each block at the reply's top offers to copy it, as choosing it and pressing enter does, and is lit where the
/// choosing rests on the block.
fn reply(
    at: usize,
    item: &Item,
    said: &Entity<TextViewState>,
    drawing: &Drawing,
    cx: &mut Context<Conversation>,
) -> TextView {
    let conversation = cx.weak_entity();
    // Skip attaching the Markdown image plugin when the reply has no `"!["`, avoiding a first-render re-parse.
    let images = item.text.contains("![").then(|| gallery::Images::of(at, item, drawing, cx));
    let view = markdown_view(said, images).on_link_click(move |url, _, _, cx| {
        _ = conversation.update(cx, |conversation, cx| conversation.click_link(url, cx));
    });
    let blocks = (item.state != ItemState::Open).then(|| drawing.rows.code_blocks(at, item));
    let (id, marked, copied) = (item.id, drawing.marked, drawing.copied);
    let conversation = cx.weak_entity();
    read(view, drawing.lit(Mark::Message(id)), cx).code_block_actions(move |block, _, cx| {
        let at = blocks
            .as_deref()
            .and_then(|blocks| block.span.and_then(|span| blocks.iter().position(|b| b.written.start == span.start)));
        let copy = at.map(|at| {
            let mark = Mark::Code(id, at);
            let conversation = conversation.clone();
            let lit = if marked == Some(mark) { Lit::Marked } else { Lit::No };
            let (drawn, word) = if copied == Some(mark) { (Icon::Check, "copied") } else { (Icon::Copy, "copy") };
            parts::card_action(drawn, word, lit, cx).id(("copy", at)).on_click(move |_, _, cx| {
                _ = conversation.update(cx, |conversation, cx| conversation.copy_code(id, at, cx));
            })
        });
        code::across(code::head(language(block), copy, cx))
    })
}

/// The language a block of code names, where it names one.
fn language(block: &CodeBlock) -> Option<SharedString> {
    block.lang().filter(|language| !language.is_empty())
}

/// A message's text, with what find found in it marked.
fn found_in(text: String, id: ItemId, drawing: &Drawing, cx: &Context<Conversation>) -> StyledText {
    let found = drawing.find.in_message(id);
    let marks = found.into_iter().map(|(range, stepped)| (range, marked(stepped, cx)));
    StyledText::new(text).with_highlights(marks.collect::<Vec<_>>())
}

/// Whether the item is the request that asks now, of those the thread holds open.
fn asks_now(item: &Item, thread: &Thread) -> bool {
    review::asking(thread).is_some_and(|asking| asking.id == item.id)
}

/// An approval's line: its mark, what it asks, and how it stands; once answered, what it held.
fn request_line(request: &Item, thread: &Thread, cx: &Context<Conversation>) -> Div {
    let muted = Look::global(cx).colors.muted;
    let said = review::approval_row(request, asks_now(request, thread));
    let line = said_line(&said, &request.text, cx);
    let held = if request.state == ItemState::Open { Vec::new() } else { attachments(request, muted) };
    div().child(line).child(div().pl(ICON + UNIT * 2.).children(held))
}

/// Each question whole, with its reply under it; questions that ended without one say each was not answered.
fn questions(item: &Item, thread: &Thread, cx: &Context<Conversation>) -> Div {
    let muted = Look::global(cx).colors.muted;
    let Some(asked) = &item.questions else { return div() };
    let asks = asks_now(item, thread);
    let each = asked.asked.iter().enumerate().map(|(at, question)| {
        let (said, reply) = review::question_row(item, at, asks);
        let reply = reply.map(|reply| {
            let words = question::reply_words(question, reply, one_line);
            div().pl(ICON + UNIT * 2.).line_height(LINE).text_color(muted).child(words)
        });
        div().child(said_line(&said, &question.text, cx)).children(reply)
    });
    div().flex().flex_col().gap(UNIT).children(each)
}

/// A request's line: the mark of one that asks, in the warning tone while it does, then what it asks, and after it
/// how it stands.
fn said_line(said: &RowSaid, text: &str, cx: &Context<Conversation>) -> Div {
    let look = Look::global(cx);
    let (colors, tones) = (look.colors, look.tones);
    let (mark, color) = if said.asks { (colors.warning, colors.foreground) } else { (tones.note, colors.muted) };
    // While it has yet to end, the library's mark is a question mark, which the icon is here.
    let ended = said.after.is_empty().then(|| div().flex_none().text_color(colors.muted).child(said.mark));
    let after =
        (!said.after.is_empty()).then(|| div().flex_none().text_color(tones.note).child(format!("· {}", said.after)));
    div()
        .flex()
        .gap(UNIT * 2.)
        .text_size(TEXT)
        .line_height(LINE)
        .child(parts::leading(parts::icon(Icon::Asking, mark)))
        .children(ended)
        .child(div().min_w_0().text_color(color).child(one_line(text)))
        .children(after)
}

/// What the thread says of itself between its messages: quiet words in the lane, led where it tells of something gone
/// wrong by an icon in the tone of that, so that the tone alone never tells it.
pub(crate) fn note(said: impl Into<SharedString>, told: Option<(Icon, Hsla)>, cx: &App) -> Div {
    let look = Look::global(cx);
    let color = if told.is_some() { look.tones.rest } else { look.colors.muted };
    let icon = told.map(|(drawn, tone)| parts::leading(parts::icon(drawn, tone)));
    let words = div().flex_1().min_w_0().child(said.into());
    div()
        .px(INSET)
        .flex()
        .gap(UNIT * 2.)
        .text_size(TEXT)
        .line_height(LINE)
        .text_color(color)
        .children(icon)
        .child(words)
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
    let hanging = gallery::of(hangs, drawing.thread, drawing.folding, drawing.rows);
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

/// A reply's Markdown, or a thought's, whose images show as `images` draws them when present. The view loads none
/// itself, from Markdown or from HTML: GPUI would load one from what the reply names, which may be on the web.
fn markdown_view(said: &Entity<TextViewState>, images: Option<gallery::Images>) -> TextView {
    let none = |_: &gpui::SharedUri| {
        ImageSource::Custom(std::sync::Arc::new(|_, _| Some(Err(ImageCacheError::Asset("not loaded".into())))))
    };
    let view = TextView::new(said).image_source(none);
    match images {
        Some(images) => view.plugin(images),
        None => view,
    }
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

/// A line among the agent's steps, which is a row of a list: quiet at rest, a step brighter while it is open or at
/// work, and lit while the keys are on it. The line of a step that follows another of its run is joined to that one
/// by a rail between their icons.
pub(super) struct Line {
    lit: Lit,
    words: Hsla,
    aside: Hsla,
    joined: bool,
}

/// How long the rail between two steps is, which stands half in each one's row.
const RAIL: Pixels = px(6.);

impl Line {
    pub(super) fn new(lit: Lit, bright: bool, joined: bool, cx: &App) -> Self {
        let look = Look::global(cx);
        let (colors, tones) = (look.colors, look.tones);
        let (words, aside) = match (lit, bright) {
            (Lit::Marked, _) => (colors.foreground, lit.note(cx)),
            (_, true) => (tones.rest, colors.muted),
            (_, false) => (colors.muted, tones.note),
        };
        Self { lit, words, aside, joined }
    }

    /// The row, led by its icon.
    pub(super) fn row(&self, icon: Icon, cx: &App) -> Div {
        self.led(parts::icon(icon, self.words), cx)
    }

    /// The row, led by what stands where its icon would.
    pub(super) fn led(&self, by: impl IntoElement, cx: &App) -> Div {
        let rail = self.joined.then(|| {
            let middle = ROW_SIDE + (ICON - HAIRLINE) / 2.;
            div().absolute().left(middle).top(-RAIL / 2.).w(HAIRLINE).h(RAIL).bg(Look::global(cx).tones.edge)
        });
        parts::row(self.lit, cx).text_size(TEXT).line_height(LINE).text_color(self.words).children(rail).child(by)
    }

    /// What the line says, which gives way at its end.
    pub(super) fn said(&self, text: &str) -> Div {
        div().min_w_0().truncate().child(one_line(text))
    }

    /// What the line says beside that, a step quieter.
    pub(super) fn aside(&self, text: impl Into<SharedString>) -> Div {
        div().flex_none().text_size(SMALL).text_color(self.aside).child(text.into())
    }

    /// What a step acted on, small and in monospace, which gives way at its end, and before the name it follows does:
    /// quieter than that name, and in the line's own tone where it is all the line says.
    fn acted_on(&self, text: &str, follows: bool, cx: &App) -> Div {
        let mono = Look::global(cx).mono.clone();
        let color = if follows { self.aside } else { self.words };
        let on = div().min_w_0().flex_shrink(GIVES_WAY).truncate().font_family(mono).text_size(SMALL_CODE);
        on.text_color(color).child(one_line(text))
    }

    /// The mark after the words of a line that is open.
    pub(super) fn opened(&self) -> gpui::Svg {
        parts::small_icon(Icon::Unfolded, self.aside)
    }

    /// The icon that leads a line which opens to more: folded shut, or open.
    pub(super) fn fold(opened: bool) -> Icon {
        if opened { Icon::Unfolded } else { Icon::Folded }
    }
}

/// What says after a line's words that the step failed: its icon and the word, so that its tone alone never tells it.
fn failed(cx: &App) -> Div {
    let error = Look::global(cx).colors.error;
    let said = div().flex_none().flex().items_center().gap(UNIT).text_size(SMALL).text_color(error);
    said.child(parts::small_icon(Icon::Failed, error)).child("failed")
}

/// The mark after the words of a step still at work.
fn at_work(cx: &App) -> Div {
    parts::small_mark(ThreadStanding::In(ThreadState::Working), cx)
}

/// A step's line opens the step whole when clicked, and closes it again.
fn toggles_step(row: Div, id: ItemId, cx: &mut Context<Conversation>) -> AnyElement {
    row.id(("step", id.0))
        .cursor_pointer()
        .on_click(cx.listener(move |conversation, _, _, cx| conversation.toggle_step(id, cx)))
        .into_any_element()
}

/// What a step printed, or was given, in a well under its line: in monospace, as it was written.
fn printed(cx: &App) -> Div {
    let look = Look::global(cx);
    let well = parts::well(cx).ml(ROW_WORDS).mt(UNIT).mb(UNIT * 2.).px(UNIT * 3.).py(UNIT * 2.);
    well.font_family(look.mono.clone()).text_size(CODE).line_height(SMALL_LINE).text_color(look.colors.muted)
}

/// The icon of a call, by what the thread holds of what it was given: a command, a change to files, or a tool.
fn call_icon(call: &Item) -> Icon {
    match call.input {
        Some(Input::Command { .. }) => Icon::Command,
        Some(Input::Edit { .. }) => Icon::Edit,
        Some(Input::Tool { .. }) | None => Icon::Tool,
    }
}

/// A call's line in two: the tool's name, which is the first word of it, and what the tool was given. A command's
/// line is all what it was given, whatever word leads it.
fn worded(call: &Item) -> (&str, &str) {
    let text = call.text.trim();
    match call.input {
        Some(Input::Command { .. }) => ("", text),
        _ => text.split_once(char::is_whitespace).unwrap_or((text, "")),
    }
}

/// A call's row: its icon, its name and what it acted on, and after them how it stands where that is not done.
fn call_row(call: &Item, line: &Line, opened: bool, cx: &App) -> Div {
    let (name, on) = worded(call);
    line.row(call_icon(call), cx)
        .children((!name.is_empty()).then(|| div().min_w_0().truncate().child(name.to_owned())))
        .children((!on.is_empty()).then(|| line.acted_on(on, !name.is_empty(), cx)))
        .children(opened.then(|| line.opened()))
        .children((call.state == ItemState::Open).then(|| at_work(cx)))
        .children((call.state == ItemState::Failed).then(|| failed(cx)))
}

/// A finished run says in a line what its steps did; a live one shows the step at hand, and under it the opening of
/// what the agent last thought.
fn run_line(run: &Run, opened: bool, drawing: &Drawing, cx: &mut Context<Conversation>) -> AnyElement {
    let steps: Vec<&Item> = run.steps.iter().filter_map(|step| drawing.rows.item(drawing.thread, *step)).collect();
    let head = run.head();
    let lit = drawing.lit(Mark::Run(head));
    let (row, under) = if !run.live {
        let last_call = steps.iter().rfind(|step| step.kind == ItemKind::ToolCall);
        let failed_last = last_call.is_some_and(|call| call.state == ItemState::Failed);
        let line = Line::new(lit, opened, false, cx);
        let row = line.row(Line::fold(opened), cx).child(line.said(&steps::summary(&steps)));
        (row.children(failed_last.then(|| failed(cx))), None)
    } else {
        let Some(now) = steps::now(&steps) else { return div().into_any_element() };
        let line = Line::new(lit, true, false, cx);
        let thought = steps::last_thought(&steps).filter(|_| !opened).map(steps::preview);
        match now.kind {
            ItemKind::Thinking => {
                (line.row(Icon::Thought, cx).child(line.said(thought.as_deref().unwrap_or("Thought"))), None)
            }
            _ => (call_row(now, &line, false, cx), thought),
        }
    };
    let muted = Look::global(cx).colors.muted;
    let under = under.map(|under| {
        let thought = div().pl(ROW_WORDS).line_clamp(THOUGHT_ROWS).text_size(TEXT).line_height(LINE);
        thought.text_color(muted).child(under)
    });
    div()
        .px(steps_side())
        .child(row)
        .children(under)
        .id(("run", head.0))
        .cursor_pointer()
        .on_click(cx.listener(move |conversation, _, _, cx| conversation.toggle_run(head, cx)))
        .into_any_element()
}

/// As many rows of a thought as a live run shows under its line.
const THOUGHT_ROWS: usize = 2;

fn fold_line(fold: &Fold, opened: bool, drawing: &Drawing, cx: &mut Context<Conversation>) -> AnyElement {
    let under = fold.under;
    let line = Line::new(drawing.lit(Mark::Fold(under)), opened, false, cx);
    div()
        .px(steps_side())
        .child(line.row(Line::fold(opened), cx).child(line.said(&fold.label())))
        .id(("fold", under.0))
        .cursor_pointer()
        .on_click(cx.listener(move |conversation, _, _, cx| conversation.toggle_fold(under, cx)))
        .into_any_element()
}

/// A call's line, and opened, the whole of it in a well: what it was given and what it gave back.
fn call(item: &Item, joined: bool, drawing: &Drawing, cx: &mut Context<Conversation>) -> AnyElement {
    let colors = Look::global(cx).colors;
    let opened = drawing.folding.opened(item.id);
    let line = Line::new(drawing.lit(Mark::Step(item.id)), opened || item.state == ItemState::Open, joined, cx);
    let row = toggles_step(call_row(item, &line, opened, cx), item.id, cx);
    if !opened {
        return row;
    }
    let given = item.input.as_ref().map(|given| input::lines(given, &drawing.thread.folder, held));
    let given: Vec<Div> = given
        .into_iter()
        .flatten()
        .map(|input::Line { muted, rest }| {
            // One run of text in two tones, so that a line longer than the well wraps as one.
            let quiet = HighlightStyle { color: Some(colors.muted), ..HighlightStyle::default() };
            let named = (!muted.is_empty()).then_some((0..muted.len(), quiet));
            div().text_color(colors.foreground).child(StyledText::new(muted + &rest).with_highlights(named))
        })
        .collect();
    // With nothing held of what it was given, its line whole is all there is to say of that.
    let said = given.is_empty().then(|| div().text_color(colors.foreground).child(item.text.clone()));
    let mut output: Vec<String> =
        item.attachments.iter().map(|attachment| held(attachment).unwrap_or_else(|e| e)).collect();
    if output.is_empty() {
        output.push("No output.".to_owned());
    }
    let output_color = if item.state == ItemState::Failed { colors.error } else { colors.muted };
    let whole =
        printed(cx).children(said).children(given).child(div().text_color(output_color).child(output.join("\n")));
    div().child(row).child(whole).into_any_element()
}

/// The icon of a thing in the agent's list, by how it stands.
fn todo_icon(state: TodoState) -> Icon {
    match state {
        TodoState::Done => Icon::Check,
        TodoState::InProgress => Icon::Doing,
        TodoState::Pending => Icon::Ring,
    }
}

/// How many are done and the one at hand, opening to every one.
fn todo_list(item: &Item, joined: bool, drawing: &Drawing, cx: &mut Context<Conversation>) -> AnyElement {
    let list = &item.todos;
    let opened = drawing.folding.opened(item.id);
    let line = Line::new(drawing.lit(Mark::Step(item.id)), opened, joined, cx);
    let counted = format!("{} {}/{}", todos::HEADING, todos::done(list), list.len());
    let current = todos::current(list).map(|current| {
        let at_hand = format!("· {}", one_line(&current.text));
        div().min_w_0().truncate().text_size(SMALL).text_color(line.aside).child(at_hand)
    });
    let row = line.row(Icon::List, cx).child(div().flex_none().child(counted)).children(current);
    let row = toggles_step(row.children(opened.then(|| line.opened())), item.id, cx);
    let every = opened.then(|| {
        div().pl(ROW_WORDS).pt(UNIT).pb(UNIT * 2.).text_size(TEXT).line_height(LINE).children(list.iter().map(|todo| {
            let (_, mark_tone) = todos::mark(todo.state);
            let (mark_color, color) = (look::tone(mark_tone, cx), look::tone(todos::tone(todo.state), cx));
            div()
                .flex()
                .gap(UNIT * 2.)
                .child(parts::leading(parts::small_icon(todo_icon(todo.state), mark_color)))
                .child(div().flex_1().min_w_0().text_color(color).child(one_line(&todo.text)))
        }))
    });
    div().child(row).children(every).into_any_element()
}

/// What is running, the last lines it printed while it runs, and why it failed where it did. Opened once it has ended,
/// it shows the command and all it printed.
fn setup(item: &Item, joined: bool, drawing: &Drawing, cx: &mut Context<Conversation>) -> AnyElement {
    let colors = Look::global(cx).colors;
    let command = match &item.input {
        Some(Input::Command { command: Attachment::Inline { text, .. } }) => text.trim(),
        _ => "",
    };
    // A running one has nothing kept to show whole yet, so it shows what it prints as it runs.
    let whole = drawing.folding.opened(item.id) && item.state != ItemState::Open;
    let mut said = if command.is_empty() || whole { item.text.clone() } else { format!("{} · {command}", item.text) };
    let failed_tone = if item.state == ItemState::Failed { colors.error } else { colors.muted };
    let (under, color): (Vec<String>, Hsla) = match item.state {
        _ if whole => {
            (item.attachments.iter().map(|attachment| held(attachment).unwrap_or_else(|e| e)).collect(), failed_tone)
        }
        ItemState::Open => {
            said = format!("{said} · running");
            let printed = drawing.thread.setup_printed.iter().filter(|printed| !printed.trim().is_empty());
            (printed.cloned().collect(), colors.muted)
        }
        // The end of what a failed setup printed. Where that was kept apart, the daemon gives its end with why it
        // failed.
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
    let line = Line::new(drawing.lit(Mark::Step(item.id)), item.state != ItemState::Complete, joined, cx);
    let row = line
        .row(Icon::Command, cx)
        .child(line.said(&said))
        .children(whole.then(|| line.opened()))
        .children((item.state == ItemState::Open).then(|| at_work(cx)))
        .children((item.state == ItemState::Failed).then(|| failed(cx)));
    let under = (!under.is_empty()).then(|| printed(cx).text_color(color).child(under.join("\n")));
    div().child(toggles_step(row, item.id, cx)).children(under).into_any_element()
}

const SETUP_LINES: usize = 4;
