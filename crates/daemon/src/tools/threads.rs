//! A run is a turn, named by the item that opened it.

use super::Caller;
use super::arguments::{count, flag, invalid, item, needed, number, one_of, text, thread, timeout};
use super::delegate::NEXT;
use super::mcp::{Access, CallFuture, Failure, Tool};
use super::target::{ENVIRONMENT, Target};
use crate::delegation::remote;
use crate::thread::Thread;
use lithium_protocol::runs::{Run, RunStatus, is_message, item_status, item_type};
use lithium_protocol::{
    Attachment, Item, ItemId, ItemKind, ProjectId, Question, Task, Thread as Snapshot, ThreadEvent, ThreadId, Todo,
    TodoState,
};
use serde_json::{Map, Value, json};
use std::time::Duration;

/// Lithium's threads take only some of these.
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

const LIST_LIMIT: (usize, usize) = (10, 100);
const READ_LIMIT: (usize, usize) = (10, 100);
const RUN_LIMIT: (usize, usize) = (10, 50);
const ITEM_CHARS: (usize, usize) = (500, 20_000);
/// In bytes.
const READ_BUDGET: usize = 30_000;

const WAIT: Duration = Duration::from_secs(30);
const LONGEST_WAIT: Duration = Duration::from_secs(45);

/// In characters. `REQUEST_LIMIT` is for the key an interrupt may be named by.
const REASON_LIMIT: usize = 2_000;
const REQUEST_LIMIT: usize = 256;

pub(super) const LIST: Tool = Tool {
    name: "thread_list",
    title: "List threads",
    description: "Lists threads with live activity, excluding archived threads, newest first, in one project, this \
                  thread's unless `projectId` names another, or with `allProjects`. With `environmentId`, the \
                  threads and projects are that machine's, and one of the two is needed. Page with `cursor`.",
    input: || {
        json!({
            "type": "object",
            "properties": {
                "environmentId": {"type": "string", "description": "A machine `environment_links` lists, whose \
                    threads these are."},
                "projectId": {"type": "integer", "minimum": 0, "description": "Default: this thread's project."},
                "allProjects": {"type": "boolean"},
                "statuses": {"type": "array", "items": {"type": "string", "enum": STATUSES}, "maxItems": 10},
                "titleContains": {"type": "string", "minLength": 1, "maxLength": 256},
                "includeSubagents": {"type": "boolean", "description": "Threads tasks were delegated to. Default \
                    true."},
                "settled": {"type": "boolean", "description": "Only settled threads, or only those not settled."},
                "cursor": {"type": "integer", "minimum": 0},
                "limit": {"type": "integer", "minimum": 1, "description": "Max 100."},
            },
            "additionalProperties": false,
        })
    },
    access: Access::Reads,
    open_world: false,
    call: list,
};

