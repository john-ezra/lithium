//! `thread_launch`: an agent starts a thread of its own, top level, not a task it delegates, in a project's folder or
//! a new worktree of it, as T3 Code's tool of that name does. It runs on the caller's agent, model, and modes unless
//! told otherwise, and never in a mode broader than the caller's.

use super::Caller;
use super::arguments::{interaction_mode, invalid, number, object, one_of, runtime_mode, text};
use super::mcp::{Access, Calling, Failure, Tool};
use crate::delegation::{self, mode_name};
use crate::thread::Sent;
use nullcode_protocol::{NewWorktree, Options, ProjectId, RuntimeMode, Selection};
use serde_json::{Map, Value, json};

/// The longest first message an agent may give, and key it may name a launch by, in characters.
const MESSAGE_LIMIT: usize = 120_000;
const REQUEST_LIMIT: usize = 256;

pub(super) const TOOL: Tool = Tool {
    name: "thread_launch",
    title: "Launch a thread",
    description: "Creates a top-level thread and starts it on `message`; omit `message` for an idle thread. Omit \
                  `projectId`, `modelSelection`, and modes to inherit yours; modes cannot exceed yours. On an error \
                  or a lost reply, call again with the same `clientRequestId`. Follow it with `thread_read` or \
                  `thread_wait`.",
    input,
    access: Access::Acts,
    open_world: false,
    call: launch,
};

fn input() -> Value {
    let modes: Vec<&str> = RuntimeMode::ALL.map(mode_name).to_vec();
    json!({
        "type": "object",
        "properties": {
            "projectId": {"type": "integer", "minimum": 0},
            "modelSelection": {
                "type": "object",
                "properties": {
                    "instanceId": {"type": "string", "description": "An agent `orchestrator_capabilities` lists."},
                    "model": {"type": "string", "description": "A model id of that agent's."},
                },
                "required": ["instanceId", "model"],
                "additionalProperties": false,
            },
            "runtimeMode": {"type": "string", "enum": modes},
            "interactionMode": {"type": "string", "enum": ["default", "plan"]},
            "workspaceStrategy": {
                "type": "object",
                "properties": {
                    "type": {"type": "string", "enum": ["root", "worktree"]},
                    "branch": {"type": "string", "minLength": 1},
                },
                "required": ["type"],
                "additionalProperties": false,
                "description": "'root', the default: the project's folder. 'worktree': a new checkout, on `branch` or \
                    one of the daemon's naming, made from the commit the project's folder is at. Uncommitted edits \
                    are not copied.",
            },
            "message": {"type": "string", "maxLength": MESSAGE_LIMIT, "description": "First prompt. Omit it for \
                idle."},
            "clientRequestId": {"type": "string", "maxLength": REQUEST_LIMIT},
        },
        "additionalProperties": false,
    })
}

fn launch(caller: Caller, arguments: Map<String, Value>) -> Calling {
    Box::pin(async move {
        let refused = |refusal: delegation::Refusal| Failure { code: refusal.code, message: refusal.message };
        let model = object(&arguments, "modelSelection")?;
        let strategy = object(&arguments, "workspaceStrategy")?;
        let message = text(&arguments, "message", MESSAGE_LIMIT)?.filter(|message| !message.trim().is_empty());
        let key = text(&arguments, "clientRequestId", REQUEST_LIMIT)?;
        let parent = caller.thread(caller.thread)?;
        let held = caller.held()?;
        let project = match number(&arguments, "projectId", 0)? {
            Some(id) => ProjectId(id as u64),
            None => parent.project(),
        };
        let folder = caller.daemon.project(project).map(|project| project.folder);
        let folder = folder.ok_or_else(|| invalid(format!("Project {} was not found.", project.0)))?;
        let worktree = match one_of(&strategy, "type", &["root", "worktree"])? {
            Some("worktree") => Some(NewWorktree { branch: text(&strategy, "branch", usize::MAX)? }),
            _ => None,
        };
        let (caller_agent, _) = parent.runs_on();
        let agent = text(&model, "instanceId", usize::MAX)?.unwrap_or_else(|| caller_agent.clone());
        let agents = caller.daemon.agents();
        if !agents.contains(&agent) {
            return Err(invalid(format!("Null Code has no agent named \"{agent}\"; it has {}.", agents.join(", "))));
        }
        let mode = runtime_mode(&arguments)?.unwrap_or(held.mode);
        let plan = interaction_mode(&arguments)?.unwrap_or(held.plan);
        delegation::within(&held, mode, plan).map_err(refused)?;
        // The caller's options go with its model, which they were chosen for.
        let (model, options) = match text(&model, "model", usize::MAX)? {
            Some(id) => (Some(caller.daemon.model_named(&agent, id)), Options::new()),
            None if agent == caller_agent => (held.model, held.options),
            None => (None, Options::new()),
        };
        let selection = caller.daemon.chooses(&agent).then_some(Selection { model, mode, plan, options });
        let unnamed = |error: std::io::Error| Failure {
            code: "internal_error",
            message: format!("Null Code could not name the launch: {error}"),
        };
        let named = caller.daemon.tools().launch(caller.thread, key).map_err(unnamed)?;
        let unstarted =
            |why: String| Failure { code: "orchestration_error", message: format!("No thread was started: {why}") };
        let thread =
            caller.daemon.start(named.start, Some(&agent), &folder, worktree.as_ref()).await.map_err(unstarted)?;
        // A message carries what its turn runs on; a thread with none holds it until one comes.
        match message {
            Some(text) => {
                let selection = selection.clone();
                let sent = Sent { text, send_id: named.message, selection, steer: None, attachments: Vec::new() };
                let not_kept = |why: String| Failure {
                    code: "internal_error",
                    message: format!(
                        "Null Code started thread {} but could not keep its message: {why}",
                        thread.id().0
                    ),
                };
                delegation::send(&caller.daemon, &thread, sent, Some(caller.thread)).map_err(not_kept)?;
            }
            None => {
                if let Some(selection) = &selection {
                    thread.select(selection.clone());
                }
            }
        }
        let gone = || Failure { code: "thread_not_found", message: format!("Thread {} is gone.", thread.id().0) };
        let opened = |snapshot: &nullcode_protocol::Thread| {
            let waiting = snapshot.waiting.iter().find(|waiting| waiting.send_id == Some(named.message));
            let item = || snapshot.items.iter().find(|item| item.send_id == Some(named.message));
            let id = waiting.map(|waiting| waiting.id).or_else(|| item().map(|item| item.id))?;
            snapshot.runs().into_iter().find(|run| run.id == id)
        };
        let run = thread.read(opened).ok_or_else(gone)?;
        let model = selection.and_then(|selection| selection.model).map(|model| model.id);
        Ok(json!({
            "threadId": thread.id().0,
            "projectId": thread.project().0,
            "modelSelection": {"instanceId": agent, "model": model},
            "runId": run.as_ref().map(|run| run.id.0),
            "status": run.map(|run| run.status.name()),
        }))
    })
}
