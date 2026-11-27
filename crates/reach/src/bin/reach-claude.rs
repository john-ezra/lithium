//! `reach-claude` stands in for `claude`, Claude Code's own program, in the check's conversation with Claude, so that
//! the adapter and the Agent SDK it hosts run as they do for the user, with no login and no network. It speaks as
//! much of Claude Code's protocol, lines of JSON on its standard input and output, as the SDK needs for each kind of
//! turn the daemon follows, by what the message says, as [`nullcode_reach::stand_in`] lists: a turn that calls a tool
//! once the user allows it, or reports that the user refused it; one that runs until the user interrupts it; and one
//! that replies, in a new session or, started with `--resume`, in the one it resumes. Each turn begins with the
//! `init` that begins a turn and names the message it takes up, and ends with the result that names the message it
//! answers, and the `init` says the model and the permission mode the turn runs on. It answers the SDK's `initialize`
//! with the models it lists, and with an account it is signed in to, marked with [`MARK`], beside one of them too; it
//! takes a model or a mode it is started on, or set to between turns, as Claude Code does, but for its own model, the
//! first it lists, which it refuses to be set to in words that name the account; and it ends when its input does. Anything else the SDK sends, or anything it sends in another shape than Claude Code takes, ends it failing,
//! so that the turn, and the check, fail.

use std::process::ExitCode;

