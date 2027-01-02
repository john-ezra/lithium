//! A launched thread never runs in a mode broader than the caller's.

use super::Caller;
use super::arguments::{
    flag, interaction_mode, invalid, number, object, one_of, options, options_input, runtime_mode, text,
};
use super::mcp::{Access, CallFuture, Failure, Tool};
use crate::daemon::{Launch, LaunchFailure};
use crate::delegation::{self, ModelRequest, mode_name, option_ids};
use crate::setup::AskedBy;
use lithium_protocol::{NewWorktree, ProjectId, RuntimeMode, Selection};
use serde_json::{Map, Value, json};

/// In characters.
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
            "scratch": {"type": "boolean", "description": "No project: a new Scratch folder. Not with `projectId` or \
                `workspaceStrategy`."},
            "modelSelection": {
                "type": "object",
                "properties": {
                    "instanceId": {"type": "string", "description": "An agent `orchestrator_capabilities` lists."},
                    "model": {"type": "string", "description": "A model id of that agent's."},
                    "options": options_input(),
                },
                "required": ["instanceId", "model"],
                "additionalProperties": false,
            },
            "runtimeMode": {"type": "string", "enum": modes},
            "interactionMode": {"type": "string", "enum": ["default", "plan"]},
            "workspaceStrategy": {
                "type": "object",
                "properties": {
                    "type": {"type": "string", "enum": ["root", "copy", "worktree"]},
                    "branch": {"type": "string", "minLength": 1},
                },
                "required": ["type"],
                "additionalProperties": false,
                "description": "'root' uses the project's folder by default. 'copy' isolates that folder's current files, \
                    including uncommitted edits and nested repositories. 'worktree' starts a new checkout on `branch` or \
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

fn launch(caller: Caller, arguments: Map<String, Value>) -> CallFuture {
    Box::pin(async move {
        let model = object(&arguments, "modelSelection")?;
        let strategy = object(&arguments, "workspaceStrategy")?;
        let message = text(&arguments, "message", MESSAGE_LIMIT)?.filter(|message| !message.trim().is_empty());
        let key = text(&arguments, "clientRequestId", REQUEST_LIMIT)?;
        caller.daemon.machines.standing().require_threads().map_err(invalid)?;
        let parent = caller.thread(caller.thread)?;
        let held = caller.held()?;
        let project = number(&arguments, "projectId", 0)?.map(|id| ProjectId(id as u64));
        let folder = match flag(&arguments, "scratch")? {
            true if project.is_some() || !strategy.is_empty() => {
                let message = "scratch:true picks its own project and folder; omit projectId and workspaceStrategy.";
                return Err(invalid(message.to_owned()));
            }
            // The project's folder is the scratch folder, a start in which the daemon gives a folder of its own.
            true => {
                let made = caller.daemon.scratch().project(caller.daemon.git(), caller.daemon.projects()).await;
                made.map_err(|message| Failure { code: "orchestration_error", message })?.0.folder
            }
            false => {
                let project = project.unwrap_or_else(|| parent.project());
                let folder = caller.daemon.project(project).map(|project| project.folder);
                folder.ok_or_else(|| invalid(format!("Project {} was not found.", project.0)))?
            }
        };
        let worktree = match one_of(&strategy, "type", &["root", "copy", "worktree"])? {
            Some("copy") if strategy.contains_key("branch") => {
                return Err(invalid("Only a new Git worktree takes a branch.".to_owned()));
            }
            Some("copy") => Some(NewWorktree { current: true, ..NewWorktree::default() }),
            Some("worktree") => {
                Some(NewWorktree { current: false, branch: text(&strategy, "branch", usize::MAX)?, base: None })
            }
            _ => None,
        };
        let (caller_agent, _) = parent.runs_on();
        let agent = text(&model, "instanceId", usize::MAX)?.unwrap_or_else(|| caller_agent.clone());
        if !caller.daemon.agents().names().contains(&agent) {
            let told = caller.daemon.accounts().told_agents(caller.daemon.agents(), &caller_agent).join(", ");
            return Err(invalid(format!("Lithium has no agent named \"{agent}\"; it has {told}.")));
        }
        let mode = runtime_mode(&arguments)?.unwrap_or(held.mode);
        let plan = interaction_mode(&arguments)?.unwrap_or(held.plan);
        delegation::within(&held, mode, plan)?;
        let asked_by = AskedBy::agent(&held);
        let asked = ModelRequest { model: text(&model, "model", usize::MAX)?, options: options(&model)? };
        let same_agent = (agent == caller_agent).then_some(&held);
        let (model, options) = asked.settle_here(&caller.daemon, &agent, same_agent).await?;
        let selection = caller.daemon.agents().chooses(&agent).then_some(Selection { model, mode, plan, options });
        let unnamed = |error: std::io::Error| Failure {
            code: "internal_error",
            message: format!("Lithium could not name the launch: {error}"),
        };
        let named = caller.daemon.agents().tools().launch(caller.thread, key).map_err(unnamed)?;
        let launch = Launch {
            start: named.start,
            agent: &agent,
            folder: &folder,
            worktree: worktree.as_ref(),
            message: message.map(|text| (text, named.message)),
            scheduled_task: None,
            selection: selection.clone(),
            asked_by,
        };
        let thread = caller.daemon.launch(launch).await.map_err(|unlaunched| match unlaunched {
            LaunchFailure::Unstarted(why) => {
                Failure { code: "orchestration_error", message: format!("No thread was started: {why}") }
            }
            LaunchFailure::Unkept(thread, why) => Failure {
                code: "internal_error",
                message: format!("Lithium started thread {} but could not keep its message: {why}", thread.id().0),
            },
        })?;
        let gone = || Failure { code: "thread_not_found", message: format!("Thread {} is gone.", thread.id().0) };
        let opened = |snapshot: &lithium_protocol::Thread| {
            let waiting = snapshot.waiting.iter().find(|waiting| waiting.send_id == Some(named.message));
            let item = || snapshot.items.iter().find(|item| item.send_id == Some(named.message));
            let id = waiting.map(|waiting| waiting.id).or_else(|| item().map(|item| item.id))?;
            snapshot.runs().into_iter().find(|run| run.id == id)
        };
        let run = thread.read(opened).ok_or_else(gone)?;
        let options = selection.as_ref().map(|selection| option_ids(&selection.options));
        let model = selection.as_ref().and_then(|selection| selection.model.as_ref());
        Ok(json!({
            "threadId": thread.id().0,
            "projectId": thread.project().0,
            "modelSelection": {"instanceId": agent, "model": model, "options": options},
            "runId": run.as_ref().map(|run| run.id.0),
            "status": run.map(|run| run.status.name()),
        }))
    })
}
