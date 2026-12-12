//! Forks and side chats: where one carries on from, and what a fork shows ahead of its own items, read from the thread
//! it was forked from whenever it is shown.

use super::{Record, Thread};
use crate::agent::{Agent, Conversation, Fork as Forked};
use lithium_protocol::{Action, ForkedFrom, Item, ItemId, ItemKind, ProjectId, Selection, Thread as Snapshot, TurnEnd};
use std::collections::HashSet;
use std::sync::Arc;

/// As T3 Code titles one until its first message does.
const SIDE_CHAT: &str = "Side chat";

/// Makes a fork's agent, which carries on the conversation given it.
pub(crate) type Remake = Box<dyn Fn(Conversation) -> Box<dyn Agent> + Send + Sync>;

/// What a fork shows ahead of its own items, unless it is a side chat, which shows none: those of the thread it was
/// forked from, through the end of the turn it was forked at, read whenever they are shown, so that they are kept once,
/// in that thread's file, and go with it.
pub(super) struct ForkSource {
    source: Arc<Record>,
    from: ForkedFrom,
    remake: Remake,
}

/// How a fork is asked for.
#[derive(Clone, Copy, Debug)]
pub(crate) enum ForkAt {
    /// Through the end of the turn this reply of the agent's came in.
    Reply(ItemId),
    SideChat,
    Handoff,
}

/// What a fork shows ahead of its own, as [`ForkSource`] says: the items, the turns they make up, and the ends of those
/// that ended, each oldest first.
#[derive(Default)]
pub(super) struct InheritedItems {
    pub(super) items: Vec<Item>,
    pub(super) turns: Vec<ItemId>,
    pub(super) turn_ends: Vec<TurnEnd>,
}

/// Where a fork carries on from: the end of a turn of a thread's own, or, for a side chat started before any turn of
/// the thread's ended whole, nothing of it.
pub(crate) struct ForkPoint {
    source: Arc<Record>,
    pub(crate) from: ForkedFrom,
    /// The thread's items through that point, oldest first, which a fork other than a side chat shows ahead of its own.
    pub(crate) items: Vec<Item>,
    /// A side chat's: what the thread has shown since that point, through what runs now, oldest first.
    pub(crate) since: Option<Vec<Item>>,
    /// As [`crate::agent::Fork::native`] says.
    pub(crate) native: Option<(String, Option<String>)>,
    pub(crate) agent: String,
    pub(crate) folder: String,
    pub(crate) project: ProjectId,
    pub(crate) selection: Option<Selection>,
}

impl ForkPoint {
    /// The fork's own items are numbered from it, after those it shows of the thread forked from.
    pub(crate) fn first_item(&self) -> u64 {
        match self.from.side_chat {
            true => 0,
            false => self.items.iter().map(|item| item.id.0 + 1).max().unwrap_or(0),
        }
    }

    /// What the fork's agent takes up.
    pub(crate) fn conversation(&self) -> Conversation {
        if self.from.is_handoff() {
            return Conversation::New;
        }
        let history = self.from.turn.map(|_| crate::handoff::history(self));
        let note = self.since.as_deref().map(|since| crate::handoff::side_chat(self.from.thread, since));
        Conversation::Forked(Forked { native: self.native.clone(), history, note })
    }
}

/// Where the turn `turn` opened ends among the thread's items: at the item that opened the next, or at their end, or
/// before either at a clear of the conversation, which is no turn's.
fn turn_end(thread: &Snapshot, turn: ItemId) -> Option<usize> {
    let at = thread.turns.iter().position(|opening| *opening == turn)?;
    let start = thread.items.iter().position(|item| item.id == turn)?;
    let end = match thread.turns.get(at + 1) {
        Some(next) => thread.items.iter().position(|item| item.id == *next)?,
        None => thread.items.len(),
    };
    let cleared = thread.items[start..end].iter().position(|item| item.kind == ItemKind::Cleared);
    Some(cleared.map_or(end, |cleared| start + cleared))
}

