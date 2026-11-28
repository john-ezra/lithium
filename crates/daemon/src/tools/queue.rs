//! `queue` and `pending_request`: an agent manages the messages that wait in a thread, and answers the questions a
//! thread's agent asks the user, as T3 Code's `t3_queue` and `t3_pending_request` do. A queued message is a run
//! queued, named by the message's id; a question is named by the id of the item that asks it. Both act on the
//! calling thread unless `threadId` names another.

use super::Caller;
use super::arguments::{count, invalid, item, needed, number, object, one_of, text, thread};
use super::mcp::{Access, Calling, Failure, Tool};
use super::threads::questions_of;
use crate::thread::Thread;
use nullcode_protocol::runs::RunStatus;
use nullcode_protocol::{ItemId, ItemKind, ItemState, Question, Reply, Thread as Snapshot};
use serde_json::{Map, Value, json};
use std::sync::Arc;

/// How much of a queued message a list gives, and a read.
const LISTED_CHARS: usize = 1_000;
const READ_CHARS: usize = 16_000;
/// How many queued messages a list gives unless asked for fewer, and at most.
const LIST_LIMIT: (usize, usize) = (20, 100);
/// The longest text an edit may give a queued message, in characters.
const TEXT_LIMIT: usize = 100_000;

const QUEUE_ACTIONS: &[&str] = &["list", "read", "edit", "cancel", "reorder", "promote_to_steer"];
const REQUEST_ACTIONS: &[&str] = &["list", "read", "respond"];

pub(super) const QUEUE: Tool = Tool {
    name: "queue",
    title: "Manage a thread's queue",
    description: "Manage a thread's queued messages. Omit `threadId` for this thread. list: send order, paged by \
                  `cursor` and `limit`. read: up to 16,000 chars of one. edit: replace its `text`; attachments stay. \
                  cancel. reorder: before `beforeRunId`, or to the end with null. promote_to_steer: send it now as \
                  steering to active `targetRunId`. Writes fail once the run is no longer queued.",
    input: || {
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": QUEUE_ACTIONS},
                "threadId": {"type": "integer", "minimum": 0},
                "queuedRunId": {"type": "integer", "minimum": 0},
                "text": {"type": "string", "maxLength": TEXT_LIMIT},
                "beforeRunId": {"type": ["integer", "null"], "minimum": 0},
                "targetRunId": {"type": "integer", "minimum": 0},
                "cursor": {"type": "integer", "minimum": 0},
                "limit": {"type": "integer", "minimum": 1, "description": "Max 100."},
            },
            "required": ["action"],
            "additionalProperties": false,
        })
    },
    access: Access::ActsWhen(|arguments| {
        !matches!(arguments.get("action").and_then(Value::as_str), Some("list" | "read"))
    }),
    open_world: false,
    call: queue,
};

pub(super) const PENDING_REQUEST: Tool = Tool {
    name: "pending_request",
    title: "Answer a thread's questions",
    description: "Pending user questions in a thread. Omit `threadId` for this thread. list: their ids; approvals \
                  are not listed. read: one by `requestId`. respond: answer one with `answers`, by question id: a \
                  label of its options, a list of them where it allows several, or words of your own. This cannot \
                  approve a permission request.",
    input: || {
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": REQUEST_ACTIONS},
                "threadId": {"type": "integer", "minimum": 0},
                "requestId": {"type": "integer", "minimum": 0},
                "answers": {"type": "object", "additionalProperties": {"anyOf": [
                    {"type": "string"},
                    {"type": "array", "items": {"type": "string"}},
                    {"type": "object", "properties": {"answers": {"type": "array", "items": {"type": "string"}}},
                        "required": ["answers"]},
                ]}},
            },
            "required": ["action"],
            "additionalProperties": false,
        })
    },
    access: Access::ActsWhen(|arguments| arguments.get("action").and_then(Value::as_str) == Some("respond")),
    open_world: false,
    call: pending_request,
};

/// The thread a call names by `threadId`, or the caller's own: to act on, where the call acts.
fn target(caller: &Caller, arguments: &Map<String, Value>, acts: bool) -> Result<Arc<Thread>, Failure> {
    let id = thread(arguments, "threadId")?.unwrap_or(caller.thread);
    if acts { caller.acting_on(id) } else { caller.thread(id) }
}

