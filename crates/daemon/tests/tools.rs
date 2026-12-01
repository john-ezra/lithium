//! The daemon's tools, reached as a provider's program reaches them: through the real bridge, `lithiumd tools`,
//! started with what the daemon told the provider's program to start it with, and over the daemon's real socket. Small
//! shell scripts stand in for Claude's adapter, Codex's app-server, and `agy acp`, so that each program the daemon
//! starts is a process whose group it ends.

mod client;
mod repository;

use client::{Client, HUNG, Run, SocketPath, temp_folder};
use lithium_protocol::machines::{Held, MachinesAnswer, MachinesRequest, PairingCode, ReachableBy};
use lithium_protocol::tools::ToolsToken;
use lithium_protocol::{
    Attachment, ClientMessage, DaemonMessage, Delivery, ItemKind, LinearAnswer, LinearAsk, ModelList, Project,
    RuntimeMode, Selection, SendId, TaskStatus, Thread, ThreadId, encode,
};
use lithiumd::{Agents, Antigravity, Bridge, Claude, Codex, REPLY, TestAgent};
use repository::{folder_beside, git, repository, text};
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

/// The bridge, the daemon's own program in its tools mode.
const BRIDGE: &str = env!("CARGO_BIN_EXE_lithiumd");

/// What the stand-in for Claude's adapter is sent to hold its turn open until the user interrupts it, rather than
/// end it at once, to exit once it has ended its turn, and to stop in the middle of it, having replied and then
/// written [`STDERR`] to its stderr.
const HOLD: &str = "Hold the turn.";
const EXIT: &str = "Exit after the turn.";
const STOP: &str = "Stop in the middle of the turn.";
const STDERR: &str = "Only stderr holds this.";
const BATCH: &str = "Batch the calls. Hold the turn.";
const BATCHED: &str = r#"{"task":"Review it.","target":{"agent":"test"}}"#;

/// The model the stand-in for Claude's adapter says every turn runs on, and the name Claude's list gives it.
const RUNS_ON: &str = "stand-in-model";
const LISTED_AS: &str = "stand-in";

/// Stands in for Claude's adapter: records the options it was started with in the file `$1`, whole once there, and
/// answers each message with the turn that takes it up, as the adapter passes on what Claude Code says, on the model
/// and in the mode the turn's first line names. A turn of [`HOLD`] ends only once the daemon writes the adapter
/// another line, as it does when the user interrupts, and the stand-in exits once a turn of [`EXIT`] ends, or when its
/// input does, and in the middle of a turn of [`STOP`]. A turn of [`BATCH`] opens with one message of three tool calls,
/// the middle one delegating as [`BATCHED`] asks and the others searching the web.
const STAND_IN: &str = r#"
OPTIONS=$1
read -r options || exit 0
printf '%s\n' "$options" > "$OPTIONS.part"
mv "$OPTIONS.part" "$OPTIONS"
while read -r message; do
    uuid=${message#*\"uuid\":\"}
    uuid=${uuid%%\"*}
    printf '{"type":"system","subtype":"init","claude_code_version":"2.1.332","session_id":"s","model":"stand-in-model","permissionMode":"default","user_message_uuids":["%s"]}\n' "$uuid"
    case "$message" in *"Batch the calls."*) printf '{"type":"assistant","message":{"id":"b","role":"assistant","content":[{"type":"tool_use","id":"toolu_a","name":"WebSearch","input":{"query":"parsers"}},{"type":"tool_use","id":"toolu_d","name":"mcp__lithium__delegate_task","input":{"task":"Review it.","target":{"agent":"test"}}},{"type":"tool_use","id":"toolu_b","name":"WebSearch","input":{"query":"parsers"}}]},"parent_tool_use_id":null,"session_id":"s"}\n' ;; esac
    case "$message" in *"Hold the turn."*) read -r _ || exit 0 ;; esac
    printf '{"type":"assistant","message":{"id":"m","role":"assistant","content":[{"type":"text","text":"Done."}]},"parent_tool_use_id":null,"session_id":"s"}\n'
    case "$message" in *"Stop in the middle of the turn."*) echo 'Only stderr holds this.' >&2; exit 3 ;; esac
    printf '{"type":"result","subtype":"success","is_error":false,"result":"Done.","session_id":"s","user_message_uuid":"%s"}\n' "$uuid"
    case "$message" in *"Exit after the turn."*) exit 0 ;; esac
done
"#;

/// Stands in for `codex app-server`: answers the handshake, records the line that starts the conversation in the file
/// `$1`, and the line that starts the last turn in `$1.turn`, each whole once there, and holds each turn open until the
/// user interrupts it.
const CODEX: &str = r#"
OPTIONS=$1
while read -r line; do
    id=${line#*\"id\":}
    id=${id%%[,\}]*}
    case "$line" in
    *'"method":"initialize"'*) printf '{"id":%s,"result":{"userAgent":"lithium/0.999.0 (stand-in)"}}\n' "$id" ;;
    *'"method":"account/read"'*) printf '{"id":%s,"result":{"account":{"type":"apiKey"},"requiresOpenaiAuth":true}}\n' "$id" ;;
    *'"method":"thread/start"'*)
        printf '%s\n' "$line" > "$OPTIONS.part"
        mv "$OPTIONS.part" "$OPTIONS"
        printf '{"id":%s,"result":{"thread":{"id":"conversation"}}}\n' "$id" ;;
    *'"method":"turn/start"'*)
        printf '%s\n' "$line" > "$OPTIONS.turn.part"
        mv "$OPTIONS.turn.part" "$OPTIONS.turn"
        printf '{"id":%s,"result":{"turn":{"id":"turn","items":[],"status":"inProgress","error":null}}}\n' "$id" ;;
    *'"method":"turn/interrupt"'*)
        printf '{"id":%s,"result":{}}\n' "$id"
        printf '{"method":"turn/completed","params":{"threadId":"conversation","turn":{"id":"turn","items":[],"status":"interrupted","error":null}}}\n' ;;
    esac
done
"#;

/// Stands in for `agy acp`: agrees version 1, records the line that opens the session in the file `$1`, whole once
/// there, and begins to answer the prompt, holding the turn open until the user interrupts it.
const AGY: &str = r#"
OPTIONS=$1
read -r _; printf '%s\n' '{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":1}}'
read -r line
printf '%s\n' "$line" > "$OPTIONS.part"
mv "$OPTIONS.part" "$OPTIONS"
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"sessionId":"s"}}'
read -r _
printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Partial"}}}}'
read -r _; printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"stopReason":"cancelled"}}'
while read -r _; do :; done
"#;

