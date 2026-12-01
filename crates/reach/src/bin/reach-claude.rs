//! `reach-claude` stands in for `claude`, Claude Code's own program, in the check's conversation with Claude, so that
//! the adapter and the Agent SDK it hosts run as they do for the user, with no login and no network. It speaks as
//! much of Claude Code's protocol, lines of JSON on its standard input and output, as the SDK needs for each kind of
//! turn the daemon follows, by what the message says, as [`lithium_reach::stand_in`] lists: a turn that calls a tool
//! once the user allows it, or reports that the user refused it; one that runs until the user interrupts it; and one
//! that replies, in a new session or, started with `--resume`, in the one it resumes; and one that calls the daemon's
//! own tools through the tool server the SDK names in `--mcp-config`, which it starts as it starts, and speaks the
//! Model Context Protocol to, as Claude Code does, only if `--allowedTools` allows that server's every tool: one to
//! name the agents it can delegate to, and one to delegate a task, whose result the daemon wakes it with. Each turn
//! begins with the `init` that begins a turn and names the message it takes up, and ends with the result that names the message it
//! answers. It answers the SDK's `initialize` as done, and ends when its input does. Anything else the SDK sends, or
//! anything it sends in another shape than Claude Code takes, ends it failing, so that the turn, and the check, fail.

use std::process::ExitCode;

#[cfg(target_os = "linux")]
fn main() -> ExitCode {
    let mut arguments = std::env::args().skip(1);
    let (mut resumed, mut servers, mut allowed) = (false, None, Vec::new());
    while let Some(argument) = arguments.next() {
        let mut value = |flag: &str| match argument.strip_prefix(flag).and_then(|rest| rest.strip_prefix('=')) {
            Some(value) => Some(value.to_owned()),
            None if argument == flag => arguments.next(),
            None => None,
        };
        if let Some(config) = value("--mcp-config") {
            servers = Some(config);
            continue;
        }
        if let Some(tools) = value("--allowedTools") {
            allowed.extend(tools.split(',').map(str::to_owned));
            continue;
        }
        let Some(session) = value("--resume") else { continue };
        let session = Some(session);
        if session.as_deref() != Some(lithium_reach::stand_in::SESSION) {
            eprintln!("reach-claude: asked to resume a session that is not the stand-in's");
            return ExitCode::FAILURE;
        }
        resumed = true;
    }
    let server = match servers.as_deref().map(Server::start).transpose() {
        Ok(server) => server,
        Err(error) => {
            eprintln!("reach-claude: {error}");
            return ExitCode::FAILURE;
        }
    };
    let input = std::io::stdin().lines();
    match (StandIn { input, output: std::io::stdout(), resumed, made: 0, server, allowed }).run() {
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
    lithium_reach::stand_in::{
        ASK_WHAT_TO_DELEGATE_TO, CALL_A_TOOL, CAN_DELEGATE_TO, DELEGATE, DELEGATED, RAN, REFUSED, REPLY, RESUMED,
        SESSION, STOPPED, TASK, TOLD, WAIT, WAITING,
    },
    serde_json::{Value, json},
    std::io::{BufRead, Write},
};

/// The daemon's tool server, as the SDK named it, and the tool of it the stand-in calls.
#[cfg(target_os = "linux")]
const SERVER: &str = "lithium";
#[cfg(target_os = "linux")]
const TOOL: &str = "orchestrator_capabilities";

/// The daemon's tool server, started as the SDK's `--mcp-config` says, with its session open.
#[cfg(target_os = "linux")]
struct Server {
    child: std::process::Child,
    input: Option<std::process::ChildStdin>,
    output: std::io::Lines<std::io::BufReader<std::process::ChildStdout>>,
    asked: u32,
}

#[cfg(target_os = "linux")]
impl Server {
    /// Starts the server [`SERVER`] that `config` names, opens its session, and checks it lists [`TOOL`].
    fn start(config: &str) -> Result<Self, String> {
        let config: Value = serde_json::from_str(config).map_err(|_| "the SDK's --mcp-config is not JSON")?;
        let named = &config["mcpServers"][SERVER];
        if named["type"] != "stdio" {
            return Err(format!("the SDK named no stdio server {SERVER}"));
        }
        let text = |value: &Value| value.as_str().map(str::to_owned).ok_or("the server's config holds a non-string");
        let mut command = std::process::Command::new(text(&named["command"])?);
        for argument in named["args"].as_array().into_iter().flatten() {
            command.arg(text(argument)?);
        }
        for (name, value) in named["env"].as_object().into_iter().flatten() {
            command.env(name, text(value)?);
        }
        command.stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped());
        let mut child = command.spawn().map_err(|error| format!("cannot start the tool server: {error}"))?;
        let (input, output) = (child.stdin.take(), child.stdout.take().expect("piped"));
        let mut server = Self { child, input, output: std::io::BufReader::new(output).lines(), asked: 0 };
        let params = json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": "reach-claude", "version": "1"},
        });
        server.ask("initialize", params)?;
        server.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))?;
        let listed = server.ask("tools/list", json!({}))?;
        if !listed["tools"].as_array().into_iter().flatten().any(|tool| tool["name"] == TOOL) {
            return Err(format!("the tool server lists no {TOOL}"));
        }
        Ok(server)
    }

    fn send(&mut self, message: &Value) -> Result<(), String> {
        let input = self.input.as_mut().expect("held until the stand-in ends");
        writeln!(input, "{message}").and_then(|()| input.flush()).map_err(|_| "the tool server stopped reading".into())
    }

    /// The result of the request `method` with `params`.
    fn ask(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.asked += 1;
        self.send(&json!({"jsonrpc": "2.0", "id": self.asked, "method": method, "params": params}))?;
        let line = match self.output.next() {
            Some(Ok(line)) => line,
            _ => return Err(format!("the tool server ended before it answered {method}")),
        };
        let mut answer: Value = serde_json::from_str(&line).map_err(|_| "the tool server wrote a line not JSON")?;
        if answer["id"] != self.asked || !answer["result"].is_object() {
            return Err(format!("the tool server did not answer {method} with a result"));
        }
        Ok(answer["result"].take())
    }

    /// Closes the server's input, as Claude Code's end does, and waits for it to end.
    fn end(mut self) -> Result<(), String> {
        drop(self.input.take());
        match self.child.wait() {
            Ok(status) if status.success() => Ok(()),
            _ => Err("the tool server failed as its input ended".into()),
        }
    }
}