/// The thread a fork shows items of, and the turn it shows them through; `None` for a side chat or no fork.
fn inherits(record: &Record) -> Option<(&Arc<Record>, ItemId)> {
    let ForkSource { source, from, .. } = record.forked.get()?;
    Some((source, from.turn.filter(|_| !from.side_chat)?))
}

/// What a fork shows ahead of its own, as [`ForkSource`] says; nothing for a thread that shows none, or once the thread
/// it was forked from no longer has it.
pub(super) fn inherited(record: &Record) -> InheritedItems {
    let Some((source, turn)) = inherits(record) else { return InheritedItems::default() };
    through(source, turn).unwrap_or_default()
}

/// For a fork about to take its first turn of its own: an agent that carries on from where the thread it was forked
/// from stands now; `None` for no fork, and once that thread is gone or no longer has the turn forked at.
pub(super) fn reforked(record: &Record) -> Option<Box<dyn Agent>> {
    let ForkSource { source, from, remake } = record.forked.get()?;
    Some(remake(point(source, from.clone())?.conversation()))
}

/// What it shows, what it was forked with first, through the end of the turn `turn` opened; `None` once it is deleted,
/// or where it has no such turn.
fn through(record: &Record, turn: ItemId) -> Option<InheritedItems> {
    let mut shown = inherited(record);
    let state = record.lock();
    let thread = state.log.live()?;
    let (at, end) = (thread.turns.iter().position(|opening| *opening == turn)?, turn_end(thread, turn)?);
    let turns = &thread.turns[..=at];
    shown.items.extend_from_slice(&thread.items[..end]);
    shown.turns.extend_from_slice(turns);
    shown.turn_ends.extend(thread.turn_ends.iter().filter(|end| turns.contains(&end.turn)).cloned());
    Some(shown)
}

/// The thread whose own item `item` is, of this one and those it shows items of.
fn holder(record: &Arc<Record>, item: ItemId) -> Option<Arc<Record>> {
    if record.lock().log.thread().items.iter().any(|own| own.id == item) {
        return Some(record.clone());
    }
    let (source, turn) = inherits(record)?;
    through(source, turn)?.items.iter().any(|shown| shown.id == item).then_some(())?;
    holder(source, item)
}

/// What a fork through the end of the turn the agent's reply `reply` came in is forked from, once that turn has ended.
fn fork_from(record: &Record, reply: ItemId) -> Result<ForkedFrom, String> {
    let state = record.lock();
    let thread = state.log.thread();
    if let Some(refused) = thread.refuses(Action::Fork) {
        return Err(refused.to_owned());
    }
    let at = thread.items.iter().position(|item| item.id == reply);
    let Some(at) = at.filter(|at| thread.items[*at].kind == ItemKind::AssistantText) else {
        return Err("only a reply of the agent's can be forked from".to_owned());
    };
    let openings: HashSet<ItemId> = thread.turns.iter().copied().collect();
    let turn = thread.items[..at].iter().rev().find(|item| openings.contains(&item.id)).map(|item| item.id);
    let title = format!("{} fork", thread.title());
    match turn {
        Some(turn) if thread.running_turn == Some(turn) => {
            Err("its turn is still running; fork from it once the turn ends".to_owned())
        }
        Some(turn) => Ok(ForkedFrom { thread: thread.id, turn: Some(turn), title, side_chat: false }),
        None => Err("that reply answered no turn of this thread's".to_owned()),
    }
}

/// What a side chat beside this thread is forked from: the end of its last turn that ended whole, as T3 Code starts one
/// from the latest that completed, or nothing where none has.
fn side_chat_from(record: &Record) -> Result<ForkedFrom, String> {
    let state = record.lock();
    let thread = state.log.thread();
    if let Some(refused) = thread.refuses(Action::SideChat) {
        return Err(refused.to_owned());
    }
    let cut = |item: &Item| matches!(item.kind, ItemKind::Failure | ItemKind::Interruption);
    let whole = thread.turns.iter().rev().copied().find(|turn| {
        let start = thread.items.iter().position(|item| item.id == *turn);
        let items = start.zip(turn_end(thread, *turn)).map(|(start, end)| &thread.items[start..end]);
        thread.running_turn != Some(*turn) && items.is_some_and(|items| !items.iter().any(cut))
    });
    Ok(ForkedFrom { thread: thread.id, turn: whole, title: SIDE_CHAT.to_owned(), side_chat: true })
}