/// The command that runs the stand-in `script`, recording in the options file of the daemon at `path`.
fn stand_in(script: &'static str, path: &SocketPath) -> impl Fn() -> Command + Send + Sync + 'static {
    let options = options_file(path);
    move || {
        let mut command = Command::new("sh");
        command.args(["-c", script, "stand-in"]).arg(&options);
        command
    }
}

/// The file a stand-in records what it was started with in, beside the daemon's socket.
fn options_file(path: &SocketPath) -> PathBuf {
    path.0.with_file_name("options")
}

/// The agents of a daemon at `path` whose `claude` runs the stand-in, offered the daemon's tools through the bridge,
/// and takes the user's choice of what it runs on, listing [`LISTED_AS`] as standing for [`RUNS_ON`], and the test
/// agent, waiting `piece` before each piece of its reply, with the Claude, to stop.
fn agents(path: &SocketPath, piece: Duration) -> (Agents, Claude) {
    let agents = Agents::new();
    let bridge = Bridge::new(agents.tools(), BRIDGE.into(), path.0.clone()).unwrap();
    let command = stand_in(STAND_IN, path);
    let claude = Claude::spawning(move || Ok(command()), [path_variable()], None).offering(bridge);
    let registered = claude.clone();
    let listed: lithiumd::Lister = Arc::new(|| {
        Box::pin(std::future::ready(ModelList::Listed {
            models: Vec::new(),
            options: Default::default(),
            default: None,
            resolved: [(LISTED_AS.to_owned(), vec![RUNS_ON.to_owned()])].into(),
        }))
    });
    let agents = agents
        .register_choosing("claude", move |folder, kept| Box::new(registered.agent(folder, kept)), listed)
        .register("test", move |_, _| Box::new(TestAgent::new(piece)));
    (agents, claude)
}

/// The test's own `PATH`, by which the stand-ins find what they run.
fn path_variable() -> (std::ffi::OsString, std::ffi::OsString) {
    ("PATH".into(), std::env::var_os("PATH").unwrap())
}

/// Serves a daemon at `path` whose agents are [`agents`], until the test's runtime ends.
fn start_daemon(path: &SocketPath) -> Claude {
    let (agents, claude) = agents(path, Duration::from_millis(5));
    client::start_daemon(path, agents);
    claude
}

/// Waits for `ready` to hold, failing the test once it has not for as long as a hung test is given.
async fn until<T>(what: &str, mut ready: impl AsyncFnMut() -> Option<T>) -> T {
    let waited = async {
        loop {
            if let Some(found) = ready().await {
                return found;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(HUNG, waited).await.unwrap_or_else(|_| panic!("never {what}"))
}

/// What the daemon last started the stand-in with, once the stand-in has recorded it.
async fn options(path: &SocketPath) -> Value {
    let options = until("started an adapter", async || std::fs::read_to_string(options_file(path)).ok()).await;
    serde_json::from_str(options.trim_end()).unwrap()
}

/// The tool server the daemon last told the stand-in to start.
async fn server(path: &SocketPath) -> Value {
    options(path).await["mcpServers"]["lithium"].clone()
}

/// The token in the tool server `server`.
fn token_of(server: &Value) -> String {
    server["env"]["LITHIUM_TOOLS"].as_str().unwrap().to_owned()
}

/// A client of a thread on Claude, which has sent it `text`, with the thread.
async fn sent(path: &Path, text: &str) -> (Client, Thread) {
    sent_to(path, "claude", text).await
}

/// A client of a thread on `agent`, which has sent it `text`, with the thread.
async fn sent_to(path: &Path, agent: &str, text: &str) -> (Client, Thread) {
    let (mut client, thread) = Client::with_thread(path, agent, &temp_folder()).await;
    send(&mut client, &thread, text).await;
    (client, thread)
}

async fn send(client: &mut Client, thread: &Thread, text: &str) {
    send_on(client, thread, text, None).await;
}

async fn send_on(client: &mut Client, thread: &Thread, text: &str, selection: Option<Selection>) {
    let send_id = SendId::new().unwrap();
    client
        .send(ClientMessage::Send {
            steer: None,
            attachments: Vec::new(),
            thread: thread.id,
            text: text.to_owned(),
            send_id,
            selection,
        })
        .await;
}

/// Interrupts the turn that runs, or is to, once it opens, and waits for the turn to end.
async fn interrupt(client: &mut Client, thread: &mut Thread) {
    client.follow_until(thread, |thread| thread.running_turn.is_some()).await;
    let turn = thread.running_turn.unwrap();
    client.send(ClientMessage::Interrupt { thread: thread.id, turn }).await;
    client.follow_until(thread, |thread| thread.running_turn.is_none()).await;
}

/// The bridge, started as `server` says a provider's program starts it, and nothing else of the test's environment.
struct Bridged {
    child: Child,
    input: ChildStdin,
    output: Lines<BufReader<ChildStdout>>,
    next: u64,
}

impl Bridged {
    fn start(server: &Value) -> Self {
        let mut command = Command::new(server["command"].as_str().unwrap());
        command.args(server["args"].as_array().unwrap().iter().map(|argument| argument.as_str().unwrap()));
        command.env_clear();
        for (name, value) in server["env"].as_object().unwrap() {
            command.env(name, value.as_str().unwrap());
        }
        Self::spawn(command)
    }

    /// The bridge, with `token`, for the daemon at `path`.
    fn with_token(path: &SocketPath, token: &str) -> Self {
        let mut command = Command::new(BRIDGE);
        command.arg("tools").env_clear().env("LITHIUM_SOCKET", &path.0).env("LITHIUM_TOOLS", token);
        Self::spawn(command)
    }

    fn spawn(mut command: Command) -> Self {
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).kill_on_drop(true);
        let mut child = command.spawn().expect("start the bridge");
        let (input, output) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
        Self { child, input, output: BufReader::new(output).lines(), next: 0 }
    }

    async fn write(&mut self, line: &[u8]) {
        self.input.write_all(line).await.unwrap();
        self.input.flush().await.unwrap();
    }

    /// The next line the bridge passes on, or `None` once it has ended its output.
    async fn line(&mut self) -> Option<String> {
        tokio::time::timeout(HUNG, self.output.next_line()).await.expect("the bridge said nothing").unwrap()
    }

    /// Sends the request `method` with `params`, and returns the answer to it.
    async fn ask(&mut self, method: &str, params: Value) -> Value {
        self.next += 1;
        let id = self.next;
        self.write(&encode(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))).await;
        let answer: Value = serde_json::from_str(&self.line().await.expect("the bridge ended")).unwrap();
        assert_eq!(answer["id"], id, "{answer}");
        answer
    }

    /// Opens the session as a provider's program does.
    async fn initialize(&mut self) -> Value {
        let params = json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": "a test", "version": "1"},
        });
        let answer = self.ask("initialize", params).await;
        self.write(&encode(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))).await;
        answer
    }

    /// Calls `orchestrator_capabilities`, after opening the session.
    async fn capabilities(&mut self) -> Value {
        self.initialize().await;
        self.ask("tools/call", json!({"name": "orchestrator_capabilities", "arguments": {}})).await
    }

    /// Calls `delegate_task` with `arguments`, in a session already open.
    async fn delegate(&mut self, arguments: Value) -> Value {
        self.ask("tools/call", json!({"name": "delegate_task", "arguments": arguments})).await["result"].clone()
    }

    /// How the bridge ended, once it has.
    async fn ended(mut self) -> ExitStatus {
        drop(self.input);
        tokio::time::timeout(HUNG, self.child.wait()).await.expect("the bridge never ended").unwrap()
    }
}

/// A provider's program reaches the daemon's tools through the bridge it is told to start, and the one tool there
/// answers with the calling thread's agent and what it runs on, and with every agent a child could run on, each with
/// a note for the model.
#[tokio::test(flavor = "multi_thread")]
async fn a_program_reaches_the_daemons_tools_through_the_bridge_and_is_told_what_it_can_delegate_to() {
    let path = SocketPath::new();
    let _claude = start_daemon(&path);
    let (mut client, mut thread) = sent(&path.0, HOLD).await;
    let options = options(&path).await;
    let server = &options["mcpServers"]["lithium"];

    assert_eq!(options["mcpServers"].as_object().map(|servers| servers.len()), Some(1), "{options}");
    assert_eq!(options["allowedTools"], json!(["mcp__lithium__*"]), "{options}");
    assert_eq!(options["mcpServersDelivery"], "argv", "{options}");
    assert_eq!(server["type"], "stdio");
    assert_eq!((server["command"].as_str(), &server["args"]), (Some(BRIDGE), &json!(["tools"])));
    assert_eq!(server["env"]["LITHIUM_SOCKET"].as_str(), path.0.to_str());
    assert!(token_of(server).parse::<ToolsToken>().is_ok(), "{server}");
    let mut bridge = Bridged::start(server);
    let opened = bridge.initialize().await;
    assert_eq!(opened["result"]["serverInfo"]["name"], "lithium", "{opened}");
    assert_eq!(opened["result"]["protocolVersion"], "2025-06-18", "{opened}");
    assert!(opened["result"]["capabilities"]["tools"].is_object(), "{opened}");
    let listed = bridge.ask("tools/list", json!({})).await;
    let names: Vec<_> = listed["result"]["tools"].as_array().unwrap().iter().map(|tool| &tool["name"]).collect();
    let delegation = ["orchestrator_capabilities", "delegate_task", "task_status", "task_cancel", "thread_send"];
    assert!(delegation.iter().all(|name| names.contains(&&json!(name))), "{listed}");
    let answer = bridge.ask("tools/call", json!({"name": "orchestrator_capabilities", "arguments": {}})).await;

    let result = &answer["result"];
    let said = &result["structuredContent"];
    assert_eq!(result["isError"], false, "{answer}");
    let caller = json!({
        "thread": thread.id.0,
        "agent": "claude",
        "model": null,
        "runtimeMode": "full-access",
        "interactionMode": "default",
    });
    assert_eq!(said["caller"], caller, "{answer}");
    let agents = said["agents"].as_array().unwrap();
    let names: Vec<_> = agents.iter().map(|agent| &agent["agent"]).collect();
    assert_eq!(names, ["claude"], "{answer}");
    assert!(agents.iter().all(|agent| agent["note"].as_str().is_some_and(|note| !note.is_empty())), "{answer}");
    let text: Value = serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!((&result["content"][0]["type"], &text), (&json!("text"), said));
    interrupt(&mut client, &mut thread).await;
}

/// Codex's app-server starts a conversation with the daemon's tools as two tool servers, both the bridge with one
/// live token, one of them for the tools Codex is to call only directly, and each turn with Lithium's guidance in
/// entries Codex takes whole; and a call through the bridge is answered for the thread.
#[tokio::test(flavor = "multi_thread")]
async fn codex_is_given_the_daemons_tools_and_a_call_from_it_is_answered() {
    let path = SocketPath::new();
    let agents = Agents::new();
    let bridge = Bridge::new(agents.tools(), BRIDGE.into(), path.0.clone()).unwrap();
    let codex = Codex::spawning(stand_in(CODEX, &path), [path_variable()]).offering(bridge);
    client::start_daemon(&path, agents.register("codex", move |folder, kept| Box::new(codex.agent(folder, kept))));
    let (mut client, mut thread) = sent_to(&path.0, "codex", HOLD).await;
    let started = options(&path).await;
    let config = started["params"]["config"].as_object().unwrap();

    let names: Vec<_> = config.keys().collect();
    assert_eq!(names, ["mcp_servers.lithium", "mcp_servers.lithium-direct"], "{started}");
    let (all, direct) = (&config["mcp_servers.lithium"], &config["mcp_servers.lithium-direct"]);
    for server in [all, direct] {
        assert_eq!((server["command"].as_str(), &server["args"]), (Some(BRIDGE), &json!(["tools"])), "{started}");
        assert_eq!(server["env"], all["env"], "{started}");
    }
    assert_eq!(all["disabled_tools"], direct["enabled_tools"], "{started}");
    // Codex cuts an entry of its context longer than 4,000 bytes short without saying so.
    let turn =
        until("started a turn", async || std::fs::read_to_string(options_file(&path).with_extension("turn")).ok())
            .await;
    let turn: Value = serde_json::from_str(turn.trim_end()).unwrap();
    let guidance = turn["params"]["additionalContext"].as_object().unwrap_or_else(|| panic!("no guidance in {turn}"));
    assert!(guidance.keys().any(|key| key != "lithium_runtime"), "nothing on how to use the tools in {turn}");
    for (key, entry) in guidance {
        let bytes = entry["value"].as_str().unwrap().len();
        assert!(bytes <= 4_000, "the entry {key} of Lithium's guidance is {bytes} bytes, more than Codex takes whole");
    }
    let answer = Bridged::start(all).capabilities().await;
    assert_eq!(answer["result"]["isError"], false, "{answer}");
    assert_eq!(answer["result"]["structuredContent"]["caller"]["agent"], "codex", "{answer}");
    interrupt(&mut client, &mut thread).await;
}

