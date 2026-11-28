//! Claude's agent, driven over the daemon's real socket. Recorded sessions replay through stand-ins for the
//! adapter, and small shell scripts stand in for an adapter process that dies.

mod client;

use ItemKind::{
    AssistantText, Failure, Interruption, PermissionRequest, Question, Thinking, ToolCall, UserMessage, Wake,
};
use client::{Client, Run, SocketPath, temp_folder};
use nullcode_protocol::{
    Answer, Attachment, ClientMessage, DaemonMessage, Heard, Item, ItemId, ItemKind, ItemState, Limit, Limits, Reply,
    Request, RuntimeMode, Selection, SendId, Setting, Settings, Thread, ThreadEvent, Used, Window,
};
use nullcoded::{Adapter, Agents, Claude};
use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, Lines};
use tokio::process::Command;

/// The `claude` program the daemon is told to drive in these tests, which none of them runs.
const PROGRAM: &str = "/opt/claude/bin/claude";

/// Serves a daemon whose `claude` agent is `claude`, until the test's runtime ends.
fn start_daemon(path: &SocketPath, claude: Claude) {
    client::start_daemon(
        path,
        Agents::new().register("claude", move |folder, kept| Box::new(claude.agent(folder, kept))),
    );
}

/// Starts a thread on Claude and sends it `prompts` one turn apart, returning the thread after them and every
/// event that built it.
async fn converse(path: &Path, prompts: &[String]) -> (Thread, Vec<ThreadEvent>) {
    converse_in(path, RuntimeMode::FullAccess, prompts).await
}

/// As [`converse`], with `mode` chosen for the thread before the first prompt.
async fn converse_in(path: &Path, mode: RuntimeMode, prompts: &[String]) -> (Thread, Vec<ThreadEvent>) {
    let (mut client, mut thread) = Client::with_thread(path, "claude", &temp_folder()).await;
    let selection = Selection { mode, ..Selection::default() };
    client.send(ClientMessage::Select { thread: thread.id, selection }).await;
    let mut events = Vec::new();
    for prompt in prompts {
        client
            .send(ClientMessage::Send { thread: thread.id, text: prompt.clone(), send_id: SendId::new().unwrap() })
            .await;
        for event in client.events_until_turn_completes(thread.id).await {
            thread.apply(&event);
            events.push(event);
        }
    }
    (thread, events)
}

/// As [`converse`], failing the test if a turn has not ended in a few seconds rather than waiting for ever.
async fn converse_in_time(path: &Path, prompts: &[&str]) -> Thread {
    let prompts: Vec<_> = prompts.iter().map(|&prompt| prompt.to_owned()).collect();
    let conversing = converse(path, &prompts);
    tokio::time::timeout(Duration::from_secs(10), conversing).await.expect("a turn never ended").0
}

/// The options the daemon sends a new adapter for a thread in the temporary directory, in Full access, as a thread
/// starts, resuming `session` if given.
fn options(session: Option<&str>) -> Value {
    let mut options = json!({
        "cwd": temp_folder(),
        "includePartialMessages": true,
        "systemPrompt": {"type": "preset", "preset": "claude_code"},
        "settingSources": ["user", "project", "local"],
        "permissionMode": "bypassPermissions",
        "allowDangerouslySkipPermissions": true,
        "pathToClaudeCodeExecutable": PROGRAM,
    });
    if let Some(session) = session {
        options["resume"] = json!(session);
    }
    options
}

/// `options` as the daemon sends them to an adapter process, which hand `claude` the daemon's whole environment:
/// in these tests, `PATH` alone.
fn spawned(mut options: Value) -> Value {
    options["env"] = json!({"PATH": std::env::var("PATH").unwrap()});
    options
}

/// The conversation as kinds, texts, and whether each item failed, after checking every item has ended.
fn conversation(thread: &Thread) -> Vec<(ItemKind, &str, bool)> {
    assert!(
        thread.running_turn.is_none() && thread.items.iter().all(|item| item.state != ItemState::Open),
        "{thread:#?}"
    );
    thread.items.iter().map(|item| (item.kind, item.text.as_str(), item.state == ItemState::Failed)).collect()
}

/// Stands, in a line a scripted adapter writes, for the identifier of the last message the daemon sent it, as
/// Claude echoes it.
const MESSAGE_UUID: &str = "MESSAGE-UUID";

/// Stands, in a line a scripted adapter writes, for the identifier of the message the daemon sent it before the
/// last.
const EARLIER_UUID: &str = "EARLIER-UUID";

/// The version of the Claude Code these tests stand in for, one that names the message each turn answers.
const CLAUDE_CODE: &str = "2.1.332";

/// Whether Null Code follows the Claude Code of `version`, as it does from 2.1.246, the first to name in each turn's
/// result the message the turn answers.
fn followed(version: &str) -> bool {
    let numbers: Vec<u32> = version.split('.').map(|number| number.parse().unwrap()).collect();
    numbers[..] >= [2, 1, 246][..]
}

/// The line with which Claude Code begins a turn in session `s`, as it begins one it starts by itself.
fn init() -> Value {
    json!({"type": "system", "subtype": "init", "session_id": "s", "claude_code_version": CLAUDE_CODE})
}

/// The line with which Claude Code begins the turn in session `s` that answers the message last sent, which it
/// names, and so takes up.
fn begins() -> Value {
    let mut begun = init();
    begun["user_message_uuids"] = json!([MESSAGE_UUID]);
    begun
}

/// `lines`, which the daemon sent, without the identifiers it sent its messages with.
fn without_ids(lines: &[Value]) -> Vec<Value> {
    let mut lines = lines.to_vec();
    lines.iter_mut().filter_map(Value::as_object_mut).for_each(|line| drop(line.remove("uuid")));
    lines
}

/// A session recorded at the level of the SDK's messages.
struct Recording {
    /// The lines the recording's client sent after the options, in order, as the daemon writes them, without the
    /// identifiers of its messages: its user messages, its interrupts, and its answers to permission requests, as
    /// Null Code answers.
    sent: Vec<Value>,
    /// For each adapter process in turn, for each line it was sent after the options, the lines it wrote in answer,
    /// exactly as recorded but for the identifier of the message last sent, which is [`MESSAGE_UUID`].
    processes: Vec<Vec<Vec<String>>>,
}

/// T3 Code's line for a request of the SDK's permission callback.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PermissionRequestFrame<'a> {
    tool_name: &'a str,
    #[serde(borrow)]
    input: &'a RawValue,
    #[serde(borrow)]
    options: &'a RawValue,
}

/// The message Null Code's answer carries when the user denies a request.
const DENIED: &str = "The user denied permission to use this tool.";

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum RecordedLine<'a> {
    Sent(Value),
    Written(#[serde(borrow)] &'a RawValue),
}

#[derive(Deserialize)]
struct TranscriptLine<'a> {
    #[serde(rename = "type")]
    kind: &'a str,
    #[serde(default)]
    label: &'a str,
    #[serde(borrow)]
    frame: Option<&'a RawValue>,
}

impl Recording {
    /// Reads the transcript at `path`, under the fixtures, in T3 Code's format.
    fn read(path: &str) -> Self {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/claude").join(path);
        let transcript = std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
        let mut recording = Self { sent: Vec::new(), processes: Vec::new() };
        let mut requests = 0;
        let mut message_uuid = None;
        for line in transcript.lines() {
            let line: TranscriptLine = serde_json::from_str(line).unwrap();
            let frame = line.frame.map(RawValue::get);
            match (line.kind, line.label.split(':').next().unwrap()) {
                ("expect_outbound", "query.open") => recording.processes.push(Vec::new()),
                ("expect_outbound", "prompt.offer") => {
                    let mut offer: Value = serde_json::from_str(frame.unwrap()).unwrap();
                    // An identifier T3 Code's client chose for its message, where Null Code chooses its own.
                    let uuid = offer["message"].as_object_mut().unwrap().remove("uuid");
                    message_uuid = uuid.and_then(|uuid| Some(uuid.as_str()?.to_owned()));
                    recording.sent.push(offer["message"].take());
                    recording.processes.last_mut().unwrap().push(Vec::new());
                }
                ("expect_outbound", "query.interrupt") => {
                    recording.sent.push(json!({"type": "interrupt"}));
                    recording.processes.last_mut().unwrap().push(Vec::new());
                }
                ("emit_inbound", "permission.request") => {
                    let request: PermissionRequestFrame = serde_json::from_str(frame.unwrap()).unwrap();
                    requests += 1;
                    // Written out, so that the input keeps the order of its fields.
                    let line = format!(
                        r#"{{"type":"permission_request","id":{requests},"tool_name":{},"input":{},"options":{}}}"#,
                        json!(request.tool_name),
                        request.input.get(),
                        request.options.get()
                    );
                    let turns = recording.processes.last_mut().unwrap();
                    turns.last_mut().unwrap().push(line);
                }
                ("expect_outbound", "permission.response") => {
                    let response: Value = serde_json::from_str(frame.unwrap()).unwrap();
                    let result = match response["result"]["behavior"].as_str().unwrap() {
                        "allow" => json!({"behavior": "allow", "updatedInput": response["result"]["updatedInput"]}),
                        _ => json!({"behavior": "deny", "message": DENIED}),
                    };
                    recording.sent.push(json!({"type": "permission_result", "id": requests, "result": result}));
                    recording.processes.last_mut().unwrap().push(Vec::new());
                }
                ("emit_inbound", _) => {
                    let mut frame = match &message_uuid {
                        Some(uuid) => frame.unwrap().replace(uuid.as_str(), MESSAGE_UUID),
                        None => frame.unwrap().to_owned(),
                    };
                    // Each of these turns answers the message just sent, which a result names only if the message
                    // was sent with an identifier, as T3 Code did not always send one. A Claude Code older than Null
                    // Code follows replays as the version Null Code's own recording was made with, naming the message
                    // in the line that begins the turn, as that version does.
                    let mut line: Value = serde_json::from_str(&frame).unwrap();
                    if line["type"] == "result" && line.get("user_message_uuid").is_none() {
                        frame = named(line.take()).to_string();
                    } else if line["type"] == "system"
                        && line["subtype"] == "init"
                        && !followed(line["claude_code_version"].as_str().unwrap())
                    {
                        line["claude_code_version"] = json!(CLAUDE_CODE);
                        line["user_message_uuids"] = json!([MESSAGE_UUID]);
                        frame = line.to_string();
                    }
                    let turns = recording.processes.last_mut().unwrap();
                    turns.last_mut().unwrap().push(frame);
                }
                _ => {}
            }
        }
        recording
    }

    /// Reads the session at `path`, under the fixtures, as Null Code records one: each line is either `sent`, a line
    /// the daemon sent its one adapter after the options, or `written`, a line the adapter wrote, in the order they
    /// passed.
    fn read_recorded(path: &str) -> Self {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/claude").join(path);
        let recorded = std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
        let mut recording = Self { sent: Vec::new(), processes: vec![Vec::new()] };
        let mut message_uuid = None;
        for line in recorded.lines() {
            match serde_json::from_str(line).unwrap() {
                RecordedLine::Sent(mut sent) => {
                    if let Some(uuid) = sent.as_object_mut().unwrap().remove("uuid") {
                        message_uuid = Some(uuid.as_str().unwrap().to_owned());
                    }
                    recording.sent.push(sent);
                    recording.processes[0].push(Vec::new());
                }
                RecordedLine::Written(line) => {
                    let line = match &message_uuid {
                        Some(uuid) => line.get().replace(uuid.as_str(), MESSAGE_UUID),
                        None => line.get().to_owned(),
                    };
                    let turns = &mut recording.processes[0];
                    turns.last_mut().expect("the adapter wrote before it was sent a message").push(line);
                }
            }
        }
        recording
    }

    /// The mode the recording is replayed in: Full access where Claude Code said as it began that it bypassed
    /// permissions, and otherwise Supervised, which asks Claude Code for no mode it could refuse.
    fn mode(&self) -> RuntimeMode {
        let mut lines =
            self.processes.iter().flatten().flatten().map(|line| serde_json::from_str::<Value>(line).unwrap());
        match lines.find(|line| line["subtype"] == "init") {
            Some(init) if init["permissionMode"] == "bypassPermissions" => RuntimeMode::FullAccess,
            _ => RuntimeMode::ApprovalRequired,
        }
    }

    fn prompts(&self) -> Vec<String> {
        self.sent.iter().filter_map(|line| Some(line["message"]["content"].as_str()?.to_owned())).collect()
    }

    /// Replays the recording through the daemon, checking that it sent the recording's user messages, and returns
    /// the thread, its events, and what each adapter it started was given, options first.
    async fn replay(self) -> (Thread, Vec<ThreadEvent>, Vec<Vec<Value>>) {
        let path = SocketPath::new();
        let (prompts, mode) = (self.prompts(), self.mode());
        let given = Arc::new(Mutex::new(Vec::new()));
        start_daemon(&path, scripted(self.processes, given.clone()));

        let (thread, events) = converse_in(&path.0, mode, &prompts).await;

        let given = given.lock().unwrap().clone();
        let sent: Vec<Value> = given.iter().flat_map(|launch: &Vec<Value>| without_ids(&launch[1..])).collect();
        assert_eq!(sent, self.sent, "the daemon's user messages differ from the recording's");
        (thread, events, given)
    }
}

/// A Claude whose adapters each play the next of `processes`, as [`play`] plays one, noting in `given` what each
/// was given.
fn scripted(processes: Vec<Vec<Vec<String>>>, given: Arc<Mutex<Vec<Vec<Value>>>>) -> Claude {
    let processes = Mutex::new(VecDeque::from(processes));
    let launch = move || {
        let Some(turns) = processes.lock().unwrap().pop_front() else {
            return Err(io::Error::other("the script has no more adapter processes"));
        };
        let (daemon_input, input) = tokio::io::duplex(1 << 16);
        let (output, daemon_output) = tokio::io::duplex(1 << 16);
        tokio::spawn(play(turns, input, output, given.clone()));
        Ok(Adapter::from_pipes(daemon_input, daemon_output, "Claude's adapter"))
    };
    Claude::new(launch, Some(PROGRAM.to_owned()))
}

/// Plays one recorded adapter process: it reads the options, then answers each message with the next turn's
/// lines, echoing the identifier of the message last sent where they hold [`MESSAGE_UUID`], and of the one before it,
/// to this process or to the one `given` noted before it, where they hold [`EARLIER_UUID`]. Its input closes before
/// the last turn's lines, as a process that has exited stops reading, so that a daemon that writes to it again sees
/// it gone. A process the daemon lets go of before its last turn is noted once it is let go.
async fn play(
    turns: Vec<Vec<String>>,
    input: DuplexStream,
    mut output: DuplexStream,
    given: Arc<Mutex<Vec<Vec<Value>>>>,
) {
    let (last, earlier) = turns.split_last().expect("a recorded process answers at least one message");
    let mut lines = BufReader::new(input).lines();
    let mut launch = vec![next(&mut lines).await];
    let sent_before =
        given.lock().unwrap().iter().flatten().filter_map(|line| line["uuid"].as_str()).next_back().map(str::to_owned);
    let (mut uuid, mut before) = (sent_before.unwrap_or_default(), String::new());
    let mut read = async |lines: &mut Lines<_>, launch: &mut Vec<Value>| {
        let line: Value = serde_json::from_str(&lines.next_line().await.unwrap()?).unwrap();
        if let Some(sent) = line["uuid"].as_str() {
            before = std::mem::replace(&mut uuid, sent.to_owned());
        }
        launch.push(line);
        Some((uuid.clone(), before.clone()))
    };
    let named = |turn: &[String], before: &str| -> Vec<String> {
        turn.iter().map(|line| line.replace(EARLIER_UUID, before)).collect()
    };
    for turn in earlier {
        let Some((uuid, before)) = read(&mut lines, &mut launch).await else {
            given.lock().unwrap().push(launch);
            return;
        };
        write(&mut output, &named(turn, &before), &uuid).await;
    }
    let read = read(&mut lines, &mut launch).await;
    drop(lines);
    given.lock().unwrap().push(launch);
    let Some((uuid, before)) = read else { return };
    write(&mut output, &named(last, &before), &uuid).await;
}

async fn next(lines: &mut Lines<BufReader<DuplexStream>>) -> Value {
    serde_json::from_str(&lines.next_line().await.unwrap().expect("the daemon sent a line")).unwrap()
}

/// Writes `lines`, with `uuid` for [`MESSAGE_UUID`].
async fn write(output: &mut DuplexStream, lines: &[String], uuid: &str) {
    for line in lines {
        output.write_all(format!("{}\n", line.replace(MESSAGE_UUID, uuid)).as_bytes()).await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_turn_replays_as_the_users_message_and_claudes_reply() {
    let (thread, _, given) = Recording::read("t3code/simple/claude_transcript.ndjson").replay().await;

    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "Respond with the following text: fixture simple ok", false),
            (AssistantText, "fixture simple ok", false),
        ]
    );
    assert_eq!(given.len(), 1);
    assert_eq!(given[0][0], options(None));
}

#[tokio::test(flavor = "multi_thread")]
async fn recorded_turns_replay_in_one_session_of_one_adapter() {
    let (thread, _, given) = Recording::read("t3code/multi_turn/claude_transcript.ndjson").replay().await;

    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "Respond with exactly: first fixture turn complete", false),
            (AssistantText, "first fixture turn complete", false),
            (UserMessage, "Respond with exactly: second fixture turn complete", false),
            (AssistantText, "second fixture turn complete", false),
        ]
    );
    assert_eq!(given.len(), 1, "the adapter was started again");
}

/// The recording's first adapter process exits after the first turn, and the next resumes the session.
#[tokio::test(flavor = "multi_thread")]
async fn a_turn_after_the_adapter_exited_starts_another_that_resumes_the_session() {
    let (thread, _, given) = Recording::read("t3code/multi_turn_restart/claude_transcript.ndjson").replay().await;

    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "Respond with exactly: first fixture turn complete", false),
            (AssistantText, "first fixture turn complete", false),
            (UserMessage, "Respond with exactly: second fixture turn complete", false),
            (AssistantText, "second fixture turn complete", false),
        ]
    );
    let started: Vec<&Value> = given.iter().map(|launch| &launch[0]).collect();
    assert_eq!(started, [&options(None), &options(Some("a9b9a331-6bf3-4753-93dd-b14ff7130f3f"))]);
}

#[tokio::test(flavor = "multi_thread")]
async fn recorded_tool_calls_show_what_ran_and_complete_with_their_results() {
    let (thread, _, _) = Recording::read("t3code/tool_call_read_only/claude_transcript.ndjson").replay().await;

    assert_eq!(
        conversation(&thread),
        [
            (
                UserMessage,
                "Read /tmp/claude-replay-tool_call_read_only/package.json and \
                 /tmp/claude-replay-tool_call_read_only/tsconfig.json, then answer exactly: read only tool fixture \
                 complete",
                false
            ),
            (Thinking, "Let me read both files simultaneously.", false),
            (AssistantText, "I'll read both files simultaneously!", false),
            (ToolCall, "Read /tmp/claude-replay-tool_call_read_only/package.json", false),
            (ToolCall, "Read /tmp/claude-replay-tool_call_read_only/tsconfig.json", false),
            (AssistantText, "read only tool fixture complete", false),
        ]
    );
    let returned: Vec<_> = thread.items[3..5].iter().map(|item| &item.attachments[..]).collect();
    let [[Attachment::Inline { text: package, .. }], [Attachment::Inline { text: tsconfig, .. }]] = returned[..] else {
        panic!("each call does not hold what it returned: {returned:#?}");
    };
    assert!(package.contains("claude-read-only-fixture") && tsconfig.contains("compilerOptions"));
}