fn gone(thread: &Thread) -> Failure {
    Failure { code: "thread_not_found", message: format!("Thread {} is no longer available.", thread.id().0) }
}

/// The user's messages that wait in `thread`, in the order they are to be sent; not the daemon's, which tell the
/// agent of ended tasks.
fn queued(thread: &Snapshot) -> Vec<(ItemId, String)> {
    let users = thread.waiting.iter().filter(|message| thread.users_waiting(message.id));
    users.map(|message| (message.id, message.text.clone())).collect()
}

fn entry(id: ItemId, text: &str, chars: usize) -> Value {
    let truncated = text.chars().count() > chars;
    json!({"queuedRunId": id.0, "text": text.chars().take(chars).collect::<String>(), "truncated": truncated})
}

fn queue(caller: Caller, arguments: Map<String, Value>) -> Calling {
    Box::pin(async move {
        let action = needed(one_of(&arguments, "action", QUEUE_ACTIONS)?, "action")?;
        let target = target(&caller, &arguments, !matches!(action, "list" | "read"))?;
        let waiting = target.read(queued).ok_or_else(|| gone(&target))?;
        if action == "list" {
            let cursor = number(&arguments, "cursor", 0)?.unwrap_or(0) as usize;
            let end = cursor.saturating_add(count(&arguments, "limit", LIST_LIMIT.0, LIST_LIMIT.1)?);
            let listed = waiting.get(cursor.min(waiting.len())..end.min(waiting.len())).unwrap_or_default();
            let items: Vec<Value> = listed.iter().map(|(id, text)| entry(*id, text, LISTED_CHARS)).collect();
            return Ok(json!({"items": items, "nextCursor": (end < waiting.len()).then_some(end)}));
        }
        let run = needed(item(&arguments, "queuedRunId")?, "queuedRunId")?;
        let found = waiting.iter().find(|(id, _)| *id == run);
        if action == "read" {
            let not_found = || invalid("The queued message was not found.".to_owned());
            return found.map(|(id, text)| entry(*id, text, READ_CHARS)).ok_or_else(not_found);
        }
        let refused = |message| Failure { code: "orchestration_error", message };
        found.ok_or_else(|| refused(format!("Queued run {} is not queued.", run.0)))?;
        // The agent may have been handed it as the change was asked, which then changes nothing, as the thread says.
        let unchanged = |reason| refused(format!("Queued run {} was not changed: {reason}.", run.0));
        match action {
            "edit" => {
                let text = needed(text(&arguments, "text", TEXT_LIMIT)?, "text")?;
                target.edit_waiting(run, text.clone()).map_err(unchanged)?;
                Ok(entry(run, &text, READ_CHARS))
            }
            "cancel" => {
                target.remove_waiting(run).map_err(unchanged)?;
                Ok(json!({"queuedRunId": run.0, "status": "cancelled"}))
            }
            "reorder" => {
                needed(arguments.get("beforeRunId"), "beforeRunId")?;
                let before = item(&arguments, "beforeRunId")?;
                if let Some(before) = before {
                    let wake = |thread: &Snapshot| {
                        thread.waiting.iter().any(|waiting| waiting.id == before) && thread.is_wake(before)
                    };
                    if target.read(wake).ok_or_else(|| gone(&target))? {
                        let message = "Queued messages cannot be reordered ahead of automatic completion delivery.";
                        return Err(refused(message.to_owned()));
                    }
                    if before == run || !waiting.iter().any(|(id, _)| *id == before) {
                        return Err(refused(format!("Queue target {} is not queued.", before.0)));
                    }
                }
                target.move_waiting(run, before).map_err(unchanged)?;
                Ok(json!({"queuedRunId": run.0, "beforeRunId": before.map(|before| before.0)}))
            }
            _ => {
                let turn = needed(item(&arguments, "targetRunId")?, "targetRunId")?;
                let runs = target.read(Snapshot::runs).ok_or_else(|| gone(&target))?;
                let active = |status| matches!(status, RunStatus::Running | RunStatus::Waiting);
                if !runs.iter().any(|found| found.id == turn && active(found.status)) {
                    let message = format!("Run {} is not active, so nothing can steer it.", turn.0);
                    return Err(refused(message));
                }
                target.send_now(run, turn);
                Ok(json!({"queuedRunId": run.0, "targetRunId": turn.0}))
            }
        }
    })
}

