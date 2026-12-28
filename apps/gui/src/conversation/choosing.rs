//! Choosing among what the conversation shows, as the terminal's Steps command does: a mark moves through the lines
//! that open or close, the cards that open a thread, the messages, the code blocks at a reply's top and the pictures,
//! and enter opens or closes what is marked, copies the message or the block, or shows the picture large. And going a
//! turn back or on, from the turn in sight.

use super::Conversation;
use super::gallery::{self, Hangs};
use crate::daemons::Daemons;
use crate::feature::Ask;
use crate::keys::{Command, Hint};
use gpui::{App, ClipboardItem, Context, Keystroke, ListOffset, px};
use lithium_client::comments;
use lithium_client::data::{Item, ItemId, ItemKind, ItemState, Thread};
use lithium_client::machine::ThreadAt;
use lithium_client::pictures::pictured;
use std::time::Duration;

/// How often a code block reveal checks again while a lazily materialized reply is still parsing.
const CODE_PARSED: Duration = Duration::from_millis(50);

/// A line by what it stands for: a fold's by the message it shows under, a run's by the step that leads it, a group's
/// by its first task.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mark {
    Fold(ItemId),
    Run(ItemId),
    Step(ItemId),
    Group(u32),
    Card(u32),
    Message(ItemId),
    /// Which of the pictures hung there.
    Picture(Hangs, usize),
    /// Which of the code blocks at the reply's top, counted from nought.
    Code(ItemId, usize),
}

impl Conversation {
    /// In the order they read, each with its row.
    fn marks(&self, cx: &App) -> Vec<(Mark, usize)> {
        let Some(thread) = &self.thread else { return Vec::new() };
        let mut marks = Vec::new();
        for (row, item) in thread.items.iter().enumerate() {
            let Some(place) = self.folding.place(row) else { continue };
            let shown = !place.hidden && self.rows.shows(item, thread);
            if let Some((run, opened)) = &place.run {
                marks.push((Mark::Run(run.head()), row));
                if *opened && shown {
                    marks.push((Mark::Step(item.id), row));
                }
            } else if shown {
                marks.extend(self.item_marks(row, item, thread).into_iter().map(|mark| (mark, row)));
            }
            for hanging in gallery::at(row, thread, &self.folding, &self.rows) {
                let hangs = hanging.hangs;
                marks.extend((0..hanging.pictures.len()).map(|at| (Mark::Picture(hangs, at), row)));
            }
            if place.fold.is_some() {
                marks.push((Mark::Fold(item.id), row));
            }
            for (tasks, opened) in &place.cards {
                if tasks.len() > 1 {
                    marks.push((Mark::Group(tasks[0]), row));
                }
                if *opened {
                    let opens = tasks.iter().filter(|task| self.child(**task, cx).is_some());
                    marks.extend(opens.map(|task| (Mark::Card(*task), row)));
                }
            }
        }
        // The messages waiting their turn are the row at the foot.
        if !thread.waiting.is_empty() {
            for waiting in self.waiting(thread, cx) {
                let hangs = Hangs::Waiting(waiting.message.id);
                let hung =
                    gallery::of(hangs, thread, &self.folding, &self.rows).map_or(0, |hanging| hanging.pictures.len());
                marks.extend((0..hung).map(|at| (Mark::Picture(hangs, at), thread.items.len())));
            }
        }
        marks
    }

    /// The thread the task runs in, where it is known.
    fn child(&self, task: u32, cx: &App) -> Option<ThreadAt> {
        let task = self.thread.as_ref()?.task(task)?.clone();
        Daemons::global(cx).snapshot().child(self.at.machine, task)
    }

    /// Short-circuiting check for whether any step, message, fold, run, card, or picture can be marked, without
    /// allocating a marks vector or parsing Markdown code blocks.
    pub(super) fn has_steps(&self, cx: &App) -> bool {
        if self.marked.is_some() {
            return true;
        }
        let Some(thread) = &self.thread else { return false };
        for (row, item) in thread.items.iter().enumerate() {
            let Some(place) = self.folding.place(row) else { continue };
            if place.run.is_some() || place.fold.is_some() {
                return true;
            }
            let shown = !place.hidden && self.rows.shows(item, thread);
            if shown && has_item_mark(item, thread) {
                return true;
            }
            if gallery::has_at(row, thread, &self.folding, &self.rows) {
                return true;
            }
            for (tasks, opened) in &place.cards {
                if tasks.len() > 1 || (*opened && tasks.iter().any(|task| self.child(*task, cx).is_some())) {
                    return true;
                }
            }
        }
        if !thread.waiting.is_empty() {
            for waiting in self.waiting(thread, cx) {
                if waiting.message.attachments.iter().any(|attachment| pictured(attachment).is_some()) {
                    return true;
                }
            }
        }
        false
    }