#[cfg(target_os = "linux")]
struct StandIn {
    input: std::io::Lines<std::io::StdinLock<'static>>,
    output: std::io::Stdout,
    /// Whether it was started to resume its session.
    resumed: bool,
    /// How many ids of its own it has made, for messages, tool calls, and requests.
    made: u32,
    /// The daemon's tool server, if the SDK named one.
    server: Option<Server>,
    /// The tools the SDK allowed without asking.
    allowed: Vec<String>,
}

#[cfg(target_os = "linux")]
impl StandIn {
    fn run(&mut self) -> Result<(), String> {
        while let Some(message) = self.next()? {
            match message["type"].as_str() {
                // An interrupt that comes once a turn has ended has nothing left to stop.
                Some("control_request") if subtype_of(&message) == Some("interrupt") => self.done(&message)?,
                Some("control_request") => self.answered(&message)?,
                Some("user") => self.turn(&message)?,
                _ => return Err(unknown("between turns", &message)),
            }
        }
        self.server.take().map_or(Ok(()), Server::end)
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
        self.write(json!({
            "type": "control_response",
            "response": {"subtype": "success", "request_id": request["request_id"], "response": {}},
        }))
    }

    /// Answers the SDK's `initialize`, the one request it makes of its own accord, and its `get_usage`, which the
    /// daemon asks for as each turn ends, as done, which tells of no limits.
    fn answered(&mut self, request: &Value) -> Result<(), String> {
        match subtype_of(request) {
            Some("initialize" | "get_usage") => self.done(request),
            _ => Err(unknown("as a request", request)),
        }
    }