/// `agy acp` opens a session with the daemon's tools as the tool server `lithium`, the bridge with a live token; and
/// a call through it is answered for the thread.
#[tokio::test(flavor = "multi_thread")]
async fn antigravity_is_given_the_daemons_tools_and_a_call_from_it_is_answered() {
    let path = SocketPath::new();
    let agents = Agents::new();
    let bridge = Bridge::new(agents.tools(), BRIDGE.into(), path.0.clone()).unwrap();
    let antigravity = Antigravity::spawning(stand_in(AGY, &path)).offering(bridge);
    let agents = agents.register("antigravity", move |folder, kept| Box::new(antigravity.agent(folder, kept)));
    client::start_daemon(&path, agents);
    let (mut client, mut thread) = sent_to(&path.0, "antigravity", HOLD).await;
    let opened = options(&path).await;

    assert_eq!(opened["method"], "session/new", "{opened}");
    let servers = opened["params"]["mcpServers"].as_array().unwrap();
    let [server] = &servers[..] else { panic!("{opened}") };
    assert_eq!(server["name"], "lithium", "{opened}");
    let env = server["env"]
        .as_array()
        .unwrap()
        .iter()
        .map(|variable| (variable["name"].as_str().unwrap().to_owned(), variable["value"].clone()));
    let server =
        json!({"command": server["command"], "args": server["args"], "env": env.collect::<serde_json::Map<_, _>>()});
    let answer = Bridged::start(&server).capabilities().await;
    assert_eq!(answer["result"]["isError"], false, "{answer}");
    assert_eq!(answer["result"]["structuredContent"]["caller"]["agent"], "antigravity", "{answer}");
    interrupt(&mut client, &mut thread).await;
}

/// The bridge is refused, before anything after its opening is read, for a token the daemon never issued.
#[tokio::test(flavor = "multi_thread")]
async fn a_token_the_daemon_never_issued_is_refused() {
    let path = SocketPath::new();
    let _claude = start_daemon(&path);
    let mut bridge = Bridged::with_token(&path, &ToolsToken::new().unwrap().to_string());

    bridge.write(&encode(&json!({"jsonrpc": "2.0", "id": 1, "method": "ping"}))).await;

    assert_eq!(bridge.line().await, None);
    assert_eq!(bridge.ended().await.code(), Some(1));
}

/// The environment variable that has a copy of this test's own process hold the conversation whose log it checks.
const CONVERSING: &str = "LITHIUM_TEST_TOOLS_CONVERSING";

/// The token a program is given is a secret: after a conversation whose turn calls the tools, it is in no file
/// under the daemon's state directory, and nowhere in what the daemon or the bridge wrote to stderr.
#[test]
fn the_token_is_in_no_file_of_the_state_and_nowhere_in_the_log() {
    if let Some(state) = std::env::var_os(CONVERSING) {
        let path = SocketPath::new();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            let _claude = start_daemon(&path);
            let (mut client, mut thread) = sent(&path.0, HOLD).await;
            let server = server(&path).await;
            let answer = Bridged::start(&server).capabilities().await;
            assert_eq!(answer["result"]["isError"], false, "{answer}");
            interrupt(&mut client, &mut thread).await;
            send(&mut client, &thread, EXIT).await;
            client.events_until_turn_completes(thread.id).await;
            println!("token {}", token_of(&server));
        });
        drop(runtime);
        copy_tree(&path.state(), Path::new(&state));
        return;
    }

    let state = SocketPath::new();
    let name = "the_token_is_in_no_file_of_the_state_and_nowhere_in_the_log";
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture"])
        .env(CONVERSING, state.state())
        .output()
        .unwrap();

    let (stdout, stderr) = (String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    assert!(output.status.success(), "the copy failed:\n{stdout}\n{stderr}");
    let token = stdout.lines().find_map(|line| line.strip_prefix("token ")).expect("the copy named no token");
    assert!(!stderr.contains(token), "the token reached the daemon's log:\n{stderr}");
    let files = files_under(&state.state());
    assert!(
        files.iter().any(|file| file.extension().is_some_and(|extension| extension == "jsonl")),
        "the state holds no thread: {files:?}"
    );
    for file in files {
        let held = std::fs::read(&file).unwrap();
        assert!(!held.windows(token.len()).any(|window| window == token.as_bytes()), "{} holds it", file.display());
    }
}

/// Copies the directory `from`, and everything under it, to `to`.
fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let (from, to) = (entry.path(), to.join(entry.file_name()));
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&from, &to)
        } else {
            std::fs::copy(&from, &to).map(drop).unwrap()
        }
    }
}

/// Every file under `directory`.
fn files_under(directory: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() { files.extend(files_under(&path)) } else { files.push(path) }
    }
    files
}

/// The task a delegation started, as its call answered.
fn started(answer: &Value) -> (u64, ThreadId) {
    assert_eq!(answer["isError"], false, "{answer}");
    let said = &answer["structuredContent"];
    (said["taskId"].as_u64().unwrap(), ThreadId(said["childThreadId"].as_u64().unwrap()))
}

/// The text of the daemon's message in `thread` telling its agent of the task `task`, once one has been answered.
fn told(thread: &Thread, task: u32) -> Option<String> {
    let Some(Delivery::Wake(message)) = thread.task(task)?.delivered else { return None };
    let at = thread.items.iter().position(|item| item.id == message)?;
    let answered = thread.running_turn.is_none() && thread.items[at + 1..].iter().any(|item| item.text == "Done.");
    answered.then(|| thread.items[at].text.clone())
}

/// A task delegated to the test agent runs as a child thread of its own, and once the child has replied, its reply
/// is kept in the parent's own record, and the parent, idle once its turn ends, is woken with it: the daemon's
/// message telling of it is answered by the parent's agent.
#[tokio::test(flavor = "multi_thread")]
async fn a_delegated_tasks_result_reaches_the_parents_record_and_wakes_it() {
    let path = SocketPath::new();
    let _claude = start_daemon(&path);
    let (mut client, mut thread) = sent(&path.0, HOLD).await;
    let mut bridge = Bridged::start(&server(&path).await);
    bridge.initialize().await;

    let answer = bridge.delegate(json!({"task": "Say hello.", "target": {"agent": "test"}})).await;
    let (task, child) = started(&answer);
    interrupt(&mut client, &mut thread).await;
    client.follow_until(&mut thread, |thread| told(thread, 1).is_some()).await;

    assert_eq!(task, 1, "{answer}");
    assert_ne!(child, thread.id, "{answer}");
    let ended = thread.task(1).unwrap().ended.clone().expect("the task did not end");
    assert_eq!(ended.status, TaskStatus::Completed);
    assert_eq!(ended.result, Attachment::Inline { media_type: "text/markdown".to_owned(), text: REPLY.to_owned() });
    let woken = told(&thread, 1).unwrap();
    assert!(woken.starts_with(&format!("Delegated task 1 (Say hello.) in child thread {} [completed]:", child.0)));
    assert!(woken.ends_with(REPLY), "{woken}");
    let child = client.open(child).await;
    assert_eq!(child.delegated_from.as_ref().map(|from| (from.thread, from.task)), Some((thread.id, 1)));
    assert_eq!(
        child.items.first().map(|item| (item.kind, item.text.as_str())),
        Some((ItemKind::UserMessage, "Say hello."))
    );
}

/// A task delegated by one of several calls its agent made at once is known by that call, its input being what was
/// asked, and not by whichever call came first or last, so that only that call's row gives way to the task's card.
#[tokio::test(flavor = "multi_thread")]
async fn a_task_is_known_by_the_call_that_delegated_it_among_calls_made_at_once() {
    let path = SocketPath::new();
    let _claude = start_daemon(&path);
    let (mut client, mut thread) = sent(&path.0, BATCH).await;
    let mut bridge = Bridged::start(&server(&path).await);
    bridge.initialize().await;
    let given = |thread: &Thread| {
        let calls = thread.items.iter().filter(|item| item.kind == ItemKind::ToolCall);
        calls
            .map(|item| item.input.as_ref().map(|_| item.id))
            .collect::<Option<Vec<_>>>()
            .filter(|calls| calls.len() == 3)
    };
    client.follow_until(&mut thread, |thread| given(thread).is_some()).await;

    bridge.delegate(serde_json::from_str(BATCHED).unwrap()).await;
    client.follow_until(&mut thread, |thread| !thread.tasks.is_empty()).await;

    let calls = given(&thread).unwrap();
    assert_eq!(thread.task(1).unwrap().call, Some(calls[1]), "{:?}", thread.items);
    interrupt(&mut client, &mut thread).await;
}

/// A task's result says its child ran on another model than the one asked for only where it did: a model the
/// provider's program names otherwise than its list does is the model asked for, and one the list does not give for
/// it is another.
#[tokio::test(flavor = "multi_thread")]
async fn a_result_says_its_child_ran_another_model_only_where_the_providers_list_does_not_give_it_for_the_one_asked() {
    let path = SocketPath::new();
    let _claude = start_daemon(&path);
    let (mut client, mut thread) = sent(&path.0, HOLD).await;
    let mut bridge = Bridged::start(&server(&path).await);
    bridge.initialize().await;

    for model in [LISTED_AS, "another"] {
        let target = json!({"agent": "claude", "model": model});
        started(&bridge.delegate(json!({"task": "Say hello.", "target": target})).await);
    }
    let ended = |thread: &Thread| thread.tasks.iter().filter(|task| task.ended.is_some()).count();
    client.follow_until(&mut thread, |thread| ended(thread) == 2).await;

    let result = |task| match thread.task(task).unwrap().ended.clone().unwrap().result {
        Attachment::Inline { text, .. } => text,
        other => panic!("the result is not kept whole: {other:?}"),
    };
    assert_eq!(result(1), "Done.");
    let mismatched = result(2);
    assert!(mismatched.starts_with("Requested model another") && mismatched.contains(RUNS_ON), "{mismatched}");
}

