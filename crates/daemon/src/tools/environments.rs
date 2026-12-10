use super::Caller;
use super::mcp::{Access, CallFuture, Failure, Tool};
use crate::delegation::remote;
use lithium_protocol::machines::MachineKind;
use serde_json::{Map, Value, json};
use tokio::task::JoinSet;

pub(super) const TOOL: Tool = Tool {
    name: "environment_links",
    title: "List linked environments",
    description: "Lists the user's other machines that agents here may work on, and whether each answers now. Pass one's \
                  `environmentId` to `delegate_task` as `target.environmentId`, to `orchestrator_capabilities` for \
                  what a task can run on there, and to `thread_read` to read a thread there.",
    input: || json!({"type": "object", "properties": {}, "additionalProperties": false}),
    access: Access::Reads,
    open_world: false,
    call,
};

const NOT_LISTED: &str = "Not listed: a machine not linked for agents here yet, or a controller, which takes no work \
                          from another machine. The user adds a machine to the group with `lithium pair`, and turns on \
                          its agent link under Agent links on the machines page; a worker is listed without one.";

fn call(caller: Caller, _arguments: Map<String, Value>) -> CallFuture {
    Box::pin(async move {
        let machines = caller.daemon.machines.clone();
        let reaches: Vec<_> = match machines.members() {
            Ok(members) => members.into_iter().filter(|member| member.agent_link).collect(),
            Err(reason) => return Err(Failure { code: "orchestration_error", message: reason }),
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
        let not_listed = match machines.reachability().0.kind {
            MachineKind::Worker => remote::FROM_WORKER,
            MachineKind::Controller | MachineKind::Both => NOT_LISTED,
        };
        Ok(json!({"links": links.into_iter().map(|(_, link)| link).collect::<Vec<_>>(), "notListed": not_listed}))
    })
}
