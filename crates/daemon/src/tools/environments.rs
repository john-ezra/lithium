//! `environment_links`: the machines this one pairs with, which an agent can delegate a task to, and whether each
//! answers now, as T3 Code's `t3_environment_links` lists its linked environments.

use super::Caller;
use super::mcp::{Access, Calling, Failure, Tool};
use crate::delegation::remote;
use crate::machines::Answered;
use lithium_protocol::machines::{MachinesAnswer, MachinesRequest};
use serde_json::{Map, Value, json};
use tokio::task::JoinSet;

pub(super) const TOOL: Tool = Tool {
    name: "environment_links",
    title: "List linked environments",
    description: "Lists the user's other machines this one is paired with, and whether each answers now. Pass one's \
                  `environmentId` to `delegate_task` as `target.environmentId`, to `orchestrator_capabilities` for \
                  what a task can run on there, and to `thread_read` to read a thread there.",
    input: || json!({"type": "object", "properties": {}, "additionalProperties": false}),
    access: Access::Reads,
    open_world: false,
    call,
};

/// What to do when the machine the user means is not listed.
const NOT_LISTED: &str = "Not listed: not paired yet. The user pairs a machine with `lithium pair`.";

fn call(caller: Caller, _arguments: Map<String, Value>) -> Calling {
    Box::pin(async move {
        let machines = caller.daemon.machines.clone();
        let reaches = match machines.answer(MachinesRequest::List).await {
            Answered::Said(MachinesAnswer::Machines { machines, .. }) => {
                machines.into_iter().filter_map(|machine| machine.reaches).collect()
            }
            Answered::Said(MachinesAnswer::Refused { reason }) => {
                return Err(Failure { code: "orchestration_error", message: reason });
            }
            _ => Vec::new(),
        };
        // Each asked at once, so that a machine away holds up no other.
        let mut asking = JoinSet::new();
        for (at, reach) in reaches.into_iter().enumerate() {
            let machines = machines.clone();
            asking.spawn(async move {
                let reached = remote::reach(&machines, &reach.name).await.err().map(|unreached| unreached.reason);
                (at, reach.name, reached)
            });
        }
        let mut links: Vec<(usize, Value)> = Vec::new();
        while let Some(Ok((at, name, unreached))) = asking.join_next().await {
            let status = if unreached.is_none() { "reachable" } else { "unreachable" };
            // Pairing grants one level, full control, which delegating needs.
            let link = json!({
                "environmentId": name,
                "label": name,
                "status": status,
                "access": "full-access",
                "lastError": unreached,
            });
            links.push((at, link));
        }
        links.sort_by_key(|(at, _)| *at);
        Ok(json!({"links": links.into_iter().map(|(_, link)| link).collect::<Vec<_>>(), "notListed": NOT_LISTED}))
    })
}
