//! `thread_list`, `thread_read`, `thread_wait`, and `thread_interrupt`: an agent finds the daemon's threads, reads
//! one, waits for one of its runs to end, and interrupts or stops one, as T3 Code's tools of those names do. A run is
//! a turn, named by the item that opened it, as [`nullcode_protocol::runs`] tells them.

use super::Caller;
use super::arguments::{count, flag, invalid, item, needed, number, one_of, text, thread, timeout};
use super::delegate::NEXT;
use super::mcp::{Access, Calling, Failure, Tool};
use crate::delegation::{self, mode_name};
use crate::thread::Thread;
use nullcode_protocol::runs::{Run, RunStatus, item_status, item_type};
use nullcode_protocol::{
    Attachment, Head, Item, ItemId, ItemKind, ProjectId, Question, Task, Thread as Snapshot, ThreadId,
};
use serde_json::{Map, Value, json};
use std::time::Duration;
use tokio::sync::broadcast::error::RecvError;

/// Every status a thread or a run may be listed by, T3 Code's, of which Null Code's threads take only some.
const STATUSES: &[&str] = &[
    "idle",
    "queued",
    "preparing",
    "starting",
    "running",
    "waiting",
    "completed",
    "failed",
    "cancelled",
    "interrupted",
    "rolled_back",
];

/// How much a read gives unless asked for less, and at most, as T3 Code's.
const LIST_LIMIT: (usize, usize) = (10, 100);
const READ_LIMIT: (usize, usize) = (10, 100);
const RUN_LIMIT: (usize, usize) = (10, 50);
const ITEM_CHARS: (usize, usize) = (500, 20_000);
/// The most bytes a read's result holds, past which its items are left for the next page.
const READ_BUDGET: usize = 30_000;

/// How long a wait waits unless told, and at most.
const WAIT: Duration = Duration::from_secs(30);
const LONGEST_WAIT: Duration = Duration::from_secs(45);

/// The longest reason an interrupt may give, and key it may be named by, in characters.
const REASON_LIMIT: usize = 2_000;
const REQUEST_LIMIT: usize = 256;

pub(super) const LIST: Tool = Tool {
    name: "thread_list",
    title: "List threads",
    description: "Lists threads newest first, in one project, this thread's unless `projectId` names another, or with \
                  `allProjects`. Page with `cursor`.",
    input: || {
        json!({
            "type": "object",
            "properties": {
                "projectId": {"type": "integer", "minimum": 0, "description": "Default: this thread's project."},
                "allProjects": {"type": "boolean"},
                "statuses": {"type": "array", "items": {"type": "string", "enum": STATUSES}, "maxItems": 10},
                "titleContains": {"type": "string", "minLength": 1, "maxLength": 256},
                "includeSubagents": {"type": "boolean", "description": "Threads tasks were delegated to. Default \
                    true."},
                "cursor": {"type": "integer", "minimum": 0},
                "limit": {"type": "integer", "minimum": 1, "description": "Max 100."},
            },
            "additionalProperties": false,
        })
    },
    access: Access::Reads,
    call: list,
};

pub(super) const READ: Tool = Tool {
    name: "thread_read",
    title: "Read a thread",
    description: "Reads any thread by id. View `messages` (default) or `activity` (all items). Newest first; older: \
                  `beforePosition=earlierPosition`; from the start: `afterPosition=-1`, then `nextPosition`. Cut-off \
                  text: `itemId`, `textOffset=nextTextOffset`. Reading a child's final result marks it delivered.",
    input: || {
        json!({
            "type": "object",
            "properties": {
                "threadId": {"type": "integer", "minimum": 0},
                "itemId": {"type": "integer", "minimum": 0},
                "textOffset": {"type": "integer", "minimum": 0},
                "view": {"type": "string", "enum": ["messages", "activity"]},
                "afterPosition": {"type": "integer", "minimum": -1},
                "beforePosition": {"type": "integer", "minimum": 0},
                "limit": {"type": "integer", "minimum": 1, "description": "Max 100."},
                "runLimit": {"type": "integer", "minimum": 1, "description": "Max 50."},
                "maxCharsPerItem": {"type": "integer", "minimum": 1, "description": "Max 20000."},
            },
            "required": ["threadId"],
            "additionalProperties": false,
        })
    },
    access: Access::Reads,
    call: read,
};

