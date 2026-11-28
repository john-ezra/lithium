//! `delegate_task`, `task_status`, and `task_cancel`: an agent hands a task to a child thread, reads what it came to,
//! and stops it.

use super::Caller;
use super::mcp::{Calling, Failure, NOT_ACTIVE, Tool};
use crate::delegation::{self, Asked, mode_name, status_name};
use nullcode_protocol::{ItemKind, ItemState, RuntimeMode, Task, ThreadState};
use serde_json::{Map, Value, json};
use std::time::Duration;

/// The longest task and title an agent may give, in characters.
const TASK_LIMIT: usize = 120_000;
const TITLE_LIMIT: usize = 512;
/// The longest key a call may be named by, in characters.
const REQUEST_LIMIT: usize = 256;

/// How long a call that waits for its task waits unless told, and at most.
const WAIT: Duration = Duration::from_secs(30);
const LONGEST_WAIT: Duration = Duration::from_secs(45);

/// What a running task's result tells the agent to do next.
pub(super) const NEXT: &str = "This thread is woken with the task's result once it ends. Do not poll it or wait on it: go on with \
                    any other work, and end your turn when there is none.";

const ROLES: [&str; 6] = ["implementation", "research", "review", "design", "test", "general"];

pub(super) const DELEGATE: Tool = Tool {
    name: "delegate_task",
    title: "Delegate a task to another agent",
    description: "Starts a child thread on an agent, given only `task` as its first message: none of this \
                  conversation reaches it. It works in this thread's folder, or with `isolation` 'worktree' in a \
                  checkout of its own. Returns its `taskId` at once, unless `mode` is 'wait'; once the child settles, this thread is told what it came to. Put no secrets in \
                  `task`.",
    input: delegate_input,
    read_only: false,
    open_world: false,
    call: delegate,
};

pub(super) const STATUS: Tool = Tool {
    name: "task_status",
    title: "Read a delegated task",
    description: "Reads a task this thread delegated: whether it still runs, and once it has ended, its result in \
                  `summary`. Reading an ended task's result counts as being told of it. Do not call it on a running \
                  task before its end wakes this thread.",
    input: || {
        json!({
            "type": "object",
            "properties": {"taskId": {"type": "integer", "minimum": 1}},
            "required": ["taskId"],
            "additionalProperties": false,
        })
    },
    read_only: true,
    open_world: false,
    call: status,
};

pub(super) const CANCEL: Tool = Tool {
    name: "task_cancel",
    title: "Cancel a delegated task",
    description: "Stops a task this thread delegated: its child's running and queued turns, and every task the child \
                  delegated, down the tree. This thread is then not woken for it. A task that has ended keeps its \
                  result.",
    input: || {
        json!({
            "type": "object",
            "properties": {
                "taskId": {"type": "integer", "minimum": 1},
                "reason": {"type": "string", "maxLength": REASON_LIMIT},
                "clientRequestId": {"type": "string", "maxLength": REQUEST_LIMIT},
            },
            "required": ["taskId"],
            "additionalProperties": false,
        })
    },
    read_only: false,
    open_world: false,
    call: cancel,
};

/// The longest reason a cancel may give, in characters.
const REASON_LIMIT: usize = 2_000;

fn delegate_input() -> Value {
    let modes: Vec<&str> = std::iter::once("inherit").chain(RuntimeMode::ALL.map(mode_name)).collect();
    json!({
        "type": "object",
        "properties": {
            "task": {"type": "string", "minLength": 1, "maxLength": TASK_LIMIT,
                "description": "The whole of what the child is to do, as its first message."},
            "title": {"type": "string", "maxLength": TITLE_LIMIT, "description": "What the task is, in a line."},
            "target": {
                "type": "object",
                "properties": {
                    "agent": {"type": "string", "description": "An agent `orchestrator_capabilities` lists. \
                        Defaults to this thread's."},
                    "model": {"type": "string", "description": "A model id of that agent's. Defaults to this \
                        thread's on the same agent, else the agent's own default."},
                },
                "additionalProperties": false,
            },
            "role": {"type": "string", "enum": ROLES},
            "isolation": {"type": "string", "enum": ["shared", "worktree"],
                "description": "'shared', the default: the child works in this thread's folder. 'worktree': it \
                    works in a new worktree, on a branch of its own, made from this folder's commit, for a separate \
                    checkout or pull request per child. Uncommitted edits stay out of it."},
            "mode": {"type": "string", "enum": ["async", "wait"],
                "description": "'async', the default, returns at once. 'wait' returns once the task ends, the child \
                    asks the user something, or `timeoutMs` passes, only if this turn needs the result."},
            "timeoutMs": {"type": "number", "description": "For 'wait' only: at most 45000, 30000 unless given. \
                The child goes on after it."},
            "clientRequestId": {"type": "string", "maxLength": REQUEST_LIMIT,
                "description": "A key for the call: the call made again with it returns the same task."},
            "runtimeMode": {"type": "string", "enum": modes, "description": "Leave it out, to inherit this \
                thread's, unless the user asks for a child that asks before acting. One broader than this \
                thread's is refused."},
            "interactionMode": {"type": "string", "enum": ["inherit", "default", "plan"],
                "description": "'plan' has the child plan first. Not planning is refused while this thread plans."},
        },
        "required": ["task"],
        "additionalProperties": false,
    })
}

