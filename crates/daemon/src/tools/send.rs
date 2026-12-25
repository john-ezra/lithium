use super::Caller;
use super::arguments::one_of;
use super::delegate::NEXT;
use super::mcp::{Access, CallFuture, Failure, Tool};
use super::queue::open_requests;
use crate::delegation;
use crate::thread::{Joined, SentMessage};
use lithium_protocol::{SendId, ThreadId};
use serde_json::{Map, Value, json};

/// In characters.
const MESSAGE_LIMIT: usize = 120_000;

/// T3 Code's `steer` is left out: it differs from `auto` only for a provider that cannot steer a running turn.
const MODES: [&str; 3] = ["auto", "queue", "restart"];

pub(super) const TOOL: Tool = Tool {
    name: "thread_send",
    title: "Send a message to a thread",
    description: "Sends `message` to a thread. `mode` 'auto', the default: an idle thread starts on it, and a running \
                  turn is steered, reading it between tool calls, or it is queued where the turn cannot take it. \
                  'queue': it waits for a turn of its own. 'restart': the running turn is interrupted and this \
                  answered next. `delivery` says which happened; a steered message its turn ends before reading is \
                  answered next. A thread in a broader mode than this one is refused, and so is steering a turn that \
                  waits on a question. A message to a child thread this thread delegated to, once its task has \
                  ended, starts a new task and returns its `taskId`: this thread is woken with its result as for any \
                  delegated task.",
    input: || {
        json!({
            "type": "object",
            "properties": {
                "threadId": {"type": "integer", "minimum": 0,
                    "description": "The thread, as `childThreadId` names a delegated task's."},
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
        let thread = caller.acting_on(id)?;
        let gone = || Failure { code: "thread_not_found", message: format!("Thread {} is no longer available.", id.0) };
        // The turn its agent has taken up, which alone can be steered.
        let running = thread.glance(|thread| thread.running_turn).ok_or_else(gone)?;
        let steer = running.filter(|_| mode == "auto");
        if steer.is_some() {
            let asking = thread.read(open_requests).ok_or_else(gone)?;
            if !asking.is_empty() {
                return Err(Failure { code: "thread_not_sendable", message: blocked(id, &asking) });
            }
        }
        if mode == "restart" && !thread.turn_running() {
            let message = format!("Nothing was sent: thread {} runs no turn to restart. Send it without `mode`.", id.0);
            return Err(Failure { code: "orchestration_error", message });
        }
        let not_kept = |why: String| Failure {
            code: "internal_error",
            message: format!("Lithium could not keep the message: {why}"),
        };
        let send_id = SendId::new().map_err(|error| not_kept(error.to_string()))?;
        let sent = SentMessage {
            text: message,
            send_id,
            agent: None,
            selection: None,
            steer,
            attachments: Vec::new(),
            unattended: true,
        };
        // A message new to the thread is refused only by one deleted meanwhile, or as the daemon stops.
        let taken = delegation::send(&caller.daemon, &thread, sent, Some(caller.thread)).map_err(not_kept)?;
        let taken = taken.ok_or_else(gone)?;
        let delivery = match taken.joined {
            Joined::Steered => "steered",
            Joined::Started => "started",
            Joined::Queued if mode == "restart" && thread.restart_with(taken.message) => "restarted",
            Joined::Queued => "queued",
        };
        // A run is named by the item that opened it, which for a steered message is the turn it joined.
        let run = steer.filter(|_| taken.joined == Joined::Steered).unwrap_or(taken.message);
        let mut said = json!({"threadId": id.0, "taskId": taken.task, "delivery": delivery, "runId": run.0});
        if taken.task.is_some() {
            said["next"] = json!(NEXT);
        }
        Ok(said)
    })
}

/// An agent's program reads nothing sent into its turn until its question is answered, so the sender is told how to
/// answer instead, as T3 Code tells it.
fn blocked(thread: ThreadId, asking: &[u64]) -> String {
    let requests: Vec<String> = asking.iter().map(u64::to_string).collect();
    format!(
        "Nothing was sent: thread {} waits on a question, and its agent reads no message until that is answered. Read \
         the question with pending_request, action read, threadId {}, requestId {}. Answer it with action respond \
         only where the answer follows from what the user asked for; otherwise ask the user. Do not guess.",
        thread.0,
        thread.0,
        requests.join(" or "),
    )
}