pub(super) const READ: Tool = Tool {
    name: "thread_read",
    title: "Read a thread",
    description: "Reads any thread by id, of this machine or of the one `environmentId` names. View `messages` \
                  (default) or `activity` (all items). Newest first; older: \
                  `beforePosition=earlierPosition`; from the start: `afterPosition=-1`, then `nextPosition`. Cut-off \
                  text: `itemId`, `textOffset=nextTextOffset`. Includes live activity and awaited commands. \
                  Reading a child's final result marks it delivered.",
    input: || {
        json!({
            "type": "object",
            "properties": {
                "threadId": {"type": "integer", "minimum": 0},
                "environmentId": {"type": "string", "description": ENVIRONMENT},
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
    open_world: false,
    call: read,
};

pub(super) const WAIT_TOOL: Tool = Tool {
    name: "thread_wait",
    title: "Wait for a thread",
    description: "Waits for a thread's run to finish, of this machine or of the one `environmentId` names. No \
                  `runId`: latest. Idle: at once. On timeout, with `next` end your turn; without, call again.",
    input: || {
        json!({
            "type": "object",
            "properties": {
                "threadId": {"type": "integer", "minimum": 0},
                "environmentId": {"type": "string", "description": ENVIRONMENT},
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
    open_world: false,
    call: wait,
};

pub(super) const INTERRUPT: Tool = Tool {
    name: "thread_interrupt",
    title: "Interrupt a thread",
    description: "Interrupts a top-level thread's running turn, of this machine or of the one `environmentId` names. \
                  No `runId`: newest running turn. A queued `runId` is taken out of the queue. No effect when idle. \
                  `stop`: stop the thread as the user's stop does: hold its queue until the user resumes it, end its \
                  pull request watches, and stop its turn and every task it delegated. For a delegate, use \
                  `task_cancel`.",
    input: || {
        json!({
            "type": "object",
            "properties": {
                "threadId": {"type": "integer", "minimum": 0},
                "environmentId": {"type": "string", "description": ENVIRONMENT},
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
    open_world: false,
    call: interrupt,
};

fn list(caller: Caller, arguments: Map<String, Value>) -> CallFuture {
    Box::pin(async move {
        let everywhere = flag(&arguments, "allProjects")?;
        let machine = text(&arguments, "environmentId", usize::MAX)?;
        let project = match (number(&arguments, "projectId", 0)?, &machine) {
            _ if everywhere => None,
            (Some(id), _) => Some(ProjectId(id as u64)),
            (None, None) => caller.daemon.thread(caller.thread).map(|thread| thread.project()),
            // A project there is numbered by that machine alone, so this thread's names none of them.
            (None, Some(machine)) => {
                let message = format!(
                    "Pass `projectId`, a project of {machine}, or `allProjects`: this thread's project is numbered \
                     by this machine alone."
                );
                return Err(Failure { code: "target_required", message });
            }
        };
        let threads = match &machine {
            None => caller.daemon.listed(project),
            Some(machine) => remote::listed(&caller.daemon.machines, machine, project).await?,
        };
        let threads = threads.ok_or_else(|| {
            let on = machine.as_ref().map(|machine| format!(" on {machine}")).unwrap_or_default();
            invalid(format!("Project {} was not found{on}.", project.unwrap_or_default().0))
        })?;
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
        let settled = match arguments.get("settled") {
            None | Some(Value::Null) => None,
            Some(_) => Some(flag(&arguments, "settled")?),
        };
        let cursor = number(&arguments, "cursor", 0)?.unwrap_or(0) as usize;
        let limit = count(&arguments, "limit", LIST_LIMIT.0, LIST_LIMIT.1)?;
        let listed: Vec<_> = threads
            .iter()
            .filter(|listed| subagents || listed.parent.is_none())
            .filter(|listed| settled.is_none_or(|settled| listed.settled == settled))
            .filter(|listed| statuses.is_empty() || statuses.contains(&listed.status()))
            .filter(|listed| title.as_ref().is_none_or(|title| listed.title.to_lowercase().contains(title.as_str())))
            .collect();
        let total = listed.len();
        let end = cursor.saturating_add(limit);
        let mut said = json!({
            "projectId": project.map(|project| project.0),
            // The caller's own, which is among those listed only where they are this machine's.
            "currentThreadId": machine.is_none().then_some(caller.thread.0),
            "threads": listed.into_iter().skip(cursor).take(limit).map(|listed| listed.said()).collect::<Vec<_>>(),
            "nextCursor": (end < total).then_some(end),
            "total": total,
        });
        if let Some(machine) = machine {
            said["environmentId"] = json!(machine);
        }
        Ok(said)
    })
}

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

fn read(caller: Caller, arguments: Map<String, Value>) -> CallFuture {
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
        let machine = text(&arguments, "environmentId", usize::MAX)?;
        let target = caller.target(id, machine.as_deref()).await?;
        let (mut said, result) = target.read(|thread| read_page(thread, &page))??;
        target.tell(&mut said["thread"]);
        // Reading a child's final result counts as telling its parent of it.
        if let Some(result) = result
            && let Some(parent) = caller.daemon.thread(caller.thread)
            && let Some(task) = delivered_by(&parent, machine.as_deref(), id)
            && said["items"].as_array().is_some_and(|items| items.iter().any(|item| item["itemId"] == result.0))
        {
            parent.tasks().deliver(task.id);
        }
        Ok(said)
    })
}

fn delivered_by(parent: &Thread, machine: Option<&str>, child: ThreadId) -> Option<Task> {
    let tasks = parent.glance(|thread| thread.tasks.clone())?;
    let told = |task: &Task| {
        task.machine.as_deref() == machine && task.child == child && task.ended.is_some() && task.delivered.is_none()
    };
    tasks.into_iter().rev().find(told)
}

/// A thread's final result is its last reply with words in it.
fn read_page(thread: &Snapshot, page: &Page) -> Result<(Value, Option<ItemId>), Failure> {
    let runs = thread.runs();
    let run_of = |at: usize| runs.iter().find(|run| run.items.contains(&at)).map(|run| run.id.0);
    let shown = |item: &Item| !page.messages_only || is_message(item.kind);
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
    let recent: Vec<Value> = runs
        .iter()
        .rev()
        .take(page.runs)
        .map(|run| {
            json!({"runId": run.id.0, "ordinal": run.ordinal, "status": run.status.name(), "providerInstanceId": thread.agent})
        })
        .collect();
    let envelope = json!({"thread": thread.detail(), "recentRuns": recent});
    let budget = READ_BUDGET.saturating_sub(envelope.to_string().len()).max(READ_BUDGET / 2);
    let offset = if page.item.is_some() { page.text_offset } else { 0 };
    let entry = |at: usize, chars: usize| timeline_item(&thread.items[at], at, run_of(at), offset, chars);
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

fn timeline_item(item: &Item, position: usize, run: Option<u64>, offset: usize, chars: usize) -> Value {
    let whole = item_text(item);
    let length = whole.chars().count();
    let end = offset.saturating_add(chars).min(length);
    let shown: String = whole.chars().skip(offset).take(end.saturating_sub(offset)).collect();
    let truncated = end < length;
    json!({
        "position": position,
        "itemId": item.id.0,
        "runId": run,
        "messageId": is_message(item.kind).then_some(item.id.0),
        "type": item_type(item.kind),
        "status": item_status(item),
        "text": shown,
        "textTruncated": truncated,
        "nextTextOffset": truncated.then_some(end),
    })
}

fn item_text(item: &Item) -> String {
    if let Some(questions) = &item.questions {
        return serde_json::to_string_pretty(&questions_of(&questions.asked)).unwrap_or_default();
    }
    if item.kind == ItemKind::Todos {
        let state = |todo: &Todo| match todo.state {
            TodoState::Pending => "pending",
            TodoState::InProgress => "running",
            TodoState::Done => "completed",
        };
        return item.todos.iter().map(|todo| format!("[{}] {}", state(todo), todo.text)).collect::<Vec<_>>().join("\n");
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

/// A message given to the running turn is listed as no run, and has one of its own all the same if that turn ends
/// before the agent takes it in.
fn waits(thread: &Snapshot, run: ItemId) -> bool {
    thread.waiting.iter().any(|message| message.id == run)
}

/// A run gone from the thread was cancelled: a message taken out of the queue, or into the running turn, leaves no
/// run behind.
fn standing(thread: &Snapshot, run: ItemId) -> &'static str {
    match thread.runs().iter().find(|found| found.id == run) {
        Some(run) => run.status.name(),
        None if waits(thread, run) => RunStatus::Queued.name(),
        None => "cancelled",
    }
}

fn ended(status: &str) -> bool {
    matches!(status, "completed" | "failed" | "interrupted" | "cancelled")
}

fn wait(caller: Caller, arguments: Map<String, Value>) -> CallFuture {
    Box::pin(async move {
        let id = needed(thread(&arguments, "threadId")?, "threadId")?;
        let asked = item(&arguments, "runId")?;
        let settling = flag(&arguments, "untilDelegatedWorkSettled")?;
        let deadline = tokio::time::Instant::now() + timeout(&arguments, WAIT, LONGEST_WAIT);
        let machine = text(&arguments, "environmentId", usize::MAX)?;
        let mut target = caller.target(id, machine.as_deref()).await?;
        let mut said = json!({"threadId": id.0});
        target.tell(&mut said);
        let (runs, waiting) = target.read(|thread| (thread.runs(), asked.is_some_and(|run| waits(thread, run))))?;
        let run = match asked {
            Some(asked) if waiting || runs.iter().any(|run| run.id == asked) => asked,
            Some(asked) => return Err(no_run(&target, asked)),
            None => match runs.last() {
                Some(run) => run.id,
                None => {
                    said["runId"] = Value::Null;
                    said["status"] = json!("idle");
                    said["timedOut"] = json!(false);
                    return Ok(said);
                }
            },
        };
        let evaluate = |thread: &Snapshot| {
            let status = standing(thread, run);
            let done = ended(status) && (!settling || thread.settled());
            let result = (settling && done).then(|| thread.runs().into_iter().rfind(|run| run.status.ended()));
            (status, done, result.flatten(), thread.pending_requests())
        };
        let (status, done, result, pending) = target.until(deadline, may_affect_wait, evaluate, |now| now.1).await?;
        said["runId"] = json!(run.0);
        said["status"] = json!(status);
        said["timedOut"] = json!(!done);
        if let Some(Run { id: result, status, .. }) = result {
            said["resultRun"] = json!({"runId": result.0, "status": status.name()});
        }
        // A child waited on that has yet to settle wakes its parent once it does, unless it waits on the user.
        let parent = caller.daemon.thread(caller.thread);
        let owned = parent.and_then(|parent| parent.tasks().open_of(machine.as_deref(), id));
        if !done && status != "waiting" && pending == 0 && owned.is_some() {
            said["next"] = json!(NEXT);
        }
        Ok(said)
    })
}

fn interrupt(caller: Caller, arguments: Map<String, Value>) -> CallFuture {
    Box::pin(async move {
        let id = needed(thread(&arguments, "threadId")?, "threadId")?;
        let asked = item(&arguments, "runId")?;
        let stop = flag(&arguments, "stop")?;
        // Read only to refuse one too long: an interruption is described in Lithium's own words.
        text(&arguments, "reason", REASON_LIMIT)?;
        text(&arguments, "clientRequestId", REQUEST_LIMIT)?;
        let machine = text(&arguments, "environmentId", usize::MAX)?;
        let mut target = caller.acting_at(id, machine.as_deref()).await?;
        let runs = target.read(Snapshot::runs)?;
        let active = runs.iter().find(|run| matches!(run.status, RunStatus::Running | RunStatus::Waiting));
        // A message being handed to its agent still waits, first in the queue, while its turn already runs.
        let next = target.glance(|thread| thread.next_waiting().map(|message| message.id))?;
        let handed = || target.turn_running().then(|| runs.iter().find(|run| Some(run.id) == next)).flatten();
        let running = active.or_else(handed).map(|run| run.id);
        let requested =
            |run: Option<ItemId>| (run, if run.is_some() { "interrupt_requested" } else { "no_active_run" });
        let (run, status) = match asked.filter(|_| !stop) {
            None => {
                if stop {
                    target.stop(&caller).await?;
                } else if let Some(run) = running {
                    target.interrupt(run).await?;
                }
                requested(running)
            }
            Some(asked) => match runs.iter().find(|run| run.id == asked).map(|run| run.status) {
                None => return Err(no_run(&target, asked)),
                Some(status) if status.ended() => (Some(asked), status.name()),
                Some(status) => {
                    // The agent may have been handed a queued one since this was asked, so it runs and is
                    // interrupted instead.
                    if status != RunStatus::Queued || target.remove_waiting(asked).await.is_err() {
                        target.interrupt(asked).await?;
                    }
                    requested(Some(asked))
                }
            },
        };
        let mut said = json!({"threadId": id.0, "runId": run.map(|run| run.0), "status": status});
        target.tell(&mut said);
        Ok(said)
    })
}

fn may_affect_wait(event: &ThreadEvent) -> bool {
    !matches!(
        event,
        ThreadEvent::TextAppended { .. }
            | ThreadEvent::AttachmentAdded { .. }
            | ThreadEvent::TodosChanged { .. }
            | ThreadEvent::UsageChanged { .. }
            | ThreadEvent::ContextChanged { .. }
            | ThreadEvent::HeadChanged { .. }
            | ThreadEvent::Terminal { .. }
            | ThreadEvent::SettingsChanged { .. }
            | ThreadEvent::LimitsChanged { .. }
            | ThreadEvent::GoalChanged { .. }
            | ThreadEvent::Starting { .. }
            | ThreadEvent::SetupPrinted { .. }
            | ThreadEvent::Selected { .. }
            | ThreadEvent::TaskSelected { .. }
            | ThreadEvent::TaskProgressed { .. }
            | ThreadEvent::WaitingEdited { .. }
            | ThreadEvent::IssueLinked { .. }
            | ThreadEvent::IssueUnlinked { .. }
            | ThreadEvent::Seen { .. }
            | ThreadEvent::Renamed { .. }
            | ThreadEvent::Titled { .. }
            | ThreadEvent::Titling { .. }
            | ThreadEvent::Pinned { .. }
            | ThreadEvent::Unpinned
            | ThreadEvent::Settled { .. }
            | ThreadEvent::Unsettled
            | ThreadEvent::Archived { .. }
            | ThreadEvent::Unarchived
            | ThreadEvent::ProjectChanged { .. }
            | ThreadEvent::PullRequestLinked { .. }
            | ThreadEvent::PullRequestUnlinked { .. }
            | ThreadEvent::PullRequestSynced { .. }
            | ThreadEvent::PullRequestWatched { .. }
            | ThreadEvent::PullRequestFound { .. }
    )
}

fn no_run(target: &Target, run: ItemId) -> Failure {
    Failure { code: "run_not_found", message: format!("There is no run {} in {}.", run.0, target.named()) }
}