/// A call's argument `name` as a string, if given, no longer than `limit` characters.
pub(super) fn text(arguments: &Map<String, Value>, name: &str, limit: usize) -> Result<Option<String>, Failure> {
    match arguments.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) if text.chars().count() <= limit => Ok(Some(text.clone())),
        Some(_) => Err(invalid(format!("`{name}` must be a string of at most {limit} characters."))),
    }
}

/// A call's argument `name` as one of `allowed`, if given.
fn one_of<'a>(arguments: &Map<String, Value>, name: &str, allowed: &[&'a str]) -> Result<Option<&'a str>, Failure> {
    match arguments.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(given)) => match allowed.iter().find(|allowed| *allowed == given) {
            Some(allowed) => Ok(Some(allowed)),
            None => Err(invalid(format!("`{name}` must be one of {}.", allowed.join(", ")))),
        },
        Some(_) => Err(invalid(format!("`{name}` must be a string."))),
    }
}

pub(super) fn invalid(message: String) -> Failure {
    Failure { code: "invalid_request", message }
}

fn delegate(caller: Caller, arguments: Map<String, Value>) -> Calling {
    Box::pin(async move {
        let task = text(&arguments, "task", TASK_LIMIT)?.filter(|task| !task.trim().is_empty());
        let task = task.ok_or_else(|| invalid("`task` must say what the child is to do.".to_owned()))?;
        let target = match arguments.get("target") {
            None | Some(Value::Null) => Map::new(),
            Some(Value::Object(target)) => target.clone(),
            // Some programs send an object argument as its JSON text.
            Some(Value::String(text)) => {
                serde_json::from_str(text).map_err(|_| invalid("`target` must be an object.".to_owned()))?
            }
            Some(_) => return Err(invalid("`target` must be an object.".to_owned())),
        };
        let modes: Vec<&str> = std::iter::once("inherit").chain(RuntimeMode::ALL.map(mode_name)).collect();
        let mode = one_of(&arguments, "runtimeMode", &modes)?;
        let mode = RuntimeMode::ALL.into_iter().find(|known| Some(mode_name(*known)) == mode);
        let plan = one_of(&arguments, "interactionMode", &["inherit", "default", "plan"])?;
        let worktree = one_of(&arguments, "isolation", &["shared", "worktree"])? == Some("worktree");
        let waits = one_of(&arguments, "mode", &["async", "wait"])? == Some("wait");
        let timeout = match arguments.get("timeoutMs").and_then(Value::as_f64) {
            Some(millis) if millis.is_finite() => Duration::from_millis(millis.clamp(1.0, 45_000.0) as u64),
            _ => WAIT,
        };
        let asked = Asked {
            task,
            worktree,
            title: text(&arguments, "title", TITLE_LIMIT)?,
            role: one_of(&arguments, "role", &ROLES)?.map(str::to_owned),
            agent: text(&target, "agent", usize::MAX)?,
            model: text(&target, "model", usize::MAX)?,
            mode,
            plan: plan.and_then(|plan| match plan {
                "plan" => Some(true),
                "default" => Some(false),
                _ => None,
            }),
            request: text(&arguments, "clientRequestId", REQUEST_LIMIT)?,
        };
        let task = delegation::delegate(&caller.daemon, caller.thread, asked)
            .await
            .map_err(|refusal| Failure { code: refusal.code, message: refusal.message })?;
        let waited = match waits {
            true => Some(wait(&caller, &task, timeout.min(LONGEST_WAIT)).await),
            false => None,
        };
        read(&caller, task.id, waited.is_some_and(|ended| !ended)).await
    })
}