    /// Marks the last line in sight, or the last of all; chosen again, it ends the choosing.
    pub(super) fn choose_steps(&mut self, cx: &mut Context<Self>) {
        self.end_links(cx);
        if self.marked.is_some() {
            self.mark(None, cx);
            return;
        }
        let marks = self.marks(cx);
        let in_sight = |row: usize| self.list.item_is_below_viewport(row) == Some(false);
        let chosen = marks.iter().rev().find(|(_, row)| in_sight(*row)).or(marks.last()).copied();
        self.mark(chosen, cx);
    }

    fn mark(&mut self, chosen: Option<(Mark, usize)>, cx: &mut Context<Self>) {
        let previous = self.marked_row;
        self.marked = chosen.map(|(mark, _)| mark);
        self.marked_row = chosen.map(|(_, row)| row);
        self.copied = None;
        self.revealing_code = None;
        if let Some((mark, row)) = chosen {
            self.reveal(row);
            if let Mark::Code(id, at) = mark {
                self.reveal_code(id, at, cx);
            }
        }
        self.remeasure_mark(previous);
        if self.marked_row != previous {
            self.remeasure_mark(self.marked_row);
        }
        cx.notify();
    }

    /// Measures only the row whose Steps mark appeared or disappeared, including the waiting-messages foot row.
    fn remeasure_mark(&self, row: Option<usize>) {
        let Some(row) = row else { return };
        if row <= self.rows.len() {
            self.list.remeasure_items(row..row + 1);
        }
    }

    /// While choosing, its own keys; a key it does not use ends the choosing and goes on.
    pub(super) fn steps_key(&mut self, keystroke: &Keystroke, cx: &mut Context<Self>) -> Option<bool> {
        let marked = self.marked?;
        let marks = self.marks(cx);
        let at = marks.iter().position(|(mark, _)| *mark == marked);
        if let Some(current_row) = at.map(|at| marks[at].1) {
            self.marked_row = Some(current_row);
        }
        let held = &keystroke.modifiers;
        let plain = !(held.control || held.alt || held.shift || held.platform);
        match (keystroke.key.as_str(), plain) {
            ("up", true) => {
                if let Some(&chosen) = at.and_then(|at| marks.get(at.checked_sub(1)?)) {
                    self.mark(Some(chosen), cx);
                }
            }
            ("down", true) => {
                if let Some(&chosen) = at.and_then(|at| marks.get(at + 1)) {
                    self.mark(Some(chosen), cx);
                }
            }
            ("enter", false) if held.control && !held.alt && !held.shift => {
                if let Mark::Card(task) = marked
                    && let Some(child) = self.child(task, cx)
                {
                    cx.emit(Ask::Open(child));
                }
            }
            ("enter" | "space", true) => self.open_or_close(marked, cx),
            ("escape", true) => self.mark(None, cx),
            _ => {
                self.mark(None, cx);
                return None;
            }
        }
        Some(true)
    }

    fn open_or_close(&mut self, mark: Mark, cx: &mut Context<Self>) {
        match mark {
            Mark::Fold(under) => self.toggle_fold(under, cx),
            Mark::Run(head) => self.toggle_run(head, cx),
            Mark::Group(lead) => self.toggle_group(lead, cx),
            Mark::Step(step) => self.toggle_step(step, cx),
            Mark::Card(task) => {
                if let Some(child) = self.child(task, cx) {
                    cx.emit(Ask::Open(child));
                }
            }
            Mark::Message(_) | Mark::Code(..) => self.copy(mark, cx),
            Mark::Picture(hangs, at) => self.enlarge(hangs, at, cx),
        }
    }

    fn copy(&mut self, mark: Mark, cx: &mut Context<Self>) {
        let (Mark::Message(id) | Mark::Code(id, _)) = mark else { return };
        let Some(item) = self.thread.as_ref().and_then(|thread| self.rows.item(thread, id)) else { return };
        let text = match mark {
            Mark::Code(_, at) => self.rows.code_blocks_for(item).get(at).map(|block| block.code.clone()),
            _ if item.kind == ItemKind::UserMessage => Some(comments::shown(&item.text)),
            _ => Some(item.text.clone()),
        };
        let Some(text) = text else { return };
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.copied = Some(mark);
        self.remeasure_mark(self.marked_row.or_else(|| self.rows.row(id)));
        cx.notify();
    }

    /// A click on a code block's word copies it and marks it, so that what was copied shows, as the terminal's click
    /// does.
    pub(super) fn copy_code(&mut self, id: ItemId, at: usize, cx: &mut Context<Self>) {
        let mark = Mark::Code(id, at);
        if self.marked != Some(mark) {
            let row = self.rows.row(id);
            self.mark(row.map(|row| (mark, row)), cx);
        }
        self.copy(mark, cx);
    }