/// With partial messages on, text streams in pieces, and the whole copies the SDK sends after add nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_streamed_turn_replays_as_pieces_shown_once() {
    let (thread, events, _) =
        Recording::read("t3code/command_output_streaming/claude_transcript.ndjson").replay().await;

    assert_eq!(
        conversation(&thread)[1..],
        [
            (
                Thinking,
                "The user wants me to run a specific shell command in the foreground and wait for it to finish, then \
                 respond with a specific message.",
                false
            ),
            (AssistantText, "Running the specified command now.", false),
            (
                ToolCall,
                "Bash for i in 1 2 3 4; do printf '\\033[32mstream line %s\\033[0m\\n' $i; sleep 1; done; printf \
                 'progress 50%%\\rprogress 100%%\\n'",
                false
            ),
            (AssistantText, "command output fixture complete", false),
        ]
    );
    let reply = thread.items[2].id;
    let pieces =
        events.iter().filter(|event| matches!(event, ThreadEvent::TextAppended { item, .. } if *item == reply));
    assert_eq!(pieces.count(), 2, "the reply did not stream in its recorded pieces");
}

/// Claude reports a failed turn, here a lost login, as a result; the session goes on in the same adapter.
#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_turn_that_claude_failed_says_why_and_the_next_turn_answers() {
    let (thread, _, given) = Recording::read("t3code/claude_result_is_error/claude_transcript.ndjson").replay().await;

    let lost = "Failed to authenticate. API Error: 401 Invalid authentication credentials";
    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "Say hello before the credentials expire.", false),
            (AssistantText, lost, false),
            (Failure, lost, false),
            (UserMessage, "Try again now that auth is back.", false),
            (AssistantText, "claude result is_error fixture recovered", false),
        ]
    );
    assert_eq!(given.len(), 1, "the adapter was started again");
}

/// The user message a client sent as `text`, as the daemon writes it to an adapter.
fn user(text: &str) -> Value {
    json!({"type": "user", "message": {"role": "user", "content": text}, "parent_tool_use_id": null})
}

/// Claude was interrupted mid tool call, and its process ended without a word more of the turn. The turn ends as
/// interrupted, with the call it cut off failed, and the next message goes to a new adapter that resumes the session.
#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_interrupt_mid_tool_call_ends_the_turn_and_the_next_message_resumes_the_session() {
    let mut recording = Recording::read("t3code/turn_interrupt_mid_tool/claude_transcript.ndjson");
    let prompt = recording.prompts().remove(0);
    let expected = recording.sent.clone();
    recording.processes.push(vec![reply("After")]);
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(recording.processes, given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;

    client.send(ClientMessage::Send { thread: thread.id, text: prompt.clone(), send_id: SendId::new().unwrap() }).await;
    client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.kind == ToolCall)).await;
    client.send(ClientMessage::Interrupt { thread: thread.id, turn: ItemId(0) }).await;
    client.settle(&mut thread).await;
    client.exchange(&mut thread, "Next").await;

    let conversation = conversation(&thread);
    let kinds: Vec<_> = conversation.iter().map(|(kind, _, failed)| (*kind, *failed)).collect();
    assert_eq!(
        kinds,
        [
            (UserMessage, false),
            (Thinking, false),
            (ToolCall, true),
            (Interruption, false),
            (UserMessage, false),
            (AssistantText, false)
        ],
        "{conversation:#?}"
    );
    assert_eq!(conversation[3].1, "You interrupted this turn.");
    let launches = given.lock().unwrap().clone();
    assert_eq!(without_ids(&launches[0][1..]), expected, "the daemon's lines differ from the recording's");
    assert_eq!(without_ids(&launches[1]), [options(Some("7d29f78b-4ff3-4147-b35f-4d0f89c5d7f5")), user("Next")]);
}

/// Replays a recording of one turn in which Claude asked permission once, answering the request as `answer`, and
/// returns the thread, after checking the daemon sent the recording's lines.
/// The thread is returned with its request as a client first saw it.
async fn replay_answering(path: &str, answer: Answer) -> (Thread, Item) {
    let recording = Recording::read(path);
    let (prompt, expected) = (recording.prompts().remove(0), recording.sent.clone());
    let selection = Selection { mode: recording.mode(), ..Selection::default() };
    let given = Arc::new(Mutex::new(Vec::new()));
    let socket = SocketPath::new();
    start_daemon(&socket, scripted(recording.processes, given.clone()));
    let (mut client, mut thread) = Client::with_thread(&socket.0, "claude", &temp_folder()).await;
    client.send(ClientMessage::Select { thread: thread.id, selection }).await;

    client.send(ClientMessage::Send { thread: thread.id, text: prompt, send_id: SendId::new().unwrap() }).await;
    let asked = |thread: &Thread| thread.items.iter().any(|item| item.kind == PermissionRequest);
    client.follow_until(&mut thread, asked).await;
    let asked = thread.items.iter().find(|item| item.kind == PermissionRequest).unwrap().clone();
    client.send(ClientMessage::Answer { thread: thread.id, item: asked.id, answer }).await;
    client.settle(&mut thread).await;

    let launches = given.lock().unwrap().clone();
    assert_eq!(without_ids(&launches[0][1..]), expected, "the daemon's lines differ from the recording's");
    (thread, asked)
}

/// The request shows what Claude asked to do, with its whole input from the moment it asks, and holds the answer;
/// allowed, the call runs.
#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_request_the_user_allows_lets_the_call_run() {
    let (thread, asked) =
        replay_answering("t3code/tool_call_read_only_on_request/claude_transcript.ndjson", Answer::Allow).await;

    let command = "Bash printf 'codex app-server approval fixture' > .codex-probe-write-action.txt";
    let conversation = conversation(&thread);
    let kinds: Vec<_> = conversation.iter().map(|(kind, _, failed)| (*kind, *failed)).collect();
    assert_eq!(
        kinds,
        [
            (UserMessage, false),
            (Thinking, false),
            (ToolCall, false),
            (PermissionRequest, false),
            (AssistantText, false)
        ]
    );
    assert_eq!((conversation[2].1, conversation[3].1), (command, command));
    let request = &thread.items[3];
    let call = Some(thread.items[2].id);
    assert_eq!(request.request, Some(Request { call, deliberate: false, answer: Some(Answer::Allow) }));
    let [Attachment::Inline { text, .. }] = &request.attachments[..] else { panic!("{request:#?}") };
    assert_eq!(
        text,
        "command: printf 'codex app-server approval fixture' > .codex-probe-write-action.txt\ndescription: Write \
         exact text to .codex-probe-write-action.txt"
    );
    assert_eq!(asked.attachments, request.attachments, "the request was asked without its input");
}

/// Denied, the call fails, and Claude carries on in the same turn.
#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_request_the_user_denies_fails_the_call_and_claude_carries_on() {
    let (thread, _) = replay_answering("t3code/tool_call_denied_write/claude_transcript.ndjson", Answer::Deny).await;

    let write = "Write /tmp/claude-replay-tool_call_denied_write/.claude-denied-write.txt";
    assert_eq!(
        conversation(&thread)[1..],
        [(ToolCall, write, true), (PermissionRequest, write, false), (AssistantText, "write permission denied", false)]
    );
    let call = Some(thread.items[1].id);
    assert_eq!(thread.items[2].request, Some(Request { call, deliberate: false, answer: Some(Answer::Deny) }));
}

/// The lines of a turn in session `s` that answers the message last sent and has streamed "Partial" so far.
fn partial() -> Vec<String> {
    let event = |event: Value| json!({"type": "stream_event", "parent_tool_use_id": null, "event": event});
    [
        begins(),
        event(json!({"type": "message_start", "message": {"id": "m"}})),
        event(json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}})),
        event(json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "Partial"}})),
    ]
    .map(|line| line.to_string())
    .to_vec()
}

/// Claude ends a turn it was interrupted in as one that failed, and the session goes on in the same adapter.
#[tokio::test(flavor = "multi_thread")]
async fn a_turn_claude_ends_once_interrupted_keeps_its_adapter_for_the_next_message() {
    let stopped = named(json!({
        "type": "result", "subtype": "error_during_execution", "is_error": true,
        "errors": ["Request was aborted."], "session_id": "s"
    }));
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(vec![vec![partial(), vec![stopped.to_string()], reply("Two")]], given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;

    client
        .send(ClientMessage::Send { thread: thread.id, text: "First".to_owned(), send_id: SendId::new().unwrap() })
        .await;
    client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.text == "Partial")).await;
    client.send(ClientMessage::Interrupt { thread: thread.id, turn: ItemId(0) }).await;
    client.settle(&mut thread).await;
    client.exchange(&mut thread, "Second").await;

    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "First", false),
            (AssistantText, "Partial", true),
            (Interruption, "You interrupted this turn.", false),
            (UserMessage, "Second", false),
            (AssistantText, "Two", false),
        ]
    );
    let launches: Vec<_> = given.lock().unwrap().iter().map(|launch| without_ids(launch)).collect();
    assert_eq!(launches, [vec![options(None), user("First"), json!({"type": "interrupt"}), user("Second")]]);
}

/// An adapter that has stopped answering is ended once Claude has had its time to stop, and the next message goes
/// once, to a new adapter that resumes the session.
#[tokio::test(flavor = "multi_thread")]
async fn an_adapter_that_does_not_stop_when_interrupted_is_ended_and_the_next_message_resumes_the_session() {
    let path = SocketPath::new();
    let launches: PathBuf = path.0.with_file_name("launches");
    start_daemon(&path, stand_in(&launches, "hangs"));
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;

    client
        .send(ClientMessage::Send { thread: thread.id, text: "First".to_owned(), send_id: SendId::new().unwrap() })
        .await;
    client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.text == "Partial")).await;
    client.send(ClientMessage::Interrupt { thread: thread.id, turn: ItemId(0) }).await;
    client.settle(&mut thread).await;
    client.exchange(&mut thread, "Second").await;

    let why = "You interrupted this turn. The agent had not stopped 5 seconds after being asked, so the daemon ended \
               the turn without it, and is stopping the agent.";
    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "First", false),
            (AssistantText, "Partial", true),
            (Interruption, why, false),
            (UserMessage, "Second", false),
            (AssistantText, "Partial reply", false),
        ]
    );
    let sent = std::fs::read_to_string(sent_beside(&launches)).unwrap();
    let sent: Vec<Value> = sent.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    assert_eq!(without_ids(&sent), [user("First"), user("Second")], "not each message was sent once");
    let options_given = std::fs::read_to_string(&launches).unwrap();
    let options_given: Vec<Value> = options_given.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    assert_eq!(options_given, [spawned(options(None)), spawned(options(Some("session-1")))]);
}

/// The group of a [`STAND_IN`] process that records its options in `launches`, and the process it started to
/// outlive it, which go with the test however it ends.
fn started_by(launches: &Path) -> Started {
    let file = format!("{}.child", launches.display());
    let ids = std::fs::read_to_string(file).unwrap();
    let [group, child] = ids.split_whitespace().map(|id| id.parse().unwrap()).collect::<Vec<_>>()[..] else {
        panic!("not two ids: {ids:?}");
    };
    Started { group, child }
}

/// The group of a [`STAND_IN`] process and the process it started, which are killed with whatever is still in the
/// process's group once the test is over, so that a test that fails leaves nothing behind.
struct Started {
    group: libc::pid_t,
    child: libc::pid_t,
}

impl Drop for Started {
    fn drop(&mut self) {
        // SAFETY: getpgid and kill take integers and touch no memory.
        unsafe {
            let group = libc::getpgid(self.child);
            // Only a process still in a group the test made is one of the test's, whatever has reused an id since.
            if group == self.group || group == self.child {
                libc::kill(-group, libc::SIGKILL);
            }
        }
    }
}

/// Whether the process group `group` has no process left in it within ten seconds. The daemon reaps an adapter
/// once its group is empty, and only then is the group gone.
async fn emptied(group: libc::pid_t) -> bool {
    for _ in 0..100 {
        // SAFETY: a signal of 0 is never sent; kill only checks that the group has a process in it.
        if unsafe { libc::kill(-group, 0) } != 0 {
            return true;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    false
}

/// Whether the process `pid` has gone within a few seconds. A process killed is gone once its parent, here
/// whichever process adopted it, has reaped it.
async fn gone(pid: libc::pid_t) -> bool {
    for _ in 0..50 {
        // SAFETY: a signal of 0 is never sent; kill only checks that the process exists.
        if unsafe { libc::kill(pid, 0) } != 0 {
            return true;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    false
}

/// The daemon says it ended an agent that did not stop, so nothing the adapter started may go on, such as a tool
/// still writing to the user's files.
#[tokio::test(flavor = "multi_thread")]
async fn an_adapter_ended_for_not_stopping_ends_with_the_processes_it_started() {
    let path = SocketPath::new();
    let launches: PathBuf = path.0.with_file_name("launches");
    start_daemon(&path, stand_in(&launches, "strands"));
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;
    client
        .send(ClientMessage::Send { thread: thread.id, text: "First".to_owned(), send_id: SendId::new().unwrap() })
        .await;
    client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.text == "Partial")).await;
    let started = started_by(&launches);
    let (group, child) = (started.group, started.child);

    client.send(ClientMessage::Interrupt { thread: thread.id, turn: ItemId(0) }).await;
    client.settle(&mut thread).await;

    assert!(gone(child).await, "the process the adapter started outlived it");
    assert!(emptied(group).await, "the adapter's group was left with a process in it");
}

/// Claude runs a command in a process group of its own, which ending the adapter's group cannot reach, and stops it
/// when it is asked to end. So an adapter is asked first, and given time to.
#[tokio::test(flavor = "multi_thread")]
async fn an_adapter_ended_for_not_stopping_is_asked_first_so_claude_can_end_what_it_runs_apart() {
    let path = SocketPath::new();
    let launches: PathBuf = path.0.with_file_name("launches");
    start_daemon(&path, stand_in(&launches, "shields"));
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;
    client
        .send(ClientMessage::Send { thread: thread.id, text: "First".to_owned(), send_id: SendId::new().unwrap() })
        .await;
    client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.text == "Partial")).await;
    let started = started_by(&launches);
    let (group, apart) = (started.group, started.child);

    client.send(ClientMessage::Interrupt { thread: thread.id, turn: ItemId(0) }).await;
    client.settle(&mut thread).await;

    assert!(gone(apart).await, "the command run in a group of its own outlived the adapter");
    assert!(emptied(group).await, "the adapter's group was left with a process in it");
}

/// An adapter that will not end when asked is made to, with everything in its group.
#[tokio::test(flavor = "multi_thread")]
async fn an_adapter_that_will_not_end_when_asked_is_made_to() {
    let path = SocketPath::new();
    let launches: PathBuf = path.0.with_file_name("launches");
    start_daemon(&path, stand_in(&launches, "ignores"));
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;
    client
        .send(ClientMessage::Send { thread: thread.id, text: "First".to_owned(), send_id: SendId::new().unwrap() })
        .await;
    client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.text == "Partial")).await;
    let started = started_by(&launches);
    let (group, child) = (started.group, started.child);

    client.send(ClientMessage::Interrupt { thread: thread.id, turn: ItemId(0) }).await;
    client.settle(&mut thread).await;

    assert!(gone(child).await, "the process the adapter started outlived it");
    assert!(emptied(group).await, "the adapter's group was left with a process in it");
}

/// The processes in the process group `group` that are still running, which a process that has exited and waits to
/// be reaped is not, as `ps` lists them.
fn running_in(group: libc::pid_t) -> Vec<String> {
    let listed = std::process::Command::new("ps").args(["-A", "-o", "pid=,pgid=,stat="]).output().unwrap();
    let listed = String::from_utf8(listed.stdout).unwrap();
    listed
        .lines()
        .filter(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            fields.get(1) == Some(&group.to_string().as_str())
                && !fields.get(2).is_some_and(|stat| stat.starts_with('Z'))
        })
        .map(str::to_owned)
        .collect()
}

/// A conversation deleted leaves nothing of it running: its adapter, which here will not end when asked, and what the
/// adapter started end.
#[tokio::test(flavor = "multi_thread")]
async fn a_thread_deleted_as_its_adapter_runs_ends_the_adapter_and_what_it_started() {
    let path = SocketPath::new();
    let launches: PathBuf = path.0.with_file_name("launches");
    start_daemon(&path, stand_in(&launches, "ignores"));
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;
    client
        .send(ClientMessage::Send { thread: thread.id, text: "First".to_owned(), send_id: SendId::new().unwrap() })
        .await;
    client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.text == "Partial")).await;
    let started = started_by(&launches);

    client.send(ClientMessage::Delete { thread: thread.id, remove_worktree: false }).await;
    loop {
        match client.message().await {
            Some(DaemonMessage::Deleted { .. }) => break,
            Some(DaemonMessage::Refused { reason }) => panic!("the deletion was refused: {reason}"),
            None => panic!("the daemon closed the connection"),
            Some(_) => {}
        }
    }

    assert!(emptied(started.group).await, "these of its adapter's group ran on: {:?}", running_in(started.group));
}

/// An adapter that stops by itself is gone, and so is whatever it left running.
#[tokio::test(flavor = "multi_thread")]
async fn an_adapter_that_stops_mid_turn_takes_the_processes_it_started_with_it() {
    let path = SocketPath::new();
    let launches: PathBuf = path.0.with_file_name("launches");
    start_daemon(&path, stand_in(&launches, "abandons"));

    let (thread, _) = converse(&path.0, &["First".to_owned()]).await;

    assert_eq!(conversation(&thread)[2].0, Failure);
    let started = started_by(&launches);
    let (group, child) = (started.group, started.child);
    assert!(gone(child).await, "the process the adapter started outlived it");
    assert!(emptied(group).await, "the adapter's group was left with a process in it");
    // Until the adapter is reaped no other group can take its group's id, so the signal cannot reach a stranger.
    let asked = std::fs::read_to_string(format!("{}.asked", launches.display())).unwrap();
    assert_eq!(asked.trim(), "unreaped", "the group was signalled after the adapter was reaped");
}

/// An adapter that exits is done, even if a process it started holds its output open, so the turn ends, and the
/// process with it.
#[tokio::test(flavor = "multi_thread")]
async fn an_adapter_that_exits_while_what_it_started_holds_its_output_fails_the_turn_and_ends_that_too() {
    let path = SocketPath::new();
    let launches: PathBuf = path.0.with_file_name("launches");
    start_daemon(&path, stand_in(&launches, "holds"));

    let conversed = tokio::time::timeout(Duration::from_secs(20), converse(&path.0, &["First".to_owned()])).await;

    let (thread, _) = conversed.expect("the turn never ended");
    assert_eq!(conversation(&thread)[2].0, Failure);
    let started = started_by(&launches);
    let (group, child) = (started.group, started.child);
    assert!(gone(child).await, "the process the adapter started outlived it");
    assert!(emptied(group).await, "the adapter's group was left with a process in it");
}