    /// The turn that answers the user's `message`.
    fn turn(&mut self, message: &Value) -> Result<(), String> {
        let (text, answered) = user_message(message)?;
        // The version the SDK at its locked version bundles, which names the message a turn takes up in its `init`,
        // as the daemon requires to open the message's turn, and the message it answers in its result.
        self.write(json!({
            "type": "system",
            "subtype": "init",
            "claude_code_version": "2.1.332",
            "session_id": SESSION,
            "user_message_uuids": [answered],
        }))?;
        match text.as_str() {
            CALL_A_TOOL => self.call_a_tool(answered),
            ASK_WHAT_TO_DELEGATE_TO => self.ask_what_to_delegate_to(answered),
            WAIT => self.wait(answered),
            DELEGATE => self.delegate(answered),
            woken if woken.contains(lithiumd::REPLY) => self.reply(TOLD, answered),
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
                Some("control_request") => self.answered(&line)?,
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

    /// Calls [`TOOL`] of the daemon's tool server and replies with the agents it names.
    fn ask_what_to_delegate_to(&mut self, answered: &Value) -> Result<(), String> {
        let result = self.call_the_daemon(TOOL, json!({}))?;
        let agents = result["structuredContent"]["agents"].as_array().ok_or("the daemon's tool named no agents")?;
        let named: Option<Vec<&str>> = agents.iter().map(|agent| agent["agent"].as_str()).collect();
        let named = named.ok_or("the daemon's tool named an agent by no string")?.join(", ");
        self.reply(&format!("{CAN_DELEGATE_TO}{named}"), answered)
    }

    /// Delegates [`TASK`] to the test agent through the daemon's tool server and replies [`DELEGATED`].
    fn delegate(&mut self, answered: &Value) -> Result<(), String> {
        let result = self.call_the_daemon("delegate_task", json!({"task": TASK, "target": {"agent": "test"}}))?;
        if result["structuredContent"]["taskId"] != 1 {
            return Err("the daemon's delegate_task started no task 1".into());
        }
        self.reply(DELEGATED, answered)
    }

    /// The result of calling the daemon's `tool` with `arguments`, without asking, as the daemon has every tool of its
    /// server allowed, written to the SDK as Claude Code writes a call and its result. A tool that fails fails it.
    fn call_the_daemon(&mut self, tool: &str, arguments: Value) -> Result<Value, String> {
        if !self.allowed.iter().any(|allowed| *allowed == format!("mcp__{SERVER}__*")) {
            return Err("the SDK did not allow every tool of the daemon's server without asking".into());
        }
        let server = self.server.as_mut().ok_or("the SDK named no tool server of the daemon's")?;
        let result = server.ask("tools/call", json!({"name": tool, "arguments": arguments}))?;
        if result["isError"] != false {
            return Err(format!("the daemon's {tool} failed"));
        }
        let (call, message) = (self.id("toolu"), self.id("message"));
        self.write(json!({
            "type": "assistant",
            "message": {"id": message, "role": "assistant", "content": [
                {"type": "tool_use", "id": call, "name": format!("mcp__{SERVER}__{tool}"), "input": arguments},
            ]},
            "parent_tool_use_id": null,
            "session_id": SESSION,
        }))?;
        self.write(json!({
            "type": "user",
            "message": {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": call, "is_error": false, "content": result["content"]},
            ]},
            "parent_tool_use_id": null,
            "session_id": SESSION,
        }))?;
        Ok(result)
    }

    /// Begins a reply, then runs until the SDK asks it to stop, says [`STOPPED`], so that the thread shows the
    /// request reached it, and ends the turn as Claude Code ends one the user interrupted.
    fn wait(&mut self, answered: &Value) -> Result<(), String> {
        self.say(WAITING)?;
        loop {
            let Some(line) = self.next()? else { return Ok(()) };
            match line["type"].as_str() {
                Some("control_request") if subtype_of(&line) == Some("interrupt") => break self.done(&line)?,
                Some("control_request") => self.answered(&line)?,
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
