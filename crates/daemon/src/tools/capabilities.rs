//! `orchestrator_capabilities`: what the calling thread runs on, and what a task it delegated could run on.

use super::Caller;
use super::mcp::{Calling, Failure, NOT_ACTIVE, Tool};
use serde_json::{Map, Value, json};

pub(super) const TOOL: Tool = Tool {
    name: "orchestrator_capabilities",
    title: "What this thread can delegate to",
    description: "Says which agent this thread runs on, with its model and permission mode, and lists every agent a \
                  delegated task could run on, with the models and modes Null Code can start a task there on. Takes \
                  no arguments.",
    input: || json!({"type": "object", "properties": {}, "additionalProperties": false}),
    read_only: true,
    call,
};

/// What a task delegated to an agent starts on, where the daemon holds no list of the agent's choices.
const ON_ITS_DEFAULT: &str = "Null Code holds no list of this agent's models or modes, so a child there starts on the \
                              agent's own default model and mode.";

fn call(caller: Caller, _arguments: Map<String, Value>) -> Calling {
    Box::pin(async move {
        let Some(thread) = caller.daemon.thread(caller.thread) else {
            return Err(Failure { code: NOT_ACTIVE, message: "The thread this call comes from is gone.".to_owned() });
        };
        let (agent, settings) = thread.runs_on();
        let agents: Vec<Value> =
            caller.daemon.agents().into_iter().map(|agent| json!({"agent": agent, "note": ON_ITS_DEFAULT})).collect();
        Ok(json!({
            "caller": {"agent": agent, "model": settings.model, "mode": settings.mode},
            "agents": agents,
        }))
    })
}
