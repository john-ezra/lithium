use super::Caller;
use super::arguments::{
    interaction_mode, invalid, number, object, one_of, options, options_input, runtime_mode, text, timeout,
};
use super::mcp::{Access, CallFuture, Failure, NOT_ACTIVE, Tool};
use crate::delegation::{self, DelegationRequest, ModelRequest, mode_name, option_ids, remote, status_name};
use lithium_protocol::{ItemKind, ItemState, ProjectId, RuntimeMode, Task, ThreadState};
use serde_json::{Map, Value, json};
use std::time::Duration;

/// In characters.
const TASK_LIMIT: usize = 120_000;
const TITLE_LIMIT: usize = 512;
/// In characters.
const REQUEST_LIMIT: usize = 256;

const WAIT: Duration = Duration::from_secs(30);
const LONGEST_WAIT: Duration = Duration::from_secs(45);

pub(super) const NEXT: &str = "This thread is woken with the task's result once it ends. Do not poll it or wait on it: go on with \
                    any other work, and end your turn when there is none.";

const ROLES: [&str; 6] = ["implementation", "research", "review", "design", "test", "general"];

pub(super) const DELEGATE: Tool = Tool {
    name: "delegate_task",
    title: "Delegate a task to another agent",
    description: "Starts a child thread on an agent, given only `task` as its first message: none of this \
                  conversation reaches it. It works in this thread's folder, or with `isolation` 'worktree' in a \
                  checkout of its own, or with `target.environmentId` on another machine, in its project of this \
                  repository or the one `target.projectId` names. Returns its `taskId` at once unless `mode` is 'wait'. \
                  The result comes back to this thread. Workers have no Linear access. Include needed issue context \
                  and handle updates here. Put no secrets in `task`.",
    input: delegate_input,
    access: Access::Acts,
    open_world: false,
    call: delegate,
};

pub(super) const STATUS: Tool = Tool {
    name: "task_status",
    title: "Read a delegated task",
    description: "Reads a task this thread delegated, including its current activity and any awaited commands. \
                  Use for a user asking what is happening or for the result after a wake. Do not poll. Reading an \
                  ended task's result in `summary` counts as being told of it.",
    input: || {
        json!({
            "type": "object",
            "properties": {"taskId": {"type": "integer", "minimum": 1}},
            "required": ["taskId"],
            "additionalProperties": false,
        })
    },
    access: Access::Reads,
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
    access: Access::Acts,
    open_world: false,
    call: cancel,
};

/// In characters.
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
                    "agent": {"type": "string", "description": "An agent `orchestrator_capabilities` lists, or \
                        'workflow' to run the workflow of this project that `model` names by its id. Defaults to this \
                        thread's."},
                    "model": {"type": "string", "description": "A model id of that agent's. Defaults to this \
                        thread's on the same agent, else the agent's own default."},
                    "options": options_input(),
                    "environmentId": {"type": "string", "description": "A machine `environment_links` lists, to \
                        run the task there as an ordinary thread of its own, on its own agents."},
                    "projectId": {"type": "integer", "minimum": 0, "description": "With `environmentId`: a \
                        project of that machine's. Defaults to its project of this thread's repository."},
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