#[cfg(target_os = "linux")]
fn main() -> ExitCode {
    let mut arguments = std::env::args().skip(1);
    let (mut resumed, mut model, mut mode) = (false, MODELS[0].0.to_owned(), "default".to_owned());
    while let Some(argument) = arguments.next() {
        let mut value = |name: &str| match argument.strip_prefix(&format!("{name}=")) {
            Some(value) => Some(value.to_owned()),
            None if argument == name => arguments.next(),
            None => None,
        };
        if let Some(chosen) = value("--model") {
            model = chosen;
        } else if let Some(chosen) = value("--permission-mode") {
            mode = chosen;
        } else if let Some(session) = value("--resume") {
            if session != nullcode_reach::stand_in::SESSION {
                eprintln!("reach-claude: asked to resume a session that is not the stand-in's");
                return ExitCode::FAILURE;
            }
            resumed = true;
        }
    }
    let input = std::io::stdin().lines();
    match (StandIn { input, output: std::io::stdout(), resumed, model, mode, made: 0 }).run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("reach-claude: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn main() -> ExitCode {
    eprintln!("reach-claude: only Linux has an observer for this to be watched by");
    ExitCode::FAILURE
}

#[cfg(target_os = "linux")]
use {
    nullcode_reach::stand_in::{
        CALL_A_TOOL, MARK, MODELS, RAN, REFUSED, REPLY, RESUMED, SESSION, STOPPED, WAIT, WAITING,
    },
    serde_json::{Value, json},
};

#[cfg(target_os = "linux")]
struct StandIn {
    input: std::io::Lines<std::io::StdinLock<'static>>,
    output: std::io::Stdout,
    /// Whether it was started to resume its session.
    resumed: bool,
    /// The model it runs on, as the SDK sets it, and the permission mode.
    model: String,
    mode: String,
    /// How many ids of its own it has made, for messages, tool calls, and requests.
    made: u32,
}

#[cfg(target_os = "linux")]
impl StandIn {
    fn run(&mut self) -> Result<(), String> {
        while let Some(message) = self.next()? {
            match message["type"].as_str() {
                // An interrupt that comes once a turn has ended has nothing left to stop.
                Some("control_request") if subtype_of(&message) == Some("interrupt") => self.done(&message)?,
                Some("control_request") => self.between(&message)?,
                Some("user") => self.turn(&message)?,
                _ => return Err(unknown("between turns", &message)),
            }
        }
        Ok(())
    }

    /// The next line the SDK sends, or `None` once its input ends.
    fn next(&mut self) -> Result<Option<Value>, String> {
        match self.input.next() {
            None => Ok(None),
            Some(Ok(line)) => {
                serde_json::from_str(&line).map(Some).map_err(|_| "the SDK sent a line that is not JSON".into())
            }
            Some(Err(error)) => Err(format!("cannot read what the SDK sends: {error}")),
        }
    }

    fn write(&mut self, message: Value) -> Result<(), String> {
        use std::io::Write;
        let mut output = self.output.lock();
        writeln!(output, "{message}").and_then(|()| output.flush()).map_err(|error| format!("cannot write: {error}"))
    }

    fn id(&mut self, of: &str) -> String {
        self.made += 1;
        format!("{of}_{}", self.made)
    }

    /// Answers the SDK's `request` as done.
    fn done(&mut self, request: &Value) -> Result<(), String> {
        self.answer(request, json!({}))
    }

    /// Answers the SDK's `request` with `response`.
    fn answer(&mut self, request: &Value, response: Value) -> Result<(), String> {
        self.write(json!({
            "type": "control_response",
            "response": {"subtype": "success", "request_id": request["request_id"], "response": response},
        }))
    }

    /// Answers the SDK's `initialize`, the one request it makes of its own accord, with the models it lists and the
    /// account it is signed in to.
    fn initialized(&mut self, request: &Value) -> Result<(), String> {
        match subtype_of(request) {
            Some("initialize") => {
                let account = json!({"email": format!("{MARK}@example.com"), "organization": MARK});
                let models = MODELS.iter().enumerate().map(|(at, (value, name, description, said))| {
                    let mut model = json!({"value": value, "displayName": name, "description": description,
                        "resolvedModel": said});
                    if at == 1 {
                        model["account"] = account.clone();
                    }
                    model
                });
                let models: Vec<Value> = models.collect();
                self.answer(request, json!({"models": models, "account": account}))
            }
            _ => Err(unknown("as a request", request)),
        }
    }

    /// Answers a request the SDK makes between turns: its `initialize`, or the user's change of the model or the
    /// permission mode, which the stand-in takes for the turns after it, or refuses, for its own model, as an error of
    /// Claude Code's may, in words that name the account.
    fn between(&mut self, request: &Value) -> Result<(), String> {
        let asked = &request["request"];
        match (subtype_of(request), asked["model"].as_str(), asked["mode"].as_str()) {
            (Some("set_model"), Some(model), _) if model == MODELS[0].0 => self.write(json!({
                "type": "control_response",
                "response": {"subtype": "error", "request_id": request["request_id"],
                    "error": format!("{model} is not available to {MARK} ({MARK}@example.com)")},
            })),
            (Some("set_model"), Some(model), _) if MODELS.iter().any(|(value, ..)| *value == model) => {
                self.model = model.to_owned();
                self.done(request)
            }
            (Some("set_permission_mode"), _, Some(mode)) if mode != "bypassPermissions" => {
                self.mode = mode.to_owned();
                self.answer(request, json!({"mode": mode}))
            }
            _ => self.initialized(request),
        }
    }

    /// The turn that answers the user's `message`.
    fn turn(&mut self, message: &Value) -> Result<(), String> {
        let (text, answered) = user_message(message)?;
        // The version the SDK at its locked version bundles, which names the message a turn takes up in its `init`,
        // as the daemon requires to open the message's turn, and the message it answers in its result.
        let model = MODELS.iter().find(|(value, ..)| *value == self.model).map_or(self.model.as_str(), |model| model.3);
        self.write(json!({
            "type": "system",
            "subtype": "init",
            "claude_code_version": "2.1.332",
            "session_id": SESSION,
            "model": model,
            "permissionMode": self.mode,
            "user_message_uuids": [answered],
        }))?;
        match text.as_str() {
            CALL_A_TOOL => self.call_a_tool(answered),
            WAIT => self.wait(answered),
            _ => {
                let reply = if self.resumed { RESUMED } else { REPLY };
                self.reply(reply, answered)
            }
        }
    }

    /// Calls a tool, asks the user's permission for it, and replies as the answer says.
    fn call_a_tool(&mut self, answered: &Value) -> Result<(), String> {
        let (call, message, request) = (self.id("toolu"), self.id("message"), self.id("request"));
        let input = json!({"command": "true"});
        self.write(json!({
            "type": "assistant",
            "message": {"id": message, "role": "assistant", "content": [
                {"type": "tool_use", "id": call, "name": "Bash", "input": input},
            ]},
            "parent_tool_use_id": null,
            "session_id": SESSION,
        }))?;
        self.write(json!({
            "type": "control_request",
            "request_id": request,
            "request": {"subtype": "can_use_tool", "tool_name": "Bash", "input": input, "tool_use_id": call},
        }))?;
        let answer = loop {
            let Some(line) = self.next()? else { return Ok(()) };
            match line["type"].as_str() {
                Some("control_response") if line["response"]["request_id"] == request.as_str() => break line,
                Some("control_request") => self.initialized(&line)?,
                _ => return Err(unknown("while it waited for permission", &line)),
            }
        };
        let said = decision(&answer["response"], &call)?;
        let allowed = said.is_none();
        let said = said.map_or_else(|| json!("ran"), Value::String);
        self.write(json!({
            "type": "user",
            "message": {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": call, "is_error": !allowed, "content": said},
            ]},
            "parent_tool_use_id": null,
            "session_id": SESSION,
        }))?;
        self.reply(if allowed { RAN } else { REFUSED }, answered)
    }

    /// Begins a reply, then runs until the SDK asks it to stop, says [`STOPPED`], so that the thread shows the
    /// request reached it, and ends the turn as Claude Code ends one the user interrupted.
    fn wait(&mut self, answered: &Value) -> Result<(), String> {
        self.say(WAITING)?;
        loop {
            let Some(line) = self.next()? else { return Ok(()) };
            match line["type"].as_str() {
                Some("control_request") if subtype_of(&line) == Some("interrupt") => break self.done(&line)?,
                Some("control_request") => self.initialized(&line)?,
                _ => return Err(unknown("while it waited to be interrupted", &line)),
            }
        }
        self.say(STOPPED)?;
        self.write(json!({
            "type": "user",
            "message": {"role": "user", "content": [{"type": "text", "text": "[Request interrupted by user]"}]},
            "parent_tool_use_id": null,
            "session_id": SESSION,
        }))?;
        self.write(json!({
            "type": "result",
            "subtype": "error_during_execution",
            "is_error": true,
            "errors": [],
            "session_id": SESSION,
            "user_message_uuid": answered,
        }))
    }

    /// Replies `text` and ends the turn.
    fn reply(&mut self, text: &str, answered: &Value) -> Result<(), String> {
        self.say(text)?;
        self.write(json!({
            "type": "result",
            "subtype": "success",
            "is_error": false,
            "result": text,
            "session_id": SESSION,
            "user_message_uuid": answered,
        }))
    }

    fn say(&mut self, text: &str) -> Result<(), String> {
        let message = self.id("message");
        self.write(json!({
            "type": "assistant",
            "message": {"id": message, "role": "assistant", "content": [{"type": "text", "text": text}]},
            "parent_tool_use_id": null,
            "session_id": SESSION,
        }))
    }
}