/// A daemon that stops ends its adapters, asking first, as it does any adapter, and what they started with them.
#[test]
fn a_daemon_that_stops_ends_its_adapters_and_the_processes_they_started() {
    let path = SocketPath::new();
    let launches = path.0.with_file_name("launches");
    let claude = stand_in(&launches, "shields");
    let running = Run::start(
        &path,
        Agents::new().register("claude", {
            let claude = claude.clone();
            move |folder, kept| Box::new(claude.agent(folder, kept))
        }),
    );
    running.block_on(async {
        let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;
        client
            .send(ClientMessage::Send { thread: thread.id, text: "First".to_owned(), send_id: SendId::new().unwrap() })
            .await;
        client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.text == "Partial")).await;
    });
    let started = started_by(&launches);
    let (group, apart) = (started.group, started.child);

    running.stop_after(claude.stop());

    let checking = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
    assert!(checking.block_on(gone(apart)), "the command run in a group of its own outlived the daemon");
    assert!(checking.block_on(emptied(group)), "the adapter's group was left with a process in it");
}

/// An adapter that exits between turns is done, and so is what it left running, without waiting for the next turn.
#[tokio::test(flavor = "multi_thread")]
async fn an_adapter_that_exits_between_turns_takes_the_processes_it_started_with_it() {
    let path = SocketPath::new();
    let launches: PathBuf = path.0.with_file_name("launches");
    start_daemon(&path, stand_in(&launches, "leaves"));

    let (thread, _) = converse(&path.0, &["First".to_owned()]).await;

    assert_eq!(conversation(&thread)[1..], [(AssistantText, "Partial reply", false)]);
    let started = started_by(&launches);
    assert!(gone(started.child).await, "the process the adapter started outlived it");
}

/// Sends the first message to a thread on Claude, and waits until its adapter has replied in part.
async fn partly_replied(path: &Path) -> (Client, Thread) {
    let (mut client, mut thread) = Client::with_thread(path, "claude", &temp_folder()).await;
    client
        .send(ClientMessage::Send { thread: thread.id, text: "First".to_owned(), send_id: SendId::new().unwrap() })
        .await;
    client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.text == "Partial")).await;
    (client, thread)
}

/// An adapter stopped, as by a debugger or a terminal's suspend, has not exited: it is left to be continued, and
/// the turn it is in goes on when it is.
#[tokio::test(flavor = "multi_thread")]
async fn an_adapter_that_is_stopped_is_not_taken_for_one_that_has_exited() {
    let path = SocketPath::new();
    let launches: PathBuf = path.0.with_file_name("launches");
    start_daemon(&path, stand_in(&launches, "pauses"));
    let (mut client, mut thread) = partly_replied(&path.0).await;
    let started = started_by(&launches);

    // SAFETY: kill takes integers and touches no memory, and the stand-in is the test's own.
    unsafe { libc::kill(started.group, libc::SIGSTOP) };
    let stopped = tokio::time::timeout(Duration::from_secs(1), client.message()).await;
    std::fs::write(format!("{}.go", launches.display()), "").unwrap();
    // SAFETY: as above.
    unsafe { libc::kill(started.group, libc::SIGCONT) };
    client.settle(&mut thread).await;

    assert!(stopped.is_err(), "the daemon acted on a stopped adapter: {stopped:?}");
    assert_eq!(conversation(&thread)[1..], [(AssistantText, "Partial reply", false)]);
}

/// A thread's session has one adapter at a time: one that is ending is gone, with everything in its group, before
/// the next starts and resumes the session.
#[tokio::test(flavor = "multi_thread")]
async fn a_threads_next_adapter_starts_only_once_the_last_ones_group_is_gone() {
    let path = SocketPath::new();
    let launches: PathBuf = path.0.with_file_name("launches");
    start_daemon(&path, stand_in(&launches, "ignores"));
    let (mut client, mut thread) = partly_replied(&path.0).await;
    let _started = started_by(&launches);

    client.send(ClientMessage::Interrupt { thread: thread.id, turn: ItemId(0) }).await;
    client.settle(&mut thread).await;
    client.exchange(&mut thread, "Second").await;

    let before = std::fs::read_to_string(format!("{}.before", launches.display())).unwrap();
    assert_eq!(before.trim(), "gone", "the next adapter started while the last one's group was left");
    assert_eq!(conversation(&thread)[3..], [(UserMessage, "Second", false), (AssistantText, "Partial reply", false)]);
}

/// A daemon that is stopping keeps its state until its adapters are gone, so that a daemon started in its place
/// cannot start another adapter for a session while the last is still ending.
#[test]
fn a_daemon_that_is_stopping_keeps_its_state_until_its_adapters_are_gone() {
    let path = SocketPath::new();
    let launches = path.0.with_file_name("launches");
    let claude = stand_in(&launches, "ignores");
    let running = Run::start(
        &path,
        Agents::new().register("claude", {
            let claude = claude.clone();
            move |folder, kept| Box::new(claude.agent(folder, kept))
        }),
    );
    running.block_on(partly_replied(&path.0));
    let started = started_by(&launches);

    let (state, group) = (path.state(), started.group);
    let while_ending = running.stop_after(async move {
        let opened = nullcoded::Store::open(&state).map(drop);
        claude.stop().await;
        (opened, emptied(group).await)
    });

    let (opened, emptied) = while_ending;
    assert_eq!(opened.err().map(|error| error.kind()), Some(io::ErrorKind::WouldBlock), "the state was given up");
    assert!(emptied, "the adapter's group was left with a process in it");
    assert!(nullcoded::Store::open(&path.state()).is_ok(), "the daemon kept its state once it had stopped");
}

/// Once Claude is stopping, no adapter starts, so none outlives the daemon.
#[tokio::test(flavor = "multi_thread")]
async fn once_claude_is_stopping_no_adapter_starts() {
    let path = SocketPath::new();
    let launches: PathBuf = path.0.with_file_name("launches");
    let claude = stand_in(&launches, "lasts");
    start_daemon(&path, claude.clone());

    claude.stop().await;
    let (thread, _) = converse(&path.0, &["First".to_owned()]).await;

    assert!(!launches.exists(), "an adapter started after Claude stopped");
    assert_eq!(conversation(&thread)[1].0, Failure);
}

/// An adapter is asked to end once, however many reasons it is ended for, so that it is given the whole of its time
/// to end what it runs, and nothing cuts that short.
#[tokio::test(flavor = "multi_thread")]
async fn an_adapter_being_ended_is_asked_to_end_once_even_as_claude_stops() {
    let path = SocketPath::new();
    let launches: PathBuf = path.0.with_file_name("launches");
    let claude = stand_in(&launches, "lingers");
    start_daemon(&path, claude.clone());
    let (_client, _thread) = partly_replied(&path.0).await;
    let started = started_by(&launches);
    let asked = PathBuf::from(format!("{}.asked", launches.display()));
    while !asked.exists() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    claude.stop().await;

    assert!(gone(started.child).await, "the process the adapter started outlived it");
    assert_eq!(std::fs::read_to_string(&asked).unwrap(), "asked\n", "it was asked to end more than once");
}

/// An adapter ending may write as it does, and its output is still read while it ends, so that what it writes can
/// never stop it ending what it runs; only once it is gone are its pipes closed.
#[tokio::test(flavor = "multi_thread")]
async fn an_adapter_ended_for_not_stopping_is_read_until_it_is_gone() {
    let path = SocketPath::new();
    let launches: PathBuf = path.0.with_file_name("launches");
    start_daemon(&path, stand_in(&launches, "chatters"));
    let (mut client, mut thread) = partly_replied(&path.0).await;
    let started = started_by(&launches);

    client.send(ClientMessage::Interrupt { thread: thread.id, turn: ItemId(0) }).await;
    client.settle(&mut thread).await;

    assert!(gone(started.child).await, "the command run in a group of its own outlived the adapter");
    assert!(emptied(started.group).await, "the adapter's group was left with a process in it");
}

/// A file read twice in one turn is one file on disk, however many calls returned it.
#[tokio::test(flavor = "multi_thread")]
async fn a_long_tool_result_is_kept_once_in_a_content_file_that_each_call_returning_it_refers_to() {
    let long = "a line of a file longer than the conversation keeps whole\n".repeat(200);
    let read = |id: &str| json!({"type": "tool_use", "id": id, "name": "Read", "input": {"file_path": "/long.txt"}});
    let result = |id: &str| json!({"type": "tool_result", "tool_use_id": id, "content": long});
    let turn = [
        begins(),
        json!({"type": "assistant", "parent_tool_use_id": null, "message": {"id": "m", "content": [read("a"), read("b")]}}),
        json!({"type": "user", "parent_tool_use_id": null, "message": {"content": [result("a"), result("b")]}}),
        json!({"type": "result", "subtype": "success", "is_error": false, "result": ""}),
    ];
    let path = SocketPath::new();
    start_daemon(&path, scripted(vec![vec![turn.map(|line| line.to_string()).to_vec()]], Arc::default()));

    let (thread, _) = converse(&path.0, &["Read it twice".to_owned()]).await;

    let calls: Vec<_> = thread.items.iter().filter(|item| item.kind == ToolCall).collect();
    let [first, second] = &calls[..] else { panic!("not two tool calls: {thread:#?}") };
    let [Attachment::Stored { media_type, sha256, size, preview: Some(preview) }] = &first.attachments[..] else {
        panic!("the result was not kept in a file: {first:#?}");
    };
    assert_eq!((media_type.as_str(), *size), ("text/plain", long.len() as u64));
    assert!(long.starts_with(preview.as_str()) && !preview.is_empty());
    assert_eq!(second.attachments, first.attachments, "the second call does not refer to the same file");
    let files: Vec<_> =
        std::fs::read_dir(path.state().join("content")).unwrap().map(|entry| entry.unwrap().path()).collect();
    assert_eq!(files, [path.state().join("content").join(sha256.to_string())]);
    assert_eq!(std::fs::read_to_string(&files[0]).unwrap(), long);
}

/// A shell script that stands in for the adapter. It writes each set of options it is given to the file named by
/// its first argument and each message to the file named by its third, and answers each message with a session's
/// first reply, naming the message as Claude does. Its first launch stops as its second argument says: `dies` exits partway through the reply;
/// `complains` does too, having first written more to its stderr than the daemon keeps; `exits` exits once it has
/// replied, having already stopped reading; `swallows` takes its second message and exits without a word;
/// `hangs` stops partway through the reply and then neither reads nor writes again; `outdated` answers as a Claude Code
/// too old to name the message would, and `unversioned` as one that gives no version, and each then waits for the
/// next message. The rest start a process that
/// would outlive them, and write their own id, which is their group's, and that process's to the file named by the
/// first argument with `.child` after it, then stop partway through the reply: `strands` hangs and `abandons` exits,
/// its process writing to the file named with `.asked` whether the stand-in was still unreaped when the process was
/// asked to end; `lingers` exits too, its process noting in that file each time it is asked to end, and ending only
/// when killed; `holds` exits too, its process holding its output open; `shields` starts its process in a group of
/// its own and hangs, ending that group when it is asked to end itself; `chatters` does as `shields` does, but
/// writes more to its output and its stderr than either pipe holds before it ends that group; `ignores` hangs, its
/// process and it both ignoring the request to end; `pauses`, whose process is itself, finishes its reply only once
/// the file named with `.go` is there; and `leaves`, unlike the rest, finishes its reply, and a second later exits,
/// leaving its process. A second launch writes to the file named with `.before` whether any process was left in the first
/// launch's group as it started.
/// It is POSIX sh, for macOS as for Linux: there `wc` pads its count with spaces, which arithmetic drops, and only
/// what a test reads of its stderr is written there, since each system's shell writes its own words there when a
/// child of its is killed.
const STAND_IN: &str = r#"
LAUNCHES=$1 FIRST=$2 SENT=$3
case "$FIRST" in complains | chatters) ;; *) exec 2> /dev/null ;; esac
read -r options
printf '%s\n' "$options" >> "$LAUNCHES"
launch=$(($(wc -l < "$LAUNCHES")))
first() { [ "$launch" = 1 ] && [ "$FIRST" = "$1" ]; }
read=0
# A second launch says whether anything of the first's group was left as it started.
if [ "$launch" = 2 ] && [ -e "$LAUNCHES.child" ]; then
    read -r group _ < "$LAUNCHES.child"
    if kill -0 -- "-$group" 2> /dev/null; then echo left; else echo gone; fi > "$LAUNCHES.before"
fi
# Writes the ids of the stand-in's group and of the process it started whole, before the reply it starts, so a test that
# has seen the reply finds them.
started() {
    printf '%s %s\n' "$$" "$1" > "$LAUNCHES.child.part"
    mv "$LAUNCHES.child.part" "$LAUNCHES.child"
}
while read -r message; do
    read=$((read + 1))
    printf '%s\n' "$message" >> "$SENT"
    # The identifier the message was sent with, which Claude names its turn's lines by.
    uuid=${message#*\"uuid\":\"}
    uuid=${uuid%%\"*}
    if first swallows && [ "$read" = 2 ]; then exit 0; fi
    if first strands || first ignores || first leaves; then
        if first ignores; then trap '' TERM; fi
        sleep 600 < /dev/null > /dev/null 2>&1 &
        started "$!"
    fi
    if first abandons; then
        # On being asked to end, it says whether the stand-in, which has exited, was still unreaped then. The stand-in
        # waits for it to be ready to be asked, since asked before, it would end without saying.
        mkfifo "$LAUNCHES.ready"
        LEADER=$$ sh -c 'trap "if kill -0 $LEADER 2> /dev/null; then echo unreaped; else echo reaped; fi > \"\$0\"; exit" TERM
            echo > "$1"
            while :; do sleep 1; done' "$LAUNCHES.asked" "$LAUNCHES.ready" < /dev/null > /dev/null 2>&1 &
        read -r _ < "$LAUNCHES.ready"
        started "$!"
    fi
    if first lingers; then
        # It notes each time it is asked to end, and is ready to be before the stand-in goes on.
        mkfifo "$LAUNCHES.ready"
        sh -c 'trap "echo asked >> \"\$0\"" TERM
            echo > "$1"
            while :; do sleep 1; done' "$LAUNCHES.asked" "$LAUNCHES.ready" < /dev/null > /dev/null 2>&1 &
        read -r _ < "$LAUNCHES.ready"
        started "$!"
    fi
    if first pauses; then started "$$"; fi
    if first bequeaths; then
        # Once the stand-in exits after its turn, this holds its input and output open, ignoring being asked to end.
        trap '' TERM
        sleep 600 <&0 &
        started "$!"
    fi
    if first holds; then
        sleep 600 < /dev/null 2> /dev/null &
        started "$!"
    fi
    if first shields || first chatters; then
        # As claude runs a command, in a process group of its own, which it ends when asked to end.
        own=$(node -e 'const c = require("child_process").spawn("sleep", ["600"], {detached: true, stdio: "ignore"}); console.log(c.pid); c.unref()')
        trap 'kill -TERM -- "-$own" 2> /dev/null; exit 0' TERM
        if first chatters; then
            # Before it ends that, it writes more to its output and its stderr than either pipe holds.
            trap 'line=0
                while [ "$line" -lt 2000 ]; do
                    printf "%0100d\n" "$line"; printf "%0100d\n" "$line" >&2; line=$((line + 1))
                done
                kill -TERM -- "-$own" 2> /dev/null; exit 0' TERM
        fi
        started "$own"
    fi
    if first outdated || first unversioned; then
        version=; if first outdated; then version='"claude_code_version":"2.1.245",'; fi
        printf '{"type":"system","subtype":"init",%s"session_id":"session-1"}\n' "$version"
        printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"result":"Partial reply"}'
        continue
    fi
    printf '{"type":"system","subtype":"init","claude_code_version":"2.1.332","session_id":"session-1","user_message_uuids":["%s"]}\n' "$uuid"
    printf '{"type":"stream_event","parent_tool_use_id":null,"user_message_uuid":"%s","event":{"type":"message_start","message":{"id":"m"}}}\n' "$uuid"
    printf '%s\n' '{"type":"stream_event","parent_tool_use_id":null,"event":{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}}'
    printf '%s\n' '{"type":"stream_event","parent_tool_use_id":null,"event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Partial"}}}'
    if first complains; then
        line=0
        while [ "$line" -lt 100 ]; do printf 'MARKER-7Q complaint %s\n' "$line" >&2; line=$((line + 1)); done
        exit 3
    fi
    if first dies || first abandons || first holds || first lingers; then exit 3; fi
    if first pauses; then while [ ! -e "$LAUNCHES.go" ]; do sleep 1; done; fi
    if first hangs || first strands; then exec sleep 600; fi
    if first shields || first chatters || first ignores; then while :; do sleep 1; done; fi
    printf '%s\n' '{"type":"stream_event","parent_tool_use_id":null,"event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":" reply"}}}'
    printf '%s\n' '{"type":"stream_event","parent_tool_use_id":null,"event":{"type":"content_block_stop","index":0}}'
    if first exits; then exec 0<&-; fi
    printf '{"type":"result","subtype":"success","is_error":false,"result":"Partial reply","user_message_uuid":"%s"}\n' "$uuid"
    if first exits || first bequeaths; then exit 0; fi
    # Once its turn has ended.
    if first leaves; then sleep 1; exit 0; fi
done
"#;

/// Holds a conversation of two turns with Claude through [`STAND_IN`] processes whose first launch stops as
/// `first` says, and returns the thread and each launch's options.
async fn two_turns_through_processes(first: &str) -> (Thread, Vec<Value>) {
    let (thread, options, _) = through_processes(first, &["First", "Second"]).await;
    (thread, options)
}

/// Holds a conversation with Claude through [`STAND_IN`] processes whose first launch stops as `first` says, sending
/// `prompts` one turn apart, and returns the thread, each launch's options, and every message any launch was sent.
async fn through_processes(first: &str, prompts: &[&str]) -> (Thread, Vec<Value>, Vec<String>) {
    let path = SocketPath::new();
    let launches: PathBuf = path.0.with_file_name("launches");
    start_daemon(&path, stand_in(&launches, first));

    let (thread, _) = converse(&path.0, &prompts.iter().map(|&prompt| prompt.to_owned()).collect::<Vec<_>>()).await;

    let read = |path: PathBuf| -> Vec<Value> {
        std::fs::read_to_string(path).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect()
    };
    let sent = read(sent_beside(&launches))
        .iter()
        .map(|message| message["message"]["content"].as_str().unwrap().to_owned())
        .collect();
    (thread, read(launches), sent)
}

/// Where [`STAND_IN`] processes that record their options in `launches` record each message they are sent.
fn sent_beside(launches: &Path) -> PathBuf {
    launches.with_file_name("sent")
}

/// How a turn fails when its adapter stopped after it was sent the message and before Claude said it took it.
const UNANSWERED: &str = "Claude's adapter stopped before answering. This message may or may not have reached Claude; \
                          if no answer appears, send it again.";

/// An adapter process that dies must not leave the thread working forever, or swallow the messages after it.
#[tokio::test(flavor = "multi_thread")]
async fn an_adapter_that_dies_mid_turn_fails_the_turn_and_the_next_turn_resumes_the_session() {
    let (thread, options_given) = two_turns_through_processes("dies").await;

    let conversation = conversation(&thread);
    assert_eq!(conversation[..2], [(UserMessage, "First", false), (AssistantText, "Partial", true)]);
    assert_eq!(conversation[2].0, Failure);
    assert!(conversation[2].1.contains("exit status: 3"), "{:?}", conversation[2].1);
    assert_eq!(conversation[3..], [(UserMessage, "Second", false), (AssistantText, "Partial reply", false)]);
    assert_eq!(options_given, [spawned(options(None)), spawned(options(Some("session-1")))]);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_adapter_that_exits_between_turns_is_started_again_and_resumes_the_session() {
    let (thread, options_given) = two_turns_through_processes("exits").await;

    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "First", false),
            (AssistantText, "Partial reply", false),
            (UserMessage, "Second", false),
            (AssistantText, "Partial reply", false),
        ]
    );
    assert_eq!(options_given, [spawned(options(None)), spawned(options(Some("session-1")))]);
}