/// Serves a daemon at `path` and one at `far`, which the first reaches as "Mac mini", with its agent link on, and
/// returns the first's Claude, to stop, a client of the far daemon, and a project the far daemon has.
async fn reaching(path: &SocketPath, far: &SocketPath) -> (Claude, Client, Project) {
    reaching_at(path, far, "127.0.0.1:0".parse().unwrap()).await
}

/// Serves the two daemons as [`reaching`] does, the far one listening for other machines at `listen`.
async fn reaching_at(path: &SocketPath, far: &SocketPath, listen: SocketAddr) -> (Claude, Client, Project) {
    let reached = paired_with(path, far, listen).await;
    let turned = Client::ask_machines(&path.0, &agent_link(true)).await;
    assert!(matches!(turned, MachinesAnswer::AgentLinks { .. }), "{turned:?}");
    reached
}

/// The agent link to "Mac mini" turned on, or off.
fn agent_link(on: bool) -> MachinesRequest {
    MachinesRequest::SetAgentLink { from: None, to: Some("Mac mini".to_owned()), on }
}

/// Serves the two daemons as [`reaching_at`] does, the first having paired with the far one and done nothing more.
async fn paired_with(path: &SocketPath, far: &SocketPath, listen: SocketAddr) -> (Claude, Client, Project) {
    let claude = start_daemon(path);
    client::start_daemon_listening(far, agents(far, Duration::from_millis(5)).0, listen);
    let allow = MachinesRequest::Allow { name: "Framework".to_owned() };
    let (code, address) =
        until("listened for other machines", async || match Client::ask_machines(&far.0, &allow).await {
            MachinesAnswer::Code { code, listening, .. } => listening.first().map(|address| (code, *address)),
            other => panic!("no code: {other:?}"),
        })
        .await;
    let pair = MachinesRequest::Pair { name: "Mac mini".to_owned(), address, code };
    assert_eq!(Client::ask_machines(&path.0, &pair).await, MachinesAnswer::Done);
    let mut there = Client::join(&far.0).await;
    there.send(ClientMessage::AddProject { folder: temp_folder() }).await;
    let Some(DaemonMessage::Project { project }) = there.message().await else { panic!("no project there") };
    (claude, there, project)
}

/// The code a daemon at `path` listening for other machines made for `name`, and where it listens, once it does.
async fn code_from(path: &SocketPath, name: &str) -> (PairingCode, SocketAddr) {
    let allow = MachinesRequest::Allow { name: name.to_owned() };
    until("listened for other machines", async || match Client::ask_machines(&path.0, &allow).await {
        MachinesAnswer::Code { code, listening, .. } => listening.first().map(|address| (code, *address)),
        other => panic!("no code: {other:?}"),
    })
    .await
}

/// An agent is offered a member, and may delegate there, only while its own machine's agent link to it is on, which
/// a third member can turn, as T3 Code's settings link one environment to another: a machine just paired is neither,
/// as T3 Code's newly saved environment has no peer link. What the third reports of the machine's agent links is what
/// that machine holds.
#[tokio::test(flavor = "multi_thread")]
async fn an_agent_works_only_on_a_member_its_own_machines_agent_link_lets_it_which_any_member_can_turn() {
    let (here, far, third) = (SocketPath::new(), SocketPath::new(), SocketPath::new());
    let loopback: SocketAddr = "127.0.0.1:0".parse().unwrap();
    // The machine whose agents work listens too, so that the third can dial it, as it can the far one.
    let (agents_here, _claude) = agents(&here, Duration::from_millis(5));
    client::start_daemon_listening(&here, agents_here, loopback);
    client::start_daemon_listening(&far, agents(&far, Duration::from_millis(5)).0, loopback);
    let (code, far_at) = code_from(&far, "Framework").await;
    let pair = MachinesRequest::Pair { name: "Mac mini".to_owned(), address: far_at, code };
    assert_eq!(Client::ask_machines(&here.0, &pair).await, MachinesAnswer::Done);
    client::start_daemon(&third, agents(&third, Duration::from_millis(5)).0);
    let (code, here_at) = code_from(&here, "Desk").await;
    let pair = MachinesRequest::Pair { name: "Framework".to_owned(), address: here_at, code };
    assert_eq!(Client::ask_machines(&third.0, &pair).await, MachinesAnswer::Done);
    let names = async |path: &SocketPath| match Client::ask_machines(&path.0, &MachinesRequest::List).await {
        MachinesAnswer::Machines { members, .. } => members.into_iter().map(|member| member.name).collect::<Vec<_>>(),
        other => panic!("no list: {other:?}"),
    };
    until("learned of the far machine from the group", async || (names(&third).await.len() == 2).then_some(())).await;
    let mut there = Client::join(&far.0).await;
    there.send(ClientMessage::AddProject { folder: temp_folder() }).await;
    let Some(DaemonMessage::Project { project }) = there.message().await else { panic!("no project there") };
    let (_client, _thread) = sent(&here.0, HOLD).await;
    let mut bridge = Bridged::start(&server(&here).await);
    bridge.initialize().await;
    let target = json!({"environmentId": "Mac mini", "projectId": project.id.0, "agent": "test"});
    let task = json!({"task": "Say hello.", "target": target});
    let call = json!({"name": "environment_links", "arguments": {}});
    let listed = |answer: Value| {
        let links = answer["result"]["structuredContent"]["links"].as_array().cloned().unwrap_or_default();
        links.iter().map(|link| link["environmentId"].as_str().unwrap_or_default().to_owned()).collect::<Vec<_>>()
    };
    // From the third, which knows the far machine by the name the machine whose agents work gave it.
    let turn =
        |on| MachinesRequest::SetAgentLink { from: Some("Framework".to_owned()), to: Some("Mac mini".to_owned()), on };
    // What the third says the machine whose agents work holds, and what that machine says it holds, each by whether
    // its agent link to the far machine is on, and to the third.
    let held = async || {
        let asked = MachinesRequest::AgentLinks { machine: Some("Framework".to_owned()) };
        let row = match Client::ask_machines(&third.0, &asked).await {
            MachinesAnswer::AgentLinks(row) => row,
            other => panic!("no agent links: {other:?}"),
        };
        let Held::Known { links } = row.held else { panic!("not known: {row:?}") };
        let said = |to: Option<&str>| links.iter().find(|link| link.to.as_deref() == to).map(|link| link.on);
        let kept = match Client::ask_machines(&here.0, &MachinesRequest::List).await {
            MachinesAnswer::Machines { members, .. } => members,
            other => panic!("no list: {other:?}"),
        };
        let keeps = |name: &str| kept.iter().find(|member| member.name == name).map(|member| member.agent_link);
        ((said(Some("Mac mini")), said(None)), (keeps("Mac mini"), keeps("Desk")))
    };

    let unlinked = (listed(bridge.ask("tools/call", call.clone()).await), bridge.delegate(task.clone()).await);
    let turned_on = Client::ask_machines(&third.0, &turn(true)).await;
    let linked = (listed(bridge.ask("tools/call", call.clone()).await), bridge.delegate(task.clone()).await);
    let on = held().await;
    let turned_off = Client::ask_machines(&third.0, &turn(false)).await;
    let refused = bridge.delegate(task).await;
    let off = held().await;

    assert_eq!((unlinked.0, &unlinked.1["isError"]), (Vec::<String>::new(), &json!(true)), "{}", unlinked.1);
    assert!(matches!(turned_on, MachinesAnswer::AgentLinks { .. }), "{turned_on:?}");
    assert_eq!((linked.0, &linked.1["isError"]), (vec!["Mac mini".to_owned()], &json!(false)), "{}", linked.1);
    assert_eq!(on, ((Some(true), Some(false)), (Some(true), Some(false))));
    assert!(matches!(turned_off, MachinesAnswer::AgentLinks { .. }), "{turned_off:?}");
    assert_eq!(refused["isError"], true, "{refused}");
    assert_eq!(off, ((Some(false), Some(false)), (Some(false), Some(false))));
}

/// Switching a machine off tells it to stop the task an agent delegated there whose turn runs, which ends
/// interrupted there and cancelled here, in words that say why; a task delegated to it then is refused; and the same
/// task is taken once the machine is switched on.
#[tokio::test(flavor = "multi_thread")]
async fn switching_a_machine_off_tells_the_task_delegated_there_to_stop_and_refuses_another_until_it_is_on() {
    let (path, far) = (SocketPath::new(), SocketPath::new());
    let (_claude, _there, project) = reaching(&path, &far).await;
    let switch = |on| MachinesRequest::Switch { name: "Mac mini".to_owned(), on };
    let switched = |told| MachinesAnswer::Switched { told, not_told: 0 };
    let (mut client, mut thread) = sent(&path.0, HOLD).await;
    let mut bridge = Bridged::start(&server(&path).await);
    bridge.initialize().await;
    // Its agent there holds the turn until it is interrupted.
    let target = json!({"environmentId": "Mac mini", "projectId": project.id.0, "agent": "claude"});
    let task = json!({"task": HOLD, "target": target});
    let running = bridge.delegate(task.clone()).await;
    let child = ThreadId(running["structuredContent"]["remoteChild"]["threadId"].as_u64().unwrap());
    let mut there = Client::join(&far.0).await;
    let mut held = there.open(child).await;
    there.follow_until(&mut held, |thread| thread.running_turn.is_some()).await;

    let off = Client::ask_machines(&path.0, &switch(false)).await;
    there.follow_until(&mut held, |thread| thread.running_turn.is_none()).await;
    let refused = bridge.delegate(task.clone()).await;
    assert_eq!(Client::ask_machines(&path.0, &switch(true)).await, switched(0));
    let taken = bridge.delegate(task).await;

    assert_eq!(off, switched(1));
    assert_eq!(held.items.last().map(|item| item.kind), Some(ItemKind::Interruption));
    client.follow_until(&mut thread, |thread| thread.task(1).is_some_and(|task| task.ended.is_some())).await;
    let ended = thread.task(1).unwrap().ended.clone().unwrap();
    let said = "Cancelled: Mac mini was switched off on this machine.".to_owned();
    let said = Attachment::Inline { media_type: "text/markdown".to_owned(), text: said };
    assert_eq!((ended.status, ended.result), (TaskStatus::Cancelled, said));
    assert_eq!(refused["isError"], true, "{refused}");
    assert_eq!(taken["isError"], false, "{taken}");
}