pub(super) const WAIT_TOOL: Tool = Tool {
    name: "thread_wait",
    title: "Wait for a thread",
    description: "Waits for a thread's run to finish. No `runId`: latest. Idle: at once. On timeout, with `next` end \
                  your turn; without, call again.",
    input: || {
        json!({
            "type": "object",
            "properties": {
                "threadId": {"type": "integer", "minimum": 0},
                "runId": {"type": "integer", "minimum": 0},
                "timeoutMs": {"type": "number", "description": "At most 45000, 30000 unless given."},
                "untilDelegatedWorkSettled": {"type": "boolean", "description": "Also wait for its delegated tasks \
                    and their completions to settle. `resultRun` then names the run with its final answer."},
            },
            "required": ["threadId"],
            "additionalProperties": false,
        })
    },
    access: Access::Reads,
    call: wait,
};

pub(super) const INTERRUPT: Tool = Tool {
    name: "thread_interrupt",
    title: "Interrupt a thread",
    description: "Interrupts a top-level thread's running turn. No `runId`: newest running turn. A queued `runId` is \
                  taken out of the queue. No effect when idle. `stop`: stop the thread as the user's stop does, its \
                  turn and every task it delegated. For a delegate, use `task_cancel`.",
    input: || {
        json!({
            "type": "object",
            "properties": {
                "threadId": {"type": "integer", "minimum": 0},
                "runId": {"type": "integer", "minimum": 0},
                "reason": {"type": "string", "maxLength": REASON_LIMIT},
                "stop": {"type": "boolean"},
                "clientRequestId": {"type": "string", "maxLength": REQUEST_LIMIT},
            },
            "required": ["threadId"],
            "additionalProperties": false,
        })
    },
    access: Access::Acts,
    call: interrupt,
};

fn list(caller: Caller, arguments: Map<String, Value>) -> Calling {
    Box::pin(async move {
        let everywhere = flag(&arguments, "allProjects")?;
        let project = match number(&arguments, "projectId", 0)? {
            Some(id) => {
                let id = ProjectId(id as u64);
                caller.daemon.project(id).ok_or_else(|| invalid(format!("Project {} was not found.", id.0)))?;
                Some(id)
            }
            None => caller.daemon.thread(caller.thread).map(|thread| thread.project()),
        };
        let project = project.filter(|_| !everywhere);
        let statuses = match arguments.get("statuses") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(listed)) if listed.len() <= 10 => listed
                .iter()
                .map(|status| status.as_str().filter(|status| STATUSES.contains(status)))
                .collect::<Option<Vec<_>>>()
                .ok_or_else(|| invalid(format!("Each of `statuses` must be one of {}.", STATUSES.join(", "))))?,
            Some(_) => return Err(invalid("`statuses` must be a list of at most 10 statuses.".to_owned())),
        };
        let title = text(&arguments, "titleContains", 256)?.map(|title| title.trim().to_lowercase());
        let subagents = !matches!(arguments.get("includeSubagents"), Some(Value::Bool(false)));
        let cursor = number(&arguments, "cursor", 0)?.unwrap_or(0) as usize;
        let limit = count(&arguments, "limit", LIST_LIMIT.0, LIST_LIMIT.1)?;
        let listed: Vec<Value> = caller
            .daemon
            .threads()
            .iter()
            .rev()
            .filter_map(|thread| thread.read(listed))
            .filter(|listed| project.is_none_or(|project| listed["projectId"] == project.0))
            .filter(|listed| subagents || listed["parentThreadId"].is_null())
            .filter(|listed| statuses.is_empty() || statuses.iter().any(|status| listed["status"] == *status))
            .filter(|listed| {
                title.as_ref().is_none_or(|title| {
                    listed["title"].as_str().is_some_and(|listed| listed.to_lowercase().contains(title.as_str()))
                })
            })
            .collect();
        let total = listed.len();
        let end = cursor.saturating_add(limit);
        Ok(json!({
            "projectId": project.map(|project| project.0),
            "currentThreadId": caller.thread.0,
            "threads": listed.into_iter().skip(cursor).take(limit).collect::<Vec<_>>(),
            "nextCursor": (end < total).then_some(end),
            "total": total,
        }))
    })
}