/// Whether the process `pid`, a child of this one, has exited within a few seconds, which leaves it to be reaped.
async fn exited(pid: libc::pid_t) -> bool {
    for _ in 0..50 {
        // SAFETY: an all-zero siginfo_t is a valid one, which waitid fills in if the process has exited.
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let options = libc::WEXITED | libc::WNOHANG | libc::WNOWAIT;
        // SAFETY: info is a siginfo_t that lives across the call.
        let asked = unsafe { libc::waitid(libc::P_PID, pid as libc::id_t, &mut info, options) };
        // Failing, it has been reaped already. macOS also reports a process that was stopped, though only exits were
        // asked for.
        if asked != 0 || matches!(info.si_code, libc::CLD_EXITED | libc::CLD_KILLED | libc::CLD_DUMPED) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    false
}

/// A program the daemon starts holds a copy of every descriptor the daemon has until it runs, so one started for
/// another thread while an adapter is being started holds that adapter's own ends of its pipes, which can keep them
/// open after the adapter has exited. Whether an adapter has ended is asked of its process, never of its pipes: one
/// that has exited between turns is replaced before the next message, which goes once, to a new adapter that resumes
/// the session. Here a process the adapter leaves behind holds its pipes open in that program's place.
#[tokio::test(flavor = "multi_thread")]
async fn an_adapter_that_exits_between_turns_is_replaced_though_its_pipes_are_held_open() {
    let path = SocketPath::new();
    let launches: PathBuf = path.0.with_file_name("launches");
    start_daemon(&path, stand_in(&launches, "bequeaths"));
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;
    client.exchange(&mut thread, "First").await;
    let started = started_by(&launches);
    assert!(exited(started.group).await, "the adapter did not exit");

    client.exchange(&mut thread, "Second").await;

    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "First", false),
            (AssistantText, "Partial reply", false),
            (UserMessage, "Second", false),
            (AssistantText, "Partial reply", false),
        ]
    );
    let sent = std::fs::read_to_string(sent_beside(&launches)).unwrap();
    assert_eq!(sent.lines().count(), 2, "not each message was sent once");
    let options_given: Vec<Value> =
        std::fs::read_to_string(&launches).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    assert_eq!(options_given, [spawned(options(None)), spawned(options(Some("session-1")))]);
}

/// Null Code never sends a message to Claude twice. An adapter that takes a message and stops before anything came
/// back for it may or may not have passed it on, so the turn fails and says so, and the message is not sent again;
/// the next goes to a new adapter that resumes the session.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_an_adapter_took_before_stopping_unanswered_fails_its_turn_and_is_never_sent_again() {
    let (thread, options_given, sent) = through_processes("swallows", &["First", "Second", "Third"]).await;

    assert_eq!(sent, ["First", "Second", "Third"], "not each message was sent once");
    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "First", false),
            (AssistantText, "Partial reply", false),
            (UserMessage, "Second", false),
            (Failure, UNANSWERED, false),
            (UserMessage, "Third", false),
            (AssistantText, "Partial reply", false),
        ]
    );
    assert_eq!(options_given, [spawned(options(None)), spawned(options(Some("session-1")))]);
}

/// Null Code follows only a Claude Code that names the message each turn answers, as no turn of one that does not
/// could be seen to end. It can tell only from the line that begins the turn, once the message has been sent, so the
/// turn fails at once and says so, the adapter is ended, and the next message goes to a new one, which resumes the
/// session.
#[tokio::test(flavor = "multi_thread")]
async fn a_claude_code_that_does_not_name_its_turns_fails_the_turn_at_once_and_the_next_message_starts_another() {
    let found = [
        ("outdated", "this is Claude Code 2.1.245"),
        ("unversioned", "this Claude Code gives no version that Null Code can read"),
    ];
    for (first, found) in found {
        let conversing = through_processes(first, &["First", "Second"]);
        let (thread, options_given, sent) =
            tokio::time::timeout(Duration::from_secs(10), conversing).await.expect("a turn never ended");

        let why = format!(
            "Null Code follows only Claude Code 2.1.246 or later, which names the message each turn answers, and \
             {found}. Null Code could tell only once Claude Code had begun the turn, after any message it answers had \
             been sent, so it stopped Claude Code before it answered."
        );
        assert_eq!(
            conversation(&thread),
            [
                (UserMessage, "First", false),
                (Failure, why.as_str(), false),
                (UserMessage, "Second", false),
                (AssistantText, "Partial reply", false),
            ],
            "when Claude Code is {first}"
        );
        assert_eq!(options_given, [spawned(options(None)), spawned(options(Some("session-1")))]);
        assert_eq!(sent, ["First", "Second"], "not each message was sent once");
    }
}

/// The lines of a turn in session `s` that answers the message last sent with `text`, sent whole: as Claude
/// writes them, the line that begins the turn and its result name the message.
fn reply(text: &str) -> Vec<String> {
    let message = json!({"id": text, "content": [{"type": "text", "text": text}]});
    [
        begins(),
        json!({"type": "assistant", "parent_tool_use_id": null, "message": message}),
        named(json!({"type": "result", "subtype": "success", "is_error": false, "result": text})),
    ]
    .map(|line| line.to_string())
    .to_vec()
}

/// `result`, naming the message last sent as the one its turn answered, as Claude names it.
fn named(mut result: Value) -> Value {
    result["user_message_uuid"] = json!(MESSAGE_UUID);
    result["user_message_uuids"] = json!([MESSAGE_UUID]);
    result
}

/// A whole reply of Claude's that names no message, as one in a turn it started by itself.
fn unnamed_reply(text: &str) -> String {
    reply(text)[1].clone()
}

/// The line of an adapter that reports its own failure.
fn failure() -> String {
    json!({"type": "adapter_error", "message": "the script failed"}).to_string()
}

/// The conversation of two turns answered "One" and "Two".
const ANSWERED: [(ItemKind, &str, bool); 4] = [
    (UserMessage, "First", false),
    (AssistantText, "One", false),
    (UserMessage, "Second", false),
    (AssistantText, "Two", false),
];

/// A line of the system's that belongs to no turn, such as its status.
fn status() -> String {
    json!({"type": "system", "subtype": "status", "status": null}).to_string()
}

/// An adapter that has ended, or said it failed, since its turn ended is replaced before the next message is
/// written, which then goes once, to a new adapter that resumes the session, however many lines that belong to no
/// turn came before the end. `None` stands for an adapter that closes its output, as one whose query ended does,
/// though it is still reading.
#[tokio::test(flavor = "multi_thread")]
async fn an_adapter_that_ends_between_turns_is_replaced_before_the_next_message_reaches_it() {
    for ending in [None, Some(vec![failure()]), Some(vec![status(), status(), failure()])] {
        let given = Arc::new(Mutex::new(Vec::new()));
        // The first adapter answers, ends, and reports what it is sent after that once the daemon lets it go.
        let (report, late) = tokio::sync::oneshot::channel();
        let failing = Mutex::new(Some((report, ending.clone())));
        let launch = {
            let given = given.clone();
            move || {
                let (daemon_input, input) = tokio::io::duplex(1 << 16);
                let (mut output, daemon_output) = tokio::io::duplex(1 << 16);
                match failing.lock().unwrap().take() {
                    Some((report, ending)) => drop(tokio::spawn(async move {
                        let mut lines = BufReader::new(input).lines();
                        let (_options, message) = (next(&mut lines).await, next(&mut lines).await);
                        write(&mut output, &reply("One"), message["uuid"].as_str().unwrap()).await;
                        match ending {
                            Some(ending) => write(&mut output, &ending, "").await,
                            None => drop(output),
                        }
                        let mut late = Vec::new();
                        while let Ok(Some(line)) = lines.next_line().await {
                            late.push(line);
                        }
                        let _ = report.send(late);
                    })),
                    None => drop(tokio::spawn(play(vec![reply("Two")], input, output, given.clone()))),
                }
                Ok(Adapter::from_pipes(daemon_input, daemon_output, "Claude's adapter"))
            }
        };
        let path = SocketPath::new();
        start_daemon(&path, Claude::new(launch, Some(PROGRAM.to_owned())));

        let (thread, _) = converse(&path.0, &["First".to_owned(), "Second".to_owned()]).await;

        assert_eq!(conversation(&thread), ANSWERED, "when the first adapter ends with {ending:?}");
        assert_eq!(given.lock().unwrap()[0][0], options(Some("s")), "the second adapter does not resume the session");
        assert_eq!(late.await.unwrap(), Vec::<String>::new(), "the adapter that ended was sent the message");
    }
}

/// An adapter may report its failure only after the next message was written to it, too late to be replaced first.
/// Lines that belong to no turn are no answer to the message, so the turn fails as one its adapter stopped before
/// answering, never with the failure, which may be about the turn before; and the message is not sent again.
#[tokio::test(flavor = "multi_thread")]
async fn a_kept_adapter_that_fails_after_the_message_is_written_fails_the_turn_as_unanswered() {
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    let first = vec![reply("One"), vec![status(), failure()]];
    start_daemon(&path, scripted(vec![first, vec![reply("Two")]], given.clone()));

    let prompts = ["First", "Second", "Third"].map(str::to_owned);
    let (thread, _) = converse(&path.0, &prompts).await;

    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "First", false),
            (AssistantText, "One", false),
            (UserMessage, "Second", false),
            (Failure, UNANSWERED, false),
            (UserMessage, "Third", false),
            (AssistantText, "Two", false),
        ]
    );
    let launches: Vec<_> = given.lock().unwrap().iter().map(|launch| without_ids(launch)).collect();
    assert_eq!(launches, [vec![options(None), user("First"), user("Second")], vec![options(Some("s")), user("Third")]]);
}

/// A new adapter that stops before answering the message it was started for may also have passed it on, and what
/// it says of why can only be about this turn.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_adapter_that_fails_before_answering_fails_the_turn_as_unanswered_and_says_why() {
    let path = SocketPath::new();
    start_daemon(&path, scripted(vec![vec![vec![failure()]]], Arc::default()));

    let (thread, _) = converse(&path.0, &["First".to_owned()]).await;

    let why = format!("{UNANSWERED}\n\nClaude's adapter failed: the script failed");
    assert_eq!(conversation(&thread), [(UserMessage, "First", false), (Failure, why.as_str(), false)]);
}

/// The line in which a background task of Claude's own ends, as `summary` says.
fn notified(summary: &str) -> String {
    let notification = json!({
        "type": "system", "subtype": "task_notification", "task_id": "b1", "status": "completed",
        "output_file": "/tmp/b1.output", "summary": summary, "session_id": "s"
    });
    notification.to_string()
}

/// The lines of a turn Claude starts by itself in session `s`, saying `text`, if anything, and ending as `result`.
fn own_turn(text: Option<&str>, mut result: Value) -> Vec<String> {
    let mut lines = vec![init().to_string()];
    if let Some(text) = text {
        lines.push(reply(text)[1].clone());
    }
    result["origin"] = json!({"kind": "task-notification"});
    lines.push(result.to_string());
    lines
}

fn succeeded() -> Value {
    json!({"type": "result", "subtype": "success", "is_error": false, "result": "Done"})
}

/// Whether `uuid` is a UUID of version 8, the version for one made as its maker chooses.
fn of_version_8(uuid: &str) -> bool {
    let groups: Vec<_> = uuid.split('-').map(str::len).collect();
    let hex = uuid.chars().all(|digit| digit == '-' || digit.is_ascii_digit() || ('a'..='f').contains(&digit));
    groups == [8, 4, 4, 4, 12] && hex && uuid[14..15] == *"8" && "89ab".contains(&uuid[19..20])
}

/// Claude starts turns by itself between the user's, when a task of its own ends. Each shows as it happens, opened
/// by what Claude said of the task, and as its own turn, whether it says something, nothing, or fails; nothing is
/// sent for them, and the user's next message is answered by its own turn. Each message is sent with an identifier
/// of its own, by which Claude says which turn answers it.
#[tokio::test(flavor = "multi_thread")]
async fn turns_claude_starts_by_itself_between_the_users_show_why_as_their_own_and_take_no_message() {
    let failed = json!({"type": "result", "subtype": "error_during_execution", "is_error": true,
        "errors": ["The task's output was lost."]});
    let mut first = reply("One");
    first.extend([json!({"type": "rate_limit_event"}).to_string(), status(), notified("Command \"Wait\" completed")]);
    first.extend(own_turn(Some("Woken"), succeeded()));
    first.push(notified("Command \"Again\" completed"));
    first.extend(own_turn(None, succeeded()));
    first.push(notified("Command \"Last\" failed"));
    first.extend(own_turn(None, failed));
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(vec![vec![first, reply("Two")]], given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;

    client
        .send(ClientMessage::Send { thread: thread.id, text: "First".to_owned(), send_id: SendId::new().unwrap() })
        .await;
    for _ in 0..4 {
        client.events_until_turn_completes(thread.id).await.iter().for_each(|event| thread.apply(event));
    }
    client.exchange(&mut thread, "Second").await;

    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "First", false),
            (AssistantText, "One", false),
            (Wake, "Command \"Wait\" completed", false),
            (AssistantText, "Woken", false),
            (Wake, "Command \"Again\" completed", false),
            (Wake, "Command \"Last\" failed", false),
            (Failure, "The task's output was lost.", false),
            (UserMessage, "Second", false),
            (AssistantText, "Two", false),
        ]
    );
    let launches = given.lock().unwrap().clone();
    assert_eq!(
        launches.iter().map(|launch| without_ids(launch)).collect::<Vec<_>>(),
        [vec![options(None), user("First"), user("Second")]]
    );
    let uuids: Vec<&str> = launches[0][1..].iter().map(|line| line["uuid"].as_str().unwrap()).collect();
    assert!(uuids.iter().all(|uuid| of_version_8(uuid)) && uuids[0] != uuids[1], "{uuids:?}");
}

/// Starts a thread on Claude and sends it `prompts`, each once the thread has settled after the one before, as it
/// has once the prompt is in the conversation and no turn runs or waits, failing the test if that takes more than a
/// few seconds.
async fn converse_settled(path: &Path, prompts: &[&str]) -> Thread {
    let conversing = async {
        let (mut client, mut thread) = Client::with_thread(path, "claude", &temp_folder()).await;
        for &prompt in prompts {
            client
                .send(ClientMessage::Send {
                    thread: thread.id,
                    text: prompt.to_owned(),
                    send_id: SendId::new().unwrap(),
                })
                .await;
            let answered = |thread: &Thread| {
                let sent = thread.items.iter().any(|item| item.kind == UserMessage && item.text == prompt);
                sent && thread.running_turn.is_none() && thread.waiting.is_empty()
            };
            client.follow_until(&mut thread, answered).await;
        }
        thread
    };
    tokio::time::timeout(Duration::from_secs(10), conversing).await.expect("the thread never settled")
}

/// The line in which Claude Code says where the message last sent is on its way through its queue, as `state`
/// says.
fn lifecycle(state: &str) -> String {
    json!({"type": "command_lifecycle", "command_uuid": MESSAGE_UUID, "state": state}).to_string()
}

/// `line`, a line of a turn's, stamped with the message last sent, as Claude stamps the first reply that answers it.
fn stamped(mut line: Value) -> String {
    line["user_message_uuid"] = json!(MESSAGE_UUID);
    line["user_message_uuids"] = json!([MESSAGE_UUID]);
    line.to_string()
}

/// Claude may start a turn by itself just as the user's message reaches it, which then waits in Claude until that
/// turn is over, or is folded into it. The message's turn opens only once Claude takes the message up, as Claude
/// says by naming it, so the turn Claude started shows first, as its own, and the message's turn holds only what
/// answers it; the message is sent once, and the next is answered by its own turn. Claude Code 2.1.332 names the
/// message in its way through the queue and in the line that begins its turn; 2.1.282 names it first in the turn's
/// first reply; and a message folded into Claude's own turn is named by the first reply after the fold.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_sent_as_claude_starts_a_turn_by_itself_opens_its_turn_only_once_claude_takes_it_up() {
    let older = || json!({"type": "system", "subtype": "init", "session_id": "s", "claude_code_version": "2.1.282"});
    let mut queued = vec![notified("Command \"Wait\" completed"), lifecycle("queued")];
    queued.extend(own_turn(Some("Mine"), succeeded()));
    queued.push(lifecycle("started"));
    queued.extend(reply("Two"));
    let first_reply = json!({"type": "stream_event", "parent_tool_use_id": null,
        "event": {"type": "message_start", "message": {"id": "Two"}}});
    let mut own = own_turn(Some("Mine"), succeeded());
    own[0] = older().to_string();
    let stamped_reply = [
        older().to_string(),
        stamped(first_reply),
        stamped(serde_json::from_str(&unnamed_reply("Two")).unwrap()),
        named(json!({"type": "result", "subtype": "success", "is_error": false, "result": "Two"})).to_string(),
    ];
    // The turn Claude started goes on as the message's, and its result names the message too.
    let mut folded = own_turn(Some("Mine"), succeeded());
    let own_result = folded.pop().unwrap();
    folded.push(stamped(serde_json::from_str(&unnamed_reply("Two")).unwrap()));
    folded.push(named(serde_json::from_str(&own_result).unwrap()).to_string());
    let cases = [
        (queued, "Command \"Wait\" completed"),
        ([own, stamped_reply.to_vec()].concat(), "Claude started this turn by itself."),
        (folded, "Claude started this turn by itself."),
    ];
    for (second, woke) in cases {
        let given = Arc::new(Mutex::new(Vec::new()));
        let path = SocketPath::new();
        let script = vec![vec![reply("One"), second.clone(), reply("Three")]];
        start_daemon(&path, scripted(script, given.clone()));

        let thread = converse_settled(&path.0, &["First", "Second", "Third"]).await;

        assert_eq!(
            conversation(&thread),
            [
                (UserMessage, "First", false),
                (AssistantText, "One", false),
                (Wake, woke, false),
                (AssistantText, "Mine", false),
                (UserMessage, "Second", false),
                (AssistantText, "Two", false),
                (UserMessage, "Third", false),
                (AssistantText, "Three", false),
            ],
            "when Claude writes {second:#?}"
        );
        let launches: Vec<_> = given.lock().unwrap().iter().map(|launch| without_ids(launch)).collect();
        assert_eq!(launches, [vec![options(None), user("First"), user("Second"), user("Third")]]);
    }
}