fn delegate(caller: Caller, arguments: Map<String, Value>) -> CallFuture {
    Box::pin(async move {
        let task = text(&arguments, "task", TASK_LIMIT)?.filter(|task| !task.trim().is_empty());
        let task = task.ok_or_else(|| invalid("`task` must say what the child is to do.".to_owned()))?;
        let target = object(&arguments, "target")?;
        let worktree = one_of(&arguments, "isolation", &["shared", "worktree"])? == Some("worktree");
        let waits = one_of(&arguments, "mode", &["async", "wait"])? == Some("wait");
        let asked = DelegationRequest {
            task,
            worktree,
            title: text(&arguments, "title", TITLE_LIMIT)?,
            role: one_of(&arguments, "role", &ROLES)?.map(str::to_owned),
            agent: text(&target, "agent", usize::MAX)?,
            model: ModelRequest { model: text(&target, "model", usize::MAX)?, options: options(&target)? },
            mode: runtime_mode(&arguments)?,
            plan: interaction_mode(&arguments)?,
            request: text(&arguments, "clientRequestId", REQUEST_LIMIT)?,
        };
        let machine = text(&target, "environmentId", usize::MAX)?;
        let project = number(&target, "projectId", 0)?.map(|project| ProjectId(project as u64));
        let refused = |refusal: delegation::Refusal| Failure { code: refusal.code, message: refusal.message };
        let task = match machine {
            Some(machine) => {
                let gone =
                    || Failure { code: NOT_ACTIVE, message: "The thread this call comes from is gone.".to_owned() };
                let parent = caller.daemon.thread(caller.thread).ok_or_else(gone)?;
                remote::delegate(&caller.daemon, parent, machine, project, asked).await.map_err(refused)?
            }
            None => {
                let parent = caller.daemon.thread(caller.thread).map(|parent| parent.project());
                if project.is_some() && project != parent {
                    return Err(invalid(
                        "A task on this machine runs in this thread's project. Omit target.projectId, or pass \
                         target.environmentId to run it in that machine's project."
                            .to_owned(),
                    ));
                }
                delegation::delegate(&caller.daemon, caller.thread, asked).await.map_err(refused)?
            }
        };
        let waited = match waits {
            true => Some(wait(&caller, &task, timeout(&arguments, WAIT, LONGEST_WAIT)).await),
            false => None,
        };
        read(&caller, task.id, Reading::Launch { timed_out: waited == Some(false) }).await
    })
}

async fn wait(caller: &Caller, task: &Task, timeout: Duration) -> bool {
    let Some(parent) = caller.daemon.thread(caller.thread) else { return false };
    // A child on another machine asks its questions there.
    let child = task.machine.is_none().then(|| caller.daemon.thread(task.child)).flatten();
    delegation::wait(&parent, child.as_ref(), task.id, timeout).await
}

fn status(caller: Caller, arguments: Map<String, Value>) -> CallFuture {
    Box::pin(async move { read(&caller, task_id(&arguments)?, Reading::Status).await })
}

fn task_id(arguments: &Map<String, Value>) -> Result<u32, Failure> {
    let id = arguments.get("taskId").and_then(Value::as_u64).and_then(|id| u32::try_from(id).ok());
    id.ok_or_else(|| invalid("`taskId` must be the number of a task this thread delegated.".to_owned()))
}

fn cancel(caller: Caller, arguments: Map<String, Value>) -> CallFuture {
    Box::pin(async move {
        let id = task_id(&arguments)?;
        // Read only to refuse one too long; only a task on another machine is told the reason.
        let reason = text(&arguments, "reason", REASON_LIMIT)?;
        text(&arguments, "clientRequestId", REQUEST_LIMIT)?;
        let gone = || Failure { code: NOT_ACTIVE, message: "The thread this call comes from is gone.".to_owned() };
        let parent = caller.daemon.thread(caller.thread).ok_or_else(gone)?;
        // A subagent its provider runs is no task the thread delegated.
        let Some(task) = parent.tasks().get(id).filter(|task| !task.is_native()) else {
            return Err(Failure { code: "task_not_found", message: format!("This thread delegated no task {id}.") });
        };
        match task.machine {
            Some(_) => remote::cancel(caller.daemon.machines.clone(), parent, &task, reason),
            None => drop(delegation::cancel(&caller.daemon, &parent, &task)),
        }
        let status = task.ended.as_ref().map_or("cancel_requested", |ended| status_name(ended.status));
        Ok(json!({"taskId": id, "status": status}))
    })
}

enum Reading {
    Launch { timed_out: bool },
    Status,
}