/// Waits for `task` as [`delegation::wait`] says, and says whether it ended.
async fn wait(caller: &Caller, task: &Task, timeout: Duration) -> bool {
    let Some(parent) = caller.daemon.thread(caller.thread) else { return false };
    let child = caller.daemon.thread(task.child);
    delegation::wait(&parent, child.as_ref(), task.id, timeout).await
}

fn status(caller: Caller, arguments: Map<String, Value>) -> Calling {
    Box::pin(async move { read(&caller, task_id(&arguments)?, false).await })
}

/// A call's `taskId`.
fn task_id(arguments: &Map<String, Value>) -> Result<u32, Failure> {
    let id = arguments.get("taskId").and_then(Value::as_u64).and_then(|id| u32::try_from(id).ok());
    id.ok_or_else(|| invalid("`taskId` must be the number of a task this thread delegated.".to_owned()))
}

fn cancel(caller: Caller, arguments: Map<String, Value>) -> Calling {
    Box::pin(async move {
        let id = task_id(&arguments)?;
        // Read only to refuse one too long, as nothing keeps either.
        text(&arguments, "reason", REASON_LIMIT)?;
        text(&arguments, "clientRequestId", REQUEST_LIMIT)?;
        let gone = || Failure { code: NOT_ACTIVE, message: "The thread this call comes from is gone.".to_owned() };
        let parent = caller.daemon.thread(caller.thread).ok_or_else(gone)?;
        let Some(task) = parent.task(id) else {
            return Err(Failure { code: "task_not_found", message: format!("This thread delegated no task {id}.") });
        };
        delegation::cancel(&caller.daemon, &parent, &task);
        let status = task.ended.as_ref().map_or("cancel_requested", |ended| status_name(ended.status));
        Ok(json!({"taskId": id, "status": status}))
    })
}

/// The task `id` of the caller's thread as an agent is told of it, delivering it if it has ended; `timed_out` if a
/// wait for it ran out.
async fn read(caller: &Caller, id: u32, timed_out: bool) -> Result<Value, Failure> {
    let gone = || Failure { code: NOT_ACTIVE, message: "The thread this call comes from is gone.".to_owned() };
    let parent = caller.daemon.thread(caller.thread).ok_or_else(gone)?;
    let Some(task) = parent.task(id) else {
        return Err(Failure { code: "task_not_found", message: format!("This thread delegated no task {id}.") });
    };
    let child = caller.daemon.thread(task.child).and_then(|child| child.subscribe()).map(|(child, _)| child);
    let open = |kind| {
        let open = |item: &&nullcode_protocol::Item| item.kind == kind && item.state == ItemState::Open;
        child.as_ref().and_then(|child| child.items.iter().find(open).map(|item| item.id.0))
    };
    let (question, approval) = (open(ItemKind::Question), open(ItemKind::PermissionRequest));
    let (status, work, summary) = match &task.ended {
        Some(ended) => {
            parent.deliver(id);
            let summary = delegation::result_text(caller.daemon.store(), &ended.result).await;
            (status_name(ended.status), "result_available", Some(summary))
        }
        None => {
            let child = child.as_ref();
            let state = child.map(|child| child.state());
            let starting = child.is_some_and(|child| child.items.is_empty());
            let status = match state {
                Some(ThreadState::Asking) => "waiting",
                _ if starting => "starting",
                _ => "running",
            };
            let waits_for_children = child.is_some_and(|child| {
                child.running_turn.is_none() && child.waiting.is_empty() && !child.tasks.is_empty()
            });
            (status, if waits_for_children { "waiting_for_children" } else { "working" }, None)
        }
    };
    let selection = task.selection.as_ref();
    let mut said = json!({
        "taskId": task.id,
        "childThreadId": task.child.0,
        "title": task.title,
        "status": status,
        "workState": work,
        "agent": task.agent,
        "model": selection.and_then(|selection| selection.model.as_ref()).map(|model| &model.id),
        "executedModel": child.as_ref().and_then(|child| child.settings.model.as_deref()),
        "runtimeMode": selection.map(|selection| mode_name(selection.mode)),
        "interactionMode": selection.map(|selection| if selection.plan { "plan" } else { "default" }),
        "summary": summary,
        "hasPendingQuestion": question.is_some(),
        "pendingApproval": approval.map(|item| json!({"requestId": item})),
        "waitTimedOut": timed_out,
    });
    if task.ended.is_none() {
        said["next"] = json!(NEXT);
    }
    Ok(said)
}