/// A message's turn ends only at the result in which Claude names the message. Claude may end other turns first, as
/// it writes them: one it started by itself, marked as such or not, with or without the line that begins a turn.
/// Their results end nothing. One that begins with that line shows as a turn of Claude's own, before the message's;
/// what comes without it, or from a Claude Code that is not known to name the message in a turn's first reply,
/// cannot be told from the message's turn, and is in it.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_turn_ends_only_at_the_result_that_names_its_message() {
    let plain = || json!({"type": "result", "subtype": "success", "is_error": false, "result": "Mine"}).to_string();
    let older = |mut line: Value| {
        line["claude_code_version"] = json!("2.1.281");
        line.to_string()
    };
    let own = [
        (UserMessage, "First"),
        (AssistantText, "One"),
        (Wake, "Claude started this turn by itself."),
        (AssistantText, "Mine"),
        (UserMessage, "Second"),
        (AssistantText, "Two"),
        (UserMessage, "Third"),
        (AssistantText, "Three"),
    ];
    let within = [
        (UserMessage, "First"),
        (AssistantText, "One"),
        (UserMessage, "Second"),
        (AssistantText, "Mine"),
        (AssistantText, "Two"),
        (UserMessage, "Third"),
        (AssistantText, "Three"),
    ];
    let mut reply_of_older = reply("Two");
    reply_of_older[0] = older(init());
    let cases = [
        ([own_turn(Some("Mine"), succeeded()), reply("Two")].concat(), &own[..]),
        (vec![init().to_string(), unnamed_reply("Mine"), plain()].into_iter().chain(reply("Two")).collect(), &own),
        (vec![unnamed_reply("Mine"), plain()].into_iter().chain(reply("Two")).collect(), &within),
        ([vec![older(init()), unnamed_reply("Mine"), plain()], reply_of_older].concat(), &within),
    ];
    for (second, expected) in cases {
        let path = SocketPath::new();
        start_daemon(&path, scripted(vec![vec![reply("One"), second.clone(), reply("Three")]], Arc::default()));

        let thread = converse_settled(&path.0, &["First", "Second", "Third"]).await;

        let shown: Vec<_> = conversation(&thread).iter().map(|&(kind, text, _)| (kind, text)).collect();
        assert_eq!(shown, expected, "when Claude writes {second:#?}");
    }
}

/// A new adapter that resumes the session may first re-run a turn that was cut off, whose replies and result say so,
/// and name the message of the turn re-run, whose own turn has ended, where Claude Code can vouch for it, and else no
/// message. It is a turn Claude started by itself, shown whole and ended at its result, and the message's own turn
/// follows it.
#[tokio::test(flavor = "multi_thread")]
async fn a_resumed_session_that_re_runs_an_earlier_turn_first_shows_it_before_the_message_turn() {
    let result = json!({"type": "result", "subtype": "success", "is_error": false, "result": "Earlier"});
    let resumed = |mut line: Value, vouched: bool| {
        line["resume_reason"] = json!("interrupted_turn");
        if vouched {
            line["user_message_uuid"] = json!(EARLIER_UUID);
            line["user_message_uuids"] = json!([EARLIER_UUID]);
        }
        line.to_string()
    };
    for vouched in [false, true] {
        let reply = serde_json::from_str(&unnamed_reply("Earlier")).unwrap();
        let rerun = [init().to_string(), resumed(reply, vouched), resumed(result.clone(), vouched)];
        rerun_first(&rerun, vouched).await;
    }
}

/// Has a new adapter, which resumes the session, re-run a turn as `rerun` before it answers the message, as
/// [`a_resumed_session_that_re_runs_an_earlier_turn_first_shows_it_before_the_message_turn`] says.
async fn rerun_first(rerun: &[String], vouched: bool) {
    let path = SocketPath::new();
    let processes = vec![vec![reply("One")], vec![[rerun.to_vec(), reply("Two")].concat(), reply("Three")]];
    let given = Arc::new(Mutex::new(Vec::new()));
    start_daemon(&path, scripted(processes, given.clone()));

    let thread = converse_settled(&path.0, &["First", "Second", "Third"]).await;

    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "First", false),
            (AssistantText, "One", false),
            (Wake, "Claude started this turn by itself.", false),
            (AssistantText, "Earlier", false),
            (UserMessage, "Second", false),
            (AssistantText, "Two", false),
            (UserMessage, "Third", false),
            (AssistantText, "Three", false),
        ],
        "when the turn re-run is named: {vouched}"
    );
    let launches: Vec<_> = given.lock().unwrap().iter().map(|launch| without_ids(launch)).collect();
    assert_eq!(launches, [vec![options(None), user("First")], vec![options(Some("s")), user("Second"), user("Third")]]);
}

/// Only a turn Claude Code re-runs names a message whose own turn has ended, and says that it is one. Any other line
/// naming such a message, as the end of its way through Claude Code's queue, or a late line of its turn, is of no
/// turn: it is passed over wherever it comes, before the line that begins the next message's turn or after it, and
/// settles nothing of whose the turn begun is.
#[tokio::test(flavor = "multi_thread")]
async fn a_line_naming_a_message_whose_turn_has_ended_is_of_no_turn_wherever_it_comes() {
    let of_first = |mut line: Value| {
        line["user_message_uuid"] = json!(EARLIER_UUID);
        line["user_message_uuids"] = json!([EARLIER_UUID]);
        line.to_string()
    };
    let completed = json!({"type": "command_lifecycle", "command_uuid": EARLIER_UUID, "state": "completed"});
    let late = [
        of_first(serde_json::from_str(&unnamed_reply("Late")).unwrap()),
        of_first(json!({"type": "result", "subtype": "success", "is_error": false, "result": "Late"})),
    ];
    let two = [
        stamped(serde_json::from_str(&unnamed_reply("Two")).unwrap()),
        named(json!({"type": "result", "subtype": "success", "is_error": false, "result": "Two"})).to_string(),
    ];
    for strays in [vec![completed.to_string()], late.to_vec()] {
        for after_init in [false, true] {
            let mut second = strays.clone();
            second.insert(if after_init { 0 } else { second.len() }, init().to_string());
            second.extend(two.clone());
            let path = SocketPath::new();
            start_daemon(&path, scripted(vec![vec![reply("One"), second.clone(), reply("Three")]], Arc::default()));

            let thread = converse_settled(&path.0, &["First", "Second", "Third"]).await;

            let shown: Vec<_> = conversation(&thread).iter().map(|&(kind, text, _)| (kind, text)).collect();
            let expected = [
                (UserMessage, "First"),
                (AssistantText, "One"),
                (UserMessage, "Second"),
                (AssistantText, "Two"),
                (UserMessage, "Third"),
                (AssistantText, "Three"),
            ];
            assert_eq!(shown, expected, "when Claude writes {second:#?}");
        }
    }
}

/// The line that queues the message says only that it waits, in any state: an adapter that stops after it, in a turn
/// not yet known to be the message's, leaves the turn saying only that the message may not have reached Claude, since
/// what the adapter kept from the turn before says of its stopping may be of that turn.
#[tokio::test(flavor = "multi_thread")]
async fn the_line_that_queues_the_message_is_no_sign_claude_took_it() {
    let path = SocketPath::new();
    let second = vec![init().to_string(), lifecycle("queued")];
    start_daemon(&path, scripted(vec![vec![reply("One"), second], vec![reply("Three")]], Arc::default()));

    let thread = converse_settled(&path.0, &["First", "Second", "Third"]).await;

    assert_eq!(conversation(&thread)[2..4], [(UserMessage, "Second", false), (Failure, UNANSWERED, false)]);
}

/// Why Claude starts a turn by itself is the notice that announced it, wherever before the turn's first reply it
/// comes, and of two turns it starts one after the other as the message waits, each opens with its own.
#[tokio::test(flavor = "multi_thread")]
async fn each_turn_claude_starts_as_the_message_waits_opens_with_the_notice_that_announced_it() {
    let own = |notice: &str, text: &str| {
        vec![init().to_string(), notified(notice), unnamed_reply(text), succeeded().to_string()]
    };
    let second =
        [own("Command \"A\" completed", "Mine"), own("Command \"B\" completed", "More"), reply("Two")].concat();
    let path = SocketPath::new();
    start_daemon(&path, scripted(vec![vec![reply("One"), second, reply("Three")]], Arc::default()));

    let thread = converse_settled(&path.0, &["First", "Second", "Third"]).await;

    let shown: Vec<_> = conversation(&thread).iter().map(|&(kind, text, _)| (kind, text)).collect();
    assert_eq!(
        shown,
        [
            (UserMessage, "First"),
            (AssistantText, "One"),
            (Wake, "Command \"A\" completed"),
            (AssistantText, "Mine"),
            (Wake, "Command \"B\" completed"),
            (AssistantText, "More"),
            (UserMessage, "Second"),
            (AssistantText, "Two"),
            (UserMessage, "Third"),
            (AssistantText, "Three"),
        ]
    );
}

/// What Claude shows of a turn it started by itself is no sign that it took the message: an adapter that stops
/// after such a reply, before Claude has named the message, leaves no one knowing whether the message reached
/// Claude, and the turn says so.
#[tokio::test(flavor = "multi_thread")]
async fn an_adapter_that_stops_after_only_a_reply_of_claudes_own_fails_the_turn_as_unanswered() {
    let path = SocketPath::new();
    start_daemon(&path, scripted(vec![vec![reply("One"), vec![unnamed_reply("Mine")]]], Arc::default()));

    let (thread, _) = converse(&path.0, &["First", "Second"].map(str::to_owned)).await;

    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "First", false),
            (AssistantText, "One", false),
            (UserMessage, "Second", false),
            (AssistantText, "Mine", false),
            (Failure, UNANSWERED, false),
        ]
    );
}

/// Only the line with which Claude begins a turn begins one between the user's. A line that can only belong to a
/// turn that has ended, such as the withdrawal of a request the turn's end closed, a tool's late result, or a stray
/// part of a reply, begins none, and the next message is answered by its own turn.
#[tokio::test(flavor = "multi_thread")]
async fn a_line_of_a_turn_that_has_ended_begins_no_turn() {
    let late = [
        json!({"type": "permission_withdrawn", "id": 1}),
        json!({"type": "user", "parent_tool_use_id": null, "message": {"role": "user", "content": [
            {"type": "tool_result", "tool_use_id": "toolu_1", "content": "late", "is_error": false}
        ]}}),
        json!({"type": "stream_event", "parent_tool_use_id": null,
            "event": {"type": "message_start", "message": {"id": "late"}}}),
        serde_json::from_str(&unnamed_reply("Late")).unwrap(),
        json!({"type": "result", "subtype": "success", "is_error": false, "result": "Late"}),
    ];
    for line in late {
        let mut first = reply("One");
        let result = first.pop().unwrap();
        first.extend([
            json!({"type": "assistant", "parent_tool_use_id": null, "message": {"id": "m", "content": [
                {"type": "tool_use", "id": "toolu_1", "name": "Bash", "input": {"command": "ls"}}
            ]}})
            .to_string(),
            json!({"type": "permission_request", "id": 1, "tool_name": "Bash", "input": {"command": "ls"},
                "options": {"toolUseID": "toolu_1"}})
            .to_string(),
            result,
            line.to_string(),
        ]);
        let given = Arc::new(Mutex::new(Vec::new()));
        let path = SocketPath::new();
        // The request still open as the turn ends is denied, and the denial is a line the adapter reads.
        start_daemon(&path, scripted(vec![vec![first, vec![], reply("Two")]], given.clone()));

        let thread = converse_in_time(&path.0, &["First", "Second"]).await;

        let kinds: Vec<_> = conversation(&thread).iter().map(|&(kind, text, _)| (kind, text)).collect();
        assert_eq!(
            kinds,
            [
                (UserMessage, "First"),
                (AssistantText, "One"),
                (ToolCall, "Bash ls"),
                (PermissionRequest, "Bash ls"),
                (UserMessage, "Second"),
                (AssistantText, "Two"),
            ],
            "when Claude writes {line} after the turn"
        );
        let launches: Vec<_> = given.lock().unwrap().iter().map(|launch| without_ids(launch)).collect();
        assert_eq!(launches, [vec![options(None), user("First"), unaskable(1), user("Second")]]);
    }
}

/// What Claude writes once it has been handed a message and before it takes it up is read with the adapter it came
/// from, and goes with it: an adapter that fails in a turn it began before saying whose the turn is fails the
/// message's turn, which it may or may not have reached, and nothing it wrote is read again; the next message goes
/// to a new adapter, which resumes the session.
#[tokio::test(flavor = "multi_thread")]
async fn an_adapter_that_fails_in_a_turn_not_yet_known_to_be_the_messages_takes_what_it_wrote_with_it() {
    let failing = vec![init().to_string(), failure(), unnamed_reply("Mine")];
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(vec![vec![reply("One"), failing], vec![reply("Three")]], given.clone()));

    let thread = converse_settled(&path.0, &["First", "Second", "Third"]).await;

    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "First", false),
            (AssistantText, "One", false),
            (UserMessage, "Second", false),
            (Failure, UNANSWERED, false),
            (UserMessage, "Third", false),
            (AssistantText, "Three", false),
        ]
    );
    let launches: Vec<_> = given.lock().unwrap().iter().map(|launch| without_ids(launch)).collect();
    assert_eq!(launches, [vec![options(None), user("First"), user("Second")], vec![options(Some("s")), user("Third")]]);
}

/// An adapter may stop in a turn it has begun before saying whose the turn is. However it stops, the message's turn
/// fails as one the message may or may not have reached, with what the adapter said of why, and what the turn began
/// with is kept: the next adapter resumes the session it named.
#[tokio::test(flavor = "multi_thread")]
async fn an_adapter_that_stops_in_a_turn_not_yet_known_to_be_the_messages_says_why_and_keeps_its_session() {
    let failed = format!("{UNANSWERED}\n\nClaude's adapter failed: the script failed");
    let stopped = format!("{UNANSWERED}\n\nClaude's adapter stopped before the turn finished.");
    for (begun, why) in [(vec![init().to_string(), failure()], failed.as_str()), (vec![init().to_string()], &stopped)] {
        let given = Arc::new(Mutex::new(Vec::new()));
        let path = SocketPath::new();
        start_daemon(&path, scripted(vec![vec![begun.clone()], vec![reply("Two")]], given.clone()));

        let thread = converse_settled(&path.0, &["First", "Second"]).await;

        let shown = conversation(&thread);
        assert_eq!(shown[1], (Failure, why, false), "after {begun:?}");
        assert_eq!(shown[2..], [(UserMessage, "Second", false), (AssistantText, "Two", false)]);
        assert_eq!(given.lock().unwrap()[1][0], options(Some("s")), "after {begun:?}");
    }
}

/// Claude asks permission in a turn only once it has replied in it, so a request that comes in a turn Claude has
/// begun before it says whose the turn is can only be one a subagent of Claude's makes in the background: it is
/// denied at once, as between turns, so that nothing waits on it, and the turn goes on.
#[tokio::test(flavor = "multi_thread")]
async fn a_permission_request_before_claude_says_whose_its_turn_is_is_denied_at_once() {
    let answered = vec![
        stamped(serde_json::from_str(&unnamed_reply("Two")).unwrap()),
        named(json!({"type": "result", "subtype": "success", "is_error": false, "result": "Two"})).to_string(),
    ];
    let asking = vec![init().to_string(), asks_for_ls(1)];
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(vec![vec![reply("One"), asking, answered]], given.clone()));

    let thread = converse_settled(&path.0, &["First", "Second"]).await;

    assert_eq!(conversation(&thread), ANSWERED);
    let launches: Vec<_> = given.lock().unwrap().iter().map(|launch| without_ids(launch)).collect();
    assert_eq!(launches, [vec![options(None), user("First"), user("Second"), unaskable(1)]]);
}

/// A line that names an earlier message is of that message's turn, which has ended, and never of the turn of a
/// message handed to Claude since, even while that message waits to be taken up.
#[tokio::test(flavor = "multi_thread")]
async fn a_late_line_naming_an_earlier_message_is_never_the_next_messages() {
    let late = json!({"type": "assistant", "parent_tool_use_id": null, "user_message_uuid": EARLIER_UUID,
        "message": {"id": "late", "content": [{"type": "text", "text": "Late"}]}});
    let second = [vec![late.to_string()], reply("Two")].concat();
    let path = SocketPath::new();
    start_daemon(&path, scripted(vec![vec![reply("One"), second]], Arc::default()));

    let thread = converse_settled(&path.0, &["First", "Second"]).await;

    assert_eq!(conversation(&thread), ANSWERED);
}

/// Claude says why it starts a turn by itself just before it does. A message the user sends in between is handed to
/// Claude, which may begin that turn first; the turn still opens with why.
#[tokio::test(flavor = "multi_thread")]
async fn why_claude_starts_a_turn_by_itself_is_kept_for_that_turn_though_a_message_comes_between() {
    let mut first = reply("One");
    first.push(notified("Command \"Wait\" completed"));
    let second = [own_turn(Some("Mine"), succeeded()), reply("Two")].concat();
    let path = SocketPath::new();
    start_daemon(&path, scripted(vec![vec![first, second]], Arc::default()));

    let thread = converse_settled(&path.0, &["First", "Second"]).await;

    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "First", false),
            (AssistantText, "One", false),
            (Wake, "Command \"Wait\" completed", false),
            (AssistantText, "Mine", false),
            (UserMessage, "Second", false),
            (AssistantText, "Two", false),
        ]
    );
}

/// What Claude says of a task of its own that ended is why the next turn it begins began, and nothing else's: when
/// that turn is the message's, it is spent, and a later turn Claude starts by itself says nothing of it.
#[tokio::test(flavor = "multi_thread")]
async fn why_claude_would_start_a_turn_is_spent_once_it_takes_up_a_message_instead() {
    let second = [vec![notified("Command \"Wait\" completed")], reply("Two"), own_turn(Some("Later"), succeeded())];
    let path = SocketPath::new();
    start_daemon(&path, scripted(vec![vec![reply("One"), second.concat()]], Arc::default()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;

    client.exchange(&mut thread, "First").await;
    client
        .send(ClientMessage::Send { thread: thread.id, text: "Second".to_owned(), send_id: SendId::new().unwrap() })
        .await;
    let later = |thread: &Thread| thread.running_turn.is_none() && thread.items.iter().any(|item| item.text == "Later");
    tokio::time::timeout(Duration::from_secs(10), client.follow_until(&mut thread, later)).await.unwrap();

    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "First", false),
            (AssistantText, "One", false),
            (UserMessage, "Second", false),
            (AssistantText, "Two", false),
            (Wake, "Claude started this turn by itself.", false),
            (AssistantText, "Later", false),
        ]
    );
}

