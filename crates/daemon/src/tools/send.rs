use super::Caller;
use super::arguments::{one_of, text};
use super::delegate::NEXT;
use super::mcp::{Access, CallFuture, Failure, Tool};
use super::queue::open_requests;
use super::target::{Sending, Target};
use lithium_protocol::ThreadId;
use serde_json::{Map, Value, json};

/// In characters.
const MESSAGE_LIMIT: usize = 120_000;

/// T3 Code's `steer` is left out: it differs from `auto` only for a provider that cannot steer a running turn.
const MODES: [&str; 3] = ["auto", "queue", "restart"];

pub(super) const TOOL: Tool = Tool {
    name: "thread_send",
    title: "Send a message to a thread",
    description: "Sends `message` to a thread, of this machine or of the one `environmentId` names. `mode` 'auto', the \
                  default: an idle thread starts on it, and a running turn is steered, reading it between tool calls, \
                  or it is queued where the turn cannot take it. 'queue': it waits for a turn of its own. 'restart': \
                  the running turn is interrupted and this answered next. `delivery` says which happened; a steered \
                  message its turn ends before reading is answered next. A thread in a broader mode than this one is \
                  refused, and so is steering a turn that waits on a question. A message to a child thread this \
                  thread delegated to, once its task has ended, starts a new task and returns its `taskId`: this \
                  thread is woken with its result as for any delegated task.",
    input: || {
        json!({
            "type": "object",
            "properties": {
                "threadId": {"type": "integer", "minimum": 0,
                    "description": "The thread, as `childThreadId` names a delegated task's."},
                "environmentId": {"type": "string", "description": "A machine `environment_links` lists, whose \
                    thread this is, as `remoteChild` names a task delegated there."},
                "message": {"type": "string", "minLength": 1, "maxLength": MESSAGE_LIMIT},
                "mode": {"type": "string", "enum": MODES},
            },
            "required": ["threadId", "message"],
            "additionalProperties": false,
        })
    },
    access: Access::Acts,
    open_world: false,
    call: send,
};

fn send(caller: Caller, arguments: Map<String, Value>) -> CallFuture {
    Box::pin(async move {
        let invalid = |message: &str| Failure { code: "invalid_request", message: message.to_owned() };
        let id = arguments.get("threadId").and_then(Value::as_u64).map(ThreadId);
        let id = id.ok_or_else(|| invalid("`threadId` must be the number of a thread."))?;
        let message = match arguments.get("message") {
            Some(Value::String(message)) if !message.trim().is_empty() && message.chars().count() <= MESSAGE_LIMIT => {
                message.clone()
            }
            _ => return Err(invalid("`message` must be a string of at most 120000 characters, not empty.")),
        };
        let mode = one_of(&arguments, "mode", &MODES)?.unwrap_or("auto");
        let machine = text(&arguments, "environmentId", usize::MAX)?;
        let target = caller.acting_at(id, machine.as_deref()).await?;
        // The turn its agent has taken up, which alone can be steered.
        let steer = target.glance(|thread| thread.running_turn)?.filter(|_| mode == "auto");
        if steer.is_some() {
            let asking = target.read(open_requests)?;
            if !asking.is_empty() {
                return Err(Failure { code: "thread_not_sendable", message: blocked(&target, &asking) });
            }
        }
        let how = match (mode, steer) {
            ("restart", _) => Sending::Restart,
            (_, Some(turn)) => Sending::Steer(turn),
            _ => Sending::Queue,
        };
        let mut said = json!({"threadId": id.0});
        target.tell(&mut said);
        let sent = target.send(&caller, message, how).await?;
        said["taskId"] = json!(sent.task);
        said["delivery"] = json!(sent.delivery);
        said["runId"] = json!(sent.run.0);
        if sent.task.is_some() {
            said["next"] = json!(NEXT);
        }
        Ok(said)
    })
}

/// An agent's program reads nothing sent into its turn until its question is answered, so the sender is told how to
/// answer instead, as T3 Code tells it.
fn blocked(target: &Target, asking: &[u64]) -> String {
    let requests: Vec<String> = asking.iter().map(u64::to_string).collect();
    format!(
        "Nothing was sent: {} waits on a question, and its agent reads no message until that is answered. Read the \
         question with pending_request, action read, {}, requestId {}. Answer it with action respond only where the \
         answer follows from what the user asked for; otherwise ask the user. Do not guess.",
        target.named(),
        target.arguments(),
        requests.join(" or "),
    )
}
