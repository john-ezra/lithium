//! Small shell scripts stand in for Claude Code, Codex's app-server, and `agy acp`, so that each program the
//! daemon starts is a process whose group it ends.

use crate::client::{Client, HUNG, Run, SocketPath, code_from, temp_folder, until};
use crate::repository::{folder_beside, git, repository, text};
use lithium_protocol::machines::{MachineAccess, MachinesAnswer, MachinesRequest, WorkSwitches};
use lithium_protocol::tools::ToolsToken;
use lithium_protocol::{
    AccountChange, Attachment, Choice, CommandList, Delivery, ItemKind, LinearAnswer, LinearAsk, Model, ModelList,
    ModelOption, OptionValue, Project, Question, RemoteChild, Reply, RuntimeMode, Selection, SendId, TaskStatus,
    Thread, ThreadId, encode, request,
};
use lithiumd::{
    Agent, Agents, Antigravity, Bridge, Claude, Codex, FromUser, Provider, ProviderParts, REPLY, TestAgent, Turn,
    TurnFuture, TurnStart,
};
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Notify;

const BRIDGE: &str = env!("CARGO_BIN_EXE_lithiumd");

pub const HOLD: &str = "Hold the turn.";
/// Holds the turn until [`let_go`], and then ends it.
pub const WAIT: &str = "Wait to be let go.";
const TAKE_IN: &str = "Take in what is sent.";
const EXIT: &str = "Exit after the turn.";
const STOP: &str = "Stop in the middle of the turn.";
const BUILD: &str = "Wait for the build.";
const STDERR: &str = "Only stderr holds this.";

const RUNS_ON: &str = "stand-in-model";
const LISTED_AS: &str = "stand-in";

const STAND_IN: &str = r#"
OPTIONS=$1
until_made() { while [ ! -e "$1" ] && [ -d "${1%/*}" ]; do sleep 0.05; done; }
read -r init || exit 0
printf '%s\n' '{"type":"control_response","response":{"subtype":"success","request_id":"initialize","response":{}}}'
read -r tools || exit 0
allowed= effort= settings='{}'
while [ "$#" -gt 0 ]; do
    case "$1" in
        --allowedTools) allowed=$2 ;;
        --effort) effort=$2 ;;
        --settings) settings=$2 ;;
    esac
    shift
done
printf '%s\n' "$tools" "$allowed" "$effort" "$settings" > "$OPTIONS.part"
mv "$OPTIONS.part" "$OPTIONS"
printf '%s\n' '{"type":"control_response","response":{"subtype":"success","request_id":"tools","response":{"errors":{}}}}'
while read -r message; do
    case "$message" in *'"subtype":"get_usage"'*) continue ;; esac
    uuid=${message#*\"uuid\":\"}
    uuid=${uuid%%\"*}
    printf '{"type":"system","subtype":"init","claude_code_version":"2.1.332","session_id":"s","model":"stand-in-model","permissionMode":"default","user_message_uuids":["%s"]}\n' "$uuid"
    case "$message" in *"Hold the turn."*) read -r _ || exit 0 ;; esac
    case "$message" in *"Wait to be let go."*) until_made "$OPTIONS.let-go" ;; esac
    case "$message" in *"Take in what is sent."*)
        while read -r sent; do
            case "$sent" in *'"priority":"next"'*) ;; *) break ;; esac
            sent=${sent#*\"uuid\":\"}
            printf '{"type":"system","subtype":"init","claude_code_version":"2.1.332","session_id":"s","model":"stand-in-model","permissionMode":"default","user_message_uuids":["%s"]}\n' "${sent%%\"*}"
        done ;;
    esac
    case "$message" in *"Wait for the build."*)
        printf '{"type":"system","subtype":"background_tasks_changed","tasks":[{"task_id":"build","task_type":"local_bash","description":"Build"},{"task_id":"serve","task_type":"local_bash","description":"Serve"}],"session_id":"s"}\n'
        until_made "$OPTIONS.marked"
        printf '{"type":"assistant","message":{"id":"m","role":"assistant","content":[{"type":"text","text":"Building."}]},"parent_tool_use_id":null,"session_id":"s"}\n'
        printf '{"type":"result","subtype":"success","is_error":false,"result":"Building.","session_id":"s","user_message_uuid":"%s"}\n' "$uuid"
        until_made "$OPTIONS.built"
        printf '{"type":"system","subtype":"task_notification","task_id":"build","status":"completed","summary":"Background command \\"Build\\" completed (exit code 0)","session_id":"s"}\n'
        printf '{"type":"system","subtype":"background_tasks_changed","tasks":[{"task_id":"serve","task_type":"local_bash","description":"Serve"}],"session_id":"s"}\n'
        printf '{"type":"system","subtype":"init","claude_code_version":"2.1.332","session_id":"s","model":"stand-in-model","permissionMode":"default"}\n'
        printf '{"type":"assistant","message":{"id":"n","role":"assistant","content":[{"type":"text","text":"Built."}]},"parent_tool_use_id":null,"session_id":"s"}\n'
        printf '{"type":"result","subtype":"success","is_error":false,"result":"Built.","session_id":"s"}\n'
        continue ;;
    esac
    printf '{"type":"assistant","message":{"id":"m","role":"assistant","content":[{"type":"text","text":"Done."}]},"parent_tool_use_id":null,"session_id":"s"}\n'
    case "$message" in *"Stop in the middle of the turn."*) echo 'Only stderr holds this.' >&2; exit 3 ;; esac
    printf '{"type":"result","subtype":"success","is_error":false,"result":"Done.","session_id":"s","user_message_uuid":"%s"}\n' "$uuid"
    case "$message" in *"Exit after the turn."*) exit 0 ;; esac
done
"#;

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
    *'"method":"config/read"'*) printf '{"id":%s,"result":{"config":{}}}\n' "$id" ;;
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

fn stand_in(script: &'static str, path: &SocketPath) -> impl Fn() -> Command + Send + Sync + 'static {
    let options = options_file(path);
    // Git's sh takes a path apart only at `/`.
    #[cfg(windows)]
    let options = options.to_str().unwrap().replace('\\', "/");
    move || {
        let mut command = Command::new(lithium_testing::sh());
        command.args(["-c", script, "stand-in"]).arg(&options);
        command
    }
}

fn options_file(path: &SocketPath) -> PathBuf {
    path.folder().join("options")
}

/// Lets the turn that [`WAIT`] holds for the daemon at `path` go on to its end.
pub fn let_go(path: &SocketPath) {
    std::fs::write(options_file(path).with_extension("let-go"), "").unwrap();
}

fn effort(id: &str) -> OptionValue {
    OptionValue { id: id.to_owned(), label: id.to_owned(), description: String::new(), default: false }
}

pub fn agents(path: &SocketPath, piece: Duration) -> (Agents, Claude) {
    let agents = Agents::new();
    let bridge = Bridge::new(agents.tools(), BRIDGE.into(), path.0.clone()).unwrap();
    let command = stand_in(STAND_IN, path);
    let claude = Claude::spawning(move || Ok(command())).offering(bridge);
    let registered = claude.clone();
    let listed: lithiumd::Lister = Arc::new(|| {
        let values = vec![effort("low"), effort("high")];
        let offered = ModelOption { id: "effort".to_owned(), label: "Reasoning".to_owned(), values };
        let model =
            Model { id: LISTED_AS.to_owned(), name: LISTED_AS.to_owned(), description: String::new(), project: None };
        Box::pin(std::future::ready(ModelList::Listed {
            models: vec![model],
            options: [(LISTED_AS.to_owned(), vec![offered])].into(),
            default: None,
            resolved: [(LISTED_AS.to_owned(), vec![RUNS_ON.to_owned()])].into(),
        }))
    });
    let agents = agents
        .register_choosing("claude", move |folder, kept| Box::new(registered.agent(folder, kept)), listed)
        .register("test", move |_, _| Box::new(TestAgent::new(piece)));
    (agents, claude)
}

fn path_variable() -> (std::ffi::OsString, std::ffi::OsString) {
    ("PATH".into(), std::env::var_os("PATH").unwrap())
}

fn start_daemon(path: &SocketPath) -> Claude {
    let (agents, claude) = agents(path, Duration::from_millis(5));
    crate::client::start_daemon(path, agents);
    claude
}

async fn options(path: &SocketPath) -> Value {
    let options = until("started an adapter", async || std::fs::read_to_string(options_file(path)).ok()).await;
    let mut lines = options.lines();
    let mut request: Value = serde_json::from_str(lines.next().unwrap()).unwrap();
    if request["request"]["subtype"] == "mcp_set_servers" {
        let allowed = lines.next().unwrap().split(',').collect::<Vec<_>>();
        let effort = lines.next().unwrap();
        let settings: Value = serde_json::from_str(lines.next().unwrap()).unwrap();
        return json!({"mcpServers":request["request"]["servers"].take(), "allowedTools":allowed,
            "effort":effort,"settings":settings});
    }
    request
}

pub async fn server(path: &SocketPath) -> Value {
    options(path).await["mcpServers"]["lithium"].clone()
}

fn token_of(server: &Value) -> String {
    server["env"]["LITHIUM_TOOLS"].as_str().unwrap().to_owned()
}

async fn sent(path: &Path, text: &str) -> (Client, Thread) {
    sent_to(path, "claude", text).await
}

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
        .send(request::Send {
            agent: None,
            steer: None,
            attachments: Vec::new(),
            thread: thread.id,
            text: text.to_owned(),
            send_id,
            selection,
        })
        .await;
}

async fn interrupt(client: &mut Client, thread: &mut Thread) {
    client.follow_until(thread, |thread| thread.running_turn.is_some()).await;
    let turn = thread.running_turn.unwrap();
    client.send(request::Interrupt { thread: thread.id, turn }).await;
    client.follow_until(thread, |thread| thread.running_turn.is_none()).await;
}

pub struct Bridged {
    child: Child,
    input: ChildStdin,
    output: Lines<BufReader<ChildStdout>>,
    next: u64,
}

impl Bridged {
    pub fn start(server: &Value) -> Self {
        let mut command = Command::new(server["command"].as_str().unwrap());
        command.args(server["args"].as_array().unwrap().iter().map(|argument| argument.as_str().unwrap()));
        command.env_clear();
        for (name, value) in server["env"].as_object().unwrap() {
            command.env(name, value.as_str().unwrap());
        }
        Self::spawn(command)
    }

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

    async fn line(&mut self) -> Option<String> {
        tokio::time::timeout(HUNG, self.output.next_line()).await.expect("the bridge said nothing").unwrap()
    }