async fn read(caller: &Caller, id: u32, reading: Reading) -> Result<Value, Failure> {
    let gone = || Failure { code: NOT_ACTIVE, message: "The thread this call comes from is gone.".to_owned() };
    let parent = caller.daemon.thread(caller.thread).ok_or_else(gone)?;
    let Some(mut task) = parent.tasks().get(id) else {
        return Err(Failure { code: "task_not_found", message: format!("This thread delegated no task {id}.") });
    };
    // Only an explicit status read reaches the remote machine. Launching already opened the child once.
    let child = match &task.machine {
        None => caller.daemon.thread(task.child).and_then(|child| child.snapshot()),
        Some(machine) if matches!(reading, Reading::Status) && task.ended.is_none() => {
            let reading = remote::read(&caller.daemon.machines, machine, task.child, task.member.as_ref());
            let answer = tokio::time::timeout(Duration::from_secs(5), reading).await;
            // A final result delivered during the read takes precedence over the snapshot or a lost link.
            task = parent.tasks().get(id).ok_or_else(gone)?;
            match answer {
                _ if task.ended.is_some() => None,
                Ok(Ok(child)) => Some(child),
                Ok(Err(refused)) => return Err(Failure { code: refused.code, message: refused.message }),
                Err(_) => {
                    return Err(Failure {
                        code: "timeout",
                        message: "Could not confirm the remote task's current activity.".into(),
                    });
                }
            }
        }
        Some(_) => None,
    };
    let open = |kind| {
        let open = |item: &&lithium_protocol::Item| item.kind == kind && item.state == ItemState::Open;
        child.as_ref().and_then(|child| child.items.iter().find(open).map(|item| item.id.0))
    };
    // A remote request id could name a different approval here.
    let (question, approval) =
        (open(ItemKind::Question), open(ItemKind::PermissionRequest).filter(|_| task.machine.is_none()));
    let (status, work, summary) = match &task.ended {
        Some(ended) => {
            parent.tasks().deliver(id);
            let summary = delegation::result_text(caller.daemon.store(), &ended.result).await;
            (status_name(ended.status), "result_available", Some(summary))
        }
        None => {
            let child = child.as_ref();
            let state = child.map(|child| child.state());
            let starting = child.is_some_and(|child| child.items.is_empty());
            let status = match state {
                Some(ThreadState::Asking | ThreadState::Waiting) => "waiting",
                _ if starting => "starting",
                _ => "running",
            };
            let work = match state {
                Some(ThreadState::Asking) => "waiting_for_input",
                Some(ThreadState::Waiting) if child.is_some_and(|c| c.running_turn.is_some()) => "waiting_for_thread",
                Some(ThreadState::Waiting) if child.is_some_and(|c| c.awaits_a_command()) => "waiting_for_command",
                Some(ThreadState::Waiting) => "waiting_for_children",
                _ if starting => "starting",
                _ => "working",
            };
            (status, work, None)
        }
    };
    let selection = task.selection.as_ref();
    let mut said = json!({
        "taskId": task.id,
        "childThreadId": task.machine.is_none().then_some(task.child.0),
        "remoteChild": task.machine.as_ref().map(|machine| json!({"environmentId": machine, "threadId": task.child.0})),
        "title": task.title,
        "status": status,
        "workState": work,
        "activity": child.as_ref().map(|c| c.activity()),
        "activityCurrent": child.is_some(),
        "agent": task.agent,
        "model": selection.and_then(|selection| selection.model.as_ref()),
        "options": selection.map(|selection| option_ids(&selection.options)),
        "executedModel": child.as_ref().and_then(|child| child.settings.model.as_deref()),
        "runtimeMode": selection.map(|selection| mode_name(selection.mode)),
        "interactionMode": selection.map(|selection| if selection.plan { "plan" } else { "default" }),
        "summary": summary,
        "hasPendingQuestion": question.is_some(),
        "pendingApproval": approval.map(|item| json!({"requestId": item})),
        "waitTimedOut": matches!(reading, Reading::Launch { timed_out: true }),
    });
    if task.ended.is_none() {
        said["next"] = json!(NEXT);
    }
    Ok(said)
}