    /// A long reply's code block, brought into sight once the reply's row is.
    fn reveal_code(&mut self, id: ItemId, at: usize, cx: &mut Context<Self>) {
        let written = self
            .thread
            .as_ref()
            .and_then(|t| self.rows.item(t, id))
            .and_then(|item| self.rows.code_blocks_for(item).get(at).map(|block| block.written.clone()));
        let Some(written) = written else { return };
        let Some((said, created)) = self.ensure_reply_said(id, cx) else { return };
        if created && (self.find.has_item(id) || self.has_link_mark(id)) {
            self.mark_reply(id, cx);
        }
        if let Some(shown) = said.read(cx).rendered_text().range_for_source(written) {
            said.update(cx, |said, cx| _ = said.reveal_range(shown, cx));
            return;
        }
        if said.read(cx).is_parsing() {
            self.revealing_code = Some(cx.spawn(async move |conversation, cx| {
                cx.background_executor().timer(CODE_PARSED).await;
                _ = conversation.update(cx, |conversation, cx| {
                    if conversation.marked == Some(Mark::Code(id, at)) {
                        conversation.reveal_code(id, at, cx);
                    }
                });
            }));
        }
    }

    /// While choosing, the keys it names.
    pub(super) fn steps_hints(&self) -> Option<Vec<Hint>> {
        let enter = match self.marked? {
            Mark::Card(_) => "open",
            mark @ (Mark::Message(_) | Mark::Code(..)) if self.copied == Some(mark) => "copied",
            Mark::Message(_) | Mark::Code(..) => "copy",
            Mark::Picture(..) => "open large",
            _ => "open or close",
        };
        Some(vec![Hint::own("↑↓", "step"), Hint::own("enter", enter), Hint::own("esc", "back")])
    }

    /// Counted from the first message of the user's in sight, or the one above where only its reply shows. None where
    /// there is no such turn, or for the next, at the conversation's end.
    pub(super) fn adjacent_turn(&self, command: Command) -> Option<usize> {
        let thread = self.thread.as_ref()?;
        if command == Command::NextTurn && self.list.is_scrolled_to_end() != Some(false) {
            return None;
        }
        let top = self.list.logical_scroll_top().item_ix;
        let turns: Vec<usize> = (thread.items.iter().enumerate())
            .filter(|(row, item)| self.opens_turn(thread, *row, item))
            .map(|(row, _)| row)
            .collect();
        let in_sight =
            turns.iter().position(|row| *row >= top && self.list.item_is_below_viewport(*row) == Some(false));
        let current = in_sight.or_else(|| turns.iter().rposition(|row| *row < top))?;
        match command {
            Command::PreviousTurn => turns.get(current.checked_sub(1)?).copied(),
            _ => turns.get(current + 1).copied(),
        }
    }

    /// A message the user typed, which opens a turn, and shows.
    fn opens_turn(&self, thread: &Thread, row: usize, item: &Item) -> bool {
        let shown = self.folding.place(row).is_some_and(|place| !place.hidden);
        shown && typed(item, thread)
    }

    pub(super) fn go_to_turn(&mut self, command: Command, cx: &mut Context<Self>) {
        if let Some(row) = self.adjacent_turn(command) {
            self.list.scroll_to(ListOffset { item_ix: row, offset_in_item: px(0.) });
            cx.notify();
        }
    }
    /// What of an item shown alone a mark can rest on: a step's line, or a message that says something, and the code
    /// blocks at a reply's top.
    fn item_marks(&self, row: usize, item: &Item, thread: &Thread) -> Vec<Mark> {
        match item.kind {
            ItemKind::ToolCall | ItemKind::Thinking | ItemKind::Todos | ItemKind::Setup => vec![Mark::Step(item.id)],
            ItemKind::UserMessage if typed(item, thread) => vec![Mark::Message(item.id)],
            // A reply is copied once it has ended, as the terminal's.
            ItemKind::AssistantText if item.state != ItemState::Open => {
                let blocks = self.rows.code_blocks(row, item).len();
                let codes = (0..blocks).map(|at| Mark::Code(item.id, at));
                std::iter::once(Mark::Message(item.id)).chain(codes).collect()
            }
            _ => Vec::new(),
        }
    }
}

/// Whether [`Conversation::item_marks`] yields at least one mark for `item`, without parsing its code blocks.
fn has_item_mark(item: &Item, thread: &Thread) -> bool {
    match item.kind {
        ItemKind::ToolCall | ItemKind::Thinking | ItemKind::Todos | ItemKind::Setup => true,
        ItemKind::UserMessage => typed(item, thread),
        ItemKind::AssistantText => item.state != ItemState::Open,
        _ => false,
    }
}

/// A message the user typed: not one that woke the agent, nor one that asks for compaction.
fn typed(item: &Item, thread: &Thread) -> bool {
    item.kind == ItemKind::UserMessage && !thread.is_wake(item.id) && !item.requests_compaction()
}
