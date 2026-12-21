//! What the conversation's commands about its thread ask and say, apart from any app: whether the thread can be marked
//! read or unread and which, what a copied reference to it holds, and what settling it asks of its daemon. Stopping it
//! is the message box's rule, [`crate::message_box::stopping`], since its button stops the thread too.

use crate::data::{Action, ItemId, ItemKind, OrganizeAction, Thread, ThreadPlace};
use crate::keys::Command;

/// What marking the thread read or unread asks of its daemon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadChange {
    /// Read up to the turn that ended last.
    Seen(ItemId),
    Unread,
}

/// Whether the thread can be marked read, or unread, now: not while its daemon is out of reach, nor while its last turn
/// was interrupted, which leaves nothing to have read.
pub fn toggles_read(thread: &Thread, reachable: bool) -> bool {
    let interrupted = thread.items.last().is_some_and(|last| last.kind == ItemKind::Interruption);
    reachable && !interrupted && (thread.unseen() || thread.allows(Action::MarkUnread))
}

/// Which way marking it goes: read where it has something unseen, and else unread. Nothing before a turn has ended.
pub fn read_change(thread: &Thread) -> Option<ReadChange> {
    let turn = thread.ended?;
    Some(if thread.unseen() { ReadChange::Seen(turn) } else { ReadChange::Unread })
}

/// What settling or un-settling a thread so placed, as the one command does, asks of its daemon to allow.
pub fn settling(place: &ThreadPlace) -> Action {
    if place.settled.is_some() { Action::Unsettle } else { Action::Settle }
}

/// What settling or un-settling a thread so placed, as the one command does, asks of its daemon.
pub fn settle_change(place: &ThreadPlace) -> OrganizeAction {
    if place.settled.is_some() { OrganizeAction::Unsettle } else { OrganizeAction::Settle }
}

/// What a command of the conversation is called for this thread, where that says more than the command table's title.
pub fn title(command: Command, thread: &Thread) -> Option<&'static str> {
    match command {
        Command::CopyReference if thread.current_pull_request().is_some() => Some("Copy pull request link"),
        Command::ToggleRead if thread.unseen() => Some("Mark thread read"),
        Command::ToggleRead => Some("Mark thread unread"),
        Command::SettleCurrent if thread.place.settled.is_some() => Some("Un-settle thread"),
        _ => None,
    }
}

/// What copying a reference to the thread copies, and what is said once it has: the link of its current pull request
/// where it has one, and else its id, with the name of the machine it is on where that has one.
pub fn reference(thread: &Thread, machine: Option<&str>) -> (String, &'static str) {
    if let Some(link) = thread.current_pull_request() {
        return (link.url.clone(), "Copied pull request link.");
    }
    let reference = match machine.filter(|name| !name.is_empty()) {
        Some(name) => format!("threadId {} on {name}", thread.id.0),
        None => format!("threadId {}", thread.id.0),
    };
    (reference, "Copied thread reference.")
}