/// `thread` as a list of threads gives it.
fn listed(thread: &Snapshot) -> Value {
    let runs = thread.runs();
    let mut said = shared(thread);
    said["latestRunId"] = json!(runs.last().map(|run| run.id.0));
    said
}

/// What a list and a read both say of `thread`.
fn shared(thread: &Snapshot) -> Value {
    let selection = thread.selection.as_ref();
    let model = selection.and_then(|selection| selection.model.as_ref()).map(|model| model.id.as_str());
    json!({
        "threadId": thread.id.0,
        "projectId": thread.project.0,
        "title": thread.title(),
        "status": thread.status().map_or("idle", RunStatus::name),
        "providerInstanceId": thread.agent,
        "model": model.or(thread.settings.model.as_deref()),
        "runtimeMode": selection.map(|selection| mode_name(selection.mode)),
        "interactionMode": selection.map(|selection| if selection.plan { "plan" } else { "default" }),
        "parentThreadId": thread.delegated_from.as_ref().map(|from| from.thread.0),
        "relationshipToParent": thread.delegated_from.as_ref().map(|_| "subagent"),
        "itemCount": thread.items.len(),
    })
}

/// How a read pages through a thread's items.
struct Page {
    messages_only: bool,
    item: Option<ItemId>,
    text_offset: usize,
    after: Option<i64>,
    before: Option<usize>,
    limit: usize,
    runs: usize,
    chars: usize,
}

fn read(caller: Caller, arguments: Map<String, Value>) -> Calling {
    Box::pin(async move {
        let id = needed(thread(&arguments, "threadId")?, "threadId")?;
        let page = Page {
            messages_only: one_of(&arguments, "view", &["messages", "activity"])? != Some("activity"),
            item: item(&arguments, "itemId")?,
            text_offset: number(&arguments, "textOffset", 0)?.unwrap_or(0) as usize,
            after: number(&arguments, "afterPosition", -1)?,
            before: number(&arguments, "beforePosition", 0)?.map(|before| before as usize),
            limit: count(&arguments, "limit", READ_LIMIT.0, READ_LIMIT.1)?,
            runs: count(&arguments, "runLimit", RUN_LIMIT.0, RUN_LIMIT.1)?,
            chars: count(&arguments, "maxCharsPerItem", ITEM_CHARS.0, ITEM_CHARS.1)?,
        };
        let target = caller.thread(id)?;
        let gone = || Failure { code: "thread_not_found", message: format!("Thread {} is no longer available.", id.0) };
        let (said, result) = target.read(|thread| read_page(thread, &page)).ok_or_else(gone)??;
        // Reading a child's final result tells its parent of it, as task_status does.
        if let Some(result) = result
            && let Some(parent) = caller.daemon.thread(caller.thread)
            && let Some(task) = delivered_by(&parent, id)
            && said["items"].as_array().is_some_and(|items| items.iter().any(|item| item["itemId"] == result.0))
        {
            parent.deliver(task.id);
        }
        Ok(said)
    })
}

/// The task of `parent`'s whose child is `child`, ended and not yet told of, if there is one.
fn delivered_by(parent: &Thread, child: ThreadId) -> Option<Task> {
    let tasks = parent.read(|thread| thread.tasks.clone())?;
    tasks.into_iter().rev().find(|task| task.child == child && task.ended.is_some() && task.delivered.is_none())
}

