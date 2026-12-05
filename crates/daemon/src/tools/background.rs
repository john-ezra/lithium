use super::Caller;
use super::arguments::invalid;
use super::mcp::{Access, CallFuture, Failure, Tool};
use serde_json::{Map, Value, json};

const MOST: usize = 20;

/// It only reads as far as a program is told, so that it is answered whether or not the daemon has yet opened the turn
/// the agent calls it in, as it has not of a turn the agent began by itself.
pub(super) const TOOL: Tool = Tool {
    name: "background_wait",
    title: "Wait for background commands",
    description: "Keeps this thread at work while a background command it started runs, until its end has woken \
                  you: pass its id in `taskIds` once it has started, before you end your turn. Not for a subagent, \
                  a delegated task, a pull request, or a server you leave running. `waiting: false` clears the mark.",
    input: || {
        json!({
            "type": "object",
            "properties": {
                "taskIds": {"type": "array", "items": {"type": "string", "minLength": 1},
                    "minItems": 1, "maxItems": MOST},
                "waiting": {"type": "boolean"},
            },
            "required": ["taskIds"],
            "additionalProperties": false,
        })
    },
    access: Access::Reads,
    open_world: false,
    call: wait,
};

fn wait(caller: Caller, arguments: Map<String, Value>) -> CallFuture {
    Box::pin(async move {
        let ids: Option<Vec<String>> = arguments.get("taskIds").and_then(Value::as_array).and_then(|ids| {
            ids.iter().map(|id| Some(id.as_str()?.trim().to_owned()).filter(|id| !id.is_empty())).collect()
        });
        let ids = ids.filter(|ids| (1..=MOST).contains(&ids.len()));
        let ids = ids.ok_or_else(|| invalid(format!("`taskIds` must be a list of 1 to {MOST} ids, none empty.")))?;
        let waiting = match arguments.get("waiting") {
            None | Some(Value::Null) => true,
            Some(Value::Bool(waiting)) => *waiting,
            Some(_) => return Err(invalid("`waiting` must be true or false.".to_owned())),
        };
        let matched = caller.thread(caller.thread)?.commands().wait_for(&ids, waiting);
        if waiting && matched.is_empty() {
            let message = "This thread runs no background command by any of those ids that it would be woken for. \
                           The id is the one the command's start gave, and a command that has ended has none.";
            return Err(Failure { code: "task_not_found", message: message.to_owned() });
        }
        let unmatched: Vec<&String> = ids.iter().filter(|id| !matched.contains(id)).collect();
        Ok(json!({"matched": matched, "unmatched": unmatched}))
    })
}
