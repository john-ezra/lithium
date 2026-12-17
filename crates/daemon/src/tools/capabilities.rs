use super::Caller;
use super::arguments::text;
use super::mcp::{Access, CallFuture, Failure, NOT_ACTIVE, Tool};
use crate::delegation::{mode_name, option_ids, remote};
use lithium_protocol::{ModelList, ModelOption, RuntimeMode};
use serde_json::{Map, Value, json};

pub(super) const TOOL: Tool = Tool {
    name: "orchestrator_capabilities",
    title: "What this thread can delegate to",
    description: "Says which agent this thread runs on, with its model, that model's options, and modes, which a \
                  delegated task inherits, and lists every agent a delegated task could run on, with the models, \
                  each with the options it takes, and modes Lithium can start a task there on; with \
                  `environmentId`, every agent of that machine, which a task delegated there runs on.",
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

const ON_ITS_DEFAULT: &str = "Lithium cannot choose this agent's model or modes yet, so a child there starts on the \
                              agent's own default model and mode.";

const UNLISTED: &str = "Lithium has not listed this agent's models yet: name one by its id, or leave it out for \
                        the agent's own default. An option the model does not take is refused, naming those it does.";

fn call(caller: Caller, arguments: Map<String, Value>) -> CallFuture {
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
            "model": held.model,
            "options": option_ids(&held.options),
            "runtimeMode": mode_name(held.mode),
            "interactionMode": if held.plan { "plan" } else { "default" },
        });
        if let Some(machine) = machine {
            let agents = there(&caller, &machine, &modes).await?;
            return Ok(json!({"caller": caller_said, "environmentId": machine, "agents": agents}));
        }
        let agents: Vec<Value> = caller
            .daemon
            .accounts()
            .told_agents(caller.daemon.agents(), &agent)
            .into_iter()
            .map(|agent| match (caller.daemon.agents().chooses(&agent), caller.daemon.agents().held_models(&agent)) {
                (false, _) => json!({"agent": agent, "note": ON_ITS_DEFAULT}),
                (true, models) => {
                    let mut said = json!({
                        "agent": agent,
                        "runtimeModes": modes,
                        "interactionModes": ["default", "plan"],
                    });
                    said_of(&mut said, models.as_ref());
                    said
                }
            })
            .collect();
        Ok(json!({"caller": caller_said, "agents": agents}))
    })
}

async fn there(caller: &Caller, machine: &str, modes: &[&str]) -> Result<Vec<Value>, Failure> {
    let refused = |refusal: crate::delegation::Refusal| Failure { code: refusal.code, message: refusal.message };
    let unreached = |unreached: remote::ReachFailure| refused(unreached.refusal());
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
        said_of(&mut listed, far.models(&agent).await.map_err(dropped)?.as_ref());
        said.push(listed);
    }
    Ok(said)
}

/// Adds to what is said of an agent the models it lists, each with the options it takes, or that none are listed.
fn said_of(agent: &mut Value, list: Option<&ModelList>) {
    let Some(list @ ModelList::Listed { models, .. }) = list else {
        agent["note"] = json!(UNLISTED);
        return;
    };
    let models = models.iter().map(|model| {
        let mut said = json!({"id": model.id, "name": model.name});
        let options = list.options_of(Some(&model.id));
        if !options.is_empty() {
            said["options"] = options.iter().map(option).collect();
        }
        said
    });
    agent["models"] = models.collect();
}

/// By ids alone, which are all a call names them by.
fn option(option: &ModelOption) -> Value {
    let values: Vec<&str> = option.values.iter().map(|value| value.id.as_str()).collect();
    let default = option.values.iter().find(|value| value.default).map(|value| &value.id);
    json!({"id": option.id, "values": values, "default": default})
}