/// A task delegated to a paired machine runs there as an ordinary thread of that machine's daemon, on its agent and
/// in its project, and nothing of it is kept here but the task; once it has replied, its reply ends the task in the
/// parent's record and wakes the parent, as a child of its own would.
#[tokio::test(flavor = "multi_thread")]
async fn a_task_delegated_to_a_paired_machine_runs_there_and_its_result_wakes_the_parent() {
    let (path, far) = (SocketPath::new(), SocketPath::new());
    let (_claude, mut there, project) = reaching(&path, &far).await;
    let (mut client, mut thread) = sent(&path.0, HOLD).await;
    let mut bridge = Bridged::start(&server(&path).await);
    bridge.initialize().await;

    let target = json!({"environmentId": "Mac mini", "projectId": project.id.0, "agent": "test"});
    let answer = bridge.delegate(json!({"task": "Say hello.", "target": target})).await;
    assert_eq!(answer["isError"], false, "{answer}");
    let child = ThreadId(answer["structuredContent"]["remoteChild"]["threadId"].as_u64().unwrap());
    interrupt(&mut client, &mut thread).await;
    client.follow_until(&mut thread, |thread| told(thread, 1).is_some()).await;

    let task = thread.task(1).unwrap();
    assert_eq!((task.machine.as_deref(), task.child), (Some("Mac mini"), child));
    let ended = task.ended.clone().expect("the task did not end");
    assert_eq!(ended.status, TaskStatus::Completed);
    assert_eq!(ended.result, Attachment::Inline { media_type: "text/markdown".to_owned(), text: REPLY.to_owned() });
    let child = there.open(child).await;
    assert_eq!((child.agent.as_str(), child.project), ("test", project.id));
    let first = child.items.first().map(|item| (item.kind, item.text.as_str()));
    assert_eq!(first, Some((ItemKind::UserMessage, "Say hello.")));
    let here = Client::join(&path.0).await.list().await;
    assert!(here.iter().all(|listed| listed.id == thread.id), "a thread of the task is kept here");
}

/// A paired machine's address, which the user gave Lithium to reach it, is in nothing an agent reads, since that goes
/// on to its provider: not in what cancelling a task there saves, nor in what each tool that names the machine answers,
/// while the machine does not answer, and not in what a task followed there fails with, nor in the wake that tells of
/// it, once the machine answers and no longer allows this one.
#[tokio::test(flavor = "multi_thread")]
async fn a_paired_machines_address_is_in_nothing_an_agent_reads() {
    let (path, far) = (SocketPath::new(), SocketPath::new());
    let address = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    let (_claude, _there, project) = reaching_at(&path, &far, address).await;
    let (mut client, mut thread) = sent(&path.0, HOLD).await;
    let mut bridge = Bridged::start(&server(&path).await);
    bridge.initialize().await;
    let target = json!({"environmentId": "Mac mini", "projectId": project.id.0, "agent": "claude"});
    // Titled, since a wake names a task by its title, and its agent here would hold a turn told to.
    let task = json!({"task": HOLD, "title": "Work there", "target": target});
    for _ in 0..2 {
        let running = bridge.delegate(task.clone()).await;
        assert_eq!(running["isError"], false, "{running}");
    }
    let reached_by = |by| MachinesRequest::SetReachability { by };
    let call = |name: &str, arguments: Value| json!({"name": name, "arguments": arguments});
    let ended = |task| move |thread: &Thread| thread.task(task).is_some_and(|task| task.ended.is_some());

    Client::ask_machines(&far.0, &reached_by(ReachableBy::Nobody)).await;
    let mut read = vec![bridge.ask("tools/call", call("task_cancel", json!({"taskId": 1}))).await.to_string()];
    client.follow_until(&mut thread, ended(1)).await;
    read.push(bridge.ask("tools/call", call("task_status", json!({"taskId": 1}))).await.to_string());
    let refused = bridge.delegate(task).await;
    assert_eq!(refused["isError"], true, "{refused}");
    read.push(refused.to_string());
    for (name, arguments) in [
        ("environment_links", json!({})),
        ("orchestrator_capabilities", json!({"environmentId": "Mac mini"})),
        ("thread_read", json!({"environmentId": "Mac mini", "threadId": 2})),
    ] {
        read.push(bridge.ask("tools/call", call(name, arguments)).await.to_string());
    }
    let forget = MachinesRequest::Forget { name: "Framework".to_owned() };
    assert_eq!(Client::ask_machines(&far.0, &forget).await, MachinesAnswer::Done);
    Client::ask_machines(&far.0, &reached_by(ReachableBy::Code)).await;
    interrupt(&mut client, &mut thread).await;
    client.follow_until(&mut thread, |thread| told(thread, 2).is_some()).await;

    let results = thread.tasks.iter().map(|task| format!("{:?}", task.ended.as_ref().unwrap().result));
    // The wake among them.
    let conversation = thread.items.iter().map(|item| item.text.clone());
    read.extend(results.chain(conversation));
    let (ip, port) = (address.ip().to_string(), address.port().to_string());
    let placed: Vec<&String> = read.iter().filter(|text| text.contains(&ip) || text.contains(&port)).collect();
    assert!(placed.is_empty(), "an agent read where Mac mini is, {address}: {placed:#?}");
    assert_eq!(thread.task(2).unwrap().ended.as_ref().unwrap().status, TaskStatus::Failed);
}

/// A message to a child whose task has ended, from the user and then from its parent through `thread_send`, is each
/// time a new task of the parent's, which ends once the child has answered it and wakes the parent again.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_to_a_finished_child_from_the_user_or_its_parent_is_a_new_task_that_wakes_the_parent() {
    let path = SocketPath::new();
    let _claude = start_daemon(&path);
    let (mut client, mut thread) = sent(&path.0, HOLD).await;
    let mut bridge = Bridged::start(&server(&path).await);
    bridge.initialize().await;
    let (_, child) = started(&bridge.delegate(json!({"task": "Say hello.", "target": {"agent": "test"}})).await);
    interrupt(&mut client, &mut thread).await;
    client.follow_until(&mut thread, |thread| told(thread, 1).is_some()).await;

    let mut user = Client::join(&path.0).await;
    let (text, send_id) = ("Say it again.".to_owned(), SendId::new().unwrap());
    user.send(ClientMessage::Send {
        steer: None,
        attachments: Vec::new(),
        thread: child,
        text,
        send_id,
        selection: None,
    })
    .await;
    client.follow_until(&mut thread, |thread| told(thread, 2).is_some()).await;
    send(&mut client, &thread, HOLD).await;
    client.follow_until(&mut thread, |thread| thread.running_turn.is_some()).await;
    let arguments = json!({"threadId": child.0, "message": "Once more."});
    let sent = bridge.ask("tools/call", json!({"name": "thread_send", "arguments": arguments})).await;
    interrupt(&mut client, &mut thread).await;
    client.follow_until(&mut thread, |thread| told(thread, 3).is_some()).await;

    assert_eq!(sent["result"]["structuredContent"]["taskId"], 3, "{sent}");
    for task in [2, 3] {
        let held = thread.task(task).unwrap();
        assert_eq!(held.child, child);
        let ended = held.ended.clone().expect("the task did not end");
        assert_eq!(ended.status, TaskStatus::Completed);
        assert_eq!(ended.result, Attachment::Inline { media_type: "text/markdown".to_owned(), text: REPLY.to_owned() });
        let woken = told(&thread, task).unwrap();
        assert!(woken.starts_with(&format!("Delegated task {task} (Say hello.) in child thread {}", child.0)));
    }
    assert_eq!(thread.tasks.len(), 3);
}

