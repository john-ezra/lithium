//! The daemon's tools, reached as a provider's program reaches them: through the real bridge, `nullcoded tools`,
//! started with what the daemon told Claude's adapter to start it with, and over the daemon's real socket. A small
//! shell script stands in for the adapter, so that each program the daemon starts is a process whose group it ends.

mod client;

use client::{Client, HUNG, Run, SocketPath, temp_folder};
use nullcode_protocol::tools::{ToolsAnswer, ToolsHello, ToolsToken};
use nullcode_protocol::{ClientMessage, DaemonMessage, Hello, SendId, Thread, decode, encode};
use nullcoded::{Agents, Bridge, Claude, TestAgent};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::net::UnixStream;
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

/// The bridge, the daemon's own program in its tools mode.
const BRIDGE: &str = env!("CARGO_BIN_EXE_nullcoded");

/// What the stand-in for Claude's adapter is sent to hold its turn open until the user interrupts it, rather than
/// end it at once, and to exit once it has ended its turn.
const HOLD: &str = "Hold the turn.";
const EXIT: &str = "Exit after the turn.";

/// Stands in for Claude's adapter: records the options it was started with in the file `$1`, whole once there, and
/// answers each message with the turn that takes it up, as the adapter passes on what Claude Code says, on the model
/// and in the mode the turn's first line names. A turn of [`HOLD`] ends only once the daemon writes the adapter
/// another line, as it does when the user interrupts, and the stand-in exits once a turn of [`EXIT`] ends, or when its
/// input does.
const STAND_IN: &str = r#"
OPTIONS=$1
read -r options || exit 0
printf '%s\n' "$options" > "$OPTIONS.part"
mv "$OPTIONS.part" "$OPTIONS"
while read -r message; do
    uuid=${message#*\"uuid\":\"}
    uuid=${uuid%%\"*}
    printf '{"type":"system","subtype":"init","claude_code_version":"2.1.332","session_id":"s","model":"stand-in-model","permissionMode":"default","user_message_uuids":["%s"]}\n' "$uuid"
    case "$message" in *"Hold the turn."*) read -r _ || exit 0 ;; esac
    printf '{"type":"assistant","message":{"id":"m","role":"assistant","content":[{"type":"text","text":"Done."}]},"parent_tool_use_id":null,"session_id":"s"}\n'
    printf '{"type":"result","subtype":"success","is_error":false,"result":"Done.","session_id":"s","user_message_uuid":"%s"}\n' "$uuid"
    case "$message" in *"Exit after the turn."*) exit 0 ;; esac
done
"#;

/// The file the stand-in records its options in, beside the daemon's socket.
fn options_file(path: &SocketPath) -> PathBuf {
    path.0.with_file_name("options")
}

/// The agents of a daemon at `path` whose `claude` runs the stand-in, offered the daemon's tools through the bridge,
/// and the test agent, with the Claude, to stop.
fn agents(path: &SocketPath) -> (Agents, Claude) {
    let options = options_file(path);
    let command = move || {
        let mut command = Command::new("sh");
        command.args(["-c", STAND_IN, "stand-in"]).arg(&options);
        command
    };
    let agents = Agents::new();
    let bridge = Bridge::new(agents.tools(), BRIDGE.into(), path.0.clone()).unwrap();
    let claude = Claude::spawning(command, [("PATH".into(), std::env::var_os("PATH").unwrap())], None).offering(bridge);
    let registered = claude.clone();
    let agents = agents
        .register("claude", move |folder, kept| Box::new(registered.agent(folder, kept)))
        .register("test", |_, _| Box::new(TestAgent::default()));
    (agents, claude)
}