/// As `from` says, from this thread as it stands now.
fn point(record: &Arc<Record>, from: ForkedFrom) -> Option<ForkPoint> {
    let items = match from.turn {
        Some(turn) => through(record, turn)?.items,
        None => Vec::new(),
    };
    let since = match from.side_chat {
        true => Some(since(record, from.turn)?),
        false => None,
    };
    let state = record.peek();
    let thread = state.log.live()?;
    let native = from.turn.and_then(|turn| {
        // With no mark, only a conversation that ends with this turn is carried on whole.
        let whole = thread.turns.last() == Some(&turn) && thread.running_turn.is_none();
        let kept = state.log.kept()?.clone();
        match state.turn.mark_of(turn) {
            Some(mark) => Some((kept, Some(mark.clone()))),
            None => whole.then_some((kept, None)),
        }
    });
    Some(ForkPoint {
        source: record.clone(),
        from,
        items,
        since,
        native,
        agent: thread.agent.clone(),
        folder: thread.folder.clone(),
        project: thread.project,
        selection: thread.selection.clone(),
    })
}

/// What it shows after the end of the turn `turn` opened, or, with no turn, all it shows; `None` once it is deleted, or
/// where it has no such turn.
fn since(record: &Record, turn: Option<ItemId>) -> Option<Vec<Item>> {
    let mut since = match turn {
        Some(_) => Vec::new(),
        None => inherited(record).items,
    };
    let state = record.lock();
    let thread = state.log.live()?;
    let start = match turn {
        Some(turn) => turn_end(thread, turn)?,
        None => 0,
    };
    since.extend_from_slice(&thread.items[start..]);
    Some(since)
}

/// The thread as forking reaches it, from either end: as the thread forked from, and as the fork.
pub(crate) struct Forks<'a>(pub(super) &'a Thread);

impl Forks<'_> {
    /// Where a fork made as `at` says carries on from. For a reply, it is one of the agent's that the thread shows, its
    /// own or one it was forked with, and its turn must have ended. The error is in words for the user.
    pub(crate) fn point(&self, at: ForkAt) -> Result<ForkPoint, String> {
        let record = &self.0.record;
        let (holder, from) = match at {
            ForkAt::Reply(reply) => {
                let holder = holder(record, reply).ok_or_else(|| "that reply is not in this thread".to_owned())?;
                let from = fork_from(&holder, reply)?;
                (holder, from)
            }
            ForkAt::Handoff => {
                let state = record.peek();
                let thread = state.log.thread();
                let title = format!("{} handoff", thread.title());
                (record.clone(), ForkedFrom { thread: thread.id, turn: None, title, side_chat: false })
            }
            ForkAt::SideChat => (record.clone(), side_chat_from(record)?),
        };
        point(&holder, from).ok_or_else(|| "that thread has been deleted".to_owned())
    }

    /// Where the fork forked from this thread as `from` says carries on from now; `None` once the thread is deleted or
    /// where it no longer has the turn forked at, as after a rewind.
    pub(crate) fn point_of(&self, from: &ForkedFrom) -> Option<ForkPoint> {
        if from.is_handoff() {
            return None;
        }
        point(&self.0.record, from.clone())
    }

    /// Set once, as this fork is served: from then on it shows what it was forked with ahead of its own items, and is
    /// given an agent `remake` makes from where it carries on from whenever it is about to take its first turn of its
    /// own.
    pub(crate) fn carry_on_from(&self, point: &ForkPoint, remake: Remake) {
        let forked = ForkSource { source: point.source.clone(), from: point.from.clone(), remake };
        let _ = self.0.record.forked.set(forked);
    }
}
