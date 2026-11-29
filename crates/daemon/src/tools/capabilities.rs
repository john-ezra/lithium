//! `orchestrator_capabilities`: what the calling thread runs on, and what a task it delegated could run on.

use super::Caller;
use super::arguments::text;
use super::mcp::{Access, Calling, Failure, NOT_ACTIVE, Tool};
use crate::delegation::{mode_name, remote};
use nullcode_protocol::{Model, ModelList, RuntimeMode};
use serde_json::{Map, Value, json};

pub(super) const TOOL: Tool = Tool {
    name: "orchestrator_capabilities",
    title: "What this thread can delegate to",
    description: "Says which agent this thread runs on, with its model and modes, which a delegated task inherits, and \
                  lists every agent a delegated task could run on, with the models and modes Null Code can start a \
                  task there on; with `environmentId`, every agent of that machine, which a task delegated there runs \
                  on.",
    input: || {
        json!({
            "type": "object",
            "properties": {
                "environmentId": {"type": "string", "description": "A machine `environment_links` lists."},
            },
            "additionalProperties": false,
        })
    },
    access: Access::Reads,
    open_world: false,
    call,
};

/// What a task delegated to an agent starts on, where the agent takes no choice of what it runs on.
const ON_ITS_DEFAULT: &str = "Null Code cannot choose this agent's model or modes yet, so a child there starts on the \
                              agent's own default model and mode.";

/// What a task delegated to an agent may run on, where the agent's models have not been listed while Null Code runs.
const UNLISTED: &str = "Null Code has not listed this agent's models yet: name one by its id, or leave it out for \
                        the agent's own default.";

fn call(caller: Caller, arguments: Map<String, Value>) -> Calling {
    Box::pin(async move {
        let machine = text(&arguments, "environmentId", usize::MAX)?;
        let Some(thread) = caller.daemon.thread(caller.thread) else {
            return Err(Failure { code: NOT_ACTIVE, message: "The thread this call comes from is gone.".to_owned() });
        };
        let (agent, _) = thread.runs_on();
        let held = thread.selection().unwrap_or_default();
        let modes: Vec<&str> = RuntimeMode::ALL.into_iter().map(mode_name).collect();
        let caller_said = json!({
            "thread": caller.thread.0,
            "agent": agent,
            "model": held.model.map(|model| model.id),
            "runtimeMode": mode_name(held.mode),
            "interactionMode": if held.plan { "plan" } else { "default" },
        });
        if let Some(machine) = machine {
            let agents = there(&caller, &machine, &modes).await?;
            return Ok(json!({"caller": caller_said, "environmentId": machine, "agents": agents}));
        }
        let agents: Vec<Value> = caller
            .daemon
            .told_agents(&agent)
            .into_iter()
            .map(|agent| match (caller.daemon.chooses(&agent), caller.daemon.held_models(&agent)) {
                (false, _) => json!({"agent": agent, "note": ON_ITS_DEFAULT}),
                (true, models) => {
                    let mut said = json!({
                        "agent": agent,
                        "runtimeModes": modes,
                        "interactionModes": ["default", "plan"],
                    });
                    match models {
                        Some(models) => said["models"] = json!(models.iter().map(listed).collect::<Vec<_>>()),
                        None => said["note"] = json!(UNLISTED),
                    }
                    said
                }
            })
            .collect();
        Ok(json!({"caller": caller_said, "agents": agents}))
    })
}

/// Every agent of the machine `machine`, as its daemon lists them, as [`call`] lists this machine's.
async fn there(caller: &Caller, machine: &str, modes: &[&str]) -> Result<Vec<Value>, Failure> {
    let refused = |refusal: crate::delegation::Refusal| Failure { code: refusal.code, message: refusal.message };
    let unreached = |unreached: remote::Unreached| refused(unreached.refusal());
    let dropped = |_| Failure { code: "orchestration_error", message: format!("The link to {machine} dropped.") };
    let mut far = remote::reach(&caller.daemon.machines, machine).await.map_err(unreached)?;
    let (agents, choosing, _) = far.list().await.map_err(dropped)?;
    let mut said = Vec::new();
    for agent in agents {
        if !choosing.contains(&agent) {
            said.push(json!({"agent": agent, "note": ON_ITS_DEFAULT}));
            continue;
        }
        let mut listed = json!({"agent": agent, "runtimeModes": modes, "interactionModes": ["default", "plan"]});
        match far.models(&agent).await.map_err(dropped)? {
            Some(ModelList::Listed { models, .. }) => {
                listed["models"] = json!(models.iter().map(self::listed).collect::<Vec<_>>());
            }
            _ => listed["note"] = json!(UNLISTED),
        }
        said.push(listed);
    }
    Ok(said)
}

/// A model as a task's target names it.
fn listed(model: &Model) -> Value {
    json!({"id": model.id, "name": model.name})
}