/// A message is handed to the agent once, however many adapters it is written to: the kept adapter, which has
/// stopped reading but not yet ended its output, and then a new one. The thread's file records the hand-over once.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_written_to_a_kept_adapter_that_stopped_reading_and_then_to_a_new_one_is_handed_over_once() {
    let first = Mutex::new(true);
    let launch = move || {
        let (daemon_input, input) = tokio::io::duplex(1 << 16);
        let (mut output, daemon_output) = tokio::io::duplex(1 << 16);
        let one = reply("One");
        match std::mem::replace(&mut *first.lock().unwrap(), false) {
            true => drop(tokio::spawn(async move {
                let mut lines = BufReader::new(input).lines();
                next(&mut lines).await;
                let uuid = next(&mut lines).await["uuid"].as_str().unwrap().to_owned();
                drop(lines);
                write(&mut output, &one, &uuid).await;
                std::future::pending::<()>().await;
            })),
            false => drop(tokio::spawn(play(vec![reply("Two")], input, output, Arc::default()))),
        }
        Ok(Adapter::from_pipes(daemon_input, daemon_output, "Claude's adapter"))
    };
    let path = SocketPath::new();
    start_daemon(&path, Claude::new(launch, Some(PROGRAM.to_owned())));

    let thread = converse_settled(&path.0, &["First", "Second"]).await;

    let shown: Vec<_> = conversation(&thread).iter().map(|&(kind, text, _)| (kind, text)).collect();
    assert_eq!(
        shown,
        [(UserMessage, "First"), (AssistantText, "One"), (UserMessage, "Second"), (AssistantText, "Two")]
    );
    let second = thread.items[2].id.0;
    let file = std::fs::read_to_string(path.state().join("threads").join(format!("{}.jsonl", thread.id.0))).unwrap();
    let handed = format!(r#"{{"type":"handed_over","message":{second}}}"#);
    assert_eq!(file.lines().filter(|line| *line == handed).count(), 1, "in the thread's file:\n{file}");
}

/// What Claude Code says of a failure in a result that names no message: `why`, and whether it refused to start.
fn nameless_failure(why: &str, refused: bool) -> String {
    let mut result = json!({"type": "result", "subtype": "error_during_execution", "is_error": true, "errors": [why]});
    if refused {
        result["startup_failure_reason"] = json!("org_config_refused");
    }
    result.to_string()
}

/// The line of an adapter whose query failed on the error result before it, as the SDK then says.
fn returned_an_error(why: &str) -> String {
    json!({"type": "adapter_error", "message": format!("Claude Code returned an error result: {why}")}).to_string()
}

/// How a turn fails when Claude Code refused to start, which then never took the message.
const REFUSED: &str = "Claude Code did not start, so this message did not reach Claude.";

/// Claude Code that refuses to start says why in a result that names no message, and never took the message, so the
/// turn says both.
#[tokio::test(flavor = "multi_thread")]
async fn a_start_claude_code_refuses_fails_the_turn_with_its_reason_and_says_the_message_did_not_reach_claude() {
    let why = "Your organization does not allow Claude Code for this account.";
    let path = SocketPath::new();
    start_daemon(
        &path,
        scripted(vec![vec![vec![nameless_failure(why, true), returned_an_error(why)]]], Arc::default()),
    );

    let thread = converse_in_time(&path.0, &["First"]).await;

    let failed = format!("{REFUSED}\n\n{why}");
    assert_eq!(conversation(&thread), [(UserMessage, "First", false), (Failure, failed.as_str(), false)]);
}

/// A result that names no message ends no turn, but what it says of a failure is why the turn failed if the adapter
/// then stops before the turn's own result: as Claude said it, if Claude had taken the message, and else with the
/// words that it may not have reached Claude.
#[tokio::test(flavor = "multi_thread")]
async fn a_nameless_failure_before_the_adapter_stops_is_why_the_turn_failed() {
    let why = "The worker stopped.";
    let begun = reply("Two")[0].clone();
    let unanswered = format!("{UNANSWERED}\n\n{why}");
    let cases = [(vec![begun, nameless_failure(why, false)], why), (vec![nameless_failure(why, false)], &unanswered)];
    for (lines, failed) in cases {
        let path = SocketPath::new();
        start_daemon(&path, scripted(vec![vec![reply("One"), lines.clone()]], Arc::default()));

        let thread = converse_in_time(&path.0, &["First", "Second"]).await;

        let shown = conversation(&thread);
        assert_eq!(shown[2..], [(UserMessage, "Second", false), (Failure, failed, false)], "after {lines:?}");
    }
}

/// A failure in a result that names no message is why the turn failed only while nothing of the turn's own has come
/// after it. One may come first from a turn Claude started by itself as the message reached it, or in the middle of
/// the turn from a worker of Claude Code's, after which the turn goes on; once a line names the turn, the failure is
/// not the turn's, and why the adapter then stops is why the turn failed.
#[tokio::test(flavor = "multi_thread")]
async fn a_nameless_failure_a_line_of_the_turns_own_follows_is_not_why_the_turn_failed() {
    let begun = reply("Two")[0].clone();
    let going_on = named(serde_json::from_str(&unnamed_reply("More")).unwrap()).to_string();
    let broke = nameless_failure("A task of Claude's own broke.", false);
    let cases = [vec![broke.clone(), begun.clone(), failure()], vec![begun, broke, going_on, failure()]];
    for lines in cases {
        let path = SocketPath::new();
        start_daemon(&path, scripted(vec![vec![reply("One"), lines.clone()]], Arc::default()));

        let thread = converse_in_time(&path.0, &["First", "Second"]).await;

        let shown = conversation(&thread);
        let failed = (Failure, "Claude's adapter failed: the script failed", false);
        assert_eq!((shown[2], shown.last().copied()), ((UserMessage, "Second", false), Some(failed)), "{lines:?}");
    }
}

/// A failure in a result that names no message changes nothing once the turn's own result comes.
#[tokio::test(flavor = "multi_thread")]
async fn a_nameless_failure_followed_by_the_turns_own_result_changes_nothing() {
    let second = [vec![nameless_failure("The worker stopped.", false)], reply("Two")].concat();
    let path = SocketPath::new();
    start_daemon(&path, scripted(vec![vec![reply("One"), second]], Arc::default()));

    let thread = converse_in_time(&path.0, &["First", "Second"]).await;

    assert_eq!(conversation(&thread), ANSWERED);
}

/// How Null Code denies a permission request it cannot put to the user.
const UNASKABLE: &str = "The user cannot be asked while no turn is running.";

/// Null Code's denial of the adapter's request `id`, since no turn is running to ask it in.
fn unaskable(id: u64) -> Value {
    json!({"type": "permission_result", "id": id, "result": {"behavior": "deny", "message": UNASKABLE}})
}

/// The adapter's request `id` for the user's permission to run `ls`, as a subagent of Claude's asks it.
fn asks_for_ls(id: u64) -> String {
    json!({"type": "permission_request", "id": id, "tool_name": "Bash", "input": {"command": "ls"},
        "options": {"toolUseID": "toolu_sub", "agentID": "agent-1"}})
    .to_string()
}

/// A request for permission that comes while no turn is running has no turn to be asked in, and what asked it, as
/// a subagent of Claude's working in the background, would wait for ever, so it is denied at once, and Claude is
/// told why. The conversation records nothing of it.
#[tokio::test(flavor = "multi_thread")]
async fn a_permission_request_between_turns_is_denied_at_once() {
    let mut first = reply("One");
    first.push(asks_for_ls(1));
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(vec![vec![first, vec![], reply("Two")]], given.clone()));

    let thread = converse_in_time(&path.0, &["First", "Second"]).await;

    assert_eq!(conversation(&thread), ANSWERED);
    let launches: Vec<_> = given.lock().unwrap().iter().map(|launch| without_ids(launch)).collect();
    assert_eq!(launches, [vec![options(None), user("First"), unaskable(1), user("Second")]]);
}

/// A request still open when Claude ends its turn, as one a subagent of Claude's asked in the background, can no
/// longer be asked: it ends unanswered in the conversation, and is denied, so that what asked it does not wait for
/// ever.
#[tokio::test(flavor = "multi_thread")]
async fn a_permission_request_still_open_when_claudes_turn_ends_is_denied() {
    let mut first = reply("One");
    first.insert(2, asks_for_ls(1));
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(vec![vec![first, vec![], reply("Two")]], given.clone()));

    let thread = converse_in_time(&path.0, &["First", "Second"]).await;

    let kinds: Vec<_> = conversation(&thread).iter().map(|&(kind, text, _)| (kind, text)).collect();
    let expected = [
        (UserMessage, "First"),
        (AssistantText, "One"),
        (PermissionRequest, "Bash ls"),
        (UserMessage, "Second"),
        (AssistantText, "Two"),
    ];
    assert_eq!(kinds, expected);
    assert_eq!(thread.items[2].request.as_ref().and_then(|request| request.answer), None);
    let launches: Vec<_> = given.lock().unwrap().iter().map(|launch| without_ids(launch)).collect();
    assert_eq!(launches, [vec![options(None), user("First"), unaskable(1), user("Second")]]);
}

/// The adapter's request `id` for the user's replies to a question, asked with Claude's question tool in `input`.
fn asks_questions(id: u64, input: Value) -> String {
    json!({"type": "permission_request", "id": id, "tool_name": "AskUserQuestion", "input": input,
        "options": {"toolUseID": "toolu_q"}})
    .to_string()
}

/// One question, as Claude's question tool takes it.
fn which_library() -> Value {
    json!({"questions": [{"question": "Which library?", "header": "Library", "multiSelect": false,
        "options": [{"label": "date-fns", "description": "Small"}, {"label": "Luxon", "description": "Zones"}]}]})
}

/// Questions that come while no turn is running cannot be put to the user, and what asked them would wait for ever,
/// so they are refused at once, and Claude is told to ask them in its reply, where the user can read them.
#[tokio::test(flavor = "multi_thread")]
async fn questions_asked_between_turns_are_refused_at_once_and_claude_is_told_to_ask_them_in_its_reply() {
    let mut first = reply("One");
    first.push(asks_questions(1, which_library()));
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(vec![vec![first, vec![], reply("Two")]], given.clone()));

    let thread = converse_in_time(&path.0, &["First", "Second"]).await;

    assert_eq!(conversation(&thread), ANSWERED);
    let refused = json!({"type": "permission_result", "id": 1, "result": {"behavior": "deny",
        "message": "The user cannot be asked while no turn is running. Ask them in your reply instead."}});
    let launches: Vec<_> = given.lock().unwrap().iter().map(|launch| without_ids(launch)).collect();
    assert_eq!(launches, [vec![options(None), user("First"), refused, user("Second")]]);
}

/// Questions still asking as their turn ends will never be replied to, so they fail, and Claude, which may still
/// wait on them, is told to ask them in its reply.
#[tokio::test(flavor = "multi_thread")]
async fn questions_still_asking_as_their_turn_ends_fail_and_claude_is_told_to_ask_them_in_its_reply() {
    let mut first = reply("One");
    first.insert(2, asks_questions(1, which_library()));
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(vec![vec![first, vec![], reply("Two")]], given.clone()));

    let thread = converse_in_time(&path.0, &["First", "Second"]).await;

    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "First", false),
            (AssistantText, "One", false),
            (Question, "", true),
            (UserMessage, "Second", false),
            (AssistantText, "Two", false),
        ]
    );
    assert_eq!(
        thread.items[2].questions.as_ref().map(|asked| (asked.asked.len(), &asked.replies)),
        Some((1, &Vec::new()))
    );
    let refused = json!({"type": "permission_result", "id": 1, "result": {"behavior": "deny",
        "message": "The user cannot be asked while no turn is running. Ask them in your reply instead."}});
    let launches: Vec<_> = given.lock().unwrap().iter().map(|launch| without_ids(launch)).collect();
    assert_eq!(launches, [vec![options(None), user("First"), refused, user("Second")]]);
}

/// Questions Null Code cannot put to the user, as ones it cannot read, or two with the same text, are refused before
/// anything of them shows, and Claude is told why; the question tool's call then fails, and shows as any failed call
/// does, saying why under it.
#[tokio::test(flavor = "multi_thread")]
async fn questions_null_code_cannot_put_to_the_user_are_refused_and_their_call_shows_why() {
    let unreadable = "Null Code could not read these questions, so they were not put to the user. Ask them in your \
                      reply instead.";
    let same_text = "Two of these questions have the same text, so their answers could not be told apart, and they \
                     were not put to the user. Ask again with a different text for each question.";
    let asked = which_library()["questions"][0].clone();
    let alike = json!({"questions": [asked.clone(), asked]});
    let cases =
        [(json!({"questions": "Which?"}), unreadable, "AskUserQuestion Which?"), (alike, same_text, "AskUserQuestion")];
    for (input, why, line) in cases {
        let call = json!({"type": "assistant", "parent_tool_use_id": null, "message": {"id": "m", "content": [
            {"type": "tool_use", "id": "toolu_q", "name": "AskUserQuestion", "input": input}
        ]}});
        let failed = json!({"type": "user", "parent_tool_use_id": null, "message": {"role": "user", "content": [
            {"type": "tool_result", "tool_use_id": "toolu_q", "is_error": true, "content": why}
        ]}});
        let [begun, text, result] = <[String; 3]>::try_from(reply("Asked")).unwrap();
        let asking = vec![begun, call.to_string(), asks_questions(1, input.clone())];
        let given = Arc::new(Mutex::new(Vec::new()));
        let path = SocketPath::new();
        start_daemon(&path, scripted(vec![vec![asking, vec![failed.to_string(), text, result]]], given.clone()));

        let thread = converse_in_time(&path.0, &["First"]).await;

        assert_eq!(
            conversation(&thread),
            [(UserMessage, "First", false), (ToolCall, line, true), (AssistantText, "Asked", false)],
            "{input}"
        );
        assert_eq!(
            thread.items[1].attachments,
            [Attachment::Inline { media_type: "text/plain".to_owned(), text: why.to_owned() }]
        );
        let refused = json!({"type": "permission_result", "id": 1, "result": {"behavior": "deny", "message": why}});
        let launches: Vec<_> = given.lock().unwrap().iter().map(|launch| without_ids(launch)).collect();
        assert_eq!(launches, [vec![options(None), user("First"), refused]], "{input}");
    }
}

/// A real session with Claude, recorded as the daemon has it with its adapter, in a throwaway conversation in a
/// scratch folder: Claude asks two questions in one call of its question tool, one of two colours and one of three
/// fruits of which several may be chosen, and is replied to with the first colour and the first two fruits. The
/// questions are asked as the turn's questions, with no call shown for them, the replies reach Claude as the tool's
/// input with its answers added, and Claude says what was chosen. The recording keeps nothing of the account, the
/// machine, or the user's configuration: paths, the session's and every message's and call's identifiers, and all but
/// what Null Code reads of `init`, the rate limit, and the result, were replaced or left out.
#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_session_in_which_claude_asks_questions_replays_with_the_replies_as_the_tools_answers() {
    let recording = Recording::read_recorded("nullcode/asked_questions.jsonl");
    let (prompt, expected) = (recording.prompts().remove(0), recording.sent.clone());
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(recording.processes, given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;

    client.send(ClientMessage::Send { thread: thread.id, text: prompt.clone(), send_id: SendId::new().unwrap() }).await;
    let asking = |thread: &Thread| thread.items.iter().find(|item| item.kind == Question).map(|item| item.id);
    client.follow_until(&mut thread, |thread| asking(thread).is_some()).await;
    let replies = vec![Reply::Chose(vec![0]), Reply::Chose(vec![0, 1])];
    let item = asking(&thread).unwrap();
    for (question, reply) in (0..).zip(replies.clone()) {
        client.send(ClientMessage::Reply { thread: thread.id, item, question, reply }).await;
    }
    client.settle(&mut thread).await;

    let launches = given.lock().unwrap().clone();
    assert_eq!(without_ids(&launches[0][1..]), expected, "the daemon's lines differ from the recording's");
    let chose = "You chose red as your colour, and apple and pear as your fruits.";
    assert_eq!(
        conversation(&thread),
        [(UserMessage, prompt.as_str(), false), (Question, "", false), (AssistantText, chose, false)]
    );
    let questions = thread.items[1].questions.as_ref().unwrap();
    let asked: Vec<_> =
        questions.asked.iter().map(|asked| (asked.text.as_str(), asked.choices.len(), asked.several)).collect();
    let colours = "1. Which of these two colours do you prefer, red or blue?";
    let fruits = "2. Which of these three fruits do you like: apple, pear, or plum? You may choose several.";
    assert_eq!(asked, [(colours, 2, false), (fruits, 3, true)]);
    assert_eq!(questions.replies, replies);
}

/// A real turn with Claude on a claude.ai plan, recorded by tapping the lines between the daemon and its adapter, in a
/// scratch folder. Claude Code says at the turn's start what it runs on, and tells, unasked, of the one window of the
/// plan's limits it warned of, as a fraction used and a moment in seconds. The recording keeps nothing of the account,
/// the machine, or the user's configuration, and nothing Claude wrote: paths and the session's and every message's
/// identifiers were replaced; the moment the window resets was moved to 2026-01-07 00:00:00 UTC; and the reply's
/// stream and message, and all but what Null Code reads of `init`, the rate limit, and the result, were left out.
#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_turn_says_what_claude_runs_on_and_how_much_of_the_plan_is_used() {
    let recording = Recording::read_recorded("nullcode/settings_and_limits.jsonl");
    let prompt = recording.prompts().remove(0);
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(recording.processes, given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;
    assert_eq!((&thread.settings, &thread.limits), (&Settings::default(), &Limits::NotYetKnown));

    client.exchange(&mut thread, &prompt).await;

    let settings = Settings { model: Setting::new("claude-fable-5-2"), mode: Setting::new("default") };
    assert_eq!(thread.settings, settings);
    let Limits::Heard { windows } = &thread.limits else { panic!("no limits heard: {:?}", thread.limits) };
    let week = Window { minutes: std::num::NonZeroU32::new(7 * 24 * 60).unwrap(), models: None };
    let weekly = Limit::new(week, Used::of_percent(77.0), Some(1_767_744_000)).unwrap();
    assert_eq!(windows.iter().map(|Heard { limit, .. }| limit).collect::<Vec<_>>(), [&weekly]);
}

/// A request Claude withdraws is no longer open, so the turn's end denies nothing for it.
#[tokio::test(flavor = "multi_thread")]
async fn a_permission_request_claude_withdrew_is_not_denied_when_its_turn_ends() {
    let mut first = reply("One");
    first.splice(2..2, [asks_for_ls(1), json!({"type": "permission_withdrawn", "id": 1}).to_string()]);
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(vec![vec![first, reply("Two")]], given.clone()));

    let thread = converse_in_time(&path.0, &["First", "Second"]).await;

    let shown = conversation(&thread);
    assert_eq!(shown[2], (PermissionRequest, "Bash ls", true), "the request was not withdrawn");
    let launches: Vec<_> = given.lock().unwrap().iter().map(|launch| without_ids(launch)).collect();
    assert_eq!(launches, [vec![options(None), user("First"), user("Second")]]);
}

/// A Claude of one adapter, which `play` plays from the lines it is sent, through a pipe that holds `holds` bytes,
/// and its output, a pipe that holds 64.
fn through_small_pipes<Playing: Future<Output = ()> + Send + 'static>(
    holds: usize,
    play: impl FnOnce(Lines<BufReader<DuplexStream>>, DuplexStream) -> Playing + Send + 'static,
) -> Claude {
    let play = Mutex::new(Some(play));
    let launch = move || {
        let play = play.lock().unwrap().take().ok_or_else(|| io::Error::other("the script has no more adapters"))?;
        let (daemon_input, input) = tokio::io::duplex(holds);
        let (output, daemon_output) = tokio::io::duplex(64);
        tokio::spawn(play(BufReader::new(input).lines(), output));
        Ok(Adapter::from_pipes(daemon_input, daemon_output, "Claude's adapter"))
    };
    Claude::new(launch, Some(PROGRAM.to_owned()))
}