/// A child asked for in a mode broader than its parent's is refused, saying why, and starts nothing; one that asks
/// for no mode runs in its parent's.
#[tokio::test(flavor = "multi_thread")]
async fn a_child_asked_for_in_a_broader_mode_than_its_parents_is_refused() {
    let path = SocketPath::new();
    let _claude = start_daemon(&path);
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;
    let supervised =
        Selection { model: None, mode: RuntimeMode::ApprovalRequired, plan: false, ..Selection::default() };
    send_on(&mut client, &thread, HOLD, Some(supervised)).await;
    let mut bridge = Bridged::start(&server(&path).await);
    bridge.initialize().await;

    let broader = json!({"task": "Say hello.", "target": {"agent": "claude"}, "runtimeMode": "auto"});
    let refused = bridge.delegate(broader).await;
    let inherited = bridge.delegate(json!({"task": "Say hello.", "target": {"agent": "claude"}})).await;

    assert_eq!(refused["isError"], true, "{refused}");
    let why: Value = serde_json::from_str(refused["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(why["code"], "runtime_mode_escalation_denied", "{refused}");
    assert_eq!(why["message"], "Child runtime mode auto is broader than parent mode approval-required.");
    started(&inherited);
    assert_eq!(inherited["structuredContent"]["runtimeMode"], "approval-required", "{inherited}");
    client.follow_until(&mut thread, |thread| !thread.tasks.is_empty()).await;
    assert_eq!(thread.tasks.len(), 1, "the refused child was started: {:?}", thread.tasks);
    interrupt(&mut client, &mut thread).await;
}

/// A thread an agent launches on another agent answers the message it was launched with, as a run the agent can wait
/// on, and its reply is what reading the thread gives.
#[tokio::test(flavor = "multi_thread")]
async fn a_thread_an_agent_launches_answers_its_message_and_is_waited_on_and_read() {
    let path = SocketPath::new();
    let _claude = start_daemon(&path);
    let (mut client, mut thread) = sent(&path.0, HOLD).await;
    let mut bridge = Bridged::start(&server(&path).await);
    bridge.initialize().await;
    let mut call = async |name: &str, arguments: Value| {
        let answer = bridge.ask("tools/call", json!({"name": name, "arguments": arguments})).await;
        assert_eq!(answer["result"]["isError"], false, "{answer}");
        answer["result"]["structuredContent"].clone()
    };

    let model = json!({"instanceId": "test", "model": "test"});
    let launched = call("thread_launch", json!({"modelSelection": model, "message": "Say hello."})).await;
    let launched_id = launched["threadId"].clone();
    let waited = call("thread_wait", json!({"threadId": launched_id, "runId": launched["runId"]})).await;
    let read = call("thread_read", json!({"threadId": launched_id, "maxCharsPerItem": 20_000})).await;
    interrupt(&mut client, &mut thread).await;

    assert_ne!(launched_id, thread.id.0, "{launched}");
    assert_eq!(waited["status"], "completed", "{waited}");
    assert_eq!(waited["timedOut"], false, "{waited}");
    let items = read["items"].as_array().unwrap();
    let said: Vec<_> = items.iter().map(|item| (item["type"].as_str(), item["text"].as_str())).collect();
    assert_eq!(said, [(Some("user_message"), Some("Say hello.")), (Some("assistant_message"), Some(REPLY))]);
    assert_eq!(items[1]["runId"], launched["runId"], "{read}");
}

/// A thread an agent in a project launches with `scratch` belongs to no project of the user's, and works in a new
/// folder of its own inside the scratch folder: never in the caller's folder, where `scratch` passed over would have
/// it work, nor in the scratch folder itself, beside every other thread's.
#[tokio::test(flavor = "multi_thread")]
async fn a_thread_an_agent_launches_without_a_project_works_in_a_new_folder_of_its_own() {
    let path = SocketPath::new();
    let _claude = start_daemon(&path);
    let (mut client, mut thread) = sent(&path.0, HOLD).await;
    let mut bridge = Bridged::start(&server(&path).await);
    bridge.initialize().await;

    let arguments = json!({"scratch": true, "message": "Sketch a parser."});
    let answer = bridge.ask("tools/call", json!({"name": "thread_launch", "arguments": arguments})).await;
    let launched = answer["result"]["structuredContent"]["threadId"].as_u64().expect("a thread was launched");
    let alone = Client::join(&path.0).await.open(ThreadId(launched)).await;
    let mut asking = Client::join(&path.0).await;
    asking.send(ClientMessage::NoProject).await;
    let Some(DaemonMessage::Project { project }) = asking.message().await else {
        panic!("no project for such threads")
    };
    interrupt(&mut client, &mut thread).await;

    let folder = Path::new(&alone.folder);
    assert_eq!(folder.parent(), Some(Path::new(&project.folder)), "it works in {folder:?}");
    assert!(folder.is_dir(), "{folder:?} was not made");
    assert_eq!(alone.project, project.id);
    assert_ne!(alone.project, thread.project);
}

/// Messages an agent reorders in a thread's queue are given to its agent in their new order.
#[tokio::test(flavor = "multi_thread")]
async fn queued_messages_an_agent_reorders_are_sent_in_their_new_order() {
    let path = SocketPath::new();
    let _claude = start_daemon(&path);
    let (mut client, mut thread) = sent(&path.0, HOLD).await;
    client.follow_until(&mut thread, |thread| thread.running_turn.is_some() && !thread.items.is_empty()).await;
    for text in ["A", "B", "C"] {
        send(&mut client, &thread, text).await;
    }
    client.follow_until(&mut thread, |thread| thread.waiting.len() == 3).await;
    let queued: Vec<u64> = thread.waiting.iter().map(|message| message.id.0).collect();
    let mut bridge = Bridged::start(&server(&path).await);
    bridge.initialize().await;
    for (moved, before) in [(queued[2], json!(queued[0])), (queued[0], Value::Null)] {
        let arguments = json!({"action": "reorder", "queuedRunId": moved, "beforeRunId": before});
        let answer = bridge.ask("tools/call", json!({"name": "queue", "arguments": arguments})).await;
        assert_eq!(answer["result"]["isError"], false, "{answer}");
    }
    interrupt(&mut client, &mut thread).await;
    client.send(ClientMessage::Resume { thread: thread.id }).await;
    client.follow_until(&mut thread, |thread| thread.waiting.is_empty() && thread.running_turn.is_none()).await;

    let sent = thread.items.iter().filter(|item| item.kind == ItemKind::UserMessage).map(|item| item.text.as_str());
    assert_eq!(sent.collect::<Vec<_>>(), [HOLD, "C", "B", "A"]);
}

/// A daemon stopped while a child runs comes back with the child's turn failed, as every such turn is, and so its
/// task failed, with why, and the parent woken with that.
#[test]
fn a_daemon_stopped_while_a_child_runs_comes_back_with_the_task_failed_and_the_parent_told() {
    let path = SocketPath::new();
    let first = Run::start(&path, agents(&path, Duration::from_secs(1)).0);
    let (parent, child) = first.block_on(async {
        let (client, thread) = sent(&path.0, HOLD).await;
        let mut bridge = Bridged::start(&server(&path).await);
        bridge.initialize().await;
        let (_, child) = started(&bridge.delegate(json!({"task": "Say hello.", "target": {"agent": "test"}})).await);
        let mut watching = Client::join(&path.0).await;
        let mut followed = watching.open(child).await;
        watching
            .follow_until(&mut followed, |child| child.items.iter().any(|item| item.kind == ItemKind::AssistantText))
            .await;
        drop((bridge, client));
        (thread.id, child)
    });
    first.kill();

    let second = Run::start(&path, agents(&path, Duration::from_secs(1)).0);
    let thread = second.block_on(async {
        let mut client = Client::join(&path.0).await;
        let mut thread = client.open(parent).await;
        client.follow_until(&mut thread, |thread| told(thread, 1).is_some()).await;
        thread
    });
    second.stop();

    let ended = thread.task(1).unwrap().ended.clone().expect("the task did not end");
    assert_eq!(ended.status, TaskStatus::Failed);
    let Attachment::Inline { text, .. } = &ended.result else { panic!("the result was not kept whole: {ended:?}") };
    assert!(text.starts_with("The daemon stopped during this turn"), "{text}");
    let woken = told(&thread, 1).unwrap();
    assert!(woken.starts_with(&format!("Delegated task 1 (Say hello.) in child thread {} [failed]:", child.0)));
}

/// The stand-in thread a delegation of [`HOLD`] to Claude started from the bridge `bridge`, whose turn holds, with
/// the bridge its own program was given and a client that follows it.
async fn holding_child(path: &SocketPath, bridge: &mut Bridged) -> (ThreadId, Bridged, Client, Thread) {
    std::fs::remove_file(options_file(path)).unwrap();
    let (_, child) =
        started(&bridge.delegate(json!({"task": HOLD, "title": "Child", "target": {"agent": "claude"}})).await);
    let mut client = Client::join(&path.0).await;
    let mut thread = client.open(child).await;
    // Until the stand-in has taken the task up, an interrupt would only take it back.
    client.follow_until(&mut thread, |thread| thread.running_turn.is_some() && !thread.items.is_empty()).await;
    let mut bridge = Bridged::start(&server(path).await);
    bridge.initialize().await;
    (child, bridge, client, thread)
}

/// Gives `repository` a checkout that, once it has begun, as the file this returns first says, waits for the file it
/// returns second to be made.
fn slow_checkout(path: &SocketPath, repository: &Path) -> (PathBuf, PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let (began, release) = (path.0.with_file_name("checking-out"), path.0.with_file_name("release"));
    // Ends too once the test's folder is gone, as when the test fails before it releases the checkout.
    let beside = path.0.parent().unwrap();
    let hook = repository.join(".git/hooks/post-checkout");
    let waits = format!("while [ ! -e '{}' ] && [ -d '{}' ]; do sleep 0.05; done", release.display(), beside.display());
    std::fs::write(&hook, format!("#!/bin/sh\ntouch '{}'\n{waits}\n", began.display())).unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    (began, release)
}

/// The user's stop of a thread stops the tree it delegated to, three deep: every turn in it ends interrupted, a
/// message waiting in a child is never sent to its agent and shows as stopped, a child whose worktree is still being
/// made never starts, each task ends with that, and nothing wakes the thread stopped, nor the child between.
#[tokio::test(flavor = "multi_thread")]
async fn stopping_a_thread_stops_the_tasks_it_delegated_down_the_tree_and_wakes_none() {
    const FOLLOW_UP: &str = "And then this.";
    let path = SocketPath::new();
    let _claude = start_daemon(&path);
    let folder = repository(&path, "project");
    let (checking_out, release) = slow_checkout(&path, &folder);
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", text(&folder)).await;
    send(&mut client, &thread, HOLD).await;
    let mut bridge = Bridged::start(&server(&path).await);
    bridge.initialize().await;
    let (_, mut child_bridge, mut child_client, mut child) = holding_child(&path, &mut bridge).await;
    let (_, _grandchild_bridge, mut grandchild_client, mut grandchild) = holding_child(&path, &mut child_bridge).await;
    send(&mut child_client, &child, FOLLOW_UP).await;
    child_client.follow_until(&mut child, |child| !child.waiting.is_empty()).await;
    let asked = json!({"task": "Say hello.", "target": {"agent": "test"}, "isolation": "worktree"});
    let call = json!({"name": "delegate_task", "arguments": asked});
    bridge.write(&encode(&json!({"jsonrpc": "2.0", "id": 0, "method": "tools/call", "params": call}))).await;
    until("began making the worktree", async || checking_out.exists().then_some(())).await;

    client.send(ClientMessage::Stop { thread: thread.id }).await;
    client.follow_until(&mut thread, |thread| thread.task(2).is_some_and(|task| task.delivered.is_some())).await;
    std::fs::write(&release, "").unwrap();
    let ended = |thread: &Thread| {
        let interrupted = thread.items.last().is_some_and(|item| item.kind == ItemKind::Interruption);
        let settled = thread.running_turn.is_none() && thread.waiting.is_empty();
        interrupted && settled && thread.tasks.iter().all(|task| task.ended.is_some())
    };
    grandchild_client.follow_until(&mut grandchild, ended).await;
    child_client.follow_until(&mut child, ended).await;
    client.follow_until(&mut thread, ended).await;
    let made: Value = serde_json::from_str(&bridge.line().await.expect("the bridge ended")).unwrap();

    assert!(grandchild.tasks.is_empty());
    for thread in [&thread, &child] {
        let task = thread.task(1).unwrap();
        assert_eq!(task.ended.as_ref().map(|ended| ended.status), Some(TaskStatus::Interrupted));
        assert_eq!(task.delivered, Some(Delivery::Read), "the stopped thread is to be woken: {task:?}");
    }
    let followed_up = child.items.iter().position(|item| item.text == FOLLOW_UP).expect("the follow-up is not shown");
    assert_eq!(child.items[followed_up].kind, ItemKind::UserMessage);
    let after = &child.items[followed_up + 1..];
    assert!(after.iter().all(|item| item.kind != ItemKind::AssistantText), "the follow-up was answered: {after:?}");
    let unmade = thread.task(2).unwrap();
    assert_eq!(unmade.ended.as_ref().map(|ended| ended.status), Some(TaskStatus::Cancelled), "{unmade:?}");
    assert_eq!(made["result"]["structuredContent"]["status"], "cancelled", "{made}");
    let listed = Client::join(&path.0).await.list().await;
    assert!(listed.iter().all(|summary| summary.id != unmade.child), "the child was started: {listed:?}");
}

/// A child whose provider's program stops in the middle of a turn gives its parent what it had replied in that turn
/// and that the program stopped, and none of what the program wrote to its stderr, which the child's own thread shows.
#[tokio::test(flavor = "multi_thread")]
async fn a_child_whose_program_stops_tells_its_parent_nothing_the_program_wrote_to_its_stderr() {
    let path = SocketPath::new();
    let _claude = start_daemon(&path);
    let (mut client, mut thread) = sent(&path.0, HOLD).await;
    let mut bridge = Bridged::start(&server(&path).await);
    bridge.initialize().await;

    let (_, child) = started(&bridge.delegate(json!({"task": STOP, "target": {"agent": "claude"}})).await);
    client.follow_until(&mut thread, |thread| thread.task(1).is_some_and(|task| task.ended.is_some())).await;

    let child = Client::join(&path.0).await.open(child).await;
    let failure = child.items.last().unwrap();
    assert!(failure.kind == ItemKind::Failure && failure.text.contains(STDERR), "{failure:?}");
    let ended = thread.task(1).unwrap().ended.clone().unwrap();
    assert_eq!(ended.status, TaskStatus::Failed);
    let Attachment::Inline { text, .. } = &ended.result else { panic!("the result was not kept whole: {ended:?}") };
    assert!(!text.contains(STDERR) && text.ends_with("Done."), "{text}");
    interrupt(&mut client, &mut thread).await;
}

/// A child deleted before its task ends ends the task as stopped, and the parent, idle, is woken with that.
#[tokio::test(flavor = "multi_thread")]
async fn deleting_a_child_ends_its_task_as_stopped_and_wakes_the_parent() {
    let path = SocketPath::new();
    let _claude = start_daemon(&path);
    let (mut client, mut thread) = sent(&path.0, HOLD).await;
    let mut bridge = Bridged::start(&server(&path).await);
    bridge.initialize().await;
    let (child, _child_bridge, _child_client, _) = holding_child(&path, &mut bridge).await;
    interrupt(&mut client, &mut thread).await;

    let mut deleting = Client::join(&path.0).await;
    deleting.send(ClientMessage::Delete { thread: child, remove_worktree: false }).await;
    client.follow_until(&mut thread, |thread| told(thread, 1).is_some()).await;

    let ended = thread.task(1).unwrap().ended.clone().unwrap();
    assert_eq!(ended.status, TaskStatus::Cancelled);
    assert!(told(&thread, 1).unwrap().starts_with(&format!("Delegated task 1 (Child) in child thread {}", child.0)));
}

/// A child delegated with `isolation` 'worktree' works in a new worktree at the commit its parent's folder is at,
/// holding none of the edits the parent's folder has not committed.
#[tokio::test(flavor = "multi_thread")]
async fn a_child_in_a_worktree_works_at_its_parents_commit_without_its_uncommitted_edits() {
    let path = SocketPath::new();
    let _claude = start_daemon(&path);
    let folder = repository(&path, "project");
    std::fs::write(folder.join("README.md"), "Edited\n").unwrap();
    std::fs::write(folder.join("notes.txt"), "Not yet added\n").unwrap();
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", text(&folder)).await;
    send(&mut client, &thread, HOLD).await;
    let mut bridge = Bridged::start(&server(&path).await);
    bridge.initialize().await;

    let asked = json!({"task": "Say hello.", "target": {"agent": "test"}, "isolation": "worktree"});
    let (_, child) = started(&bridge.delegate(asked).await);
    let child = Client::join(&path.0).await.open(child).await;

    let worktree = Path::new(&child.folder);
    assert!(child.worktree, "{child:?}");
    assert_ne!(worktree, folder);
    assert_eq!(git(worktree, &["rev-parse", "HEAD"]), git(&folder, &["rev-parse", "HEAD"]));
    assert_eq!(git(worktree, &["status", "--porcelain"]), "");
    assert_eq!(std::fs::read_to_string(worktree.join("README.md")).unwrap(), "A project\n");
    interrupt(&mut client, &mut thread).await;
}

/// A child delegated with `isolation` 'worktree' from a folder Git cannot make a worktree of is never started, and
/// its task fails, saying why in Git's words.
#[tokio::test(flavor = "multi_thread")]
async fn a_worktree_git_refuses_fails_the_task_with_gits_reason() {
    let path = SocketPath::new();
    let _claude = start_daemon(&path);
    let folder = folder_beside(&path, "plain");
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", text(&folder)).await;
    send(&mut client, &thread, HOLD).await;
    let mut bridge = Bridged::start(&server(&path).await);
    bridge.initialize().await;

    let asked = json!({"task": "Say hello.", "target": {"agent": "test"}, "isolation": "worktree"});
    let answer = bridge.delegate(asked).await;

    started(&answer);
    let said = &answer["structuredContent"];
    assert_eq!(said["status"], "failed", "{answer}");
    assert!(said["summary"].as_str().unwrap().contains("not a git repository"), "{answer}");
    assert_eq!(Client::join(&path.0).await.list().await.len(), 1);
    interrupt(&mut client, &mut thread).await;
}

/// The key the user gives for Linear in these tests, which only the stand-in for Linear is to see.
const LINEAR_KEY: &str = "lin_api_stand-in-key-7Q";

/// What the stand-in for Linear's API was asked: each request's `authorization` header and its GraphQL body.
type Asked = Arc<std::sync::Mutex<Vec<(String, Value)>>>;

/// Stands in for Linear's GraphQL API on the loopback address, answering each operation the daemon makes as Linear
/// would for a workspace of two teams, OPS and ENG, each with an issue, and recording what it was asked.
async fn linear_stand_in() -> (String, Asked) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/graphql", listener.local_addr().unwrap());
    let asked: Asked = Arc::default();
    let recording = asked.clone();
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else { return };
            let recording = recording.clone();
            tokio::spawn(async move {
                let (reader, mut writer) = stream.into_split();
                let mut reader = BufReader::new(reader);
                let (mut length, mut authorization) = (0, String::new());
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).await.unwrap() == 0 {
                        return;
                    }
                    let line = line.trim_end();
                    if line.is_empty() {
                        break;
                    }
                    let (name, value) = line.split_once(':').unwrap_or((line, ""));
                    match name.to_ascii_lowercase().as_str() {
                        "content-length" => length = value.trim().parse().unwrap(),
                        "authorization" => authorization = value.trim().to_owned(),
                        _ => {}
                    }
                }
                let mut body = vec![0; length];
                tokio::io::AsyncReadExt::read_exact(&mut reader, &mut body).await.unwrap();
                let body: Value = serde_json::from_slice(&body).unwrap();
                let answer = linear_answer(&body);
                recording.lock().unwrap().push((authorization, body));
                let answer = answer.to_string();
                let head = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    answer.len()
                );
                writer.write_all(head.as_bytes()).await.unwrap();
                writer.write_all(answer.as_bytes()).await.unwrap();
            });
        }
    });
    (url, asked)
}