/// What `answer` replies to `question`: the options it names by their labels, or else words of the agent's own.
fn reply(question: &Question, answer: &Value) -> Result<Reply, Failure> {
    let place = |label: &str| question.choices.iter().position(|choice| choice.label == label).map(|at| at as u32);
    let answer = match answer {
        Value::Object(nested) => nested.get("answers").filter(|listed| listed.is_array()).unwrap_or(answer),
        _ => answer,
    };
    let labels: Vec<&str> = match answer {
        Value::String(text) => vec![text.as_str()],
        Value::Array(listed) => listed.iter().filter_map(Value::as_str).collect(),
        _ => {
            let why =
                "Each answer must be a string, a list of strings, or an object whose `answers` is a list of strings.";
            return Err(invalid(why.to_owned()));
        }
    };
    let chosen: Option<Vec<u32>> = labels.iter().map(|label| place(label)).collect();
    let chose = chosen.map(|mut chosen| {
        chosen.sort_unstable();
        chosen.dedup();
        Reply::Chose(chosen)
    });
    Ok(chose.filter(|chose| chose.fits(question)).unwrap_or_else(|| Reply::Wrote(labels.join(", "))))
}

fn pending_request(caller: Caller, arguments: Map<String, Value>) -> Calling {
    Box::pin(async move {
        let action = needed(one_of(&arguments, "action", REQUEST_ACTIONS)?, "action")?;
        let target = target(&caller, &arguments, action == "respond")?;
        let asking = |item: &&nullcode_protocol::Item| item.kind == ItemKind::Question;
        if action == "list" {
            let open = |thread: &Snapshot| {
                let open = thread.items.iter().filter(asking).filter(|item| item.state == ItemState::Open);
                open.map(|item| item.id.0).collect::<Vec<_>>()
            };
            return Ok(json!({"requestIds": target.read(open).ok_or_else(|| gone(&target))?}));
        }
        let request = needed(item(&arguments, "requestId")?, "requestId")?;
        let found = |thread: &Snapshot| {
            let item = thread.items.iter().filter(asking).find(|item| item.id == request)?;
            Some((item.state == ItemState::Open, item.questions.clone()?))
        };
        let not_found = || invalid("The pending user-input request was not found.".to_owned());
        let (open, asked) = target.read(found).ok_or_else(|| gone(&target))?.ok_or_else(not_found)?;
        if !open {
            return Err(invalid("The user-input request was already answered.".to_owned()));
        }
        if action == "read" {
            return Ok(json!({"requestId": request.0, "questions": questions_of(&asked.asked)}));
        }
        let answers = Some(object(&arguments, "answers")?).filter(|answers| !answers.is_empty());
        let answers = needed(answers, "answers")?;
        // Replied in their order, from the first without a reply, as far as the answers go.
        let Some((first, _)) = asked.next() else {
            return Err(invalid("The user-input request was already answered.".to_owned()));
        };
        // Every answer is read before any is written, so that a refusal leaves the request as it was.
        let replies = asked
            .asked
            .iter()
            .enumerate()
            .skip(first as usize)
            .map_while(|(at, question)| answers.get(&at.to_string()).map(|answer| (at as u32, question, answer)))
            .map(|(at, question, answer)| Ok((at, reply(question, answer)?)))
            .collect::<Result<Vec<_>, Failure>>()?;
        for (at, reply) in replies {
            target.reply(request, at, reply);
        }
        let left = target.read(found).ok_or_else(|| gone(&target))?;
        if left.is_some_and(|(open, asked)| open && asked.replies.len() == first as usize) {
            return Err(invalid(format!("No answer fit question {first}: answers are keyed by question id.")));
        }
        Ok(json!({"requestId": request.0}))
    })
}