/// The read of `thread` that `page` asks for, and the item its final result is, the last reply with words in it.
fn read_page(thread: &Snapshot, page: &Page) -> Result<(Value, Option<ItemId>), Failure> {
    let runs = thread.runs();
    let run_of = |at: usize| runs.iter().find(|run| run.items.contains(&at)).map(|run| run.id.0);
    let shown =
        |item: &Item| !page.messages_only || matches!(item.kind, ItemKind::UserMessage | ItemKind::AssistantText);
    let positions: Vec<usize> = (0..thread.items.len()).filter(|&at| shown(&thread.items[at])).collect();
    let newest_first = page.before.is_some() || page.after.is_none();
    let (chosen, earlier, later): (Vec<usize>, bool, bool) = match page.item {
        Some(wanted) => {
            let at = thread.items.iter().position(|item| item.id == wanted);
            let at = at.ok_or_else(|| invalid(format!("Thread {} has no item {}.", thread.id.0, wanted.0)))?;
            (vec![at], false, false)
        }
        None if newest_first => {
            let before = page.before.unwrap_or(usize::MAX);
            let older: Vec<usize> = positions.iter().copied().filter(|&at| at < before).collect();
            let start = older.len().saturating_sub(page.limit);
            (older[start..].to_vec(), start > 0, false)
        }
        None => {
            let after = page.after.unwrap_or(-1);
            let newer: Vec<usize> = positions.iter().copied().filter(|&at| at as i64 > after).collect();
            let earlier = positions.iter().any(|&at| at as i64 <= after);
            let more = newer.len() > page.limit;
            (newer.into_iter().take(page.limit).collect(), earlier, more)
        }
    };
    let latest = runs.last();
    let active = runs.iter().find(|run| matches!(run.status, RunStatus::Running | RunStatus::Waiting));
    let mut detail = shared(thread);
    detail["latestRunId"] = json!(latest.map(|run| run.id.0));
    detail["activeRunId"] = json!(active.map(|run| run.id.0));
    detail["branch"] = json!(match &thread.head {
        Some(Head::Branch(branch)) => Some(branch),
        _ => None,
    });
    detail["worktreePath"] = json!(thread.worktree.then_some(&thread.folder));
    detail["runCount"] = json!(runs.len());
    detail["pendingRequestCount"] = json!(thread.pending_requests());
    let recent: Vec<Value> = runs
        .iter()
        .rev()
        .take(page.runs)
        .map(|run| {
            json!({"runId": run.id.0, "ordinal": run.ordinal, "status": run.status.name(), "providerInstanceId": thread.agent})
        })
        .collect();
    let envelope = json!({"thread": detail, "recentRuns": recent});
    let budget = READ_BUDGET.saturating_sub(envelope.to_string().len()).max(READ_BUDGET / 2);
    let offset = if page.item.is_some() { page.text_offset } else { 0 };
    let entry = |at: usize, chars: usize| timeline_item(&thread.items[at], at, run_of(at), offset, chars);
    // Read from the end the caller pages toward, as many as the budget holds, and at least one, cut to fit.
    let mut kept: Vec<Value> = Vec::new();
    let mut spent = 0;
    let order: Vec<usize> = if newest_first { chosen.iter().rev().copied().collect() } else { chosen.clone() };
    for &at in &order {
        let item = entry(at, page.chars);
        spent += item.to_string().len() + 1;
        if spent <= budget {
            kept.push(item);
            continue;
        }
        if kept.is_empty() {
            let mut chars = page.chars;
            let mut item = item;
            while chars > 1 && item.to_string().len() > budget {
                chars /= 2;
                item = entry(at, chars);
            }
            kept.push(item);
        }
        break;
    }
    let cut_short = kept.len() < chosen.len();
    if newest_first {
        kept.reverse();
    }
    let first = kept.first().and_then(|item| item["position"].as_u64());
    let has_earlier = earlier || (newest_first && cut_short);
    let has_more = later || (!newest_first && cut_short);
    let mut said = envelope;
    said["nextPosition"] = json!(kept.last().and_then(|item| item["position"].as_u64()));
    said["items"] = Value::Array(kept);
    said["hasMore"] = json!(has_more);
    said["earlierPosition"] = json!(first.filter(|_| has_earlier));
    let reply = |item: &&Item| item.kind == ItemKind::AssistantText && !item.text.trim().is_empty();
    Ok((said, thread.items.iter().rev().find(reply).map(|item| item.id)))
}