/// An issue of the stand-in's, in the team `team`, as Linear's fields for it read.
fn linear_issue(team: &str, number: u64, updated: &str) -> Value {
    let identifier = format!("{team}-{number}");
    json!({
        "id": format!("issue-{}", identifier.to_lowercase()), "identifier": identifier, "number": number,
        "title": format!("Issue {identifier}"), "url": format!("https://linear.app/stand-in/issue/{identifier}/slug"),
        "createdAt": "2026-11-01T00:00:00.000Z", "updatedAt": updated, "completedAt": null, "canceledAt": null,
        "state": {"id": "state-todo", "name": "Todo", "type": "unstarted", "position": 1},
        "team": {"key": team}, "creator": {"id": "user-1", "name": "Ada", "displayName": "ada"}, "botActor": null,
        "assignee": null, "labels": {"nodes": []},
    })
}

fn linear_answer(body: &Value) -> Value {
    let query = body["query"].as_str().unwrap();
    let operation = query.split(['(', ' ', '{']).nth(1).unwrap();
    let variables = &body["variables"];
    let data = match operation {
        "Viewer" => json!({
            "viewer": {"id": "user-1", "name": "Ada", "displayName": "ada", "email": "ada@example.invalid"},
            "organization": {"urlKey": "stand-in"},
            "teams": {"nodes": [{"id": "team-ops", "key": "OPS", "name": "Operations"},
                {"id": "team-eng", "key": "ENG", "name": "Engineering"}]},
        }),
        "Issues" => {
            let issue = match variables["filter"]["team"]["key"]["eq"].as_str().unwrap() {
                "OPS" => linear_issue("OPS", 1, "2026-11-02T00:00:00.000Z"),
                team => linear_issue(team, 7, "2026-11-03T00:00:00.000Z"),
            };
            json!({"issues": {"nodes": [issue], "pageInfo": {"hasNextPage": false, "endCursor": null}}})
        }
        "Issue" => {
            let identifier = variables["id"].as_str().unwrap();
            let (team, number) = identifier.split_once('-').unwrap();
            let mut issue = linear_issue(team, number.parse().unwrap(), "2026-11-03T00:00:00.000Z");
            issue["description"] = json!("What is wrong.");
            issue["team"]["states"] = json!({"nodes": [
                {"id": "state-done", "name": "Done", "type": "completed", "position": 0},
                {"id": "state-todo", "name": "Todo", "type": "unstarted", "position": 1},
            ]});
            issue["comments"] = json!({"nodes": [{"id": "comment-1", "body": "Seen it.", "createdAt": "2026-11-02T00:00:00.000Z",
                "user": {"id": "user-1", "name": "Ada", "displayName": "ada"}, "botActor": null}],
                "pageInfo": {"hasNextPage": false, "endCursor": null}});
            issue["attachments"] = json!({"nodes": []});
            json!({"issue": issue})
        }
        "Team" => json!({
            "teams": {"nodes": [{"id": format!("team-{}", variables["key"].as_str().unwrap().to_lowercase()),
                "key": variables["key"], "name": "A team", "states": {"nodes": []},
                "labels": {"nodes": [{"id": "label-bug", "name": "Bug"}]}, "members": {"nodes": []}}]},
            "issueLabels": {"nodes": []},
        }),
        "IssueCreate" => json!({"issueCreate": {"success": true,
            "issue": {"identifier": "OPS-2", "url": "https://linear.app/stand-in/issue/OPS-2/found"}}}),
        "CommentCreate" => json!({"commentCreate": {"success": true}}),
        other => panic!("the stand-in for Linear was asked {other}"),
    };
    json!({"data": data})
}