/// The daemon never waits on an adapter to send it a line, so a turn that ends with a request still open ends at
/// once, though its adapter is not reading, and the denial the turn's end sends does not fit in the pipe.
#[tokio::test(flavor = "multi_thread")]
async fn a_turn_ends_at_once_though_its_adapter_is_not_reading_the_denial_its_end_sends() {
    let claude = through_small_pipes(64, |mut lines, mut output| async move {
        let (_options, message) = (next(&mut lines).await, next(&mut lines).await);
        let mut turn = reply("One");
        turn.insert(2, asks_for_ls(1));
        write(&mut output, &turn, message["uuid"].as_str().unwrap()).await;
        // It reads nothing more, and keeps its pipes open.
        let _open = (lines, output);
        std::future::pending().await
    });
    let path = SocketPath::new();
    start_daemon(&path, claude);

    let thread = converse_in_time(&path.0, &["First"]).await;

    let kinds: Vec<_> = conversation(&thread).iter().map(|&(kind, text, _)| (kind, text)).collect();
    assert_eq!(kinds, [(UserMessage, "First"), (AssistantText, "One"), (PermissionRequest, "Bash ls")]);
}

/// The conversation with one adapter that answers "One" and then "Two", writing `not_utf8`, a line that is not
/// UTF-8, after the first of the first turn's lines.
async fn answered_writing_in_the_turn(not_utf8: &'static [u8]) -> Thread {
    let claude = through_small_pipes(1 << 16, move |mut lines, mut output| async move {
        let (_options, message) = (next(&mut lines).await, next(&mut lines).await);
        let (turn, uuid) = (reply("One"), message["uuid"].as_str().unwrap().to_owned());
        write(&mut output, &turn[..1], &uuid).await;
        output.write_all(not_utf8).await.unwrap();
        write(&mut output, &turn[1..], &uuid).await;
        let message = next(&mut lines).await;
        write(&mut output, &reply("Two"), message["uuid"].as_str().unwrap()).await;
        let _open = (lines, output);
        std::future::pending().await
    });
    let path = SocketPath::new();
    start_daemon(&path, claude);
    converse_in_time(&path.0, &["First", "Second"]).await
}

/// A line from the adapter that is not UTF-8 is passed over by itself, and the turn goes on, as does the adapter.
#[tokio::test(flavor = "multi_thread")]
async fn a_line_that_is_not_utf8_in_a_turn_is_passed_over_and_the_turn_goes_on() {
    let thread = answered_writing_in_the_turn(b"not \xc3 UTF-8\n").await;

    assert_eq!(conversation(&thread), ANSWERED);
}

/// Between turns too, a line that is not UTF-8 is passed over as the daemon listens to the adapter, and the next
/// message goes to the same adapter. The adapter asks permission after the line, and is denied only once the daemon
/// has read past it, before the next message is sent; what the adapter wrote is read as a message is delivered only
/// as its own unit test says.
#[tokio::test(flavor = "multi_thread")]
async fn a_line_that_is_not_utf8_between_turns_is_passed_over_and_the_adapter_is_kept() {
    let read_past = Arc::new(tokio::sync::Notify::new());
    let claude = through_small_pipes(1 << 16, {
        let read_past = Arc::clone(&read_past);
        move |mut lines, mut output| async move {
            let (_options, message) = (next(&mut lines).await, next(&mut lines).await);
            write(&mut output, &reply("One"), message["uuid"].as_str().unwrap()).await;
            output.write_all(b"not \xc3 UTF-8\n").await.unwrap();
            write(&mut output, &[asks_for_ls(1)], "").await;
            assert_eq!(next(&mut lines).await, unaskable(1));
            read_past.notify_one();
            let message = next(&mut lines).await;
            write(&mut output, &reply("Two"), message["uuid"].as_str().unwrap()).await;
            let _open = (lines, output);
            std::future::pending().await
        }
    });
    let path = SocketPath::new();
    start_daemon(&path, claude);
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;

    client.exchange(&mut thread, "First").await;
    let read = tokio::time::timeout(Duration::from_secs(5), read_past.notified()).await;
    client.exchange(&mut thread, "Second").await;

    assert!(read.is_ok(), "the daemon did not read past the line between turns");
    assert_eq!(conversation(&thread), ANSWERED);
}

/// Nor does sending a line hold up reading: an adapter that writes more than its output holds while it is not
/// reading what it is sent is still read, and the interrupt sent meanwhile reaches it once it reads again.
#[tokio::test(flavor = "multi_thread")]
async fn an_adapter_that_writes_while_not_reading_is_still_read_and_hears_the_interrupt_once_it_reads() {
    let pieces = 1000;
    let (go, told) = tokio::sync::oneshot::channel::<()>();
    let claude = through_small_pipes(8, move |mut lines, mut output| async move {
        let (_options, message) = (next(&mut lines).await, next(&mut lines).await);
        let uuid = message["uuid"].as_str().unwrap().to_owned();
        write(&mut output, &partial(), &uuid).await;
        told.await.unwrap();
        let piece = json!({"type": "stream_event", "parent_tool_use_id": null,
            "event": {"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "x"}}});
        write(&mut output, &vec![piece.to_string(); pieces], &uuid).await;
        let why = match next(&mut lines).await {
            line if line == json!({"type": "interrupt"}) => "Request was aborted.".to_owned(),
            line => format!("The adapter was sent {line} instead of the interrupt."),
        };
        let stopped = json!({"type": "result", "subtype": "error_during_execution", "is_error": true, "errors": [why]});
        write(&mut output, &[named(stopped).to_string()], &uuid).await;
        let _open = (lines, output);
        std::future::pending().await
    });
    let path = SocketPath::new();
    start_daemon(&path, claude);
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;

    client
        .send(ClientMessage::Send { thread: thread.id, text: "First".to_owned(), send_id: SendId::new().unwrap() })
        .await;
    client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.text == "Partial")).await;
    client.send(ClientMessage::Interrupt { thread: thread.id, turn: ItemId(0) }).await;
    go.send(()).unwrap();
    client.settle(&mut thread).await;

    let said = format!("Partial{}", "x".repeat(pieces));
    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "First", false),
            (AssistantText, said.as_str(), true),
            (Interruption, "You interrupted this turn.", false),
        ]
    );
}

/// A turn Claude started by itself ends at a result that, like the line that began it, names no message. One that
/// names a message is of that message's turn, which has ended, and ends nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_turn_claude_starts_by_itself_ends_only_at_a_result_of_its_own() {
    let mut first = reply("One");
    first.push(notified("Command \"Wait\" completed"));
    let mut woken = own_turn(Some("Woken"), succeeded());
    let own = woken.pop().unwrap();
    woken.extend([
        json!({"type": "result", "subtype": "success", "is_error": false, "result": "One",
            "user_message_uuid": "an-earlier-message", "user_message_uuids": ["an-earlier-message"]})
        .to_string(),
        unnamed_reply("More"),
        own,
    ]);
    first.extend(woken);
    let path = SocketPath::new();
    start_daemon(&path, scripted(vec![vec![first, reply("Two")]], Arc::default()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;

    client
        .send(ClientMessage::Send { thread: thread.id, text: "First".to_owned(), send_id: SendId::new().unwrap() })
        .await;
    for _ in 0..2 {
        client.events_until_turn_completes(thread.id).await.iter().for_each(|event| thread.apply(event));
    }
    client.exchange(&mut thread, "Second").await;

    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "First", false),
            (AssistantText, "One", false),
            (Wake, "Command \"Wait\" completed", false),
            (AssistantText, "Woken", false),
            (AssistantText, "More", false),
            (UserMessage, "Second", false),
            (AssistantText, "Two", false),
        ]
    );
}

/// A turn Claude starts by itself asks the user's permission as any turn does, and the answer reaches Claude.
#[tokio::test(flavor = "multi_thread")]
async fn a_turn_claude_starts_by_itself_asks_permission_and_hears_the_answer() {
    let mut first = reply("One");
    first.extend([notified("Command \"Wait\" completed"), init().to_string()]);
    first.push(
        json!({"type": "assistant", "parent_tool_use_id": null, "message": {"id": "m", "content": [
            {"type": "tool_use", "id": "toolu_1", "name": "Bash", "input": {"command": "ls"}}
        ]}})
        .to_string(),
    );
    first.push(
        json!({"type": "permission_request", "id": 1, "tool_name": "Bash", "input": {"command": "ls"},
            "options": {"toolUseID": "toolu_1"}})
        .to_string(),
    );
    let ran = vec![
        json!({"type": "user", "parent_tool_use_id": null, "message": {"role": "user", "content": [
            {"type": "tool_result", "tool_use_id": "toolu_1", "content": "notes.txt", "is_error": false}
        ]}})
        .to_string(),
        reply("Listed")[1].clone(),
        own_turn(None, succeeded()).pop().unwrap(),
    ];
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(vec![vec![first, ran, reply("Two")]], given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;

    client
        .send(ClientMessage::Send { thread: thread.id, text: "First".to_owned(), send_id: SendId::new().unwrap() })
        .await;
    client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.kind == PermissionRequest)).await;
    let asked = thread.items.iter().find(|item| item.kind == PermissionRequest).unwrap().id;
    client.send(ClientMessage::Answer { thread: thread.id, item: asked, answer: Answer::Allow }).await;
    client.settle(&mut thread).await;
    client.exchange(&mut thread, "Second").await;

    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "First", false),
            (AssistantText, "One", false),
            (Wake, "Command \"Wait\" completed", false),
            (ToolCall, "Bash ls", false),
            (PermissionRequest, "Bash ls", false),
            (AssistantText, "Listed", false),
            (UserMessage, "Second", false),
            (AssistantText, "Two", false),
        ]
    );
    let allowed = json!({"type": "permission_result", "id": 1,
        "result": {"behavior": "allow", "updatedInput": {"command": "ls"}}});
    let launches: Vec<_> = given.lock().unwrap().iter().map(|launch| without_ids(launch)).collect();
    assert_eq!(launches, [vec![options(None), user("First"), allowed, user("Second")]]);
}

/// The user interrupts a turn Claude started by itself by naming what opened it, and Claude is told, as for any turn.
#[tokio::test(flavor = "multi_thread")]
async fn a_turn_claude_starts_by_itself_is_interrupted_by_naming_what_opened_it() {
    let mut first = reply("One");
    first.push(notified("Command \"Wait\" completed"));
    let mut own = partial();
    own[0] = init().to_string();
    first.extend(own);
    let stopped = json!({"type": "result", "subtype": "error_during_execution", "is_error": true,
        "errors": ["Request was aborted."], "origin": {"kind": "task-notification"}});
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(vec![vec![first, vec![stopped.to_string()], reply("Two")]], given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;

    client
        .send(ClientMessage::Send { thread: thread.id, text: "First".to_owned(), send_id: SendId::new().unwrap() })
        .await;
    client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.text == "Partial")).await;
    let woken = thread.running_turn.unwrap();
    client.send(ClientMessage::Interrupt { thread: thread.id, turn: woken }).await;
    client.settle(&mut thread).await;
    client.exchange(&mut thread, "Second").await;

    assert_eq!(thread.items.iter().find(|item| item.id == woken).map(|item| item.kind), Some(Wake));
    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "First", false),
            (AssistantText, "One", false),
            (Wake, "Command \"Wait\" completed", false),
            (AssistantText, "Partial", true),
            (Interruption, "You interrupted this turn.", false),
            (UserMessage, "Second", false),
            (AssistantText, "Two", false),
        ]
    );
    let launches: Vec<_> = given.lock().unwrap().iter().map(|launch| without_ids(launch)).collect();
    assert_eq!(launches, [vec![options(None), user("First"), json!({"type": "interrupt"}), user("Second")]]);
}

/// Follows `thread` until a request asks, and allows it.
async fn allow_the_request(client: &mut Client, thread: &mut Thread) {
    let asking = |thread: &Thread| {
        thread
            .items
            .iter()
            .find(|item| item.kind == PermissionRequest && item.state == ItemState::Open)
            .map(|item| item.id)
    };
    client.follow_until(thread, |thread| asking(thread).is_some()).await;
    let item = asking(thread).unwrap();
    client.send(ClientMessage::Answer { thread: thread.id, item, answer: Answer::Allow }).await;
}

/// Whether the turn running in `thread` is one the agent started by itself.
fn woken(thread: &Thread) -> bool {
    let opened = |turn| thread.items.iter().any(|item| item.id == turn && item.kind == Wake);
    thread.running_turn.is_some_and(opened)
}

/// A real session with Claude, recorded by tapping the lines between the daemon and its adapter, in a throwaway
/// conversation in a scratch folder: Claude runs a command in the background and stops, and wakes by itself when it
/// finishes; again, with a message sent while the turn it woke for runs; and again, with that turn interrupted. Each
/// turn's items replay in their own turn, the waiting message is answered once, by its own turn, and the interrupt
/// reaches Claude. The recording keeps nothing of the account, the machine, or the user's configuration: paths, the
/// session's and every message's and call's identifiers, and all but what Null Code reads of `init`, the rate limit,
/// and each result, were replaced or left out, and each tool's streamed input was joined into one piece.
#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_session_in_which_claude_wakes_by_itself_replays_each_turn_in_its_own_turn() {
    let recording = Recording::read_recorded("nullcode/self_started_turns.jsonl");
    let (prompts, expected) = (recording.prompts(), recording.sent.clone());
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(recording.processes, given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;
    let send =
        |text: &String| ClientMessage::Send { thread: thread.id, text: text.clone(), send_id: SendId::new().unwrap() };
    let (wait, again, ok, last) = (send(&prompts[0]), send(&prompts[1]), send(&prompts[2]), send(&prompts[3]));

    client.send(wait).await;
    allow_the_request(&mut client, &mut thread).await;
    client.follow_until(&mut thread, woken).await;
    client.settle(&mut thread).await;
    client.send(again).await;
    allow_the_request(&mut client, &mut thread).await;
    client.follow_until(&mut thread, woken).await;
    client.send(ok).await;
    client.settle(&mut thread).await;
    client.send(last).await;
    allow_the_request(&mut client, &mut thread).await;
    client.follow_until(&mut thread, woken).await;
    client.send(ClientMessage::Interrupt { thread: thread.id, turn: thread.running_turn.unwrap() }).await;
    client.settle(&mut thread).await;

    let bash = "Bash timeout 20 tail -f /dev/null; echo marker-done";
    let waiting = "The command is running in the background. I'm waiting for its completion notification and will not \
                   check on it in the meantime.";
    let woke = "Background command \"Wait 20 seconds, then print a marker\" completed (exit code 0)";
    let asked = |prompt: &str| {
        [(UserMessage, prompt.to_owned()), (ToolCall, bash.to_owned()), (PermissionRequest, bash.to_owned())]
            .into_iter()
            .chain([(AssistantText, waiting.to_owned()), (Wake, woke.to_owned())])
    };
    let mut turns: Vec<(ItemKind, String)> = asked(&prompts[0]).collect();
    turns.extend([
        (ToolCall, "Read /tmp/claude/tasks/task1.output".to_owned()),
        (
            AssistantText,
            "The background command finished: `timeout` ended the `tail` after 20 seconds, then `echo` printed \
             `marker-done`, and the whole thing exited with code 0."
                .to_owned(),
        ),
    ]);
    turns.extend(asked(&prompts[1]));
    turns.extend([
        (ToolCall, "Read /tmp/claude/tasks/task2.output".to_owned()),
        (
            AssistantText,
            "The second run finished the same way: `timeout` ended the `tail` after 20 seconds, `echo` printed \
             `marker-done`, and it exited with code 0."
                .to_owned(),
        ),
        (UserMessage, "Reply with the single word ok.".to_owned()),
        (AssistantText, "ok".to_owned()),
    ]);
    turns.extend(asked(&prompts[3]));
    turns.push((Interruption, "You interrupted this turn.".to_owned()));
    let conversation = conversation(&thread);
    let shown: Vec<_> = conversation.iter().map(|&(kind, text, _)| (kind, text.to_owned())).collect();
    assert_eq!(shown, turns);
    assert!(conversation.iter().all(|&(_, _, failed)| !failed), "{conversation:#?}");
    let launches: Vec<_> = given.lock().unwrap().iter().map(|launch| without_ids(launch)).collect();
    assert_eq!(launches, [[vec![options(None)], expected].concat()], "the daemon's lines differ from the recording's");
}

/// Set for the copy of a test whose daemon's stderr the test reads.
const LOGGING: &str = "NULLCODE_TEST_LOGGING";

