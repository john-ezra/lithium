//! Handing off: the agent is asked for a briefing for a fresh agent, which becomes the first message of a new thread
//! in the same folder once the user has edited it and sent it. Only the reply to the requested turn can become a
//! draft. Other turns may finish before the next frame.

use crate::data::{ItemKind, ItemState, SendId, Thread};
use crate::new_thread::{Handoff, NewThread};
use crate::unsent::Draft;

pub const REQUEST: &str = "Write a concise briefing for a fresh agent continuing this work in the same folder. \
Return only the editable first message for that agent. Do not use tools, change files or continue the work. \
Include the goal, relevant issue, pull request and spec or intent locations, decisions and constraints, \
what is done and verified, what failed or was ruled out, what remains, pitfalls and the next concrete step. \
Flag anything the next agent must verify. Omit secrets and personal data.";

pub enum Briefing {
    Waiting,
    Failed,
    Ready(String),
}

pub fn briefing(thread: &Thread, request: SendId) -> Briefing {
    let Some(start) = thread.items.iter().rposition(|item| item.send_id == Some(request)) else {
        return Briefing::Failed;
    };
    let turn = thread.items[start].id;
    if thread.running_turn == Some(turn) {
        return Briefing::Waiting;
    }
    let Some(index) = thread.turns.iter().rposition(|id| *id == turn) else {
        return Briefing::Failed;
    };
    let next = thread.turns.get(index + 1);
    let mut reply = None;
    for item in thread.items[start + 1..].iter().take_while(|item| Some(&item.id) != next) {
        match item.kind {
            ItemKind::UserMessage | ItemKind::Failure | ItemKind::Interruption => return Briefing::Failed,
            ItemKind::AssistantText if item.state == ItemState::Complete && !item.text.trim().is_empty() => {
                reply = Some(&item.text);
            }
            _ => {}
        }
    }
    reply.map_or(Briefing::Failed, |text| Briefing::Ready(text.clone()))
}

pub fn draft(thread: &Thread, project: String, text: String) -> (NewThread, Draft) {
    let mut new = NewThread::named(Some(thread.agent.clone()), project);
    new.handoff = Some(Handoff { source: thread.id, folder: thread.folder.clone() });
    if let Some(choice) = &thread.selection {
        new.choice = Some(choice.clone());
        new.mode = Some(choice.mode);
        new.plan = Some(choice.plan);
    }
    (new, Draft { text, ..Draft::default() })
}

/// Said once the briefing opens as the new thread's draft.
pub const REVIEW: &str = "Review the briefing before sending it to the new thread.";
/// Said of the thread asked where the briefing is ready but the page has moved on.
pub const READY: &str = "The briefing is ready in a new draft in the thread list.";
/// Said where one app has a single new thread, on the thread asked, of a briefing that would replace what is typed.
pub const WAITS: &str =
    "The briefing is ready. It opens here once nothing is typed in this thread, beside it or in the new one.";
/// Said of the thread asked where its reply was no briefing.
pub const FAILED: &str = "No briefing was completed. No new thread was started.";