/// What the daemon answers a client's ask of Linear with, the client's other messages passed over.
async fn linear_ask(client: &mut Client, request: u64, ask: LinearAsk) -> (LinearAnswer, String) {
    client.send(ClientMessage::Linear { request, ask }).await;
    loop {
        let line = client.line().await.expect("the daemon closed the connection");
        if let DaemonMessage::Linear { request: answered, answer } = lithium_protocol::decode(&line).unwrap()
            && answered == request
        {
            return (answer, line);
        }
    }
}

/// Calls the tool `name` with `arguments`, in a session already open, and gives what it said, failing the test if it
/// failed.
async fn issue_tool(bridge: &mut Bridged, name: &str, arguments: Value) -> Value {
    let answer = bridge.ask("tools/call", json!({"name": name, "arguments": arguments})).await;
    assert_eq!(answer["result"]["isError"], false, "{name}: {answer}");
    answer["result"]["structuredContent"].clone()
}

/// The user gives the daemon a key for Linear and binds the thread's project to two teams; an agent then lists the
/// issues of both, reads one, files one in the first team, comments on one in the team its key names, and links it to
/// its thread, each reaching Linear with the user's key, which the user's client is never sent and only the user can
/// read where it is kept.
#[tokio::test(flavor = "multi_thread")]
async fn an_agent_lists_reads_files_and_comments_on_its_projects_linear_issues_with_the_users_key() {
    let (url, asked) = linear_stand_in().await;
    let path = SocketPath::new();
    let (agents, _claude) = agents(&path, Duration::from_millis(5));
    client::start_daemon(&path, agents.reaching_linear_at(url));
    let (mut client, mut thread) = sent(&path.0, HOLD).await;
    // The asks below pass over the thread's events, and the tools that write need its turn running.
    client.follow_until(&mut thread, |thread| thread.running_turn.is_some()).await;

    let (connected, line) = linear_ask(&mut client, 1, LinearAsk::Connect { key: LINEAR_KEY.to_owned() }).await;
    let LinearAnswer::Status { status } = connected else { panic!("not connected: {connected:?}") };
    assert_eq!((status.account.as_deref(), status.teams.len()), (Some("ada"), 2), "{status:?}");
    assert!(!line.contains(LINEAR_KEY), "the client was sent the key: {line}");
    let teams = vec!["ops".to_owned(), "ENG".to_owned()];
    let (bound, line) = linear_ask(&mut client, 2, LinearAsk::Bind { project: thread.project, teams }).await;
    let LinearAnswer::Status { status } = bound else { panic!("not bound: {bound:?}") };
    assert_eq!(status.bindings[0].teams, ["OPS", "ENG"], "{status:?}");
    assert!(!line.contains(LINEAR_KEY), "the client was sent the key: {line}");
    let kept = path.state().join("linear.json");
    assert_eq!(
        std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&kept).unwrap().permissions()) & 0o777,
        0o600
    );

    let mut bridge = Bridged::start(&server(&path).await);
    bridge.initialize().await;
    let listed = issue_tool(&mut bridge, "list_issues", json!({})).await;
    let read = issue_tool(&mut bridge, "read_issue", json!({"key": "ENG-7"})).await;
    let created = issue_tool(&mut bridge, "create_issue", json!({"title": "Found", "labels": ["bug"]})).await;
    let commented = issue_tool(&mut bridge, "comment_on_issue", json!({"key": "ENG-7", "body": "On it."})).await;
    let linked = issue_tool(&mut bridge, "link_issue", json!({"url": "https://linear.app/stand-in/issue/ENG-7"})).await;
    let on_thread = issue_tool(&mut bridge, "list_thread_issues", json!({})).await;

    let keys: Vec<_> =
        listed["issues"].as_array().unwrap().iter().map(|issue| (&issue["key"], &issue["scope"])).collect();
    assert_eq!(keys, [(&json!("ENG-7"), &json!("ENG")), (&json!("OPS-1"), &json!("OPS"))], "{listed}");
    assert_eq!(listed["issues"][0]["projectId"], thread.project.0, "{listed}");
    assert_eq!(
        (&read["displayKey"], &read["writable"], &read["body"]),
        (&json!("ENG-7"), &json!(true), &json!("What is wrong."))
    );
    assert_eq!(
        read["states"],
        json!([{"category": "open", "name": "Todo"}, {"category": "closed", "name": "Done", "closeReason": "completed"}])
    );
    assert_eq!(read["comments"][0]["author"], "ada", "{read}");
    assert_eq!((&created["key"], &created["scope"]), (&json!("OPS-2"), &json!("OPS")), "{created}");
    assert_eq!((&commented["key"], &commented["scope"]), (&json!("ENG-7"), &json!("ENG")), "{commented}");
    assert_eq!(linked["alreadyLinked"], false, "{linked}");
    assert_eq!(on_thread["issues"][0]["displayKey"], "ENG-7", "{on_thread}");
    assert_eq!(on_thread["issues"][0]["source"], "agent", "{on_thread}");
    let asked = asked.lock().unwrap().clone();
    assert!(asked.iter().all(|(authorization, _)| authorization == LINEAR_KEY), "{asked:?}");
    let input = |operation: &str| {
        let found = asked.iter().find(|(_, body)| body["query"].as_str().unwrap().contains(operation));
        found.map(|(_, body)| body["variables"]["input"].clone()).unwrap_or_else(|| panic!("never asked {operation}"))
    };
    let create = input("issueCreate(");
    assert_eq!(
        (&create["teamId"], &create["labelIds"], &create["title"]),
        (&json!("team-ops"), &json!(["label-bug"]), &json!("Found"))
    );
    assert_eq!(input("commentCreate("), json!({"issueId": "issue-eng-7", "body": "On it."}));
    client.follow_until(&mut thread, |thread| !thread.issues.is_empty()).await;
    interrupt(&mut client, &mut thread).await;
}
