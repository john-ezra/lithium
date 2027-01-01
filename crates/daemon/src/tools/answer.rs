//! How an agent a workflow started hands in the answer its step asked for.

use super::Caller;
use super::arguments::{invalid, object};
use super::mcp::{Access, CallFuture, Tool};
use serde_json::{Map, Value, json};

/// It counts as reading, so that no mode has the user asked before it, planning included: all it changes is what the
/// workflow is told.
pub(super) const TOOL: Tool = Tool {
    name: "submit_answer",
    title: "Hand in the answer a workflow asked for",
    description: "Hands in your answer to the workflow that gave you this task. Call it only where the task asks you \
                  to, as the last thing you do. `answer` has the shape the task shows. One in another shape is refused \
                  with what is wrong: correct it and call this again.",
    input: || {
        json!({
            "type": "object",
            "properties": {
                "answer": {"type": "object", "additionalProperties": true,
                    "description": "The fields of the shape the task shows, every one and no other."},
            },
            "required": ["answer"],
            "additionalProperties": false,
        })
    },
    access: Access::Reads,
    open_world: false,
    call: submit,
};

fn submit(caller: Caller, arguments: Map<String, Value>) -> CallFuture {
    Box::pin(async move {
        if !arguments.contains_key("answer") {
            return Err(invalid("The fields of the answer go inside `answer`, which is missing.".to_owned()));
        }
        let answer = object(&arguments, "answer")?;
        let workflows = caller.daemon.workflows();
        workflows.hand_in(&caller.daemon, caller.thread, answer).await.map_err(invalid)?;
        Ok(json!({"accepted": true}))
    })
}