/// The subtype of the SDK's control request `request`.
#[cfg(target_os = "linux")]
fn subtype_of(request: &Value) -> Option<&str> {
    request["request"]["subtype"].as_str()
}

/// Why the stand-in cannot take `message`, sent `when`, naming it by its type and subtype alone.
#[cfg(target_os = "linux")]
fn unknown(when: &str, message: &Value) -> String {
    let subtype = subtype_of(message).or(message["subtype"].as_str()).unwrap_or("none");
    format!(
        "the SDK sent {when} a message the stand-in does not take, of type {} and subtype {subtype}",
        message["type"]
    )
}

/// The text of the user's `message`, one string or blocks of text, and the identifier the turn that answers it names,
/// as the daemon sends them.
#[cfg(target_os = "linux")]
fn user_message(message: &Value) -> Result<(String, &Value), String> {
    let malformed = || "the SDK sent a user message of another shape than the daemon sends".to_owned();
    let (said, answered) = (&message["message"], &message["uuid"]);
    if said["role"] != "user" || !message["parent_tool_use_id"].is_null() || !answered.is_string() {
        return Err(malformed());
    }
    let text = match &said["content"] {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .map(|block| (block["type"] == "text").then(|| block["text"].as_str()).flatten())
            .collect::<Option<String>>()
            .ok_or_else(malformed)?,
        _ => return Err(malformed()),
    };
    Ok((text, answered))
}

/// What the user's answer to the request for permission to make the call `call`, in the SDK's `response`, says: `None`
/// if it allows the call, or else the message it denies it with. Only the two answers Claude Code takes, each in the
/// shape the SDK gives it, are answers.
#[cfg(target_os = "linux")]
fn decision(response: &Value, call: &str) -> Result<Option<String>, String> {
    let malformed = |what: &str| format!("the SDK answered the request for permission with {what}");
    if response["subtype"] != "success" {
        return Err(malformed("a failure"));
    }
    let answer = response["response"].as_object().ok_or_else(|| malformed("no answer"))?;
    let (behavior, fields): (_, &[&str]) = match answer.get("behavior").and_then(Value::as_str) {
        Some("allow") => ("allow", &["updatedInput", "updatedPermissions"]),
        Some("deny") => ("deny", &["message", "interrupt"]),
        _ => return Err(malformed("a behavior that is neither allow nor deny")),
    };
    let known = ["behavior", "toolUseID", "decisionClassification"];
    if let Some(field) =
        answer.keys().find(|field| !known.contains(&field.as_str()) && !fields.contains(&field.as_str()))
    {
        return Err(malformed(&format!("a field of no {behavior}, {field}")));
    }
    let shaped = |field: &str, shape: fn(&Value) -> bool| answer.get(field).is_none_or(shape);
    let classified = |value: &Value| {
        value.as_str().is_some_and(|value| ["user_temporary", "user_permanent", "user_reject"].contains(&value))
    };
    if !shaped("toolUseID", |value| value.is_string()) || answer.get("toolUseID").is_some_and(|id| id != call) {
        return Err(malformed("the id of another call"));
    }
    if !shaped("decisionClassification", classified)
        || !shaped("updatedInput", Value::is_object)
        || !shaped("updatedPermissions", Value::is_array)
        || !shaped("interrupt", Value::is_boolean)
    {
        return Err(malformed(&format!("a {behavior} of another shape")));
    }
    match (behavior, answer.get("message").and_then(Value::as_str)) {
        ("allow", _) => Ok(None),
        (_, Some(message)) => Ok(Some(message.to_owned())),
        _ => Err(malformed("a deny with no message")),
    }
}
