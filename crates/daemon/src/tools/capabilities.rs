use super::Caller;
use super::arguments::text;
use super::mcp::{Access, CallFuture, Failure, NOT_ACTIVE, Tool};
use crate::delegation::{FAST_MODE_OFF, held_speed, mode_name, option_ids, remote};
use lithium_protocol::{Account, ModelList, ModelOption, RuntimeMode, WORKFLOW_AGENT, Workspace};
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

const RUNS_A_WORKFLOW: &str = "Not an agent: runs one of this project's workflows, each listed as a model, on this \
                               machine alone. `task` is its input, and the result is what it returned.";

fn call(caller: Caller, arguments: Map<String, Value>) -> CallFuture {
    Box::pin(async move {
        let machine = text(&arguments, "environmentId", usize::MAX)?;
        let Some(thread) = caller.daemon.thread(caller.thread) else {
            return Err(Failure { code: NOT_ACTIVE, message: "The thread this call comes from is gone.".to_owned() });
        };
        let (agent, _) = thread.runs_on();
        let held = thread.selection().unwrap_or_default();
        let modes: Vec<&str> = RuntimeMode::ALL.into_iter().map(mode_name).collect();
        let accounts = caller.daemon.accounts().listed(caller.daemon.agents());
        let mut options = held.options;
        if let Some((speed, _)) = held_speed(&caller.daemon, &accounts, &agent) {
            options.remove(&speed);
        }
        let mut caller_said = json!({
            "thread": caller.thread.0,
            "agent": agent,
            "model": held.model,
            "options": option_ids(&options),
            "runtimeMode": mode_name(held.mode),
            "interactionMode": if held.plan { "plan" } else { "default" },
        });
        name_account(&mut caller_said, &accounts, &agent);
        let mut answer = json!({"caller": caller_said});
        if !caller.daemon.remembered().agents_start_fast() {
            answer["fastMode"] = json!(FAST_MODE_OFF);
        }
        if let Some(machine) = machine {
            answer["agents"] = there(&caller, &machine, &modes).await?.into();
            answer["environmentId"] = json!(machine);
            return Ok(answer);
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
                    said_of(&mut said, models.as_ref(), &caller, &accounts, &agent);
                    said
                }
            })
            .collect();
        let workflows = caller.daemon.workflows().of(thread.project());
        let workflows: Vec<Value> =
            workflows.iter().map(|known| json!({"id": known.id.to_string(), "name": known.name})).collect();
        let running = (!workflows.is_empty()).then(|| {
            json!({
                "agent": WORKFLOW_AGENT,
                "note": RUNS_A_WORKFLOW,
                "runtimeModes": modes,
                "interactionModes": ["default", "plan"],
                "models": workflows,
            })
        });
        answer["agents"] = agents.into_iter().chain(running).collect();
        Ok(answer)
    })
}

async fn there(caller: &Caller, machine: &str, modes: &[&str]) -> Result<Vec<Value>, Failure> {
    let refused = |refusal: crate::delegation::Refusal| Failure { code: refusal.code, message: refusal.message };
    let unreached = |unreached: remote::ReachFailure| refused(unreached.refusal());
    let dropped = |_| Failure { code: "orchestration_error", message: format!("The link to {machine} dropped.") };
    let mut far = remote::reach(&caller.daemon.machines, machine).await.map_err(unreached)?;
    let Workspace { agents, choosing, accounts, .. } = far.workspace().await.map_err(dropped)?;
    let mut said = Vec::new();
    for agent in agents {
        if !choosing.contains(&agent) {
            said.push(json!({"agent": agent, "note": ON_ITS_DEFAULT}));
            continue;
        }
        let mut listed = json!({"agent": agent, "runtimeModes": modes, "interactionModes": ["default", "plan"]});
        let models = far.models(&agent).await.map_err(dropped)?;
        said_of(&mut listed, models.as_ref(), caller, &accounts, &agent);
        said.push(listed);
    }
    Ok(said)
}

/// Adds to what is said of an agent the models it lists, each with the options a child may be given, or that none are
/// listed.
fn said_of(said: &mut Value, list: Option<&ModelList>, caller: &Caller, accounts: &[Account], agent: &str) {
    name_account(said, accounts, agent);
    let Some(list @ ModelList::Listed { models, .. }) = list else {
        said["note"] = json!(UNLISTED);
        return;
    };
    let held = held_speed(&caller.daemon, accounts, agent).map(|(speed, _)| speed);
    let models = models.iter().map(|model| {
        let mut said = json!({"id": model.id, "name": model.name});
        let options = list.options_of(Some(&model.id)).iter().filter(|option| Some(&option.id) != held.as_ref());
        let options: Vec<Value> = options.map(option).collect();
        if !options.is_empty() {
            said["options"] = options.into();
        }
        said
    });
    said["models"] = models.collect();
}

// An isolated agent id identifies one installation, and a connection's one connection. The name is the user's label,
// not a provider identity.
fn name_account(said: &mut Value, accounts: &[Account], agent: &str) {
    if let Some(account) = accounts.iter().find(|a| a.id == agent && (a.isolated || a.through.is_some())) {
        said["accountName"] = json!(account.name);
        said["provider"] = json!(account.provider);
    }
}

/// By ids alone, which are all a call names them by.
fn option(option: &ModelOption) -> Value {
    let values: Vec<&str> = option.values.iter().map(|value| value.id.as_str()).collect();
    let default = option.values.iter().find(|value| value.default).map(|value| &value.id);
    json!({"id": option.id, "values": values, "default": default})
}
