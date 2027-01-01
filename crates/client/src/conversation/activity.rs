//! The fixed line under a conversation, which says what the agent is doing, as the outline's "Live activity in the
//! conversation" asks: thinking while a turn runs and nothing of it shows yet, compacting context while that runs, and
//! between turns what the thread waits on or how a failed run goes on, with how long the turn has run.

use super::words::{elapsed, left_running};
use super::{Visibility, steps};
use crate::data::{Item, ItemId, ItemKind, ItemState, Thread, ThreadState, WaitingMessage};
use crate::standing::{ThreadStanding, waiting, watch_holds_for};
use lithium_protocol::Action;
use std::collections::HashSet;

/// Said under the failure of a run that can be taken up again.
const RESUME: &str = "Fix what stopped it, then send /resume to go on from there";

/// What the line shows; none where the thread does nothing the line tells of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Activity {
    /// Whose mark leads the line.
    pub stands: ThreadStanding,
    /// What the agent is doing, in words; none where the mark and the time say it all.
    pub said: Option<String>,
    /// When the running turn started, in milliseconds since the Unix epoch, which the line counts from.
    pub since: Option<u64>,
    /// One line of what the agent last thought or said, which Zen shows in place of the work it hides.
    pub preview: Option<String>,
}

/// How long the turn has run, as the line says it, of one that started at `since`, both in milliseconds since the Unix
/// epoch.
pub fn time(since: u64, now: u64) -> String {
    elapsed(now.saturating_sub(since))
}

/// How many milliseconds until that says the next second. Nothing started counts from now.
pub fn until_next_second(since: Option<u64>, now: u64) -> u64 {
    1000 - since.map_or(0, |since| now.saturating_sub(since) % 1000)
}

/// What a conversation of `thread` knows beside it: whether its daemon is reached, whether a compaction the user asked
/// for is on its way to it, and what the "Tool calls in chat" preference in force leaves out of the conversation.
pub struct Seen<'a> {
    pub reachable: bool,
    pub submitting_compaction: bool,
    /// Whether its daemon takes up a failed run again.
    pub resumes: bool,
    pub visibility: Visibility,
    pub left_out: &'a HashSet<ItemId>,
}

pub fn now(thread: &Thread, seen: &Seen) -> Option<Activity> {
    let turn = thread.running_turn.filter(|_| seen.reachable).and_then(|id| item(thread, id));
    let working = ThreadStanding::In(ThreadState::Working);
    let shown = |stands, said: Option<&str>| Activity {
        stands,
        said: said.map(str::to_owned),
        since: turn.and_then(|item| item.started),
        preview: None,
    };
    if let Some(opener) = turn {
        let state = thread.state();
        if opener.requests_compaction() {
            let mut items = thread.items.iter().rev().take_while(|item| item.id != opener.id);
            let reported = items
                .any(|item| matches!(item.kind, ItemKind::Compaction | ItemKind::Failure | ItemKind::Interruption));
            return Some(shown(ThreadStanding::In(state), (!reported).then_some("Compacting context")));
        }
        if state == ThreadState::Working && steps::thinking(thread, seen.left_out) {
            let preview = (seen.visibility == Visibility::Zen).then(|| steps::live_answer(thread)).flatten();
            return Some(Activity { preview, ..shown(ThreadStanding::In(state), Some("Thinking")) });
        }
        return Some(shown(ThreadStanding::In(state), None));
    }
    if let Some(starting) = starting(thread, seen.reachable) {
        let label = if starting.requests_compaction() { "Compacting context" } else { "Thinking" };
        return Some(shown(working, Some(label)));
    }
    if seen.reachable && seen.submitting_compaction {
        return Some(shown(working, Some("Requesting compaction")));
    }
    if seen.reachable && seen.resumes && thread.allows(Action::ResumeRun) {
        return Some(shown(ThreadStanding::In(ThreadState::Failed), Some(RESUME)));
    }
    between_turns(thread, seen.reachable).map(|(stands, said)| shown(stands, Some(&said)))
}

/// The message about to open a turn, which the line speaks for until the turn opens: the conversation shows no waiting
/// row for it then, unless it asks for compaction.
pub fn starting(thread: &Thread, reachable: bool) -> Option<&WaitingMessage> {
    if !reachable || thread.running_turn.is_some() {
        return None;
    }
    let message = thread.next_waiting()?;
    let open_setup = thread.items.iter().any(|item| item.kind == ItemKind::Setup && item.state == ItemState::Open);
    (thread.starting.is_some() || !open_setup).then_some(message)
}

/// How the thread stands and in what words while no turn of its own runs and no message is about to open one, which
/// nothing in the conversation then shows: held by a pull request its agent watches, waiting for a command or a task,
/// or with a command left running.
fn between_turns(thread: &Thread, reachable: bool) -> Option<(ThreadStanding, String)> {
    if !reachable || thread.running_turn.is_some() || thread.next_waiting().is_some() {
        return None;
    }
    let state = thread.state();
    match state {
        ThreadState::Working => Some((ThreadStanding::In(state), format!("Waiting on {}", watch_holds_for(thread)?))),
        ThreadState::Waiting => Some((ThreadStanding::In(state), waiting(thread)?)),
        ThreadState::Idle => Some((ThreadStanding::Running, left_running(&thread.commands)?)),
        _ => None,
    }
}

fn item(thread: &Thread, id: ItemId) -> Option<&Item> {
    // Searched from the end: almost always one of the newest.
    thread.items.iter().rev().find(|item| item.id == id)
}