/// `item`, at `position` in its thread and of the run `run`, as a read gives it: its text from `offset` characters
/// in, at most `chars` of it.
fn timeline_item(item: &Item, position: usize, run: Option<u64>, offset: usize, chars: usize) -> Value {
    let whole = item_text(item);
    let length = whole.chars().count();
    let end = offset.saturating_add(chars).min(length);
    let shown: String = whole.chars().skip(offset).take(end.saturating_sub(offset)).collect();
    let truncated = end < length;
    let message = matches!(item.kind, ItemKind::UserMessage | ItemKind::AssistantText);
    json!({
        "position": position,
        "itemId": item.id.0,
        "runId": run,
        "messageId": message.then_some(item.id.0),
        "type": item_type(item.kind),
        "status": item_status(item),
        "text": shown,
        "textTruncated": truncated,
        "nextTextOffset": truncated.then_some(end),
    })
}

/// All an item says, as text: its own, and what it holds beside it, as a tool call's output, or a question's
/// questions.
fn item_text(item: &Item) -> String {
    if let Some(questions) = &item.questions {
        return serde_json::to_string_pretty(&questions_of(&questions.asked)).unwrap_or_default();
    }
    let mut text = item.text.clone();
    for attachment in &item.attachments {
        let held = match attachment {
            Attachment::Inline { text, .. } => text.as_str(),
            Attachment::Stored { preview, .. } => preview.as_deref().unwrap_or_default(),
            Attachment::File { name, .. } => name.as_str(),
        };
        if !held.is_empty() {
            text.push('\n');
            text.push_str(held);
        }
    }
    text
}

/// `asked`, as a read of a pending request gives them, each named by its place among them.
pub(super) fn questions_of(asked: &[Question]) -> Value {
    let question = |(at, question): (usize, &Question)| {
        let options: Vec<Value> = question
            .choices
            .iter()
            .map(|choice| json!({"label": choice.label, "description": choice.description}))
            .collect();
        json!({
            "id": at.to_string(),
            "header": question.header,
            "question": question.text,
            "options": options,
            "multiSelect": question.several,
        })
    };
    Value::Array(asked.iter().enumerate().map(question).collect())
}

/// Where a run a wait follows stands: as the thread tells it, or, once it is gone from the thread, cancelled, as a
/// message taken out of the queue leaves no trace.
fn standing(thread: &Snapshot, run: ItemId) -> &'static str {
    thread.runs().iter().find(|found| found.id == run).map_or("cancelled", |run| run.status.name())
}

fn ended(status: &str) -> bool {
    matches!(status, "completed" | "failed" | "interrupted" | "cancelled")
}