/// Serves a daemon at `path` whose agents are [`agents`], until the test's runtime ends.
fn start_daemon(path: &SocketPath) -> Claude {
    let (agents, claude) = agents(path);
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

/// The options the daemon last started the stand-in with, once the stand-in has recorded them.
async fn options(path: &SocketPath) -> Value {
    let options = until("started an adapter", async || std::fs::read_to_string(options_file(path)).ok()).await;
    serde_json::from_str(options.trim_end()).unwrap()
}

/// The tool server the daemon last told the stand-in to start.
async fn server(path: &SocketPath) -> Value {
    options(path).await["mcpServers"]["nullcode"].clone()
}

/// The token in the tool server `server`.
fn token_of(server: &Value) -> String {
    server["env"]["NULLCODE_TOOLS"].as_str().unwrap().to_owned()
}

/// A client of a thread on Claude, which has sent it `text`, with the thread.
async fn sent(path: &Path, text: &str) -> (Client, Thread) {
    let (mut client, thread) = Client::with_thread(path, "claude", &temp_folder()).await;
    send(&mut client, &thread, text).await;
    (client, thread)
}

async fn send(client: &mut Client, thread: &Thread, text: &str) {
    client
        .send(ClientMessage::Send { thread: thread.id, text: text.to_owned(), send_id: SendId::new().unwrap() })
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

    /// The bridge, with `token`, which may be none, for the daemon at `path`.
    fn with_token(path: &SocketPath, token: Option<&str>) -> Self {
        let mut command = Command::new(BRIDGE);
        command.arg("tools").env_clear().env("NULLCODE_SOCKET", &path.0);
        if let Some(token) = token {
            command.env("NULLCODE_TOOLS", token);
        }
        Self::spawn(command)
    }

    fn spawn(mut command: Command) -> Self {
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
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

    /// How the bridge ended, and what it said on stderr, once it has.
    async fn ended(mut self) -> (ExitStatus, String) {
        drop(self.input);
        let mut stderr = String::new();
        self.child.stderr.take().unwrap().read_to_string(&mut stderr).await.unwrap();
        let status = tokio::time::timeout(HUNG, self.child.wait()).await.expect("the bridge never ended").unwrap();
        (status, stderr)
    }

    /// Whether the bridge ends of itself, its input still open, with its output ended.
    async fn ends_by_itself(&mut self) {
        assert_eq!(self.line().await, None, "the bridge passed on a line after the daemon let it go");
        tokio::time::timeout(HUNG, self.child.wait()).await.expect("the bridge never ended").unwrap();
    }
}

/// What the bridge says on stderr, and how it ends, when the daemon refuses it.
const REFUSED: &str = "nullcoded tools: the daemon refused this tool server\n";

/// A provider's program reaches the daemon's tools through the bridge it is told to start, and the one tool there
/// answers with the calling thread's agent and what it runs on, and with every agent a child could run on, each
/// with a note that it would start on the agent's own default, as the daemon holds no list of their choices.
#[tokio::test(flavor = "multi_thread")]
async fn a_program_reaches_the_daemons_tools_through_the_bridge_and_is_told_what_it_can_delegate_to() {
    let path = SocketPath::new();
    let _claude = start_daemon(&path);
    let (mut client, mut thread) = sent(&path.0, HOLD).await;
    let options = options(&path).await;
    let server = &options["mcpServers"]["nullcode"];

    assert_eq!(options["mcpServers"].as_object().map(|servers| servers.len()), Some(1), "{options}");
    assert_eq!(options["allowedTools"], json!(["mcp__nullcode__*"]), "{options}");
    assert_eq!(options["mcpServersDelivery"], "argv", "{options}");
    assert_eq!(server["type"], "stdio");
    assert_eq!((server["command"].as_str(), &server["args"]), (Some(BRIDGE), &json!(["tools"])));
    assert_eq!(server["env"]["NULLCODE_SOCKET"].as_str(), path.0.to_str());
    assert!(token_of(server).parse::<ToolsToken>().is_ok(), "{server}");
    let mut bridge = Bridged::start(server);
    let opened = bridge.initialize().await;
    assert_eq!(opened["result"]["serverInfo"]["name"], "nullcode", "{opened}");
    assert_eq!(opened["result"]["protocolVersion"], "2025-06-18", "{opened}");
    assert!(opened["result"]["capabilities"]["tools"].is_object(), "{opened}");
    let listed = bridge.ask("tools/list", json!({})).await;
    let names: Vec<_> = listed["result"]["tools"].as_array().unwrap().iter().map(|tool| &tool["name"]).collect();
    assert_eq!(names, ["orchestrator_capabilities"], "{listed}");
    let answer = until("ran on the stand-in's model", async || {
        let answer = bridge.ask("tools/call", json!({"name": "orchestrator_capabilities", "arguments": {}})).await;
        (answer["result"]["structuredContent"]["caller"]["model"] == "stand-in-model").then_some(answer)
    })
    .await;

    let result = &answer["result"];
    assert_eq!(result["isError"], false, "{answer}");
    let note = "Null Code holds no list of this agent's models or modes, so a child there starts on the agent's own \
                default model and mode.";
    let expected = json!({
        "caller": {"agent": "claude", "model": "stand-in-model", "mode": "default"},
        "agents": [{"agent": "claude", "note": note}, {"agent": "test", "note": note}],
    });
    assert_eq!(result["structuredContent"], expected, "{answer}");
    let text: Value = serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!((&result["content"][0]["type"], text), (&json!("text"), expected));
    interrupt(&mut client, &mut thread).await;
}

/// The bridge's connection is refused, before anything after its opening is read, for a token the daemon never
/// issued, and for none.
#[tokio::test(flavor = "multi_thread")]
async fn a_wrong_or_missing_token_is_refused_before_anything_else_is_read() {
    let path = SocketPath::new();
    let _claude = start_daemon(&path);
    let wrong = ToolsToken::new().unwrap().to_string();

    for token in [Some(wrong.as_str()), None, Some("not a token")] {
        let mut bridge = Bridged::with_token(&path, token);
        bridge.write(&encode(&json!({"jsonrpc": "2.0", "id": 1, "method": "ping"}))).await;
        assert_eq!(bridge.line().await, None, "with {token:?}");
        let (status, stderr) = bridge.ended().await;
        assert_eq!((status.code(), stderr.as_str()), (Some(1), REFUSED), "with {token:?}");
    }
    let mut socket = Socketed::open(&path).await;
    socket.write(&encode(&ToolsHello::current(Some(ToolsToken::new().unwrap())))).await;
    socket.write(&encode(&json!({"jsonrpc": "2.0", "id": 1, "method": "ping"}))).await;
    assert_eq!(socket.line().await.map(|line| decode::<ToolsAnswer>(&line)), Some(Ok(ToolsAnswer::current(false))));
    assert_eq!(socket.line().await, None, "the daemon read on after refusing the opening");
}

/// A token is dead once the group of the program it was issued to has ended: the daemon lets go of a connection
/// opened with it, and refuses a new one.
#[tokio::test(flavor = "multi_thread")]
async fn a_token_is_dead_once_its_programs_group_has_ended() {
    let path = SocketPath::new();
    let _claude = start_daemon(&path);
    let (mut client, mut thread) = sent(&path.0, HOLD).await;
    let server = server(&path).await;
    let mut open = Bridged::start(&server);
    open.initialize().await;
    interrupt(&mut client, &mut thread).await;

    send(&mut client, &thread, EXIT).await;

    open.ends_by_itself().await;
    let refused = until("refused the token", async || {
        let mut bridge = Bridged::start(&server);
        let line = bridge.line().await;
        let (status, stderr) = bridge.ended().await;
        (line.is_none() && status.code() == Some(1)).then_some(stderr)
    })
    .await;
    assert_eq!(refused, REFUSED);
}

/// A thread that runs no turn has its tools refused, in words for the program that called them, and its connection
/// stays open for the next call.
#[tokio::test(flavor = "multi_thread")]
async fn a_call_from_a_thread_with_no_running_turn_is_refused_in_words() {
    let path = SocketPath::new();
    let _claude = start_daemon(&path);
    let (mut client, thread) = sent(&path.0, "Answer at once.").await;
    client.events_until_turn_completes(thread.id).await;
    let mut bridge = Bridged::start(&server(&path).await);

    let answer = bridge.capabilities().await;

    let result = &answer["result"];
    assert_eq!(result["isError"], true, "{answer}");
    let failure: Value = serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
    let message = "The thread this call comes from is running no turn, and its tools act only within one.";
    assert_eq!(failure, json!({"code": "parent_not_active", "message": message}), "{answer}");
    assert!(bridge.ask("ping", json!({})).await["result"].is_object());
}

/// The daemon's own socket, as a client that speaks the tools protocol by hand sees it.
struct Socketed {
    lines: Lines<BufReader<tokio::net::unix::OwnedReadHalf>>,
    writer: tokio::net::unix::OwnedWriteHalf,
}

impl Socketed {
    /// Connected to the daemon at `path`, past its hello.
    async fn open(path: &SocketPath) -> Self {
        let (reader, writer) = UnixStream::connect(&path.0).await.unwrap().into_split();
        let mut socketed = Self { lines: BufReader::new(reader).lines(), writer };
        assert_eq!(socketed.line().await.map(|line| decode::<Hello>(&line)), Some(Ok(Hello::current())));
        socketed
    }

    async fn write(&mut self, line: &[u8]) {
        // A daemon that has let the connection go may refuse what comes after, which the test then reads as an end.
        let _ = self.writer.write_all(line).await;
    }

    async fn line(&mut self) -> Option<String> {
        let line = tokio::time::timeout(HUNG, self.lines.next_line()).await.expect("the daemon said nothing");
        line.ok().flatten()
    }
}

/// A first line that opens no protocol the daemon speaks is not answered, and the connection is let go.
#[tokio::test(flavor = "multi_thread")]
async fn an_opening_of_no_protocol_is_not_answered() {
    let path = SocketPath::new();
    let _claude = start_daemon(&path);

    for opening in [r#"{"tools":"one"}"#, r#"{"tools":1,"token":7}"#, r#"{"tool":1}"#] {
        let mut socket = Socketed::open(&path).await;
        socket.write(format!("{opening}\n").as_bytes()).await;
        assert_eq!(socket.line().await, None, "{opening}");
    }
}

/// The daemon reads no line of a tools connection longer than it holds for one: it lets the connection go, having
/// answered what came before it.
#[tokio::test(flavor = "multi_thread")]
async fn a_line_longer_than_the_daemon_reads_ends_its_connection() {
    let path = SocketPath::new();
    let _claude = start_daemon(&path);
    let (mut client, mut thread) = sent(&path.0, HOLD).await;
    let mut bridge = Bridged::start(&server(&path).await);
    bridge.initialize().await;
    let mut long =
        encode(&json!({"jsonrpc": "2.0", "id": 9, "method": "ping", "params": {"pad": "x".repeat(1 << 20)}}));

    bridge.write(&encode(&json!({"jsonrpc": "2.0", "id": 8, "method": "ping"}))).await;
    long.extend(encode(&json!({"jsonrpc": "2.0", "id": 10, "method": "ping"})));
    bridge.write(&long).await;

    let answered: Value = serde_json::from_str(&bridge.line().await.unwrap()).unwrap();
    assert_eq!(answered["id"], 8);
    bridge.ends_by_itself().await;
    let mut again = Bridged::start(&server(&path).await);
    assert!(again.ask("ping", json!({})).await["result"].is_object(), "the daemon let go of the token");
    interrupt(&mut client, &mut thread).await;
}

/// A tools connection is let go once its thread is deleted, as the program it was opened for is ended.
#[tokio::test(flavor = "multi_thread")]
async fn a_tools_connection_ends_when_its_thread_is_deleted() {
    let path = SocketPath::new();
    let _claude = start_daemon(&path);
    let (mut client, thread) = sent(&path.0, HOLD).await;
    let mut bridge = Bridged::start(&server(&path).await);
    bridge.initialize().await;

    client.send(ClientMessage::Delete { thread: thread.id }).await;

    bridge.ends_by_itself().await;
    let deleted = until("deleted the thread", async || match client.message().await {
        Some(DaemonMessage::Deleted { thread: deleted, .. }) => Some(deleted),
        _ => None,
    })
    .await;
    assert_eq!(deleted, thread.id);
}

/// A tools connection is let go when the daemon stops, as it ends the program it was opened for, before its runtime
/// has ended.
#[test]
fn a_tools_connection_ends_when_the_daemon_stops() {
    let path = SocketPath::new();
    let (agents, claude) = agents(&path);
    let run = Run::start(&path, agents);
    // The test's own runtime, which outlives the daemon's.
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let mut bridge = runtime.block_on(async {
        let (mut client, mut thread) = sent(&path.0, HOLD).await;
        let mut bridge = Bridged::start(&server(&path).await);
        bridge.initialize().await;
        client.follow_until(&mut thread, |thread| thread.running_turn.is_some()).await;
        bridge
    });

    // Before the daemon's runtime ends, which would let every connection go whatever the daemon did.
    run.stop_after(async {
        claude.stop().await;
        bridge.ends_by_itself().await;
    });
}

/// The environment variable that has a copy of this test's own process hold the conversation whose log it checks.
const CONVERSING: &str = "NULLCODE_TEST_TOOLS_CONVERSING";

/// The token a program is given is a secret: after a conversation whose turn calls the tools, it is in no file
/// under the daemon's state directory, and nowhere in the daemon's log.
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
            let _ = Bridged::with_token(&path, Some(&ToolsToken::new().unwrap().to_string())).ended().await;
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
    assert!(stderr.contains("nullcoded: "), "the daemon logged nothing, so its log proves nothing:\n{stderr}");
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
