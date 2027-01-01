//! An agent writes the project's workflows with this. The user starts them.

use super::Caller;
use super::arguments::{invalid, needed, one_of, text};
use super::mcp::{Access, CallFuture, Failure, Tool};
use crate::workflows::no_such;
use lithium_protocol::{WORKFLOW_SCRIPT_MOST, Workflow};
use serde_json::{Map, Value, json};

const GUIDE: &str = include_str!("workflow.md");

const ACTIONS: [&str; 5] = ["guide", "list", "read", "save", "delete"];

pub(super) const TOOL: Tool = Tool {
    name: "project_workflow",
    title: "Write this project's workflows",
    description: "List, read, save or delete this project's workflows: Lua scripts that Lithium runs as threads, each \
                  starting agents, running commands and asking the user in the order the script sets. Read `guide` \
                  before writing one. The user starts a saved workflow by choosing it as the model of a new thread. \
                  `delegate_task` runs one with `target.agent` 'workflow', and `schedule_task` with `workflowId`.",
    input: || {
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ACTIONS},
                "workflowId": {"type": "string", "minLength": 1,
                    "description": "For `read` and `delete`, and for `save` to replace that workflow."},
                "script": {"type": "string", "maxLength": WORKFLOW_SCRIPT_MOST, "description": "For `save`, the whole script."},
            },
            "required": ["action"],
            "additionalProperties": false,
        })
    },
    access: Access::ActsWhen(|arguments| {
        matches!(arguments.get("action").and_then(Value::as_str), Some("save" | "delete"))
    }),
    open_world: false,
    call,
};

fn call(caller: Caller, arguments: Map<String, Value>) -> CallFuture {
    Box::pin(async move {
        let action = needed(one_of(&arguments, "action", &ACTIONS)?, "action")?;
        let id = text(&arguments, "workflowId", usize::MAX)?;
        let id = id.map(|id| id.parse().map_err(|_| not_found(no_such(id)))).transpose()?;
        let project = caller.thread(caller.thread)?.project();
        let workflows = caller.daemon.workflows();
        Ok(match action {
            "guide" => json!({"guide": GUIDE}),
            "list" => json!({"workflows": workflows.of(project).iter().map(summary).collect::<Vec<_>>()}),
            "read" => {
                let id = needed(id, "workflowId")?;
                let workflow = workflows.get(project, id).ok_or_else(|| not_found(no_such(id)))?;
                let mut said = summary(&workflow);
                said["script"] = json!(workflow.script);
                said
            }
            "save" => {
                let script = needed(text(&arguments, "script", WORKFLOW_SCRIPT_MOST)?, "script")?;
                let saved = workflows.save(project, id, None, script).await;
                let saved = saved.map_err(|why| invalid(format!("The workflow was not saved: {why}")))?;
                caller.daemon.machines.share_changes();
                summary(&saved)
            }
            _ => {
                let id = needed(id, "workflowId")?;
                workflows.delete(project, id, None).map_err(not_found)?;
                caller.daemon.machines.share_changes();
                json!({"deleted": id.to_string()})
            }
        })
    })
}

fn summary(workflow: &Workflow) -> Value {
    let mut said = json!({"workflowId": workflow.id.to_string(), "name": workflow.name, "steps": workflow.steps});
    if let Some(of) = workflow.copy_of {
        said["copyOf"] = json!(of.to_string());
    }
    said
}

fn not_found(message: String) -> Failure {
    Failure { code: "not_found", message }
}