fn wait(caller: Caller, arguments: Map<String, Value>) -> Calling {
    Box::pin(async move {
        let id = needed(thread(&arguments, "threadId")?, "threadId")?;
        let asked = item(&arguments, "runId")?;
        let settling = flag(&arguments, "untilDelegatedWorkSettled")?;
        let timeout = timeout(&arguments, WAIT, LONGEST_WAIT);
        let target = caller.thread(id)?;
        let gone = || Failure { code: "thread_not_found", message: format!("Thread {} was not found.", id.0) };
        let mut events = target.events().ok_or_else(gone)?;
        let runs = target.read(Snapshot::runs).ok_or_else(gone)?;
        let run = match asked {
            Some(asked) => runs.iter().find(|run| run.id == asked).map(|run| run.id).ok_or_else(|| Failure {
                code: "run_not_found",
                message: format!("Thread {} has no run {}.", id.0, asked.0),
            })?,
            None => match runs.last() {
                Some(run) => run.id,
                None => return Ok(json!({"threadId": id.0, "runId": null, "status": "idle", "timedOut": false})),
            },
        };
        let deadline = tokio::time::Instant::now() + timeout;
        let evaluate = |thread: &Snapshot| {
            let status = standing(thread, run);
            let done = ended(status) && (!settling || delegation::settled(thread));
            let result = (settling && done).then(|| thread.runs().into_iter().rfind(|run| run.status.ended()));
            (status, done, result.flatten(), thread.pending_requests())
        };
        let (status, done, result, pending) = loop {
            let now = target.read(evaluate).ok_or_else(gone)?;
            if now.1 {
                break now;
            }
            tokio::select! {
                received = events.recv() => if let Err(RecvError::Closed) = received { return Err(gone()) },
                () = tokio::time::sleep_until(deadline) => break target.read(evaluate).ok_or_else(gone)?,
            }
        };
        let mut said = json!({"threadId": id.0, "runId": run.0, "status": status, "timedOut": !done});
        if let Some(Run { id: result, status, .. }) = result {
            said["resultRun"] = json!({"runId": result.0, "status": status.name()});
        }
        // A child waited on that has yet to settle wakes its parent once it does, unless it waits on the user.
        let owned = caller.daemon.thread(caller.thread).and_then(|parent| parent.open_task_of(id));
        if !done && status != "waiting" && pending == 0 && owned.is_some() {
            said["next"] = json!(NEXT);
        }
        Ok(said)
    })
}

fn interrupt(caller: Caller, arguments: Map<String, Value>) -> Calling {
    Box::pin(async move {
        let id = needed(thread(&arguments, "threadId")?, "threadId")?;
        let asked = item(&arguments, "runId")?;
        let stop = flag(&arguments, "stop")?;
        // Read only to refuse one too long: an interruption says in Null Code's own words that it was interrupted.
        text(&arguments, "reason", REASON_LIMIT)?;
        text(&arguments, "clientRequestId", REQUEST_LIMIT)?;
        let target = caller.acting_on(id)?;
        let gone = || Failure { code: "thread_not_found", message: format!("Thread {} was not found.", id.0) };
        let runs = target.read(Snapshot::runs).ok_or_else(gone)?;
        let active = runs.iter().find(|run| matches!(run.status, RunStatus::Running | RunStatus::Waiting));
        let requested = |run: ItemId| json!({"threadId": id.0, "runId": run.0, "status": "interrupt_requested"});
        let no_active = json!({"threadId": id.0, "runId": null, "status": "no_active_run"});
        // A message being handed to its agent still waits, first, while its turn already runs.
        let handed =
            || target.turn_running().then(|| runs.iter().find(|run| run.status == RunStatus::Queued)).flatten();
        if stop {
            let running = active.or_else(handed).map(|run| run.id);
            delegation::stop(&caller.daemon, &target);
            return Ok(running.map_or(no_active, requested));
        }
        let Some(asked) = asked else {
            return Ok(match active.or_else(handed) {
                Some(run) => {
                    target.interrupt(run.id);
                    requested(run.id)
                }
                None => no_active,
            });
        };
        let Some(run) = runs.iter().find(|run| run.id == asked) else {
            return Err(Failure { code: "run_not_found", message: format!("Thread {} has no run {}.", id.0, asked.0) });
        };
        match run.status {
            status if status.ended() => Ok(json!({"threadId": id.0, "runId": asked.0, "status": status.name()})),
            RunStatus::Queued => {
                target.remove_waiting(asked);
                if target.read(|thread| thread.waiting.iter().any(|waiting| waiting.id == asked)) == Some(true) {
                    target.interrupt(asked);
                }
                Ok(requested(asked))
            }
            _ => {
                target.interrupt(asked);
                Ok(requested(asked))
            }
        }
    })
}