/// What an adapter writes to its stderr may quote the conversation, so it never reaches the daemon's log; the end
/// of it says why the adapter failed, so a turn it fails shows that.
#[test]
fn an_adapters_stderr_is_shown_in_a_turn_it_fails_and_never_in_the_daemons_log() {
    if std::env::var_os(LOGGING).is_some() {
        let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
        let (thread, _) = runtime.block_on(two_turns_through_processes("complains"));
        let conversation = conversation(&thread);
        assert_eq!(conversation[..2], [(UserMessage, "First", false), (AssistantText, "Partial", true)]);
        let (kind, why, _) = conversation[2];
        assert_eq!(kind, Failure);
        assert!(why.contains("exit status: 3") && why.ends_with("MARKER-7Q complaint 99"), "{why}");
        assert!(!why.contains("complaint 0\n"), "more of stderr was kept than the end: {why}");
        assert_eq!(conversation[3..], [(UserMessage, "Second", false), (AssistantText, "Partial reply", false)]);
        return;
    }

    let name = "an_adapters_stderr_is_shown_in_a_turn_it_fails_and_never_in_the_daemons_log";
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture"])
        .env(LOGGING, "1")
        .output()
        .unwrap();

    let (stdout, stderr) = (String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    assert!(output.status.success(), "the copy failed:\n{stdout}\n{stderr}");
    assert!(!stderr.contains("MARKER"), "the adapter's stderr reached the daemon's log:\n{stderr}");
    let noted = "nullcoded: Claude's adapter for thread 1 wrote to its stderr, which is left out of the log\n";
    assert_eq!(stderr.matches(noted).count(), 1, "the log does not say so once:\n{stderr}");
}

/// The daemon's log holds no conversation content, so a line from Claude's adapter that is passed over, between
/// turns or in one, is described there by where it was and how it failed, never by anything it held, not even its
/// kind.
#[test]
fn a_line_from_claudes_adapter_that_is_passed_over_is_logged_by_where_and_how_never_by_what_it_holds() {
    if std::env::var_os(LOGGING).is_some() {
        let mut first = reply("One");
        first.extend(
            [
                r#"{"type":"MARKER-7Q"}"#,
                r#"{"type":"system","subtype":"MARKER-7Q"}"#,
                "MARKER-7Q",
                r#"{"type":"system"}"#,
            ]
            .map(str::to_owned),
        );
        let mut second = reply("Two");
        second.splice(
            1..1,
            [
                r#"{"type":"result","subtype":"MARKER-7Q","is_error":"MARKER-7Q"}"#.to_owned(),
                "MARKER-7Q".to_owned(),
                json!({"type": "assistant", "parent_tool_use_id": null, "message": {"id": "x", "content": [
                    {"type": "text", "text": ["MARKER-7Q"]}
                ]}})
                .to_string(),
            ],
        );
        let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
        let thread = runtime.block_on(async {
            let path = SocketPath::new();
            start_daemon(&path, scripted(vec![vec![first, second]], Arc::default()));
            converse_in_time(&path.0, &["First", "Second"]).await
        });
        assert_eq!(conversation(&thread), ANSWERED);
        return;
    }

    let name = "a_line_from_claudes_adapter_that_is_passed_over_is_logged_by_where_and_how_never_by_what_it_holds";
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture"])
        .env(LOGGING, "1")
        .output()
        .unwrap();

    let (stdout, stderr) = (String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    assert!(output.status.success(), "the copy failed:\n{stdout}\n{stderr}");
    assert!(!stderr.contains("MARKER"), "a line's own words reached the daemon's log:\n{stderr}");
    let between = stderr.lines().filter(|line| line.ends_with("from Claude's adapter between turns")).count();
    let within =
        stderr.lines().filter(|line| line.starts_with("nullcoded: skipped") && line.ends_with("adapter")).count();
    assert_eq!((between, within), (4, 1), "not each line passed over is logged once:\n{stderr}");
    let undecoded = stderr.matches("nullcoded: skipped a line from Claude's adapter, which is").count();
    assert_eq!(undecoded, 2, "not each line that could not be read is logged once:\n{stderr}");
}

/// A line from the adapter that is not UTF-8 is logged in fixed words and the adapter's name alone: nothing of the
/// line, not its bytes, its length, or where in it the fault was.
#[test]
fn a_line_that_is_not_utf8_is_logged_by_who_wrote_it_alone() {
    if std::env::var_os(LOGGING).is_some() {
        let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
        let thread = runtime.block_on(answered_writing_in_the_turn(b"MARKER-7Q \xc3 MARKER-7Q\n"));
        assert_eq!(conversation(&thread), ANSWERED);
        return;
    }

    let name = "a_line_that_is_not_utf8_is_logged_by_who_wrote_it_alone";
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture"])
        .env(LOGGING, "1")
        .output()
        .unwrap();

    let (stdout, stderr) = (String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    assert!(output.status.success(), "the copy failed:\n{stdout}\n{stderr}");
    assert!(!stderr.contains("MARKER"), "the line's own bytes reached the daemon's log:\n{stderr}");
    let logged: Vec<_> = stderr.lines().filter(|line| line.contains("UTF-8")).collect();
    assert_eq!(logged, ["nullcoded: Claude's adapter wrote a line that is not UTF-8"], "{stderr}");
}

/// A Claude whose adapters are [`STAND_IN`] processes that record their options in `launches`, the first of which
/// stops as `first` says.
fn stand_in(launches: &Path, first: &str) -> Claude {
    let (launches, first, sent) = (launches.to_owned(), first.to_owned(), sent_beside(launches));
    let command = move || {
        let mut command = Command::new("sh");
        command.args(["-c", STAND_IN, "stand-in"]).arg(&launches).arg(&first).arg(&sent);
        command
    };
    Claude::spawning(command, [("PATH".into(), std::env::var_os("PATH").unwrap())], Some(PROGRAM.to_owned()))
}

/// The agents of a daemon whose `claude` runs [`STAND_IN`] processes that record their options in `launches`.
fn stand_in_agents(launches: &Path) -> Agents {
    let claude = stand_in(launches, "lasts");
    Agents::new().register("claude", move |folder, kept| Box::new(claude.agent(folder, kept)))
}

/// What the daemon keeps of a session must outlive the daemon, or a restart would start Claude afresh.
#[test]
fn a_thread_reopened_after_the_daemon_stops_resumes_its_claude_session() {
    let path = SocketPath::new();
    let launches = path.0.with_file_name("launches");
    let first = Run::start(&path, stand_in_agents(&launches));
    let before = first.block_on(async {
        let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;
        client.exchange(&mut thread, "First").await;
        thread
    });
    first.stop();

    let second = Run::start(&path, stand_in_agents(&launches));
    let (reopened, after) = second.block_on(async {
        let mut client = Client::join(&path.0).await;
        let mut thread = client.open(before.id).await;
        let reopened = thread.clone();
        client.exchange(&mut thread, "Second").await;
        (reopened, thread)
    });
    second.stop();

    let given: Vec<Value> =
        std::fs::read_to_string(&launches).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    assert_eq!(given, [spawned(options(None)), spawned(options(Some("session-1")))]);
    assert_eq!(reopened, before, "what the agent keeps reached the thread clients see");
    assert_eq!(conversation(&after)[2..], [(UserMessage, "Second", false), (AssistantText, "Partial reply", false)]);
    let file = std::fs::read_to_string(path.state().join("threads").join(format!("{}.jsonl", before.id.0))).unwrap();
    assert_eq!(file.matches("session-1").count(), 1, "the same session was kept more than once:\n{file}");
}

/// How the turn of a message ends that a daemon handed to Claude and stopped before Claude took it up.
const HANDED_BEFORE_STOPPING: &str = "The daemon stopped after handing this message to the agent, so it does not \
                                      know whether the agent took it, and has not sent it again.";

/// A daemon that stops after the message has been written to Claude and before Claude has taken it up cannot know
/// whether Claude took it. The daemon that comes back never sends it again, and its turn says so; the next message
/// goes to a new adapter, which resumes the session.
#[test]
fn a_message_handed_to_claude_as_the_daemon_stopped_is_never_sent_again_and_its_turn_says_so() {
    let path = SocketPath::new();
    let (handed, told) = std::sync::mpsc::channel();
    // It answers the first message, and says nothing of the second, keeping its pipes open.
    let launch = move || {
        let (daemon_input, input) = tokio::io::duplex(1 << 16);
        let (mut output, daemon_output) = tokio::io::duplex(1 << 16);
        let handed = handed.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(input).lines();
            let (_options, first) = (next(&mut lines).await, next(&mut lines).await);
            write(&mut output, &reply("One"), first["uuid"].as_str().unwrap()).await;
            let _second = next(&mut lines).await;
            handed.send(()).unwrap();
            let _open = (lines, output);
            std::future::pending::<()>().await
        });
        Ok(Adapter::from_pipes(daemon_input, daemon_output, "Claude's adapter"))
    };
    let silent = Claude::new(launch, Some(PROGRAM.to_owned()));
    let first =
        Run::start(&path, Agents::new().register("claude", move |folder, kept| Box::new(silent.agent(folder, kept))));
    let id = first.block_on(async {
        let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;
        client.exchange(&mut thread, "First").await;
        client
            .send(ClientMessage::Send { thread: thread.id, text: "Second".to_owned(), send_id: SendId::new().unwrap() })
            .await;
        thread.id
    });
    told.recv_timeout(Duration::from_secs(10)).expect("Claude was never sent the second message");
    first.stop();

    let given = Arc::new(Mutex::new(Vec::new()));
    let answering = scripted(vec![vec![reply("Three")]], given.clone());
    let second = Run::start(
        &path,
        Agents::new().register("claude", move |folder, kept| Box::new(answering.agent(folder, kept))),
    );
    let thread = second.block_on(async {
        let mut client = Client::join(&path.0).await;
        let mut thread = client.open(id).await;
        client.exchange(&mut thread, "Third").await;
        thread
    });
    second.stop();

    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "First", false),
            (AssistantText, "One", false),
            (UserMessage, "Second", false),
            (Failure, HANDED_BEFORE_STOPPING, false),
            (UserMessage, "Third", false),
            (AssistantText, "Three", false),
        ]
    );
    let launches: Vec<_> = given.lock().unwrap().iter().map(|launch| without_ids(launch)).collect();
    assert_eq!(launches, [vec![options(Some("s")), user("Third")]], "the message handed over was sent again");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_adapter_that_cannot_start_fails_each_turn_and_the_thread_still_takes_messages() {
    let path = SocketPath::new();
    start_daemon(&path, Claude::spawning(|| Command::new("/no/such/adapter"), [], None));

    let (thread, _) = converse(&path.0, &["First".to_owned(), "Second".to_owned()]).await;

    let kinds: Vec<_> =
        conversation(&thread).into_iter().map(|(kind, text, _)| (kind, text.split(':').next().unwrap())).collect();
    assert_eq!(
        kinds,
        [
            (UserMessage, "First"),
            (Failure, "Claude's adapter would not start"),
            (UserMessage, "Second"),
            (Failure, "Claude's adapter would not start"),
        ]
    );
}

/// Replays the recording of a real turn whose only call the user allowed and then interrupted while it ran, with
/// `changed` applied first to the lines the adapter wrote after the interrupt, and returns the thread once its turn
/// has ended.
async fn replay_interrupted_call(changed: impl FnOnce(&mut Vec<String>)) -> Thread {
    let mut recording = Recording::read_recorded("nullcode/interrupted_call.jsonl");
    changed(&mut recording.processes[0][2]);
    let (prompts, expected) = (recording.prompts(), recording.sent.clone());
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(recording.processes, given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;

    client
        .send(ClientMessage::Send { thread: thread.id, text: prompts[0].clone(), send_id: SendId::new().unwrap() })
        .await;
    allow_the_request(&mut client, &mut thread).await;
    let answered = |thread: &Thread| thread.items.iter().any(|item| item.request.is_some_and(|r| r.answer.is_some()));
    client.follow_until(&mut thread, answered).await;
    client.send(ClientMessage::Interrupt { thread: thread.id, turn: thread.running_turn.unwrap() }).await;
    client.settle(&mut thread).await;

    let launches = given.lock().unwrap().clone();
    assert_eq!(without_ids(&launches[0][1..]), expected, "the daemon's lines differ from the recording's");
    thread
}

/// The call the user interrupted, and what shows under it.
fn interrupted_call(thread: &Thread) -> (&Item, Vec<String>) {
    let call = thread.items.iter().find(|item| item.kind == ToolCall).expect("the call");
    let shown = call
        .attachments
        .iter()
        .map(|attachment| match attachment {
            Attachment::Inline { text, .. } => text.clone(),
            other => panic!("{other:?}"),
        })
        .collect();
    (call, shown)
}

/// A recorded turn, from Claude Code 2.1.332, in which the user allowed a command and interrupted it two seconds
/// into its run. Claude Code then ended the call with words of its own to Claude, which its message marks as about
/// a call that did not run as asked, rejected by the user; nothing of them shows under the call, which shows cut
/// off, and the turn says the user interrupted it. The recording keeps nothing of the account, the machine, or the
/// user's configuration: paths, the session's and every message's, call's, and request's identifiers, timestamps,
/// and usage figures were replaced or left out, as was all but what Null Code reads of `init`, the rate limit, and
/// the result.
#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_interrupted_call_shows_nothing_of_what_claude_code_tells_claude_of_it() {
    let thread = replay_interrupted_call(|_| {}).await;

    let (call, shown) = interrupted_call(&thread);
    assert_eq!(call.text, "Bash timeout 60 tail -f /dev/null");
    assert_eq!(call.state, ItemState::Failed);
    assert_eq!(shown, Vec::<String>::new(), "{thread:#?}");
    let kinds: Vec<ItemKind> = conversation(&thread).iter().map(|(kind, _, _)| *kind).collect();
    assert_eq!(kinds, [UserMessage, ToolCall, PermissionRequest, Interruption]);
}

/// A call that fails for a reason of its own shows why, though the user had asked to interrupt the turn: only
/// Claude Code's mark says a failure is its word about a call the user stopped.
#[tokio::test(flavor = "multi_thread")]
async fn a_call_that_fails_by_itself_as_the_user_interrupts_still_shows_why() {
    let thread = replay_interrupted_call(|lines| {
        let mut result: Value = serde_json::from_str(&lines[0]).unwrap();
        result.as_object_mut().unwrap().remove("tool_result_meta");
        result["tool_use_result"] = json!("Error: cat: missing: No such file or directory");
        result["message"]["content"][0]["content"] = json!("cat: missing: No such file or directory");
        lines[0] = result.to_string();
    })
    .await;

    let (call, shown) = interrupted_call(&thread);
    assert_eq!(call.state, ItemState::Failed);
    assert_eq!(shown, ["cat: missing: No such file or directory"], "{thread:#?}");
}

/// What the user chooses for a thread to run on: `model`, by the name the SDK sets it by, in `mode`.
fn chosen(model: Option<&str>, mode: RuntimeMode, plan: bool) -> Selection {
    let model =
        model.map(|id| nullcode_protocol::Model { id: id.to_owned(), name: id.to_owned(), description: String::new() });
    Selection { model, mode, plan }
}

/// Sends `text` to `thread` on what the user chose, as the interface sends a message with a choice made since the
/// last.
async fn exchange_on(client: &mut Client, thread: &mut Thread, selection: Selection, text: &str) {
    client.send(ClientMessage::Select { thread: thread.id, selection }).await;
    tokio::time::timeout(Duration::from_secs(10), client.exchange(thread, text)).await.expect("a turn never ended");
}

/// Claude Code takes a permission mode only as its query starts, so a change of mode starts Claude again in it,
/// resuming the session, as T3 Code does; a change of model is set on the Claude that runs, which answers it.
#[tokio::test(flavor = "multi_thread")]
async fn a_change_of_mode_starts_claude_again_in_it_and_a_change_of_model_is_set_on_the_claude_that_runs() {
    let set = json!({"type": "call_result", "id": 1, "result": null}).to_string();
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    // The first Claude would answer a third message, were it sent one.
    let first = vec![reply("One"), vec![set], reply("Two"), reply("Unsent")];
    start_daemon(&path, scripted(vec![first, vec![reply("Three")]], given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;

    exchange_on(&mut client, &mut thread, chosen(None, RuntimeMode::FullAccess, false), "First").await;
    exchange_on(&mut client, &mut thread, chosen(Some("sonnet"), RuntimeMode::FullAccess, false), "Second").await;
    exchange_on(&mut client, &mut thread, chosen(Some("sonnet"), RuntimeMode::ApprovalRequired, false), "Third").await;

    let replies: Vec<_> = conversation(&thread).into_iter().filter(|(kind, ..)| *kind == AssistantText).collect();
    assert_eq!(
        replies,
        [(AssistantText, "One", false), (AssistantText, "Two", false), (AssistantText, "Three", false)]
    );
    // The first Claude is noted once it sees it was let go, which may come after the second is.
    let noted = async {
        while given.lock().unwrap().len() < 2 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), noted).await.expect("the first Claude was never let go");
    let launches: Vec<_> = given.lock().unwrap().iter().map(|launch| without_ids(launch)).collect();
    let set_model = json!({"type": "set_model", "id": 1, "model": "sonnet", "fields": []});
    let mut supervised = options(Some("s"));
    supervised.as_object_mut().unwrap().remove("allowDangerouslySkipPermissions");
    (supervised["permissionMode"], supervised["model"]) = (json!("default"), json!("sonnet"));
    assert!(launches.contains(&vec![options(None), user("First"), set_model, user("Second")]), "{launches:#?}");
    assert!(launches.contains(&vec![supervised, user("Third")]), "{launches:#?}");
}

/// Where Claude Code will not bypass permissions, as where its settings forbid it, the turn says that Full access is
/// running with approval checks, and the thread keeps the mode chosen.
#[tokio::test(flavor = "multi_thread")]
async fn full_access_claude_code_will_not_grant_runs_with_a_notice_and_stays_chosen() {
    let mut turn = reply("One");
    turn[0] = {
        let mut begun = begins();
        begun["permissionMode"] = json!("default");
        begun.to_string()
    };
    let path = SocketPath::new();
    start_daemon(&path, scripted(vec![vec![turn]], Arc::default()));

    let thread = converse_in_time(&path.0, &["First"]).await;

    let kinds: Vec<_> = conversation(&thread).into_iter().map(|(kind, ..)| kind).collect();
    assert_eq!(kinds, [UserMessage, ItemKind::Notice, AssistantText]);
    assert_eq!(thread.selection, Some(chosen(None, RuntimeMode::FullAccess, false)));
}

/// Planning, Claude runs in plan mode, and asking to leave it, it is shown to propose its plan, which the user reads,
/// and is told to wait for the user, as T3 Code tells it, rather than asking the user.
#[tokio::test(flavor = "multi_thread")]
async fn claude_asking_to_leave_plan_mode_shows_its_plan_and_is_told_to_wait() {
    let request = json!({"type": "permission_request", "id": 4, "tool_name": "ExitPlanMode",
        "input": {"plan": "1. Read the code.\n2. Change it."}, "options": {"toolUseID": "toolu_plan"}});
    let mut turn = reply("Waiting.");
    let ended = turn.split_off(1);
    turn.push(request.to_string());
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(vec![vec![turn, ended]], given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;

    exchange_on(&mut client, &mut thread, chosen(None, RuntimeMode::FullAccess, true), "Plan it").await;

    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "Plan it", false),
            (AssistantText, "1. Read the code.\n2. Change it.", false),
            (AssistantText, "Waiting.", false)
        ]
    );
    let launch = given.lock().unwrap()[0].clone();
    assert_eq!((&launch[0]["permissionMode"], &launch[2]["id"]), (&json!("plan"), &json!(4)));
    assert_eq!(launch[2]["result"]["behavior"], "deny");
}

/// In Full access, a command Claude Code's check of removals flags is denied without asking the user, and Claude is
/// given the check's warning, as T3 Code does.
#[tokio::test(flavor = "multi_thread")]
async fn a_removal_claude_code_flags_in_full_access_is_denied_with_its_warning_without_asking() {
    let warning = "Dangerous rm operation detected: rm -rf /";
    let request = json!({"type": "permission_request", "id": 2, "tool_name": "Bash", "input": {"command": "rm -rf /"},
        "options": {"toolUseID": "toolu_rm", "decisionReason": format!("\u{1b}[1m{warning}\u{1b}[0m")}});
    let mut turn = reply("Kept it.");
    let ended = turn.split_off(1);
    turn.push(request.to_string());
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(vec![vec![turn, ended]], given.clone()));

    let thread = converse_in_time(&path.0, &["Remove it"]).await;

    assert_eq!(conversation(&thread), [(UserMessage, "Remove it", false), (AssistantText, "Kept it.", false)]);
    let denied = given.lock().unwrap()[0][2].clone();
    assert_eq!((&denied["id"], &denied["result"]["behavior"]), (&json!(2), &json!("deny")));
    let told = denied["result"]["message"].as_str().unwrap();
    assert!(told.ends_with(warning), "Claude was not given the warning: {told}");
}

/// The models offered are those Claude's own program lists, but its `default`, which names none, and with nothing
/// of what Claude says beside them, such as the account; they are asked for once, while the daemon runs.
#[tokio::test(flavor = "multi_thread")]
async fn the_models_offered_are_claudes_own_but_its_default_and_are_asked_for_once() {
    let listed = json!({"type": "call_result", "id": 1, "result": [
        {"value": "default", "displayName": "Default (recommended)", "description": "Opus 5"},
        {"value": "sonnet", "displayName": "Sonnet", "description": "Fast"},
    ]});
    let path = SocketPath::new();
    start_daemon(&path, scripted(vec![vec![vec![listed.to_string()]]], Arc::default()));
    let (mut client, thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;

    let mut lists = Vec::new();
    for _ in 0..2 {
        client.send(ClientMessage::Models { thread: thread.id }).await;
        match client.message().await {
            Some(DaemonMessage::Models { models, .. }) => lists.push(models),
            other => panic!("the daemon did not list the models: {other:?}"),
        }
    }

    let sonnet = nullcode_protocol::Model { id: "sonnet".into(), name: "Sonnet".into(), description: "Fast".into() };
    let models = nullcode_protocol::ModelList::Listed { models: vec![sonnet] };
    assert_eq!(lists, [models.clone(), models]);
}
