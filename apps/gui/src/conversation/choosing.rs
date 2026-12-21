//! Choosing among what the conversation shows, as the terminal's Steps command does: a mark moves through the lines
//! that open or close, the cards that open a thread, the messages and the pictures, and enter opens or closes what is
//! marked, copies the message, or shows the picture large. And going a turn back or on, from the turn in sight.

use super::Conversation;
use super::gallery::{self, Hangs};
use crate::daemons::Daemons;
use crate::feature::Ask;
use crate::keys::{Command, Hint};
use gpui::{App, ClipboardItem, Context, Keystroke, ListOffset, px};
use lithium_client::comments;
use lithium_client::data::{Item, ItemId, ItemKind, ItemState, Thread};
use lithium_client::machine::ThreadAt;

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
}

impl Conversation {
    /// In the order they read, each with its row.
    fn marks(&self, cx: &App) -> Vec<(Mark, usize)> {
        let Some(thread) = &self.thread else { return Vec::new() };
        let mut marks = Vec::new();
        for (row, item) in thread.items.iter().enumerate() {
            let Some(place) = self.folding.place(row) else { continue };
            let shown = !place.hidden && super::rows::shows(item, thread);
            if let Some((run, opened)) = &place.run {
                marks.push((Mark::Run(run.head()), row));
                if *opened && shown {
                    marks.push((Mark::Step(item.id), row));
                }
            } else if shown {
                marks.extend(item_mark(item, thread).map(|mark| (mark, row)));
            }
            for hanging in gallery::at(row, thread, &self.folding) {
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
        marks
    }

    /// The thread the task runs in, where it is known.
    fn child(&self, task: u32, cx: &App) -> Option<ThreadAt> {
        let task = self.thread.as_ref()?.task(task)?.clone();
        Daemons::global(cx).snapshot().child(self.at.machine, task)
    }

    pub(super) fn has_steps(&self, cx: &App) -> bool {
        self.marked.is_some() || !self.marks(cx).is_empty()
    }

    /// Marks the last line in sight, or the last of all; chosen again, it ends the choosing.
    pub(super) fn choose_steps(&mut self, cx: &mut Context<Self>) {
        if self.marked.take().is_some() {
            self.redraw_all();
            cx.notify();
            return;
        }
        let marks = self.marks(cx);
        let in_sight = |row: usize| self.list.item_is_below_viewport(row) == Some(false);
        let chosen = marks.iter().rev().find(|(_, row)| in_sight(*row)).or(marks.last()).copied();
        self.mark(chosen, cx);
    }

    fn mark(&mut self, chosen: Option<(Mark, usize)>, cx: &mut Context<Self>) {
        self.marked = chosen.map(|(mark, _)| mark);
        self.copied = None;
        if let Some((_, row)) = chosen {
            self.list.scroll_to_reveal_item(row);
        }
        self.redraw_all();
        cx.notify();
    }

    /// The mark shows on whichever rows held it or hold it now, which are few, but are found from the thread's start;
    /// the rows in sight are drawn each frame, so measuring them again is enough.
    fn redraw_all(&self) {
        let count = self.rows.len();
        if count > 0 {
            self.list.remeasure_items(0..count);
        }
    }

    /// While choosing, its own keys; a key it does not use ends the choosing and goes on.
    pub(super) fn steps_key(&mut self, keystroke: &Keystroke, cx: &mut Context<Self>) -> Option<bool> {
        let marked = self.marked?;
        let marks = self.marks(cx);
        let at = marks.iter().position(|(mark, _)| *mark == marked);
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
            Mark::Message(id) => self.copy(id, cx),
            Mark::Picture(hangs, at) => self.enlarge(hangs, at, cx),
        }
    }

    fn copy(&mut self, id: ItemId, cx: &mut Context<Self>) {
        let Some(item) = self.thread.as_ref().and_then(|thread| super::rows::item(thread, id)) else { return };
        let text = match item.kind {
            ItemKind::UserMessage => comments::shown(&item.text),
            _ => item.text.clone(),
        };
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.copied = Some(Mark::Message(id));
        cx.notify();
    }

    /// While choosing, the keys it names.
    pub(super) fn steps_hints(&self) -> Option<Vec<Hint>> {
        let enter = match self.marked? {
            Mark::Card(_) => "open",
            mark @ Mark::Message(_) if self.copied == Some(mark) => "copied",
            Mark::Message(_) => "copy",
            Mark::Picture(..) => "open large",
            _ => "open or close",
        };
        Some(vec![Hint::own("↑↓", "step"), Hint::own("enter", enter), Hint::own("esc", "back")])
    }

    /// As in T3 Code's timeline, counting from the first message of the user's in sight, or the one above where only
    /// its reply shows. None where there is no such turn, or for the next, at the conversation's end.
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
}

/// What of an item shown alone a mark can rest on: a step's line, or a message that says something.
fn item_mark(item: &Item, thread: &Thread) -> Option<Mark> {
    match item.kind {
        ItemKind::ToolCall | ItemKind::Thinking | ItemKind::Todos | ItemKind::Setup => Some(Mark::Step(item.id)),
        ItemKind::UserMessage if typed(item, thread) => Some(Mark::Message(item.id)),
        // A reply is copied once it has ended, as the terminal's.
        ItemKind::AssistantText if item.state != ItemState::Open => Some(Mark::Message(item.id)),
        _ => None,
    }
}

/// A message the user typed: not one that woke the agent, nor one that asks for compaction.
fn typed(item: &Item, thread: &Thread) -> bool {
    item.kind == ItemKind::UserMessage && !thread.is_wake(item.id) && !item.requests_compaction()
}