    pub async fn ask(&mut self, method: &str, params: Value) -> Value {
        self.next += 1;
        let id = self.next;
        self.write(&encode(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))).await;
        let answer: Value = serde_json::from_str(&self.line().await.expect("the bridge ended")).unwrap();
        assert_eq!(answer["id"], id, "{answer}");
        answer
    }

    pub async fn initialize(&mut self) -> Value {
        let params = json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": "a test", "version": "1"},
        });
        let answer = self.ask("initialize", params).await;
        self.write(&encode(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))).await;
        answer
    }

    async fn capabilities(&mut self) -> Value {
        self.initialize().await;
        self.ask("tools/call", json!({"name": "orchestrator_capabilities", "arguments": {}})).await
    }

    async fn delegate(&mut self, arguments: Value) -> Value {
        self.ask("tools/call", json!({"name": "delegate_task", "arguments": arguments})).await["result"].clone()
    }

    async fn ended(mut self) -> ExitStatus {
        drop(self.input);
        tokio::time::timeout(HUNG, self.child.wait()).await.expect("the bridge never ended").unwrap()
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires Chromium or Google Chrome on the thread's machine"]
async fn the_agent_can_inspect_the_live_tab_only_while_the_user_shares_it() {
    use lithium_protocol::{BrowserAction, BrowserEvent, BrowserSize, Streamed};

    let path = SocketPath::new();
    let _claude = start_daemon(&path);
    let (mut client, mut thread) = sent(&path.0, HOLD).await;
    let mut bridge = Bridged::start(&server(&path).await);
    bridge.initialize().await;
    let mut viewer = Client::join(&path.0).await;
    let size = BrowserSize { width: 800, height: 600, scale_percent: 100 };
    let stream = viewer.subscribe(request::OpenBrowser { thread: thread.id, size }).await.unwrap();
    let Streamed::Item(BrowserEvent::State { session, .. }) = viewer.streamed::<request::OpenBrowser>(stream).await
    else {
        panic!("could not start the browser");
    };
    let input = |action| request::BrowserInput { thread: thread.id, session, action };
    let inspect = || json!({"name":"thread_browser", "arguments":{"action":"inspect"}});
    assert_eq!(bridge.ask("tools/call", inspect()).await["result"]["isError"], true);
    viewer.call(input(BrowserAction::AllowAgent(true))).await.unwrap();
    assert_eq!(bridge.ask("tools/call", inspect()).await["result"]["structuredContent"]["width"], size.width);
    viewer.call(input(BrowserAction::AllowAgent(false))).await.unwrap();
    assert_eq!(bridge.ask("tools/call", inspect()).await["result"]["isError"], true);
    viewer.call(input(BrowserAction::Close)).await.unwrap();
    interrupt(&mut client, &mut thread).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_program_reaches_the_daemons_tools_through_the_bridge_and_is_told_what_it_can_delegate_to() {
    let path = SocketPath::new();
    let _claude = start_daemon(&path);
    let (mut client, mut thread) = sent(&path.0, HOLD).await;
    let options = options(&path).await;
    let server = &options["mcpServers"]["lithium"];

    assert_eq!(options["mcpServers"].as_object().map(|servers| servers.len()), Some(1), "{options}");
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
    // What Claude Code runs unasked whatever the mode is what the daemon tells every program only reads. Linear's
    // tools are allowed so before a thread is told of them, as this one, whose project has no team, is not.
    let allowed = options["allowedTools"].as_array().unwrap();
    let runs_unasked = |name: &str| allowed.contains(&json!(format!("mcp__lithium__{name}")));
    let tools = listed["result"]["tools"].as_array().unwrap().iter();
    let reads = |tool: &Value| tool["annotations"]["readOnlyHint"] == true;
    assert!(tools.clone().all(|tool| runs_unasked(tool["name"].as_str().unwrap()) == reads(tool)), "{options}");
    assert!(runs_unasked("thread_read") && runs_unasked("read_issue"), "{options}");
    assert!(!runs_unasked("pull_request_merge") && !runs_unasked("create_issue"), "{options}");
    let answer = bridge.ask("tools/call", json!({"name": "orchestrator_capabilities", "arguments": {}})).await;

    let result = &answer["result"];
    let said = &result["structuredContent"];
    assert_eq!(result["isError"], false, "{answer}");
    let caller = json!({
        "thread": thread.id.0,
        "agent": "claude",
        "model": null,
        "options": {},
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

#[tokio::test(flavor = "multi_thread")]
async fn codex_is_given_the_daemons_tools_and_a_call_from_it_is_answered() {
    let path = SocketPath::new();
    let agents = Agents::new();
    let bridge = Bridge::new(agents.tools(), BRIDGE.into(), path.0.clone()).unwrap();
    let codex = Codex::spawning(stand_in(CODEX, &path), [path_variable()]).offering(bridge);
    crate::client::start_daemon(
        &path,
        agents.register("codex", move |folder, kept| Box::new(codex.agent(folder, kept))),
    );
    let (mut client, mut thread) = sent_to(&path.0, "codex", HOLD).await;
    let started = options(&path).await;
    let config = started["params"]["config"].as_object().unwrap();

    let names: Vec<_> = config.keys().collect();
    assert_eq!(names, ["tools.update_plan.enabled", "mcp_servers.lithium", "mcp_servers.lithium-direct"], "{started}");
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

#[tokio::test(flavor = "multi_thread")]
async fn antigravity_is_given_the_daemons_tools_and_a_call_from_it_is_answered() {
    let path = SocketPath::new();
    let agents = Agents::new();
    let bridge = Bridge::new(agents.tools(), BRIDGE.into(), path.0.clone()).unwrap();
    let antigravity = Antigravity::spawning(stand_in(AGY, &path)).offering(bridge);
    let agents = agents.register("antigravity", move |folder, kept| Box::new(antigravity.agent(folder, kept)));
    crate::client::start_daemon(&path, agents);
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

#[tokio::test(flavor = "multi_thread")]
async fn a_token_the_daemon_never_issued_is_refused() {
    let path = SocketPath::new();
    let _claude = start_daemon(&path);
    let mut bridge = Bridged::with_token(&path, &ToolsToken::new().unwrap().to_string());

    // The bridge may have ended, refused, before the line is written.
    let _ = bridge.input.write_all(&encode(&json!({"jsonrpc": "2.0", "id": 1, "method": "ping"}))).await;
    let _ = bridge.input.flush().await;

    assert_eq!(bridge.line().await, None);
    assert_eq!(bridge.ended().await.code(), Some(1));
}

/// Has a copy of this test's own process hold the conversation whose log it checks.
const CONVERSING: &str = "LITHIUM_TEST_TOOLS_CONVERSING";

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
    let current = std::thread::current();
    let name = current.name().unwrap();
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

fn files_under(directory: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() { files.extend(files_under(&path)) } else { files.push(path) }
    }
    files
}

fn started(answer: &Value) -> (u64, ThreadId) {
    assert_eq!(answer["isError"], false, "{answer}");
    let said = &answer["structuredContent"];
    (said["taskId"].as_u64().unwrap(), ThreadId(said["childThreadId"].as_u64().unwrap()))
}

fn told(thread: &Thread, task: u32) -> Option<String> {
    let Some(Delivery::Wake(message)) = thread.task(task)?.delivered else { return None };
    let at = thread.items.iter().position(|item| item.id == message)?;
    let answered = thread.running_turn.is_none() && thread.items[at + 1..].iter().any(|item| item.text == "Done.");
    answered.then(|| thread.items[at].text.clone())
}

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

/// Asks which library once told to, and ends its turn with the reply it was given.
struct Asks(Arc<Notify>);

impl Agent for Asks {
    fn run_turn<'a>(&'a mut self, _start: TurnStart<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
        Box::pin(async move {
            self.0.notified().await;
            let choice = |label: &str| Choice { label: label.to_owned(), description: String::new() };
            let (header, text) = ("Library".to_owned(), "Which library?".to_owned());
            let question =
                Question { header, text, choices: vec![choice("date-fns"), choice("Luxon")], several: false };
            let asked = turn.ask_questions(vec![question]);
            loop {
                match turn.from_user().await {
                    FromUser::Reply { questions, replies } if questions == asked.id() => {
                        turn.say(ItemKind::AssistantText, &format!("{replies:?}"));
                        return Ok(());
                    }
                    FromUser::Interrupt => return Ok(()),
                    _ => {}
                }
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_supervised_child_is_supervised_before_its_agent_takes_the_task() {
    let path = SocketPath::new();
    let (agents, _claude) = agents(&path, Duration::ZERO);
    let agents = agents.register_choosing("asks", |_, _| Box::new(Asks(Arc::default())), TestAgent::lister());
    crate::client::start_daemon(&path, agents);
    let (mut client, mut thread) = sent(&path.0, HOLD).await;
    let mut bridge = Bridged::start(&server(&path).await);
    bridge.initialize().await;

    let task = json!({"task": "Pick a library.", "target": {"agent": "asks"}, "runtimeMode": "approval-required"});
    let (_, child) = started(&bridge.delegate(task).await);
    let child = Client::join(&path.0).await.open(child).await;
    interrupt(&mut client, &mut thread).await;

    assert_eq!(child.selection.map(|choice| choice.mode), Some(RuntimeMode::ApprovalRequired));
}

/// Reads the question `told` names and answers it, as the agent it was told to would. Returns what was read.
async fn answer_as_told(bridge: &mut Bridged, child: ThreadId, told: &str) -> Value {
    let request = told.split("requestId ").nth(1).map(|rest| rest.split(|c: char| !c.is_ascii_digit()).next().unwrap());
    let request: u64 = request.and_then(|id| id.parse().ok()).unwrap_or_else(|| panic!("no request id in: {told}"));
    let mut call = async |action: &str, answers: Value| {
        let arguments = json!({"action": action, "threadId": child.0, "requestId": request, "answers": answers});
        bridge.ask("tools/call", json!({"name": "pending_request", "arguments": arguments})).await["result"].clone()
    };
    let read = call("read", json!({})).await;
    let answered = call("respond", json!({"0": "Luxon"})).await;
    assert_eq!(answered["isError"], false, "{answered}");
    read
}

/// Without the wake the child would go on asking, its task open, with nothing in its parent to say so. The task is
/// titled so that the stand-in holds the turn the wake opens, as an agent's turn lasts while it answers.
#[tokio::test(flavor = "multi_thread")]
async fn a_question_a_delegated_child_asks_wakes_its_idle_parent_whose_answer_lets_the_task_finish() {
    let (path, ask) = (SocketPath::new(), Arc::new(Notify::new()));
    let told_to = ask.clone();
    let agents = agents(&path, Duration::from_millis(5)).0;
    crate::client::start_daemon(&path, agents.register("asks", move |_, _| Box::new(Asks(told_to.clone()))));
    let (mut client, mut thread) = sent(&path.0, HOLD).await;
    let mut bridge = Bridged::start(&server(&path).await);
    bridge.initialize().await;
    let task = json!({"task": "Pick a library.", "title": HOLD, "target": {"agent": "asks"}});
    let (_, child) = started(&bridge.delegate(task).await);
    interrupt(&mut client, &mut thread).await;

    ask.notify_one();
    let woken = |thread: &Thread| thread.running_turn.filter(|turn| thread.asked_by(*turn).is_some());
    client.follow_until(&mut thread, |thread| woken(thread).is_some()).await;
    let wake = thread.items.iter().find(|item| Some(item.id) == woken(&thread)).unwrap().text.clone();
    let read = answer_as_told(&mut bridge, child, &wake).await;
    client.follow_until(&mut thread, |thread| thread.task(1).is_some_and(|task| task.ended.is_some())).await;
    // The question's wake left the task's end to be told by a wake of its own, once the turn that answered is over.
    let delivered = thread.task(1).unwrap().delivered;
    assert_eq!(delivered, None, "the question's wake took the place of the one that tells the task's end");
    interrupt(&mut client, &mut thread).await;
    let end_told = |thread: &Thread| matches!(thread.task(1).unwrap().delivered, Some(Delivery::Wake(by)) if thread.asked_by(by).is_none());
    client.follow_until(&mut thread, end_told).await;

    assert!(wake.starts_with(&format!("Delegated task 1 ({HOLD}) in child thread {} ", child.0)), "{wake}");
    assert!(wake.contains(&format!("threadId {} ", child.0)), "{wake}");
    assert_eq!(thread.question_wakes.len(), 1, "{:?}", thread.question_wakes);
    assert_eq!(read["structuredContent"]["questions"][0]["question"], "Which library?", "{read}");
    let ended = thread.task(1).unwrap().ended.clone().unwrap();
    let text = format!("{:?}", [Reply::Chose(vec![1])]);
    let chose = Attachment::Inline { media_type: "text/markdown".to_owned(), text };
    assert_eq!((ended.status, ended.result), (TaskStatus::Completed, chose));
}

/// Told only once its turn is over, a parent at work leaves its child stopped for the rest of that turn, with nothing
/// to show for it but time lost. The stand-in takes in what is sent into its turn, as Claude Code does between tool
/// calls, and the answer is given with the parent's own tools while that turn still runs.
#[tokio::test(flavor = "multi_thread")]
async fn a_question_a_delegated_child_asks_joins_the_turn_its_parent_runs_which_answers_it_there() {
    let (path, ask) = (SocketPath::new(), Arc::new(Notify::new()));
    let told_to = ask.clone();
    let agents = agents(&path, Duration::from_millis(5)).0;
    crate::client::start_daemon(&path, agents.register("asks", move |_, _| Box::new(Asks(told_to.clone()))));
    let (mut client, mut thread) = sent(&path.0, TAKE_IN).await;
    let mut bridge = Bridged::start(&server(&path).await);
    bridge.initialize().await;
    let (_, child) = started(&bridge.delegate(json!({"task": "Pick a library.", "target": {"agent": "asks"}})).await);
    client.follow_until(&mut thread, |thread| thread.running_turn.is_some()).await;
    let turn = thread.running_turn;

    ask.notify_one();
    let told = |thread: &Thread| thread.items.iter().find(|item| thread.asked_by(item.id).is_some()).cloned();
    client.follow_until(&mut thread, |thread| told(thread).is_some()).await;
    let joined = (thread.running_turn, thread.turns.len(), thread.waiting.len());
    answer_as_told(&mut bridge, child, &told(&thread).unwrap().text).await;
    client.follow_until(&mut thread, |thread| thread.task(1).is_some_and(|task| task.ended.is_some())).await;
    let answered_in = thread.running_turn;
    interrupt(&mut client, &mut thread).await;
    let end_told = |thread: &Thread| matches!(thread.task(1).unwrap().delivered, Some(Delivery::Wake(by)) if thread.asked_by(by).is_none());
    client.follow_until(&mut thread, end_told).await;

    assert_eq!(joined, (turn, 1, 0), "the question was not told in the turn that ran");
    assert_eq!(answered_in, turn, "the turn that was told did not last to answer");
    assert_eq!(thread.question_wakes.len(), 1, "{:?}", thread.question_wakes);
    assert_eq!(thread.task(1).unwrap().ended.as_ref().map(|ended| ended.status), Some(TaskStatus::Completed));
}

/// Of the two commands the stand-in leaves running, the child waits for the one that ends; the other is as a server
/// it leaves running, which holds nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_task_whose_child_waits_for_a_background_command_ends_with_what_the_child_says_once_woken() {
    let path = SocketPath::new();
    let _claude = start_daemon(&path);
    let (mut client, mut thread) = sent(&path.0, HOLD).await;
    let mut bridge = Bridged::start(&server(&path).await);
    bridge.initialize().await;
    std::fs::remove_file(options_file(&path)).unwrap();
    let made = |gate: &str| std::fs::write(options_file(&path).with_extension(gate), "").unwrap();

    let (_, child) = started(&bridge.delegate(json!({"task": BUILD, "target": {"agent": "claude"}})).await);
    let mut child_client = Client::join(&path.0).await;
    let mut child_thread = child_client.open(child).await;
    child_client.follow_until(&mut child_thread, |child| child.commands.len() == 2).await;
    let mut child_bridge = Bridged::start(&server(&path).await);
    child_bridge.initialize().await;
    let waiting = json!({"name": "background_wait", "arguments": {"taskIds": ["build"]}});
    let marked = child_bridge.ask("tools/call", waiting).await;
    made("marked");
    child_client.follow_until(&mut child_thread, |child| child.running_turn.is_none()).await;
    made("built");
    client.follow_until(&mut thread, |thread| thread.task(1).is_some_and(|task| task.ended.is_some())).await;

    assert_eq!(marked["result"]["structuredContent"], json!({"matched": ["build"], "unmatched": []}), "{marked}");
    let ended = thread.task(1).unwrap().ended.clone().unwrap();
    assert_eq!(ended.status, TaskStatus::Completed);
    assert_eq!(ended.result, Attachment::Inline { media_type: "text/markdown".to_owned(), text: "Built.".to_owned() });
}

#[tokio::test(flavor = "multi_thread")]
async fn a_remote_task_reports_the_same_wait_as_its_child_and_only_delivers_the_build_result() {
    let (path, far) = (SocketPath::new(), SocketPath::new());
    let (_claude, mut there, project) = reaching(&path, &far).await;
    let (mut client, mut thread) = sent(&path.0, HOLD).await;
    let mut bridge = Bridged::start(&server(&path).await);
    bridge.initialize().await;
    let target = json!({"environmentId":"Mac mini", "projectId":project.id.0, "agent":"claude"});
    let task = bridge.delegate(json!({"title":"Prepare release","task":BUILD,"target":target})).await;
    let child = ThreadId(task["structuredContent"]["remoteChild"]["threadId"].as_u64().unwrap());
    let mut held = there.open(child).await;
    there.follow_until(&mut held, |t| t.commands.len() == 2).await;
    let mut child_bridge = Bridged::start(&server(&far).await);
    child_bridge.initialize().await;
    let marked =
        child_bridge.ask("tools/call", json!({"name":"background_wait","arguments":{"taskIds":["build"]}})).await;
    assert_eq!(marked["result"]["structuredContent"]["matched"], json!(["build"]));
    let release = |gate: &str| std::fs::write(options_file(&far).with_extension(gate), "").unwrap();
    release("marked");
    there.follow_until(&mut held, |t| t.running_turn.is_none()).await;
    let call = |name: &str, arguments| json!({"name":name,"arguments":arguments});
    let detail =
        bridge.ask("tools/call", call("thread_read", json!({"environmentId":"Mac mini","threadId":child.0}))).await;
    let status = bridge.ask("tools/call", call("task_status", json!({"taskId":1}))).await;
    let detail = &detail["result"]["structuredContent"]["thread"];
    let status = &status["result"]["structuredContent"];
    interrupt(&mut client, &mut thread).await;
    release("built");
    client.follow_until(&mut thread, |t| told(t, 1).is_some()).await;
    assert_eq!(
        thread.task(1).unwrap().ended.as_ref().unwrap().result,
        Attachment::Inline { media_type: "text/markdown".into(), text: "Built.".into() }
    );
    assert_eq!(detail["status"], "waiting");
    assert_eq!(status["status"], detail["status"]);
    assert_eq!(status["workState"], "waiting_for_command");
    assert_eq!(status["activity"], detail["activity"]);
    assert_eq!(status["activityCurrent"], true);
    let commands = detail["activity"]["commands"].as_array().unwrap();
    let awaited = |id: &str| commands.iter().find(|c| c["id"] == id).unwrap()["awaited"].as_bool().unwrap();
    assert!(awaited("build"));
    assert!(!awaited("serve"));
}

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

async fn reaching(path: &SocketPath, far: &SocketPath) -> (Claude, Client, Project) {
    reaching_at(path, far, "127.0.0.1:0".parse().unwrap()).await
}

async fn reaching_at(path: &SocketPath, far: &SocketPath, listen: SocketAddr) -> (Claude, Client, Project) {
    reaching_with(path, far, agents(far, Duration::from_millis(5)).0, listen).await
}

/// `there` are the agents of the machine reached.
async fn reaching_with(
    path: &SocketPath,
    far: &SocketPath,
    there: Agents,
    listen: SocketAddr,
) -> (Claude, Client, Project) {
    let claude = start_daemon(path);
    crate::client::start_daemon_listening(far, there, listen);
    let (there, project) = paired(path, far).await;
    (claude, there, project)
}

/// Pairs the daemon at `path` with the one listening at `far`, which is given a project.
async fn paired(path: &SocketPath, far: &SocketPath) -> (Client, Project) {
    let (code, address) = code_from(far, "Framework").await;
    let pair = MachinesRequest::Pair { access: None, name: "Mac mini".to_owned(), address, alternates: vec![], code };
    assert_eq!(Client::ask_machines(&path.0, &pair).await, MachinesAnswer::Done);
    let mut there = Client::join(&far.0).await;
    let project = there.call(request::AddProject { folder: temp_folder() }).await.expect("no project there");
    let project = Client::project(&far.0, project).await;
    (there, project)
}

async fn checkout(path: &SocketPath, source: &Path, folder: &Path) -> Value {
    let (mut client, thread) = Client::with_thread(&path.0, "claude", text(source)).await;
    send(&mut client, &thread, HOLD).await;
    let mut bridge = Bridged::start(&server(path).await);
    bridge.initialize().await;
    let arguments = json!({"environmentId": "Mac mini", "folder": folder});
    bridge.ask("tools/call", json!({"name":"project_checkout","arguments": arguments})).await["result"].clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_linked_checkout_keeps_the_source_machines_sign_in_out_of_the_clone() {
    let (home, far) = (SocketPath::new(), SocketPath::new());
    let source = repository(&home, "source");
    let remote = "https://example.test/org/project.git";
    let with_user = "https://someone@example.test/org/project.git";
    git(&source, &["remote", "add", "origin", with_user]);
    let settings = far.folder().join("gitconfig");
    // Both spellings resolve locally, even if the user was wrongly carried over.
    let config = format!(
        "[url \"{}\"]\n insteadOf = {remote}\n insteadOf = {with_user}\n",
        lithium_testing::slashed(text(&source))
    );
    std::fs::write(&settings, config).unwrap();
    let _claude = start_daemon(&home);
    let (worker, _worker) = agents(&far, Duration::from_millis(5));
    let listening = "127.0.0.1:0".parse().unwrap();
    crate::client::start_daemon_listening_with(&far, worker, listening, lithiumd::Git::with_settings(settings));
    let (code, address) = code_from(&far, "Framework").await;
    let pair = MachinesRequest::Pair { access: None, name: "Mac mini".to_owned(), address, alternates: vec![], code };
    assert_eq!(Client::ask_machines(&home.0, &pair).await, MachinesAnswer::Done);
    let folder = far.folder().join("clone");

    let made = checkout(&home, &source, &folder).await;
    assert_eq!(made["isError"], false, "{made}");
    assert_eq!(git(&folder, &["config", "--get", "remote.origin.url"]), remote);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_linked_checkout_cannot_register_another_repository_as_this_project() {
    let (home, far) = (SocketPath::new(), SocketPath::new());
    let (_claude, mut there, _) = reaching(&home, &far).await;
    let source = repository(&home, "source");
    let target = repository(&far, "other");
    git(&source, &["remote", "add", "origin", "git@example.test:org/project.git"]);
    git(&target, &["remote", "add", "origin", "git@example.test:org/other.git"]);

    let refused = checkout(&home, &source, &target).await;
    assert_eq!(refused["isError"], true, "{refused}");
    assert!(!there.workspace().await.projects.iter().any(|p| p.folder == text(&target)));
}

/// The access of two machines alone decides where an agent works, and a machine's work switches what it starts and for
/// whom. A machine that took no task though its switch is on would do none of the work it is in the group for. An agent
/// that reached out of limited access, or into a machine whose switch is off, would work where the user set that none
/// does, and so would a user's thread started on a machine set to run none.
#[tokio::test(flavor = "multi_thread")]
async fn agents_work_out_of_full_access_alone_and_a_machine_takes_only_the_work_its_switches_allow() {
    let (here, far) = (SocketPath::new(), SocketPath::new());
    let loopback: SocketAddr = "127.0.0.1:0".parse().unwrap();
    // Both listen, so that an agent with limited access is refused for that and not for want of somewhere to dial.
    let (agents_here, _claude) = agents(&here, Duration::from_millis(5));
    crate::client::start_daemon_listening(&here, agents_here, loopback);
    crate::client::start_daemon_listening(&far, agents(&far, Duration::from_millis(5)).0, loopback);
    let (code, address) = code_from(&here, "Mac mini").await;
    let pair = MachinesRequest::Pair { access: None, name: "Framework".to_owned(), address, alternates: vec![], code };
    assert_eq!(Client::ask_machines(&far.0, &pair).await, MachinesAnswer::Done);
    wait_for_address(&here, "Mac mini").await;
    let added = async |path: &SocketPath| {
        let folder = temp_folder();
        let project = Client::join(&path.0).await.call(request::AddProject { folder: folder.clone() }).await;
        (project.expect("no project").0, folder)
    };
    let ((project_here, _), (project_there, folder_there)) = (added(&here).await, added(&far).await);
    let task = |machine: &str, project: u64| json!({"task": "Say hello.", "target": {"environmentId": machine, "projectId": project, "agent": "test"}});
    // Whether the agent is offered the other machine and its task is taken there.
    let works = async |bridge: &mut Bridged, machine: &str, project: u64| {
        let answer = bridge.ask("tools/call", json!({"name": "environment_links", "arguments": {}})).await;
        let links = answer["result"]["structuredContent"]["links"].as_array().cloned().unwrap_or_default();
        let offered = links.iter().any(|link| link["environmentId"] == machine);
        (offered, bridge.delegate(task(machine, project)).await["isError"] == false)
    };
    // Asked of the far machine itself through this one's link to it: a task as this daemon hands one over for an
    // agent, and a thread as this machine's interface starts one for the user.
    let starts_there = async |delegated: bool| {
        let mut linked = Client::join_on(&here.0, "Mac mini").await;
        let (agent, folder, send_id) = (Some("test".to_owned()), folder_there.clone(), SendId::new().unwrap());
        let start = request::Start { agent, selection: None, folder, worktree: None, first: None, send_id };
        match delegated {
            true => linked.opened(request::StartTask { start, for_workflow: false }).await.is_ok(),
            false => linked.opened(start).await.is_ok(),
        }
    };
    let (_client, _thread) = sent(&here.0, HOLD).await;
    let mut bridge = Bridged::start(&server(&here).await);
    bridge.initialize().await;
    let (_client_there, _thread_there) = sent(&far.0, HOLD).await;
    let mut from_far = Bridged::start(&server(&far).await);
    from_far.initialize().await;

    let full = |run_threads, take_work| MachineAccess::Full(WorkSwitches { run_threads, take_work });
    // The far machine's access, then whether this machine's agents work on it, and whether it starts a thread there
    // for the user.
    for (access, takes_work, runs_threads) in [
        (full(true, true), true, true),
        (MachineAccess::Limited, true, false),
        (full(false, false), false, false),
        (full(true, false), false, true),
        (full(false, true), true, false),
    ] {
        let set = MachinesRequest::SetAccess { machine: Some("Mac mini".to_owned()), access };
        let held = MachinesAnswer::Access { machine: Some("Mac mini".to_owned()), access };
        assert_eq!(Client::ask_machines(&here.0, &set).await, held);
        // The hub decides. The far machine hears of it a moment later, and then drops the connections it had.
        until("the far machine heard its access", async || {
            let standing = Client::ask_machines(&far.0, &MachinesRequest::Reachability).await;
            matches!(standing, MachinesAnswer::Reachability { access: heard, .. } if heard == access).then_some(())
        })
        .await;
        // It dials this machine again once it has full access, so its agent's work here is waited for.
        let sends = access.has_full_access();
        until("the far machine's agent worked here only out of full access", async || {
            (works(&mut from_far, "Framework", project_here).await == (sends, sends)).then_some(())
        })
        .await;
        let into = works(&mut bridge, "Mac mini", project_there).await;
        assert_eq!(into, (takes_work, takes_work), "this machine's agent, with {access:?} there");
        assert_eq!(starts_there(true).await, takes_work, "a task handed to the machine itself, with {access:?}");
        assert_eq!(starts_there(false).await, runs_threads, "a thread of the user's, with {access:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn switching_a_machine_off_tells_the_task_delegated_there_to_stop_and_refuses_another_until_it_is_on() {
    let (path, far) = (SocketPath::new(), SocketPath::new());
    let loopback = "127.0.0.1:0".parse().unwrap();
    let (agents_here, _claude) = agents(&path, Duration::from_millis(5));
    crate::client::start_daemon_listening(&path, agents_here, loopback);
    crate::client::start_daemon_listening(&far, agents(&far, Duration::from_millis(5)).0, loopback);
    let project = Client::join(&far.0).await.call(request::AddProject { folder: temp_folder() }).await.unwrap();
    let (code, address) = crate::client::invitation(&path, "Mac mini", MachineAccess::Limited).await;
    let pair = MachinesRequest::Pair {
        access: Some(MachineAccess::Limited),
        name: "Framework".to_owned(),
        address,
        alternates: vec![],
        code,
    };
    assert_eq!(Client::ask_machines(&far.0, &pair).await, MachinesAnswer::Done);
    wait_for_address(&path, "Mac mini").await;
    let switch = |on| MachinesRequest::Switch { name: "Mac mini".to_owned(), on };
    let switched = |told| MachinesAnswer::Switched { told, not_told: 0 };
    let (mut client, mut thread) = sent(&path.0, HOLD).await;
    let mut bridge = Bridged::start(&server(&path).await);
    bridge.initialize().await;
    // Its agent there holds the turn until it is interrupted.
    let target = json!({"environmentId": "Mac mini", "projectId": project.0, "agent": "claude"});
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

async fn wait_for_address(path: &SocketPath, name: &str) {
    until("learned where to send work", async || {
        let MachinesAnswer::Machines { members, .. } = Client::ask_machines(&path.0, &MachinesRequest::List).await
        else {
            return None;
        };
        members.iter().any(|member| member.name == name && member.can_be_dialed()).then_some(())
    })
    .await;
}

async fn introduced(path: &SocketPath, far: &SocketPath, child: Agents) -> (SocketPath, Claude) {
    let hub = SocketPath::new();
    let loopback: SocketAddr = "127.0.0.1:0".parse().unwrap();
    crate::client::start_daemon_listening(&hub, agents(&hub, Duration::from_millis(5)).0, loopback);
    crate::client::start_daemon_listening(far, child, loopback);
    let claude = start_daemon(path);
    for (member, name) in [(far, "Mac mini"), (path, "Framework")] {
        let (code, address) = code_from(&hub, name).await;
        let pair = MachinesRequest::Pair { access: None, name: "Hub".to_owned(), address, alternates: vec![], code };
        assert_eq!(Client::ask_machines(&member.0, &pair).await, MachinesAnswer::Done);
    }
    until("worker knows the controller", async || {
        let MachinesAnswer::Machines { members, .. } = Client::ask_machines(&far.0, &MachinesRequest::List).await
        else {
            return None;
        };
        members.iter().any(|m| m.name == "Framework").then_some(())
    })
    .await;
    wait_for_address(path, "Mac mini").await;
    (hub, claude)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_task_delegated_to_a_paired_machine_runs_there_and_its_result_wakes_the_parent() {
    let (path, far) = (SocketPath::new(), SocketPath::new());
    let (hub, _claude) = introduced(&path, &far, agents(&far, Duration::from_millis(5)).0).await;
    // No client needs to stay open for the delegation to reuse the work connection.
    drop(Client::join_on(&path.0, "Mac mini").await);
    drop(hub);
    let mut there = Client::join(&far.0).await;
    let added = there.call(request::AddProject { folder: temp_folder() }).await.unwrap();
    let project = Client::project(&far.0, added).await;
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
    let owner = task.member.clone().expect("reconnecting a task needs its original owner");
    let named = RemoteChild { machine: "Mac mini".to_owned(), member: Some(owner), thread: child.id };
    assert_eq!(here[0].remote_children, [named]);

    client.call(request::RemoveProject { project: thread.project }).await.unwrap();
    let archived = Client::join(&far.0).await.open(child.id).await;
    assert!(archived.place.archived.is_some(), "the remote subagent became a standalone thread");
    assert_eq!(archived.items, child.items);
}

/// Holds its first turn until a message is steered into it, and answers every later turn at once.
struct TakesSteer(bool);

impl Agent for TakesSteer {
    fn run_turn<'a>(&'a mut self, _start: TurnStart<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
        Box::pin(async move {
            turn.handing_over()?;
            if std::mem::replace(&mut self.0, true) {
                turn.say(ItemKind::AssistantText, "Followed up.");
                return Ok(());
            }
            turn.say(ItemKind::AssistantText, "Working.");
            loop {
                match turn.from_user().await {
                    FromUser::Steer(message) if turn.steer(message).is_some() => {
                        turn.steered(message);
                        turn.say(ItemKind::AssistantText, "Steered.");
                        return Ok(());
                    }
                    FromUser::Interrupt => return Ok(()),
                    _ => {}
                }
            }
        })
    }
}

/// A message that reached only this machine's threads would leave a task on another machine to run to its end
/// unredirected, and a follow-up to it answered there with nothing here to say so.
#[tokio::test(flavor = "multi_thread")]
async fn a_parent_steers_its_running_child_on_another_machine_and_a_message_after_its_end_is_a_new_task() {
    let (path, far) = (SocketPath::new(), SocketPath::new());
    let there = agents(&far, Duration::from_millis(5)).0.register("steered", |_, _| Box::new(TakesSteer(false)));
    let (hub, _claude) = introduced(&path, &far, there).await;
    let mut there = Client::join(&far.0).await;
    let added = there.call(request::AddProject { folder: temp_folder() }).await.unwrap();
    let project = Client::project(&far.0, added).await;
    let (mut client, mut thread) = sent(&path.0, HOLD).await;
    let mut bridge = Bridged::start(&server(&path).await);
    bridge.initialize().await;
    let target = json!({"environmentId": "Mac mini", "projectId": project.id.0, "agent": "steered"});
    let task = bridge.delegate(json!({"task": "Say hello.", "target": target})).await;
    let child = ThreadId(task["structuredContent"]["remoteChild"]["threadId"].as_u64().unwrap());
    let mut held = there.open(child).await;
    there.follow_until(&mut held, |child| child.running_turn.is_some()).await;
    let first = held.running_turn.unwrap();
    let mut send = async |message: &str| {
        let arguments = json!({"environmentId": "Mac mini", "threadId": child.0, "message": message});
        let answer = bridge.ask("tools/call", json!({"name": "thread_send", "arguments": arguments})).await;
        assert_eq!(answer["result"]["isError"], false, "{answer}");
        answer["result"]["structuredContent"].clone()
    };
    let ended = |thread: &Thread, task: u32| thread.task(task).and_then(|task| task.ended.clone());

    let steered = send("Change course.").await;
    client.follow_until(&mut thread, |thread| ended(thread, 1).is_some()).await;
    // The original task is over. Its parent's follow-up must still reach the same
    // conversation when there is no longer a hub to open a fresh connection.
    drop(hub);
    let followed = send("And again.").await;
    interrupt(&mut client, &mut thread).await;
    client.follow_until(&mut thread, |thread| told(thread, 2).is_some()).await;

    let said = |text: &str| Attachment::Inline { media_type: "text/markdown".to_owned(), text: text.to_owned() };
    assert_eq!(
        (&steered["delivery"], &steered["runId"], &steered["taskId"], &steered["environmentId"]),
        (&json!("steered"), &json!(first.0), &json!(1), &json!("Mac mini")),
        "{steered}"
    );
    assert_eq!(ended(&thread, 1).map(|ended| ended.result), Some(said("Steered.")), "the turn was not steered");
    assert_eq!((&followed["delivery"], &followed["taskId"]), (&json!("started"), &json!(2)), "{followed}");
    let again = thread.task(2).unwrap();
    assert_eq!((again.machine.as_deref(), again.child), (Some("Mac mini"), child));
    assert_eq!(
        ended(&thread, 2).map(|ended| (ended.status, ended.result)),
        Some((TaskStatus::Completed, said("Followed up.")))
    );
    there.follow_until(&mut held, |child| child.turns.len() == 2 && child.running_turn.is_none()).await;
    // The steered message opened no turn of its own there, and the one after the task's end did.
    let again = held.items.iter().find(|item| item.kind == ItemKind::UserMessage && item.text == "And again.");
    assert_eq!(again.map(|item| vec![first, item.id]), Some(held.turns.clone()), "{:?}", held.items);
}

/// What a call of the tool `name` on thread `id` of the machine reached is answered with.
async fn ask_there(bridge: &mut Bridged, name: &str, id: ThreadId, mut arguments: Value) -> Value {
    arguments["environmentId"] = json!("Mac mini");
    arguments["threadId"] = json!(id.0);
    bridge.ask("tools/call", json!({"name": name, "arguments": arguments})).await["result"].take()
}

/// As [`ask_there`], of a call that is not refused.
async fn done_there(bridge: &mut Bridged, name: &str, id: ThreadId, arguments: Value) -> Value {
    let mut answer = ask_there(bridge, name, id, arguments).await;
    assert_eq!(answer["isError"], false, "{answer}");
    answer["structuredContent"].take()
}

/// The code a call was refused with.
fn refused_with(answer: &Value) -> String {
    assert_eq!(answer["isError"], true, "{answer}");
    let said: Value = serde_json::from_str(answer["content"][0]["text"].as_str().unwrap()).unwrap();
    said["code"].as_str().unwrap().to_owned()
}

/// An edit or a move that landed on another message than the one named would read as done, and send a child on
/// another machine the wrong words or the right ones in the wrong order.
#[tokio::test(flavor = "multi_thread")]
async fn a_parent_edits_reorders_cancels_and_steers_with_what_it_queued_for_its_child_on_another_machine() {
    let (path, far) = (SocketPath::new(), SocketPath::new());
    let there = agents(&far, Duration::from_millis(5)).0.register("steered", |_, _| Box::new(TakesSteer(false)));
    let (_claude, mut there, project) = reaching_with(&path, &far, there, "127.0.0.1:0".parse().unwrap()).await;
    let (_client, _thread) = sent(&path.0, HOLD).await;
    let mut bridge = Bridged::start(&server(&path).await);
    bridge.initialize().await;
    let target = json!({"environmentId": "Mac mini", "projectId": project.id.0, "agent": "steered"});
    let task = bridge.delegate(json!({"task": "Say hello.", "target": target})).await;
    let child = ThreadId(task["structuredContent"]["remoteChild"]["threadId"].as_u64().unwrap());
    let mut held = there.open(child).await;
    there.follow_until(&mut held, |child| child.running_turn.is_some()).await;
    let first = held.running_turn.unwrap().0;
    let mut queued = Vec::new();
    for text in ["A", "B", "C"] {
        let sent = done_there(&mut bridge, "thread_send", child, json!({"message": text, "mode": "queue"})).await;
        queued.push(sent["runId"].as_u64().expect("the message was not queued"));
    }

    let (a, b, c) = (queued[0], queued[1], queued[2]);
    for change in [
        json!({"action": "edit", "queuedRunId": b, "text": "B, edited"}),
        json!({"action": "reorder", "queuedRunId": c, "beforeRunId": a}),
        json!({"action": "cancel", "queuedRunId": a}),
    ] {
        done_there(&mut bridge, "queue", child, change).await;
    }
    let listed = done_there(&mut bridge, "queue", child, json!({"action": "list"})).await;
    let steer = json!({"action": "promote_to_steer", "queuedRunId": c, "targetRunId": first});
    done_there(&mut bridge, "queue", child, steer).await;
    there.follow_until(&mut held, |child| child.turns.len() == 2 && child.running_turn.is_none()).await;

    let waiting = listed["items"].as_array().unwrap().iter();
    let waiting: Vec<_> = waiting.map(|item| (item["queuedRunId"].as_u64(), item["text"].as_str())).collect();
    assert_eq!(waiting, [(Some(c), Some("C")), (Some(b), Some("B, edited"))], "{listed}");
    // "C" went into the turn that ran, "B, edited" opened the next, and "A" was never sent.
    let sent = held.items.iter().filter(|item| item.kind == ItemKind::UserMessage);
    let sent: Vec<_> = sent.map(|item| (item.text.as_str(), held.turns.contains(&item.id))).collect();
    assert_eq!(sent, [("Say hello.", true), ("C", false), ("B, edited", true)]);
}

/// An agent's interrupt that held what waits in a thread on another machine would leave it unanswered with no person
/// there to release it, and a stop that held nothing would let the thread run on. A wait that came back before its
/// run ended would have the caller act on work not yet done.
#[tokio::test(flavor = "multi_thread")]
async fn an_agent_waits_on_interrupts_and_stops_a_thread_on_another_machine_as_one_on_its_own() {
    let (path, far) = (SocketPath::new(), SocketPath::new());
    let (_claude, _there, project) = reaching(&path, &far).await;
    let (mut watching, mut held) = Client::with_thread(&far.0, "claude", &project.folder).await;
    watching.say(held.id, HOLD).await;
    watching.follow_until(&mut held, |thread| thread.running_turn.is_some()).await;
    let (id, first) = (held.id, held.running_turn.unwrap().0);
    let (_client, _thread) = sent(&path.0, HOLD).await;
    let server = server(&path).await;
    let (mut bridge, mut waiting) = (Bridged::start(&server), Bridged::start(&server));
    bridge.initialize().await;
    waiting.initialize().await;
    let queue = async |bridge: &mut Bridged, text: &str| {
        let sent = done_there(bridge, "thread_send", id, json!({"message": text, "mode": "queue"})).await;
        sent["runId"].as_u64().expect("the message was not queued")
    };

    let (later, never) = (queue(&mut bridge, "Later.").await, queue(&mut bridge, "Never.").await);
    let running = done_there(&mut bridge, "thread_wait", id, json!({"runId": first, "timeoutMs": 100})).await;
    done_there(&mut bridge, "thread_interrupt", id, json!({"runId": never})).await;
    let (ended, interrupted) =
        tokio::join!(done_there(&mut waiting, "thread_wait", id, json!({"runId": later})), async {
            // Long enough for the wait to be the one already waiting when the turn is interrupted.
            tokio::time::sleep(Duration::from_millis(200)).await;
            done_there(&mut bridge, "thread_interrupt", id, json!({})).await
        });
    watching.follow_until(&mut held, |thread| thread.turns.len() == 2 && thread.running_turn.is_none()).await;
    let answered: Vec<_> = held.items.iter().filter(|item| item.kind == ItemKind::UserMessage).cloned().collect();
    let restarted = done_there(&mut bridge, "thread_send", id, json!({"message": HOLD})).await;
    watching.follow_until(&mut held, |thread| thread.running_turn.is_some()).await;
    let kept = queue(&mut bridge, "Kept.").await;
    let stopped = done_there(&mut bridge, "thread_interrupt", id, json!({"stop": true})).await;
    watching.follow_until(&mut held, |thread| thread.running_turn.is_none()).await;

    assert_eq!((&running["status"], &running["timedOut"]), (&json!("running"), &json!(true)), "{running}");
    assert_eq!(interrupted["runId"], first, "{interrupted}");
    assert_eq!((&ended["status"], &ended["timedOut"]), (&json!("completed"), &json!(false)), "{ended}");
    // The message behind the interrupted turn was answered next, and the one taken out of the queue never.
    assert_eq!(answered.iter().map(|item| item.text.as_str()).collect::<Vec<_>>(), [HOLD, "Later."]);
    assert_eq!(stopped["runId"], restarted["runId"], "{stopped}");
    let waiting: Vec<_> = held.waiting.iter().map(|message| (message.id.0, message.held)).collect();
    assert_eq!(waiting, [(kept, true)], "the stop did not hold what waited");
}

/// Each machine numbers its own projects, so a list of another machine's threads that took this thread's project
/// number there would be of whichever project has that number, and read as the right one.
#[tokio::test(flavor = "multi_thread")]
async fn an_agent_lists_the_threads_of_another_machine_by_that_machines_projects() {
    let (path, far) = (SocketPath::new(), SocketPath::new());
    let (_claude, _there, project) = reaching(&path, &far).await;
    let other = far.folder().join("other");
    std::fs::create_dir_all(&other).unwrap();
    let (mut one, mut first) = Client::with_thread(&far.0, "test", &project.folder).await;
    one.exchange(&mut first, "Say hello.").await;
    let (mut two, mut second) = Client::with_thread(&far.0, "test", other.to_str().unwrap()).await;
    two.exchange(&mut second, "Say hello.").await;
    let (_client, thread) = sent(&path.0, HOLD).await;
    let mut bridge = Bridged::start(&server(&path).await);
    bridge.initialize().await;
    let mut list = async |arguments: Value| {
        bridge.ask("tools/call", json!({"name": "thread_list", "arguments": arguments})).await["result"].take()
    };

    let unplaced = list(json!({"environmentId": "Mac mini"})).await;
    let of_one = list(json!({"environmentId": "Mac mini", "projectId": second.project.0})).await;
    let of_all = list(json!({"environmentId": "Mac mini", "allProjects": true})).await;

    // This thread's project has the number of one there, which is not the project it is.
    assert_eq!((thread.project, refused_with(&unplaced).as_str()), (first.project, "target_required"));
    assert_eq!(of_one["structuredContent"]["threads"], json!([second.listed().said()]), "{of_one}");
    let rows = json!([second.listed().said(), first.listed().said()]);
    assert_eq!(of_all["structuredContent"]["threads"], rows, "{of_all}");
}

/// The thread's machine sees only a request from another daemon of the user's, so the rule that an agent changes no
/// thread in a broader mode than its own has to be applied where the agent is.
#[tokio::test(flavor = "multi_thread")]
async fn an_agent_changes_nothing_of_a_thread_in_a_broader_mode_on_another_machine() {
    let (path, far) = (SocketPath::new(), SocketPath::new());
    let (_claude, _there, project) = reaching(&path, &far).await;
    let (mut watching, mut held) = Client::with_thread(&far.0, "claude", &project.folder).await;
    watching.say(held.id, HOLD).await;
    watching.follow_until(&mut held, |thread| thread.running_turn.is_some()).await;
    watching.say(held.id, "Later.").await;
    watching.follow_until(&mut held, |thread| thread.waiting.len() == 1).await;
    let (id, turn, queued) = (held.id, held.running_turn.unwrap().0, held.waiting[0].id.0);
    let (mut client, thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;
    send_on(&mut client, &thread, HOLD, crate::client::supervised()).await;
    let mut bridge = Bridged::start(&server(&path).await);
    bridge.initialize().await;

    for (name, arguments) in [
        ("queue", json!({"action": "edit", "queuedRunId": queued, "text": "Now."})),
        ("queue", json!({"action": "reorder", "queuedRunId": queued, "beforeRunId": null})),
        ("queue", json!({"action": "promote_to_steer", "queuedRunId": queued, "targetRunId": turn})),
        ("queue", json!({"action": "cancel", "queuedRunId": queued})),
        ("thread_interrupt", json!({"runId": queued})),
        ("thread_interrupt", json!({})),
        ("thread_interrupt", json!({"stop": true})),
    ] {
        let answer = ask_there(&mut bridge, name, id, arguments.clone()).await;
        assert_eq!(refused_with(&answer), "runtime_mode_escalation_denied", "{name} {arguments}");
    }
    // Reading is allowed, and what it reads is as it was.
    let listed = done_there(&mut bridge, "queue", id, json!({"action": "list"})).await;

    assert_eq!(listed["items"], json!([{"queuedRunId": queued, "text": "Later.", "truncated": false}]));
    let still = Client::join(&far.0).await.open(id).await;
    assert_eq!(still.running_turn.map(|turn| turn.0), Some(turn));
    assert_eq!(still.waiting.iter().map(|message| (message.id.0, message.held)).collect::<Vec<_>>(), [(queued, false)]);
}

/// Without the wake a child on another machine would go on asking, its task open, with nothing in its parent to say
/// so, and the parent's answer could not reach it. The task is titled so that the stand-in holds the turn the wake
/// opens, as an agent's turn lasts while it answers.
#[tokio::test(flavor = "multi_thread")]
async fn a_question_a_child_on_another_machine_asks_wakes_its_parent_whose_answer_lets_the_task_finish() {
    let (path, far, ask) = (SocketPath::new(), SocketPath::new(), Arc::new(Notify::new()));
    let told_to = ask.clone();
    let there = agents(&far, Duration::from_millis(5)).0;
    let there = there.register("asks", move |_, _| Box::new(Asks(told_to.clone())));
    let (_claude, _there, project) = reaching_with(&path, &far, there, "127.0.0.1:0".parse().unwrap()).await;
    let (mut client, mut thread) = sent(&path.0, HOLD).await;
    let mut bridge = Bridged::start(&server(&path).await);
    bridge.initialize().await;
    let target = json!({"environmentId": "Mac mini", "projectId": project.id.0, "agent": "asks"});
    let task = bridge.delegate(json!({"task": "Pick a library.", "title": HOLD, "target": target})).await;
    let child = task["structuredContent"]["remoteChild"]["threadId"].as_u64().unwrap();
    interrupt(&mut client, &mut thread).await;

    ask.notify_one();
    let woken = |thread: &Thread| thread.running_turn.filter(|turn| thread.asked_by(*turn).is_some());
    client.follow_until(&mut thread, |thread| woken(thread).is_some()).await;
    let wake = thread.items.iter().find(|item| Some(item.id) == woken(&thread)).unwrap().text.clone();
    let request = wake.split("requestId ").nth(1).map(|rest| rest.split(|c: char| !c.is_ascii_digit()).next().unwrap());
    let request: u64 = request.and_then(|id| id.parse().ok()).unwrap_or_else(|| panic!("no request id in: {wake}"));
    let mut call = async |action: &str, answers: Value| {
        let named = json!({"environmentId": "Mac mini", "threadId": child, "requestId": request});
        let mut arguments = json!({"action": action, "answers": answers});
        arguments.as_object_mut().unwrap().extend(named.as_object().unwrap().clone());
        bridge.ask("tools/call", json!({"name": "pending_request", "arguments": arguments})).await["result"].clone()
    };
    let read = call("read", json!({})).await;
    let answered = call("respond", json!({"0": "Luxon"})).await;
    assert_eq!(answered["isError"], false, "{answered}");
    client.follow_until(&mut thread, |thread| thread.task(1).is_some_and(|task| task.ended.is_some())).await;

    let named = format!("environmentId \"Mac mini\", threadId {child} and requestId {request}");
    assert!(wake.starts_with(&format!("Delegated task 1 ({HOLD}) in thread {child} on Mac mini ")), "{wake}");
    assert!(wake.contains(&named), "the wake does not say how to reach the question: {wake}");
    assert_eq!(read["structuredContent"]["questions"][0]["question"], "Which library?", "{read}");
    let ended = thread.task(1).unwrap().ended.clone().unwrap();
    let text = format!("{:?}", [Reply::Chose(vec![1])]);
    let chose = Attachment::Inline { media_type: "text/markdown".to_owned(), text };
    assert_eq!((ended.status, ended.result), (TaskStatus::Completed, chose));
}

#[tokio::test(flavor = "multi_thread")]
async fn archiving_completed_remote_subagents_preserves_a_terminal_in_a_side_chat() {
    use lithium_protocol::{TerminalNumber, TerminalSize};

    let (path, far) = (SocketPath::new(), SocketPath::new());
    let (_claude, mut there, project) = reaching(&path, &far).await;
    let mut child = there.start("test", &project.folder).await;
    there.exchange(&mut child, "Say hello.").await;
    let mut chat = there
        .opened(request::SideChat { agent: None, selection: None, thread: child.id, send_id: SendId::new().unwrap() })
        .await
        .unwrap();
    let shell =
        request::OpenTerminal { thread: chat.id, number: TerminalNumber(1), size: TerminalSize { cols: 80, rows: 24 } };
    let mut terminal = Client::join(&far.0).await;
    terminal.send(shell).await;
    there.follow_until(&mut chat, |t| !t.terminals.is_empty()).await;

    let mut from_parent = Client::join_on(&path.0, "Mac mini").await;
    from_parent.call(request::ArchiveSubagents { threads: vec![child.id] }).await.unwrap();
    let chat = Client::join(&far.0).await.open(chat.id).await;
    assert!(chat.place.archived.is_none() && !chat.terminals.is_empty());
}

/// What an agent reads goes on to its provider, so a paired machine's address must be in none of it.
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
    let made = |access| MachinesRequest::SetAccess { machine: None, access };
    let call = |name: &str, arguments: Value| json!({"name": name, "arguments": arguments});
    let ended = |task| move |thread: &Thread| thread.task(task).is_some_and(|task| task.ended.is_some());

    Client::ask_machines(&far.0, &made(MachineAccess::Full(WorkSwitches::NEITHER))).await;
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
    Client::ask_machines(&far.0, &made(MachineAccess::Full(WorkSwitches::BOTH))).await;
    interrupt(&mut client, &mut thread).await;
    client.follow_until(&mut thread, |thread| told(thread, 2).is_some()).await;

    let results = thread.tasks.iter().map(|task| format!("{:?}", task.ended.as_ref().unwrap().result));
    let conversation = thread.items.iter().map(|item| item.text.clone());
    read.extend(results.chain(conversation));
    let (ip, port) = (address.ip().to_string(), address.port().to_string());
    let placed: Vec<&String> = read.iter().filter(|text| text.contains(&ip) || text.contains(&port)).collect();
    assert!(placed.is_empty(), "an agent read where Mac mini is, {address}: {placed:#?}");
    assert_eq!(thread.task(2).unwrap().ended.as_ref().unwrap().status, TaskStatus::Failed);
}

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
    user.send(request::Send {
        agent: None,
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

/// Answers its first turn, and takes each later message up and says nothing until it is interrupted.
struct AnswersOnce(bool);

impl Agent for AnswersOnce {
    fn run_turn<'a>(&'a mut self, _start: TurnStart<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
        Box::pin(async move {
            turn.handing_over()?;
            if !std::mem::replace(&mut self.0, true) {
                turn.say(ItemKind::AssistantText, "First answer.");
                return Ok(());
            }
            turn.taken_up();
            while !matches!(turn.from_user().await, FromUser::Interrupt) {}
            Ok(())
        })
    }
}

/// A task that gave what its child said before the task began would have the parent take an old answer for the answer
/// to its follow-up, with nothing to say it is not.
#[tokio::test(flavor = "multi_thread")]
async fn a_follow_up_task_stopped_before_its_child_answers_does_not_give_what_the_child_said_before_it() {
    let (path, far) = (SocketPath::new(), SocketPath::new());
    let answering_once = |path: &SocketPath| {
        agents(path, Duration::from_millis(5)).0.register("once", |_, _| Box::new(AnswersOnce(false)))
    };
    crate::client::start_daemon(&path, answering_once(&path));
    crate::client::start_daemon_listening(&far, answering_once(&far), "127.0.0.1:0".parse().unwrap());
    let (mut there, project) = paired(&path, &far).await;
    let mut here = Client::join(&path.0).await;
    let (mut client, mut thread) = sent(&path.0, HOLD).await;
    let mut bridge = Bridged::start(&server(&path).await);
    bridge.initialize().await;
    let call = async |bridge: &mut Bridged, name: &str, arguments: Value| {
        let answer = bridge.ask("tools/call", json!({"name": name, "arguments": arguments})).await;
        assert_eq!(answer["result"]["isError"], false, "{answer}");
        answer["result"]["structuredContent"].clone()
    };
    let ended = |thread: &Thread, task: u32| thread.task(task).and_then(|task| task.ended.clone());
    let on_another = json!({"environmentId": "Mac mini", "projectId": project.id.0, "agent": "once"});
    let children = [
        (1, json!({"agent": "once"}), json!({}), &mut here),
        (3, on_another, json!({"environmentId": "Mac mini"}), &mut there),
    ];

    for (first, target, mut child, watching) in children {
        let begun = call(&mut bridge, "delegate_task", json!({"task": "Say hello.", "target": target})).await;
        let id = begun["childThreadId"].as_u64().or_else(|| begun["remoteChild"]["threadId"].as_u64());
        let id = id.expect("the task named no child");
        child["threadId"] = json!(id);
        client.follow_until(&mut thread, |thread| ended(thread, first).is_some()).await;
        let mut again = child.clone();
        again["message"] = json!("And again.");
        let sent = call(&mut bridge, "thread_send", again).await;
        let mut held = watching.open(ThreadId(id)).await;
        watching.follow_until(&mut held, |child| child.running_turn.is_some()).await;
        call(&mut bridge, "thread_interrupt", child).await;
        client.follow_until(&mut thread, |thread| ended(thread, first + 1).is_some()).await;

        let said = |task: u32| match ended(&thread, task).map(|ended| (ended.status, ended.result)) {
            Some((status, Attachment::Inline { text, .. })) => (status, text),
            other => panic!("task {task} ended with {other:?}"),
        };
        assert_eq!(sent["taskId"], first + 1, "{sent}");
        assert_eq!(said(first), (TaskStatus::Completed, "First answer.".to_owned()));
        let (status, result) = said(first + 1);
        assert_eq!(status, TaskStatus::Interrupted);
        assert!(!result.contains("First answer."), "task {} gave what task {first} had: {result}", first + 1);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_an_agent_sends_steers_the_running_turn_waits_for_its_own_or_restarts_it_as_its_mode_says() {
    let path = SocketPath::new();
    // Slow enough that the child's turn still runs as each message comes.
    crate::client::start_daemon(&path, agents(&path, Duration::from_millis(250)).0);
    let (mut client, mut thread) = sent(&path.0, HOLD).await;
    let mut bridge = Bridged::start(&server(&path).await);
    bridge.initialize().await;
    let (_, child) = started(&bridge.delegate(json!({"task": "Say hello.", "target": {"agent": "test"}})).await);
    let mut watching = Client::join(&path.0).await;
    let mut child = watching.open(child).await;
    watching.follow_until(&mut child, |child| child.running_turn.is_some()).await;
    let first = child.running_turn.unwrap();
    let mut send = async |arguments: Value| {
        let answer = bridge.ask("tools/call", json!({"name": "thread_send", "arguments": arguments})).await;
        assert_eq!(answer["result"]["isError"], false, "{answer}");
        answer["result"]["structuredContent"].clone()
    };
    let said = |child: &Thread, text: &str| {
        child.items.iter().find(|item| item.kind == ItemKind::UserMessage && item.text == text).map(|item| item.id)
    };

    let steered = send(json!({"threadId": child.id.0, "message": "Change course."})).await;
    watching.follow_until(&mut child, |child| said(child, "Change course.").is_some()).await;
    let joined = (child.turns.clone(), child.waiting.len());
    let queued = send(json!({"threadId": child.id.0, "message": "After that.", "mode": "queue"})).await;
    let restarted = send(json!({"threadId": child.id.0, "message": "Start over.", "mode": "restart"})).await;
    watching.follow_until(&mut child, |child| child.turns.len() == 2).await;
    interrupt(&mut client, &mut thread).await;

    assert_eq!(
        (&steered["delivery"], &steered["runId"], &steered["taskId"]),
        (&json!("steered"), &json!(first.0), &json!(1))
    );
    assert_eq!(joined, (vec![first], 0), "the steered message did not join the turn that ran");
    assert_eq!(queued["delivery"], "queued", "{queued}");
    assert_eq!(restarted["delivery"], "restarted", "{restarted}");
    let interrupted = child.items.iter().position(|item| item.kind == ItemKind::Interruption);
    let restart = child.items.iter().position(|item| item.text == "Start over.");
    assert!(interrupted.is_some() && interrupted < restart, "the first turn was not interrupted: {:?}", child.items);
    assert_eq!(said(&child, "Start over."), Some(child.turns[1]), "the restarting message did not open the next turn");
    let waiting: Vec<&str> = child.waiting.iter().map(|message| message.text.as_str()).collect();
    assert_eq!(waiting, ["After that."]);
}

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

/// A child in fast mode answers all the same, and only the account's limits show it.
#[tokio::test(flavor = "multi_thread")]
async fn a_child_of_a_thread_in_fast_mode_runs_at_standard_speed_until_the_user_lets_agents_start_others_fast() {
    let path = SocketPath::new();
    let (registered, claude) = agents(&path, Duration::from_millis(5));
    let provider = Provider {
        name: "Claude".to_owned(),
        programs: &[],
        hears_limits: false,
        takes_arguments: false,
        standard_speed: Some(Claude::standard_speed()),
        agent: Arc::new(move |_| {
            let claude = claude.clone();
            let constructor = Arc::new(move |folder: &Path, kept| Box::new(claude.agent(folder, kept)) as _);
            let unlisted = || ModelList::Unavailable { reason: "-".to_owned() };
            let uncommanded = || CommandList::Unavailable { reason: "-".to_owned() };
            ProviderParts {
                constructor,
                lister: Arc::new(move || Box::pin(std::future::ready(unlisted()))),
                commander: Arc::new(move |_: &Path| Box::pin(std::future::ready(uncommanded()))),
                asker: None,
                sign_in: None,
                changed: None,
                live: false,
                writer: None,
            }
        }),
    };
    crate::client::start_daemon(&path, registered.provide("anthropic", provider));
    let mut client = Client::join(&path.0).await;
    let change = AccountChange::SetProviderEnabled { provider: "anthropic".to_owned(), enabled: true };
    client.call(request::ChangeAccount { change }).await.unwrap_or_else(|failure| panic!("{}", failure.message));
    let mut thread = client.start("anthropic", &temp_folder()).await;
    let options = [("fastMode".to_owned(), effort("on"))].into();
    let held = Selection { model: Some(LISTED_AS.to_owned()), options, ..Selection::default() };
    send_on(&mut client, &thread, HOLD, Some(held)).await;
    let mut bridge = Bridged::start(&server(&path).await);
    bridge.initialize().await;
    let runs_fast = async |fast: bool| {
        let started = async || (self::options(&path).await["settings"]["fastMode"] == fast).then_some(());
        until("started a child at the speed", started).await;
    };
    runs_fast(true).await;

    let refused = bridge.delegate(json!({"task": "Hi.", "target": {"options": {"fastMode": "on"}}})).await;
    started(&bridge.delegate(json!({"task": "Say hello."})).await);
    runs_fast(false).await;
    client.call(request::LetAgentsStartFast { allowed: true }).await.unwrap_or_else(|failure| panic!("{failure:?}"));
    started(&bridge.delegate(json!({"task": "Say hello."})).await);
    runs_fast(true).await;

    assert!(refused.to_string().contains("fast_mode_off"), "{refused}");
    client.follow_until(&mut thread, |thread| thread.tasks.len() == 2).await;
    interrupt(&mut client, &mut thread).await;
}

/// A child on another effort than the one meant answers all the same, so nothing else would tell.
#[tokio::test(flavor = "multi_thread")]
async fn a_child_runs_at_the_effort_asked_for_or_else_its_parents_on_the_same_model_and_one_not_offered_is_refused() {
    let path = SocketPath::new();
    let _claude = start_daemon(&path);
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;
    let options = [("effort".to_owned(), effort("high"))].into();
    let held = Selection { model: Some(LISTED_AS.to_owned()), options, ..Selection::default() };
    send_on(&mut client, &thread, HOLD, Some(held)).await;
    let mut bridge = Bridged::start(&server(&path).await);
    bridge.initialize().await;
    let on = |target: Value| json!({"task": "Say hello.", "target": target});
    let runs_at = async |level: &str| {
        let started = async || self::options(&path).await["effort"].as_str().filter(|on| *on == level).map(drop);
        until("started a child at the effort", started).await;
    };

    started(&bridge.delegate(on(json!({"options": {"effort": "low"}}))).await);
    runs_at("low").await;
    // As an agent names its own model, which its provider tells it by another name than the one listed.
    started(&bridge.delegate(on(json!({"model": RUNS_ON}))).await);
    runs_at("high").await;
    let refused = bridge.delegate(on(json!({"options": {"effort": "lots"}}))).await;

    assert_eq!(refused["isError"], true, "{refused}");
    assert!(refused.to_string().contains("effort (low, high)"), "{refused}");
    client.follow_until(&mut thread, |thread| thread.tasks.len() == 2).await;
    interrupt(&mut client, &mut thread).await;
}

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
    let project = asking.call(request::NoProject {}).await.expect("no project for such threads");
    let project = Client::project(&path.0, project).await;
    interrupt(&mut client, &mut thread).await;

    let folder = Path::new(&alone.folder);
    assert_eq!(folder.parent(), Some(Path::new(&project.folder)), "it works in {folder:?}");
    assert!(folder.is_dir(), "{folder:?} was not made");
    assert_eq!(alone.project, project.id);
    assert_ne!(alone.project, thread.project);
}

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
    client.send(request::Resume { thread: thread.id }).await;
    client.follow_until(&mut thread, |thread| thread.waiting.is_empty() && thread.running_turn.is_none()).await;

    let sent = thread.items.iter().filter(|item| item.kind == ItemKind::UserMessage).map(|item| item.text.as_str());
    assert_eq!(sent.collect::<Vec<_>>(), [HOLD, "C", "B", "A"]);
}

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

/// Returns the file made once the checkout has begun, and the file it then waits for.
fn slow_checkout(path: &SocketPath, repository: &Path) -> (PathBuf, PathBuf) {
    let (began, release) = (path.folder().join("checking-out"), path.folder().join("release"));
    // Ends too once the test's folder is gone, as when the test fails before it releases the checkout.
    let beside = path.folder();
    let hook = repository.join(".git/hooks/post-checkout");
    let waits = format!("while [ ! -e '{}' ] && [ -d '{}' ]; do sleep 0.05; done", release.display(), beside.display());
    std::fs::write(&hook, format!("#!/bin/sh\ntouch '{}'\n{waits}\n", began.display())).unwrap();
    lithium_testing::runnable(&hook);
    (began, release)
}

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

    client.send(request::Stop { thread: thread.id }).await;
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
    deleting.send(request::Delete { thread: child, remove_worktree: false }).await;
    client.follow_until(&mut thread, |thread| told(thread, 1).is_some()).await;

    let ended = thread.task(1).unwrap().ended.clone().unwrap();
    assert_eq!(ended.status, TaskStatus::Cancelled);
    assert!(told(&thread, 1).unwrap().starts_with(&format!("Delegated task 1 (Child) in child thread {}", child.0)));
}

#[tokio::test(flavor = "multi_thread")]
async fn deleting_a_thread_deletes_the_threads_delegated_from_it_and_theirs_and_no_other() {
    let path = SocketPath::new();
    let _claude = start_daemon(&path);
    let (_other_client, other) = sent(&path.0, HOLD).await;
    let mut other_bridge = Bridged::start(&server(&path).await);
    other_bridge.initialize().await;
    let (others_child, _others_child_bridge, _others_child_client, _) = holding_child(&path, &mut other_bridge).await;
    std::fs::remove_file(options_file(&path)).unwrap();
    let (mut client, thread) = sent(&path.0, HOLD).await;
    let mut bridge = Bridged::start(&server(&path).await);
    bridge.initialize().await;
    let (child, mut child_bridge, _child_client, _) = holding_child(&path, &mut bridge).await;
    let (grandchild, _grandchild_bridge, _grandchild_client, _) = holding_child(&path, &mut child_bridge).await;

    client.call(request::Delete { thread: thread.id, remove_worktree: false }).await.expect("not deleted");

    let mut listed: Vec<ThreadId> = Client::join(&path.0).await.list().await.iter().map(|listed| listed.id).collect();
    listed.sort_unstable_by_key(|id| id.0);
    assert_eq!(listed, [other.id, others_child]);
    let kept = |id: ThreadId| path.state().join("threads").join(format!("{}.jsonl", id.0)).exists();
    let on_disk = [thread.id, child, grandchild, other.id, others_child].map(kept);
    assert_eq!(on_disk, [false, false, false, true, true]);
}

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

const LINEAR_KEY: &str = "lin_api_stand-in-key-7Q";

/// Each request's `authorization` header and its GraphQL body.
type LinearRequests = Arc<std::sync::Mutex<Vec<(String, Value)>>>;

async fn linear_stand_in() -> (String, LinearRequests) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/graphql", listener.local_addr().unwrap());
    let asked: LinearRequests = Arc::default();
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
        "TopLevel" => {
            let id = &variables["id"];
            let nodes = if id == "issue-ops-8" { json!([]) } else { json!([{"id": id}]) };
            json!({"issues": {"nodes": nodes}})
        }
        "Issue" | "IssueComment" | "IssueId" => {
            let identifier = variables["id"].as_str().unwrap();
            let (team, number) = identifier.split_once('-').unwrap();
            let mut issue = linear_issue(team, number.parse().unwrap(), "2026-11-03T00:00:00.000Z");
            if identifier == "OPS-2" {
                issue["parent"] = json!({"key":"ENG-7", "team":{"key":"ENG"}});
            }
            if operation == "IssueComment" {
                let comment = match variables["commentId"].as_str() {
                    Some("eng-comment") => json!({"issue":{"id":"issue-eng-7"},"parentId":"root-1"}),
                    Some("inline") => json!({"documentContent":{"id":"description","issue":{"id":"issue-eng-7"}}}),
                    _ => Value::Null,
                };
                return json!({"data":{"issue":issue,"comment":comment}});
            }
            issue["description"] = json!("What is wrong.");
            issue["team"]["states"] = json!({"nodes": [
                {"id": "state-done", "name": "Done", "type": "completed", "position": 0},
                {"id": "state-todo", "name": "Todo", "type": "unstarted", "position": 1},
            ]});
            issue["comments"] = if variables["after"] == "older" {
                json!({"nodes":[{"id":"eng-comment", "parentId":"root-1", "body":"Earlier reply."},
                    {"id":"root-1", "parentId":null, "body":"First post."}],
                    "pageInfo":{"hasNextPage":false,"endCursor":"end"}})
            } else {
                json!({"nodes": [{"id": "comment-1", "parentId": null, "body": "Seen it.", "createdAt": "2026-11-02T00:00:00.000Z",
                    "user": {"id": "user-1", "name": "Ada", "displayName": "ada"}, "botActor": null}],
                    "pageInfo": {"hasNextPage": true, "endCursor": "older"}})
            };
            issue["attachments"] = json!({"nodes":[{"url":"https://github.com/example/project/pull/1","metadata":{}}]});
            json!({"issue": issue})
        }
        "ProjectStatuses" => {
            json!({"projectStatuses":{"nodes":[{"id":"active","name":"In progress"}],"pageInfo":{"hasNextPage":false}}})
        }
        "Initiatives" => {
            let mut nodes = vec![json!({"id":"north","name":"North"}), json!({"id":"outside","name":"Another team"})];
            if variables["filter"]["leadTeam"]["null"] == true {
                nodes.retain(|node| node["id"] != "outside");
            }
            if let Some(id) = variables["filter"]["id"]["eq"].as_str() {
                nodes.retain(|node| node["id"] == id);
            }
            json!({"initiatives":{"nodes":nodes,"pageInfo":{"hasNextPage":false}}})
        }
        "ProjectCreate" => json!({"projectCreate":{"success":true,"project":{"id":"atlas-id"}}}),
        "ProjectUpdate" => json!({"projectUpdate":{"success":true,"project":{"id":"atlas-id"}}}),
        "InitiativeCreate" => json!({"initiativeCreate":{"success":true,"initiative":{"id":"north"}}}),
        "InitiativeUpdate" => json!({"initiativeUpdate":{"success":true,"initiative":{"id":"north"}}}),
        "Project" => {
            json!({"project":{"id":"atlas-id","initiativeToProjects":{"nodes":[{"id":"link","initiative":{"id":"north"}}],"pageInfo":{"hasNextPage":false}}}})
        }
        "Initiative" => {
            json!({"initiative":{"id":"north","projects":{"nodes":[{"id":"atlas-id"}],"pageInfo":{"hasNextPage":false}}}})
        }
        "InitiativeLink" => json!({"initiativeToProjectCreate":{"success":true}}),
        "InitiativeUnlink" => json!({"initiativeToProjectDelete":{"success":true}}),
        "Team" => {
            let more = variables["membersAfter"].is_null();
            let members = if more {
                json!([{"id":"user-1","displayName":"ada"}])
            } else {
                json!([{"id":"user-2","displayName":"sam"}])
            };
            json!({
                "teams": {"nodes": [{"id": format!("team-{}", variables["key"].as_str().unwrap().to_lowercase()),
                    "key": variables["key"], "name": "A team",
                    "states": {"nodes": [{"id":"state-done","name":"Done","type":"completed"}], "pageInfo":{"hasNextPage":false}},
                    "labels": {"nodes": [{"id":"label-bug","name":"Bug"}], "pageInfo":{"hasNextPage":false}},
                    "members": {"nodes": members, "pageInfo":{"hasNextPage":more,"endCursor":"more-members"}}}]},
                "issueLabels": {"nodes": [{"id":"label-audit","name":"Audit"}], "pageInfo":{"hasNextPage":false}},
            })
        }
        "TeamProjects" => {
            let mut nodes = vec![json!({"id":"atlas-id", "name":"Atlas"})];
            if let Some(id) = variables["filter"]["id"]["eq"].as_str() {
                nodes.retain(|node| node["id"] == id);
            }
            json!({"teams":{"nodes":[{"projects":{"nodes": nodes,"pageInfo":{"hasNextPage":false}}}]}})
        }
        "IssueUpdate" => json!({"issueUpdate":{"success":true}}),
        "IssueCreate" => json!({"issueCreate": {"success": true,
            "issue": {"identifier": "OPS-2", "url": "https://linear.app/stand-in/issue/OPS-2/found"}}}),
        "IssueRelations" => {
            let inverse = query.contains("inverseRelations(");
            let id = variables["id"].as_str().unwrap();
            let links = match (id, inverse, variables["after"].as_str()) {
                ("OPS-1" | "issue-ops-1", true, Some("second")) => vec![
                    json!({"id":"block-1","type":"blocks","other":{"id":"issue-eng-7","identifier":"ENG-7"}}),
                    json!({"id":"duplicate-1","type":"duplicate","other":{"id":"issue-eng-5","identifier":"ENG-5"}}),
                ],
                ("ENG-7" | "issue-eng-7", false, _) => {
                    vec![json!({"id":"block-1","type":"blocks","other":{"id":"issue-ops-1","identifier":"OPS-1"}})]
                }
                ("ENG-5" | "issue-eng-5", false, _) => vec![
                    json!({"id":"duplicate-1","type":"duplicate","other":{"id":"issue-ops-1","identifier":"OPS-1"}}),
                ],
                _ => vec![],
            };
            let more = matches!(id, "OPS-1" | "issue-ops-1") && inverse && variables["after"].is_null();
            json!({"issue":{"links":{"nodes":links,"pageInfo":{"hasNextPage":more,"endCursor":"second"}}}})
        }
        "IssueRelationCreate" => json!({"issueRelationCreate":{"success":true}}),
        "IssueRelationDelete" => json!({"issueRelationDelete":{"success":true}}),
        "CommentUpdate" => json!({"commentUpdate": {"success": true}}),
        "CommentCreate" => json!({"commentCreate": {"success": true, "comment":{"id":"posted"}}}),
        other => panic!("the stand-in for Linear was asked {other}"),
    };
    json!({"data": data})
}

async fn linear_ask(client: &mut Client, ask: LinearAsk) -> (LinearAnswer, String) {
    let request = client.send(request::Linear { ask }).await;
    loop {
        let (line, said) = client.line_as_sent().await.expect("the daemon closed the connection");
        if let lithium_protocol::DaemonLine::Reply(replied) = said
            && replied.request == request
        {
            return (replied.read().expect("Linear was not answered"), line);
        }
    }
}

async fn issue_tool(bridge: &mut Bridged, name: &str, arguments: Value) -> Value {
    let answer = bridge.ask("tools/call", json!({"name": name, "arguments": arguments})).await;
    assert_eq!(answer["result"]["isError"], false, "{name}: {answer}");
    answer["result"]["structuredContent"].clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_program_is_told_of_linears_tools_only_once_its_threads_project_has_a_team() {
    let (url, _) = linear_stand_in().await;
    let path = SocketPath::new();
    let (agents, _claude) = agents(&path, Duration::from_millis(5));
    crate::client::start_daemon(&path, agents.reaching_linear_at(url));
    let (mut client, mut thread) = sent(&path.0, HOLD).await;
    client.follow_until(&mut thread, |thread| thread.running_turn.is_some()).await;
    let mut bridge = Bridged::start(&server(&path).await);
    bridge.initialize().await;
    let told_of = async |bridge: &mut Bridged, name: &str| {
        let listed = bridge.ask("tools/list", json!({})).await;
        listed["result"]["tools"].as_array().unwrap().iter().any(|tool| tool["name"] == name)
    };
    assert!(!told_of(&mut bridge, "create_issue").await);
    assert!(told_of(&mut bridge, "thread_read").await);

    linear_ask(&mut client, LinearAsk::Connect { key: LINEAR_KEY.to_owned() }).await;
    linear_ask(&mut client, LinearAsk::Bind { project: thread.project, teams: vec!["OPS".into()] }).await;

    // Unasked, so that a program already running asks for the list again.
    let notice: Value = serde_json::from_str(&bridge.line().await.expect("the bridge ended")).unwrap();
    assert_eq!(notice["method"], "notifications/tools/list_changed", "{notice}");
    assert!(told_of(&mut bridge, "create_issue").await);
}

#[tokio::test(flavor = "multi_thread")]
async fn replying_to_an_older_reply_keeps_the_discussion_on_its_issue_and_in_its_thread() {
    let path = SocketPath::new();
    let (mut bridge, asked) = linear_tools(&path).await;
    let first = issue_tool(&mut bridge, "read_issue", json!({"key":"ENG-7"})).await;
    let next = json!({"url":first["url"],"commentsCursor":first["nextCommentsCursor"]});
    let older = issue_tool(&mut bridge, "read_issue", next).await;
    let reply = &older["comments"][0];
    assert_eq!(reply["parentId"], "root-1");
    assert!(older["nextCommentsCursor"].is_null());
    let args = |key| json!({"key":key,"replyToCommentId":reply["id"],"body":"Agreed."});
    let wrong = json!({"name":"comment_on_issue","arguments":args("OPS-1")});
    assert_eq!(bridge.ask("tools/call", wrong).await["result"]["isError"], true);
    let posted = issue_tool(&mut bridge, "comment_on_issue", args("ENG-7")).await;
    assert_eq!(posted["commentId"], "posted");
    let inline = json!({"key":"ENG-7","replyToCommentId":"inline","body":"Here."});
    issue_tool(&mut bridge, "comment_on_issue", inline).await;
    assert_eq!(
        linear_writes(&asked),
        [
            json!({"input":{"issueId":"issue-eng-7","parentId":"root-1","body":"Agreed."}}),
            json!({"input":{"documentContentId":"description","parentId":"inline","body":"Here."}}),
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_comment_edit_only_reaches_linear_for_its_own_issue_in_a_selected_team() {
    let (url, asked) = linear_stand_in().await;
    let path = SocketPath::new();
    let (agents, _claude) = agents(&path, Duration::from_millis(5));
    crate::client::start_daemon(&path, agents.reaching_linear_at(url));
    let (mut client, mut thread) = sent(&path.0, HOLD).await;
    client.follow_until(&mut thread, |thread| thread.running_turn.is_some()).await;
    linear_ask(&mut client, LinearAsk::Connect { key: LINEAR_KEY.to_owned() }).await;
    let bind = |teams| LinearAsk::Bind { project: thread.project, teams };
    linear_ask(&mut client, bind(vec!["OPS".into()])).await;
    let mut bridge = Bridged::start(&server(&path).await);
    bridge.initialize().await;
    let text = "    reviewed\n\n[change](https://example.org/commit/123)";
    let args = |key| json!({"key":key, "commentId":"eng-comment", "body":text});
    for key in ["ENG-7", "OPS-1"] {
        let request = json!({"name":"update_issue_comment","arguments":args(key)});
        assert_eq!(bridge.ask("tools/call", request).await["result"]["isError"], true);
    }
    linear_ask(&mut client, bind(vec!["OPS".into(), "ENG".into()])).await;
    issue_tool(&mut bridge, "update_issue_comment", args("ENG-7")).await;
    let requests = asked.lock().unwrap();
    let writes: Vec<_> = requests
        .iter()
        .filter(|(_, b)| b["query"].as_str().unwrap().starts_with("mutation"))
        .map(|(_, b)| &b["variables"])
        .collect();
    assert_eq!(writes, [&json!({"id":"eng-comment","input":{"body":text}})]);
}

async fn linear_tools(path: &SocketPath) -> (Bridged, LinearRequests) {
    let (url, asked) = linear_stand_in().await;
    let (agents, _claude) = agents(path, Duration::from_millis(5));
    crate::client::start_daemon(path, agents.reaching_linear_at(url));
    let (mut client, mut thread) = sent(&path.0, HOLD).await;
    client.follow_until(&mut thread, |thread| thread.running_turn.is_some()).await;
    linear_ask(&mut client, LinearAsk::Connect { key: LINEAR_KEY.to_owned() }).await;
    linear_ask(&mut client, LinearAsk::Bind { project: thread.project, teams: vec!["OPS".into(), "ENG".into()] }).await;
    let mut bridge = Bridged::start(&server(path).await);
    bridge.initialize().await;
    (bridge, asked)
}

fn linear_writes(asked: &LinearRequests) -> Vec<Value> {
    asked
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, b)| b["query"].as_str().unwrap().starts_with("mutation"))
        .map(|(_, b)| b["variables"].clone())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn changing_dependencies_respects_both_bound_teams_and_the_direction_of_a_blocker() {
    let path = SocketPath::new();
    let (mut bridge, asked) = linear_tools(&path).await;
    let links = issue_tool(&mut bridge, "list_issue_relations", json!({"key":"OPS-1"})).await;
    assert_eq!(links["relations"][0]["relation"], "blockedBy");
    assert_eq!(links["relations"][1]["relation"], "duplicatedBy");
    let mut change = json!({"key":"OPS-1","otherKey":"ENG-7","relation":"blockedBy","action":"remove"});
    issue_tool(&mut bridge, "set_issue_relation", change.clone()).await;
    change["action"] = json!("add");
    for (key, relation) in [("ENG-7", "blocks"), ("OUT-8", "blockedBy")] {
        let mut other = change.clone();
        other["otherKey"] = json!(key);
        other["relation"] = json!(relation);
        let request = json!({"name":"set_issue_relation","arguments":other});
        assert_eq!(bridge.ask("tools/call", request).await["result"]["isError"], true);
    }
    change["otherKey"] = json!("ENG-8");
    issue_tool(&mut bridge, "set_issue_relation", change).await;
    assert_eq!(
        linear_writes(&asked),
        [
            json!({"id":"block-1"}),
            json!({"input":{"issueId":"issue-eng-8","relatedIssueId":"issue-ops-1","type":"blocks"}})
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn marking_a_duplicate_from_the_original_closes_only_the_duplicate() {
    let path = SocketPath::new();
    let (mut bridge, asked) = linear_tools(&path).await;
    let args = |key, other| json!({"key":key,"otherKey":other,"relation":"duplicatedBy","action":"add"});
    let conflict = json!({"name":"set_issue_relation","arguments":args("OPS-2", "ENG-5")});
    assert_eq!(bridge.ask("tools/call", conflict).await["result"]["isError"], true);
    issue_tool(&mut bridge, "set_issue_relation", args("OPS-1", "ENG-8")).await;
    assert_eq!(
        linear_writes(&asked),
        [json!({"input":{"issueId":"issue-eng-8","relatedIssueId":"issue-ops-1","type":"duplicate"}})]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn planning_tools_keep_team_projects_and_workspace_initiatives_distinct_and_unlink_only_the_requested_pair() {
    let (url, asked) = linear_stand_in().await;
    let path = SocketPath::new();
    let (agents, _claude) = agents(&path, Duration::from_millis(5));
    crate::client::start_daemon(&path, agents.reaching_linear_at(url));
    let (mut client, mut thread) = sent(&path.0, HOLD).await;
    client.follow_until(&mut thread, |thread| thread.running_turn.is_some()).await;
    linear_ask(&mut client, LinearAsk::Connect { key: LINEAR_KEY.to_owned() }).await;
    linear_ask(&mut client, LinearAsk::Bind { project: thread.project, teams: vec!["OPS".into()] }).await;
    let mut bridge = Bridged::start(&server(&path).await);
    bridge.initialize().await;
    let statuses = issue_tool(&mut bridge, "list_linear_project_statuses", json!({})).await;
    let status = &statuses["statuses"][0]["id"];
    let project = issue_tool(&mut bridge, "create_linear_project", json!({"name":"Atlas","statusId":status})).await;
    let id = &project["id"];
    issue_tool(
        &mut bridge,
        "update_linear_project",
        json!({"linearProjectId":id,"content":"    plan","priority":"high"}),
    )
    .await;
    issue_tool(&mut bridge, "create_linear_initiative", json!({"name":"North"})).await;
    let initiatives = issue_tool(&mut bridge, "list_linear_initiatives", json!({})).await;
    let initiative = &initiatives["initiatives"][0]["id"];
    issue_tool(&mut bridge, "update_linear_initiative", json!({"initiativeId":initiative,"status":"Active"})).await;
    let mut args = json!({"linearProjectId":id,"initiativeId":initiative,"action":"add"});
    issue_tool(&mut bridge, "set_linear_project_initiative", args.clone()).await;
    let read = issue_tool(&mut bridge, "read_linear_project", json!({"linearProjectId":id})).await;
    assert_eq!(&read["initiativeToProjects"]["nodes"][0]["initiative"]["id"], initiative);
    let read = issue_tool(&mut bridge, "read_linear_initiative", json!({"initiativeId":initiative})).await;
    assert_eq!(&read["projects"]["nodes"][0]["id"], id);
    args["action"] = json!("remove");
    issue_tool(&mut bridge, "set_linear_project_initiative", args.clone()).await;
    args["linearProjectId"] = json!("outside");
    let request = json!({"name":"set_linear_project_initiative","arguments":args});
    assert_eq!(bridge.ask("tools/call", request).await["result"]["isError"], true);
    for args in [json!({"initiativeId":"outside","status":"Active"}), json!({"initiativeId":"north","content":""})] {
        let request = json!({"name":"update_linear_initiative","arguments":args});
        assert_eq!(bridge.ask("tools/call", request).await["result"]["isError"], true);
    }
    let requests = asked.lock().unwrap();
    let writes: Vec<_> = requests
        .iter()
        .filter(|(_, b)| b["query"].as_str().unwrap().starts_with("mutation"))
        .map(|(_, b)| b["variables"].clone())
        .collect();
    assert_eq!(
        writes,
        [
            json!({"input":{"name":"Atlas","teamIds":["team-ops"],"statusId":"active"}}),
            json!({"id":"atlas-id","input":{"content":"    plan","priority":2}}),
            json!({"input":{"name":"North"}}),
            json!({"id":"north","input":{"status":"Active"}}),
            json!({"input":{"projectId":"atlas-id","initiativeId":"north"}}),
            json!({"id":"link"}),
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exact_workflow_state_combines_with_issue_filters_even_if_the_state_is_closed() {
    let path = SocketPath::new();
    let (mut bridge, asked) = linear_tools(&path).await;
    let filters = json!({"scope":"ENG", "stateName":"Done", "parentKey":"OPS-1", "linearProjectId":"atlas-id",
        "priority":"high", "assigneeId":"user-2", "label":"Audit", "query":"timeout"});
    issue_tool(&mut bridge, "list_issues", filters).await;
    let requests = asked.lock().unwrap();
    let sent: Vec<_> = requests
        .iter()
        .filter(|(_, b)| b["query"].as_str().unwrap().contains("issues("))
        .map(|(_, b)| &b["variables"])
        .collect();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["includeArchived"], true);
    let filter = &sent[0]["filter"];
    assert_eq!(filter["team"]["key"]["eq"], "ENG");
    assert_eq!(filter["state"], json!({"name":{"eq":"Done"}}));
    assert_eq!(filter["parent"]["id"]["eq"], "issue-ops-1");
    assert_eq!(filter["project"]["id"]["eq"], "atlas-id");
    assert_eq!(filter["priority"]["eq"], 2);
    assert_eq!(filter["assignee"]["id"]["eq"], "user-2");
    assert_eq!(filter["labels"]["name"]["eqIgnoreCase"], "Audit");
    let alternatives = filter["or"].as_array().unwrap();
    assert!(alternatives.contains(&json!({"title":{"containsIgnoreCase":"timeout"}})));
    assert!(alternatives.contains(&json!({"description":{"containsIgnoreCase":"timeout"}})));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_workspace_label_and_a_member_on_a_later_page_can_be_used_together_in_an_edit() {
    let path = SocketPath::new();
    let (mut bridge, asked) = linear_tools(&path).await;
    let choices = issue_tool(&mut bridge, "list_linear_issue_fields", json!({})).await;
    let label = choices["labels"].as_array().unwrap().iter().find(|name| **name == "Audit").unwrap();
    let member = choices["members"].as_array().unwrap().iter().find(|user| user["displayName"] == "sam").unwrap();
    let edit = json!({"key":"OPS-1","labels":[label],"assignees":[member["id"]]});
    issue_tool(&mut bridge, "update_issue", edit).await;
    let requests = asked.lock().unwrap();
    let (_, update) = requests.iter().find(|(_, b)| b["query"].as_str().unwrap().contains("issueUpdate(")).unwrap();
    assert_eq!(update["variables"]["input"]["labelIds"], json!(["label-audit"]));
    assert_eq!(update["variables"]["input"]["assigneeId"], "user-2");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_lists_reads_files_and_comments_on_its_projects_linear_issues_with_the_users_key() {
    let (url, asked) = linear_stand_in().await;
    let path = SocketPath::new();
    let (agents, _claude) = agents(&path, Duration::from_millis(5));
    crate::client::start_daemon(&path, agents.reaching_linear_at(url));
    let (mut client, mut thread) = sent(&path.0, HOLD).await;
    // The asks below pass over the thread's events, and the tools that write need its turn running.
    client.follow_until(&mut thread, |thread| thread.running_turn.is_some()).await;

    let (connected, line) = linear_ask(&mut client, LinearAsk::Connect { key: LINEAR_KEY.to_owned() }).await;
    let LinearAnswer::Status { status } = connected else { panic!("not connected: {connected:?}") };
    assert_eq!((status.account.as_deref(), status.teams.len()), (Some("ada"), 2), "{status:?}");
    assert!(!line.contains(LINEAR_KEY), "the client was sent the key: {line}");
    let teams = vec!["ops".to_owned(), "ENG".to_owned()];
    let (bound, line) = linear_ask(&mut client, LinearAsk::Bind { project: thread.project, teams }).await;
    let LinearAnswer::Status { status } = bound else { panic!("not bound: {bound:?}") };
    assert_eq!(status.bindings[0].teams, ["OPS", "ENG"], "{status:?}");
    assert!(!line.contains(LINEAR_KEY), "the client was sent the key: {line}");
    #[cfg(unix)]
    let kept = path.state().join("linear.json");
    #[cfg(unix)]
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
    assert!(listed["issues"][0]["commentCount"].is_null());
    let pull = &read["linkedPullRequests"][0];
    assert_eq!(pull["url"], "https://github.com/example/project/pull/1");
    assert!(pull["state"].is_null() && pull["closesIssue"].is_null());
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

#[tokio::test(flavor = "multi_thread")]
async fn a_full_members_agent_uses_the_team_of_the_matching_repository_even_when_project_numbers_overlap() {
    let (home, member) = (SocketPath::new(), SocketPath::new());
    let (url, _) = linear_stand_in().await;
    let loopback = "127.0.0.1:0".parse().unwrap();
    let (owner, _owner) = agents(&home, Duration::from_millis(5));
    let (other, _other) = agents(&member, Duration::from_millis(5));
    crate::client::start_daemon_listening(&home, owner.reaching_linear_at(url.clone()), loopback);
    crate::client::start_daemon_listening(&member, other.reaching_linear_at(url), loopback);
    let mut client = Client::join(&home.0).await;
    let first = client.call(request::AddProject { folder: temp_folder() }).await.unwrap();
    let clone = |path: &SocketPath| {
        let folder = repository(path, "atlas");
        git(&folder, &["remote", "add", "origin", "https://example.com/org/atlas.git"]);
        text(&folder).to_owned()
    };
    let atlas = client.call(request::AddProject { folder: clone(&home) }).await.unwrap();
    linear_ask(&mut client, LinearAsk::Connect { key: LINEAR_KEY.to_owned() }).await;
    for (project, team) in [(first, "OPS"), (atlas, "ENG")] {
        linear_ask(&mut client, LinearAsk::Bind { project, teams: vec![team.to_owned()] }).await;
    }
    let (code, address) = code_from(&home, "member").await;
    let pair = MachinesRequest::Pair { access: None, name: "home".to_owned(), address, alternates: vec![], code };
    assert_eq!(Client::ask_machines(&member.0, &pair).await, MachinesAnswer::Done);
    wait_for_address(&home, "member").await;
    let start = request::Start {
        agent: Some("claude".into()),
        selection: None,
        folder: clone(&member),
        worktree: None,
        first: None,
        send_id: SendId::new().unwrap(),
    };
    let task = request::StartTask { start, for_workflow: false };
    let thread = Client::join_on(&home.0, "member").await.opened(task).await.unwrap();
    let mut there = Client::join(&member.0).await;
    let thread = there.open(thread.id).await;
    assert_eq!(thread.project, first);
    until("shared the project's team", async || {
        let (reply, _) = linear_ask(&mut there, LinearAsk::Status).await;
        let LinearAnswer::Status { status } = reply else { unreachable!() };
        (!status.bindings.is_empty()).then_some(())
    })
    .await;
    drop(client);
    drop(home);
    let (reply, _) = linear_ask(&mut there, LinearAsk::Issues { state: lithium_protocol::IssueListState::Open }).await;
    let LinearAnswer::Issues { teams } = reply else { unreachable!() };
    assert_eq!(teams.len(), 1);
    assert_eq!((&teams[0].team[..], teams[0].project), ("ENG", first));
    send(&mut there, &thread, HOLD).await;
    let mut bridge = Bridged::start(&server(&member).await);
    bridge.initialize().await;
    let listed = issue_tool(&mut bridge, "list_issues", json!({})).await;
    assert_eq!(listed["issues"][0]["key"], "ENG-7");
    assert_eq!(listed["issues"][0]["projectId"], first.0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_demoted_member_stops_using_its_copy_of_the_linear_key() {
    let (home, away, desk) = (SocketPath::new(), SocketPath::new(), SocketPath::new());
    let (url, _) = linear_stand_in().await;
    for path in [&home, &away, &desk] {
        crate::client::start_daemon_listening(
            path,
            Agents::new().reaching_linear_at(url.clone()),
            "127.0.0.1:0".parse().unwrap(),
        );
    }
    let mut here = Client::join(&home.0).await;
    let mut there = Client::join(&away.0).await;
    linear_ask(&mut here, LinearAsk::Connect { key: LINEAR_KEY.to_owned() }).await;
    let (code, address) = code_from(&home, "away").await;
    let pair = MachinesRequest::Pair { access: None, name: "home".to_owned(), address, alternates: vec![], code };
    assert_eq!(Client::ask_machines(&away.0, &pair).await, MachinesAnswer::Done);
    let mut connected = async |expected| {
        until("the member's Linear access changed", async || {
            let (answer, _) = linear_ask(&mut there, LinearAsk::Status).await;
            let LinearAnswer::Status { status } = answer else { unreachable!() };
            (status.connected == expected).then_some(())
        })
        .await;
    };
    connected(true).await;
    let (code, address) = code_from(&home, "desk").await;
    let join = MachinesRequest::Pair { access: None, name: "home".to_owned(), address, alternates: vec![], code };
    assert_eq!(Client::ask_machines(&desk.0, &join).await, MachinesAnswer::Done);
    let mut controller = Client::join(&desk.0).await;
    until("the member with full access received the shared key", async || {
        let (answer, _) = linear_ask(&mut controller, LinearAsk::Status).await;
        matches!(answer, LinearAnswer::Status { status } if status.connected).then_some(())
    })
    .await;
    wait_for_address(&desk, "away").await;
    let demote = MachinesRequest::SetAccess { machine: Some("away".into()), access: MachineAccess::Limited };
    assert!(matches!(
        Client::ask_machines(&desk.0, &demote).await,
        MachinesAnswer::Access { access: MachineAccess::Limited, .. }
    ));
    connected(false).await;
    for path in [&home, &desk] {
        let MachinesAnswer::Machines { trust, .. } = Client::ask_machines(&path.0, &MachinesRequest::List).await else {
            panic!()
        };
        assert!(trust.replace_linear_key);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_machine_that_missed_a_linear_disconnect_does_not_restore_its_local_teams_when_the_same_key_returns() {
    let (home, away) = (SocketPath::new(), SocketPath::new());
    let (url, _) = linear_stand_in().await;
    let loopback = "127.0.0.1:0".parse().unwrap();
    crate::client::start_daemon_listening(&home, Agents::new().reaching_linear_at(url.clone()), loopback);
    crate::client::start_daemon(&away, Agents::new().reaching_linear_at(url));
    let mut here = Client::join(&home.0).await;
    let mut there = Client::join(&away.0).await;
    let project = there.call(request::AddProject { folder: temp_folder() }).await.unwrap();
    let connect = || LinearAsk::Connect { key: LINEAR_KEY.to_owned() };
    linear_ask(&mut here, connect()).await;
    let (code, address) = code_from(&home, "away").await;
    let pair = MachinesRequest::Pair { access: None, name: "home".to_owned(), address, alternates: vec![], code };
    assert_eq!(Client::ask_machines(&away.0, &pair).await, MachinesAnswer::Done);
    let switch = |on| MachinesRequest::Switch { name: "home".to_owned(), on };
    let connected = async |client: &mut Client| {
        let (reply, _) = linear_ask(client, LinearAsk::Status).await;
        let LinearAnswer::Status { status } = reply else { unreachable!() };
        status.account.map(|_| status.bindings)
    };
    until("connected to Linear", async || connected(&mut there).await).await;
    Client::ask_machines(&away.0, &switch(false)).await;
    linear_ask(&mut there, LinearAsk::Bind { project, teams: vec!["OPS".to_owned()] }).await;
    linear_ask(&mut here, LinearAsk::Disconnect).await;
    linear_ask(&mut here, connect()).await;
    assert_eq!(connected(&mut there).await.unwrap()[0].teams, ["OPS"]);
    Client::ask_machines(&away.0, &switch(true)).await;
    until("cleared the old binding", async || connected(&mut there).await.filter(Vec::is_empty)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn changing_a_parent_requires_the_old_and_new_parents_teams() {
    let (url, asked) = linear_stand_in().await;
    let path = SocketPath::new();
    let (agents, _claude) = agents(&path, Duration::from_millis(5));
    crate::client::start_daemon(&path, agents.reaching_linear_at(url));
    let (mut client, mut thread) = sent(&path.0, HOLD).await;
    client.follow_until(&mut thread, |thread| thread.running_turn.is_some()).await;
    linear_ask(&mut client, LinearAsk::Connect { key: LINEAR_KEY.to_owned() }).await;
    let bind = |teams| LinearAsk::Bind { project: thread.project, teams };
    linear_ask(&mut client, bind(vec!["OPS".into()])).await;
    let mut bridge = Bridged::start(&server(&path).await);
    bridge.initialize().await;

    let change = json!({"key":"OPS-2","parentKey":"OPS-1","priority":"high"});
    for args in [
        change.clone(),
        json!({"key":"OPS-1","parentKey":"ENG-7","priority":"high"}),
        // OPS-8 has a parent Linear hides from this account.
        json!({"key":"OPS-8","parentKey":"OPS-1","priority":"high"}),
    ] {
        let call = json!({"name":"update_issue","arguments":args});
        assert_eq!(bridge.ask("tools/call", call).await["result"]["isError"], true);
    }
    linear_ask(&mut client, bind(vec!["OPS".into(), "ENG".into()])).await;
    issue_tool(&mut bridge, "update_issue", change).await;
    let requests = asked.lock().unwrap();
    let updates: Vec<_> = requests
        .iter()
        .filter(|(_, body)| body["query"].as_str().unwrap().contains("issueUpdate("))
        .map(|(_, body)| &body["variables"])
        .collect();
    assert_eq!(updates, [&json!({"id":"issue-ops-2","input":{"parentId":"issue-ops-1","priority":2}})]);
}

#[tokio::test(flavor = "multi_thread")]
async fn editing_an_issue_changes_only_the_requested_fields_and_keeps_the_linear_and_local_projects_distinct() {
    let (url, asked) = linear_stand_in().await;
    let path = SocketPath::new();
    let (agents, _claude) = agents(&path, Duration::from_millis(5));
    crate::client::start_daemon(&path, agents.reaching_linear_at(url));
    let (mut client, mut thread) = sent(&path.0, HOLD).await;
    client.follow_until(&mut thread, |thread| thread.running_turn.is_some()).await;
    linear_ask(&mut client, LinearAsk::Connect { key: LINEAR_KEY.to_owned() }).await;
    linear_ask(&mut client, LinearAsk::Bind { project: thread.project, teams: vec!["OPS".into()] }).await;
    let mut bridge = Bridged::start(&server(&path).await);
    bridge.initialize().await;
    let projects = issue_tool(&mut bridge, "list_linear_projects", json!({})).await;
    let project = &projects["projects"][0]["id"];
    issue_tool(&mut bridge, "create_issue", json!({"title":"Found","priority":"high","linearProjectId":project})).await;
    issue_tool(
        &mut bridge,
        "update_issue",
        json!({"key":"OPS-2","body":"    code","priority":"none","clearProject":true}),
    )
    .await;
    let other = json!({"name":"update_issue","arguments":{"key":"OPS-2","linearProjectId":"other-team"}});
    assert_eq!(bridge.ask("tools/call", other).await["result"]["isError"], true);
    let requests = asked.lock().unwrap();
    let inputs = |operation: &str| {
        requests
            .iter()
            .filter(|(_, body)| body["query"].as_str().unwrap().contains(operation))
            .map(|(_, body)| body["variables"]["input"].clone())
            .collect::<Vec<_>>()
    };
    let created = inputs("issueCreate(");
    assert_eq!(created[0]["projectId"], "atlas-id");
    assert_eq!(created[0]["priority"], 2);
    assert_eq!(inputs("issueUpdate("), [json!({"description":"    code","priority":0,"projectId":null})]);
}

/// Windows keeps no private project files yet.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_private_reply_reaches_the_project_without_reaching_the_agent_or_history() {
    let path = SocketPath::new();
    let _claude = start_daemon(&path);
    let folder = repository(&path, "project");
    std::fs::write(folder.join(".gitignore"), ".env\n").unwrap();
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", text(&folder)).await;
    send(&mut client, &thread, HOLD).await;
    let mut bridge = Bridged::start(&server(&path).await);
    bridge.initialize().await;

    let value = "private-test-marker";
    let request = json!({"name": "request_secret", "arguments": {"name": "COLOR", "reason": "Preview a color."}});
    let answer = async {
        client.follow_until(&mut thread, |t| t.private_request.is_some()).await;
        let mut reconnected = Client::join(&path.0).await;
        let reopened = reconnected.open(thread.id).await;
        let prompt = reopened.private_request.unwrap();
        assert!(prompt.prompt.secret);
        reconnected
            .send(request::PrivateReply {
                thread: thread.id,
                request: prompt.id,
                value: Some(lithium_protocol::SecretValue(value.into())),
            })
            .await;
        client.follow_until(&mut thread, |t| t.private_request.is_none()).await;
    };
    let (result, ()) = tokio::join!(bridge.ask("tools/call", request), answer);
    assert_eq!(result["result"]["structuredContent"]["saved"], true);
    assert!(std::fs::read_to_string(folder.join(".env")).unwrap().contains(value));
    assert!(!result.to_string().contains(value));
    interrupt(&mut client, &mut thread).await;
    assert!(!serde_json::to_string(&thread).unwrap().contains(value));
    for file in files_under(&path.state()) {
        let bytes = std::fs::read(file).unwrap();
        assert!(!bytes.windows(value.len()).any(|w| w == value.as_bytes()));
    }
}
