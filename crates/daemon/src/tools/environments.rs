use super::Caller;
use super::arguments::{flag, invalid, text};
use super::mcp::{Access, CallFuture, Failure, Tool};
use crate::delegation::remote::{self, Checkout};
use crate::setup::AskedBy;
use lithium_protocol::machines::agents_may_work;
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

pub(super) const CHECKOUT: Tool = Tool {
    name: "project_checkout",
    title: "Find or add a checkout on another machine",
    description: "Lists this project's checkouts on a linked machine. With a folder, clones its Git remote or uses \
                  a matching checkout. Choose copy to send current files or register to link an existing folder. \
                  Requires full access outside plan mode. Use project_environment separately for private files. \
                  Pass a returned projectId to delegate_task as target.projectId on that machine.",
    input: || {
        json!({
            "type": "object",
            "properties": {
                "environmentId": {"type": "string", "description": "A machine environment_links lists."},
                "folder": {"type": "string", "description": "An absolute path or ~/path on that machine. Omit to list."},
                "copy": {"type":"boolean", "description":"Send the registered project folder's current files and local edits to a new or empty folder. Includes history of checked-out commits where Git is available, except for shallow clones. Skips selected private files and setup. Cannot combine with register."},
                "register": {"type":"boolean", "description":"Link an existing copy of this project without a Git remote check or clone."},
            },
            "required": ["environmentId"],
            "additionalProperties": false,
        })
    },
    access: Access::Acts,
    open_world: true,
    call: checkout,
};

fn checkout(caller: Caller, arguments: Map<String, Value>) -> CallFuture {
    Box::pin(async move {
        if !AskedBy::agent(&caller.held()?).runs_setup() {
            return Err(Failure {
                code: "capability_denied",
                message: "Project checkout requires full access outside plan mode.".into(),
            });
        }
        let machine = text(&arguments, "environmentId", usize::MAX)?
            .ok_or_else(|| invalid("Choose an environmentId from environment_links.".into()))?;
        let folder = text(&arguments, "folder", usize::MAX)?;
        let parent = caller.thread(caller.thread)?;
        let checkout = match (folder, flag(&arguments, "register")?, flag(&arguments, "copy")?) {
            (_, true, true) => return Err(invalid("Choose either register or copy.".into())),
            (None, false, false) => Checkout::List,
            (None, ..) => return Err(invalid("Choose a folder to register or copy the project.".into())),
            (Some(folder), false, false) => Checkout::Clone(folder),
            (Some(folder), true, false) => Checkout::Register(folder),
            (Some(folder), false, true) => Checkout::Copy(folder),
        };
        let found = remote::project_checkout(&caller.daemon, &parent, &machine, checkout).await?;
        let checkouts: Vec<_> =
            found.into_iter().map(|entry| json!({"projectId": entry.project.0, "folder": entry.folder})).collect();
        Ok(json!({"environmentId": machine, "checkouts": checkouts}))
    })
}

const NOT_LISTED: &str = "Not listed: a machine that takes no work from agents on other machines, and a machine that \
                          is not in this machine's group yet, which the user adds with `lithium pair`.";

fn call(caller: Caller, _arguments: Map<String, Value>) -> CallFuture {
    Box::pin(async move {
        let machines = caller.daemon.machines.clone();
        let own = machines.reachability().0.access;
        let reaches: Vec<_> = match machines.members() {
            Ok(members) => members.into_iter().filter(|member| agents_may_work(own, member.access).is_ok()).collect(),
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
        let not_listed = if own.has_full_access() { NOT_LISTED } else { remote::FROM_LIMITED };
        Ok(json!({"links": links.into_iter().map(|(_, link)| link).collect::<Vec<_>>(), "notListed": not_listed}))
    })
}
