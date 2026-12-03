//! Claude's agent, driven over the daemon's real socket. Recorded sessions replay through stand-ins for the
//! adapter, and small shell scripts stand in for an adapter process that dies.

mod client;

use ItemKind::{
    AssistantText, Failure, Interruption, PermissionRequest, Question, Thinking, ToolCall, UserMessage, Wake,
};
use client::{Client, Run, SocketPath, temp_folder};
use lithium_protocol::{
    AccountChange, Answer, Attachment, Bytes, ClientMessage, CommandList, DaemonMessage, Heard, Item, ItemId, ItemKind,
    ItemState, Limit, Limits, ModelList, Organize, Reply, Request, RuntimeMode, Selection, SendId, Setting, Settings,
    Takes, TaskStatus, Thread, ThreadEvent, ThreadId, Upload, Used, Window,
};
use lithiumd::{Adapter, Agents, Claude, Commander, Lister, Provided, Provider};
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
        Agents::new().register_choosing(
            "claude",
            {
                let claude = claude.clone();
                move |folder, kept| Box::new(claude.agent(folder, kept))
            },
            claude.lister(),
        ),
    );
}

/// Starts a thread on Claude and sends it `prompts` one turn apart, returning the thread after them and every
/// event that built it.
async fn converse(path: &Path, prompts: &[String]) -> (Thread, Vec<ThreadEvent>) {
    let prompts: Vec<_> = prompts.iter().map(|prompt| (prompt.clone(), 1)).collect();
    converse_in(path, RuntimeMode::FullAccess, &prompts).await
}

/// As [`converse`], with `mode` chosen for the thread before the first prompt, and with each prompt the number of
/// turns to wait for once it is sent.
async fn converse_in(path: &Path, mode: RuntimeMode, prompts: &[(String, usize)]) -> (Thread, Vec<ThreadEvent>) {
    let (mut client, mut thread) = Client::with_thread(path, "claude", &temp_folder()).await;
    let selection = Some(Selection { mode, ..Selection::default() });
    let mut events = Vec::new();
    for (prompt, turns) in prompts {
        let (text, send_id, selection) = (prompt.clone(), SendId::new().unwrap(), selection.clone());
        client
            .send(ClientMessage::Send {
                steer: None,
                attachments: Vec::new(),
                thread: thread.id,
                text,
                send_id,
                selection,
            })
            .await;
        for _ in 0..*turns {
            for event in client.events_until_turn_completes(thread.id).await {
                thread.apply(&event);
                events.push(event);
            }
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

/// `options` as an adapter was given them, for comparing with [`options`]: without the guidance Lithium adds to
/// Claude's prompt, whose words are the daemon's and not these tests' to hold.
fn unguided(mut options: Value) -> Value {
    let prompt = options["systemPrompt"].as_object_mut().unwrap();
    prompt.remove("append").expect("Claude's prompt has Lithium's guidance added");
    options
}

/// The options each [`STAND_IN`] process recorded in `launches` was given, as [`unguided`] gives them.
fn launched(launches: &Path) -> Vec<Value> {
    let lines = std::fs::read_to_string(launches).unwrap();
    lines.lines().map(|line| unguided(serde_json::from_str(line).unwrap())).collect()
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

/// Whether the Claude Code of `version` names in each turn's result the message the turn answers, as it does from
/// 2.1.246.
fn names_its_turns(version: &str) -> bool {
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
    /// Lithium answers.
    sent: Vec<Value>,
    /// For each adapter process in turn, for each line it was sent after the options, the lines it wrote in answer,
    /// exactly as recorded but for the identifier of the message last sent, which is [`MESSAGE_UUID`].
    processes: Vec<Vec<Vec<String>>>,
    /// For each user message, how many turns Claude began by itself after the one that answered it.
    woken: Vec<usize>,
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

/// The message Lithium's answer carries when the user denies a request.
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
        let mut recording = Self { sent: Vec::new(), processes: Vec::new(), woken: Vec::new() };
        let mut requests = 0;
        let mut message_uuid = None;
        for line in transcript.lines() {
            let line: TranscriptLine = serde_json::from_str(line).unwrap();
            let frame = line.frame.map(RawValue::get);
            match (line.kind, line.label.split(':').next().unwrap()) {
                ("expect_outbound", "query.open") => recording.processes.push(Vec::new()),
                ("expect_outbound", "prompt.offer") => {
                    let mut offer: Value = serde_json::from_str(frame.unwrap()).unwrap();
                    // An identifier T3 Code's client chose for its message, where Lithium chooses its own.
                    let uuid = offer["message"].as_object_mut().unwrap().remove("uuid");
                    message_uuid = uuid.and_then(|uuid| Some(uuid.as_str()?.to_owned()));
                    recording.sent.push(offer["message"].take());
                    recording.processes.last_mut().unwrap().push(Vec::new());
                    recording.woken.push(0);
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
                    // Each of these turns answers the message just sent, but for those the recording says Claude
                    // began by itself, as when a task of its own in the background ended. A result names the message
                    // only if it was sent with an identifier, as T3 Code did not always send one. A Claude Code too
                    // old to name its turns replays as the version Lithium's own recording was made with, naming the
                    // message in the line that begins the turn, as that version does.
                    let woke = line.label.starts_with("result:background-wake");
                    if woke {
                        *recording.woken.last_mut().unwrap() += 1;
                    }
                    let mut line: Value = serde_json::from_str(&frame).unwrap();
                    if line["type"] == "result" && line.get("user_message_uuid").is_none() && !woke {
                        frame = named(line.take()).to_string();
                    } else if line["type"] == "system"
                        && line["subtype"] == "init"
                        && !names_its_turns(line["claude_code_version"].as_str().unwrap())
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

    /// Reads the session at `path`, under the fixtures, as Lithium records one: each line is either `sent`, a line
    /// the daemon sent its one adapter after the options, or `written`, a line the adapter wrote, in the order they
    /// passed.
    fn read_recorded(path: &str) -> Self {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/claude").join(path);
        let recorded = std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
        let mut recording = Self { sent: Vec::new(), processes: vec![Vec::new()], woken: Vec::new() };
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
        self.replay_at(&SocketPath::new()).await
    }

    /// Replays the recording as [`Self::replay`] does, through a daemon serving at `path`.
    async fn replay_at(self, path: &SocketPath) -> (Thread, Vec<ThreadEvent>, Vec<Vec<Value>>) {
        let woken = self.woken.iter().chain(std::iter::repeat(&0));
        let prompts: Vec<_> =
            self.prompts().into_iter().zip(woken).map(|(prompt, woken)| (prompt, 1 + woken)).collect();
        let mode = self.mode();
        let given = Arc::new(Mutex::new(Vec::new()));
        start_daemon(path, scripted(self.processes, given.clone()));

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
/// it gone. A process the daemon lets go of before its last turn is noted once it is let go. The daemon's calls for
/// the account's usage limits it passes over, as [`sent`] does.
async fn play(
    turns: Vec<Vec<String>>,
    input: DuplexStream,
    mut output: DuplexStream,
    given: Arc<Mutex<Vec<Vec<Value>>>>,
) {
    let (last, earlier) = turns.split_last().expect("a recorded process answers at least one message");
    let mut lines = BufReader::new(input).lines();
    let mut launch = vec![unguided(next(&mut lines).await)];
    let sent_before =
        given.lock().unwrap().iter().flatten().filter_map(|line| line["uuid"].as_str()).next_back().map(str::to_owned);
    let (mut uuid, mut before) = (sent_before.unwrap_or_default(), String::new());
    let mut read = async |lines: &mut Lines<_>, launch: &mut Vec<Value>| {
        let line = sent(lines).await?;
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

/// The next line the daemon sends, as [`sent`] reads it.
async fn next(lines: &mut Lines<BufReader<DuplexStream>>) -> Value {
    sent(lines).await.expect("the daemon sent a line")
}

/// The next line the daemon sends, or `None` once it sends no more, passing over its calls for the account's usage
/// limits, which go unanswered, as Claude Code may leave them, so that each line a test scripts an answer to is one
/// the daemon would send whatever the account.
async fn sent(lines: &mut Lines<BufReader<DuplexStream>>) -> Option<Value> {
    loop {
        let line: Value = serde_json::from_str(&lines.next_line().await.unwrap()?).unwrap();
        if line["type"] != "usage" {
            return Some(line);
        }
    }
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

    client
        .send(ClientMessage::Send {
            steer: None,
            thread: thread.id,
            text: prompt.clone(),
            send_id: SendId::new().unwrap(),
            selection: None,
            attachments: Vec::new(),
        })
        .await;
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
    let (thread, asked, sent, expected) = replay_answered(path, answer).await;
    assert_eq!(sent, expected, "the daemon's lines differ from the recording's");
    (thread, asked)
}

/// Replays the recorded session at `path`, answering its first request as `answer`, and returns the thread, the
/// request, what the daemon sent the adapter after the options, and what the recording's client sent.
async fn replay_answered(path: &str, answer: Answer) -> (Thread, Item, Vec<Value>, Vec<Value>) {
    let recording = Recording::read(path);
    let (prompt, expected) = (recording.prompts().remove(0), recording.sent.clone());
    let selection = Some(Selection { mode: recording.mode(), ..Selection::default() });
    let given = Arc::new(Mutex::new(Vec::new()));
    let socket = SocketPath::new();
    start_daemon(&socket, scripted(recording.processes, given.clone()));
    let (mut client, mut thread) = Client::with_thread(&socket.0, "claude", &temp_folder()).await;

    client
        .send(ClientMessage::Send {
            steer: None,
            thread: thread.id,
            text: prompt,
            send_id: SendId::new().unwrap(),
            selection,
            attachments: Vec::new(),
        })
        .await;
    let asked = |thread: &Thread| thread.items.iter().any(|item| item.kind == PermissionRequest);
    client.follow_until(&mut thread, asked).await;
    let asked = thread.items.iter().find(|item| item.kind == PermissionRequest).unwrap().clone();
    client.send(ClientMessage::Answer { thread: thread.id, item: asked.id, answer }).await;
    client.settle(&mut thread).await;

    let launches = given.lock().unwrap().clone();
    (thread, asked, without_ids(&launches[0][1..]), expected)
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
    assert_eq!(
        request.request,
        Some(Request { call, answer: Some(Answer::Allow), takes: Takes { session: true, words: true } })
    );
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
    assert_eq!(
        thread.items[2].request,
        Some(Request { call, answer: Some(Answer::Deny), takes: Takes { session: true, words: true } })
    );
}

/// Denied with the user's words, Claude is told them, as T3 Code tells it, and the call fails, Claude carrying on.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_denied_with_words_tells_claude_the_words() {
    let path = "t3code/tool_call_denied_write/claude_transcript.ndjson";
    let words = "  Write it to notes.md instead\n";
    let (thread, _, sent, _) = replay_answered(path, Answer::DenyWith(words.to_owned())).await;

    let result = &sent.iter().find(|line| line["type"] == "permission_result").unwrap()["result"];
    let told = "The user declined this tool call and said:\nWrite it to notes.md instead";
    assert_eq!(result, &json!({"behavior": "deny", "message": told}));
    assert_eq!(thread.items[2].request.as_ref().unwrap().answer, Some(Answer::DenyWith(words.to_owned())));
}

/// Allowed for the session, Claude Code is given what it suggested would allow the call again, kept for the session
/// alone, so that it does not ask again in the session and writes no rule anywhere that outlasts it.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_allowed_for_the_session_keeps_what_claude_code_suggests_for_the_session_alone() {
    let rule = |destination| {
        json!({"type": "addRules", "rules": [{"toolName": "Bash", "ruleContent": "npm test"}], "behavior": "allow",
            "destination": destination})
    };
    let request = json!({"type": "permission_request", "id": 2, "tool_name": "Bash", "input": {"command": "npm test"},
        "options": {"suggestions": [rule("localSettings")]}});
    let mut turn = reply("Ran it.");
    let ended = turn.split_off(1);
    turn.push(request.to_string());
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(vec![vec![turn, ended]], given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;

    let send_id = SendId::new().unwrap();
    client
        .send(ClientMessage::Send {
            thread: thread.id,
            text: "Test".to_owned(),
            send_id,
            selection: None,
            steer: None,
            attachments: Vec::new(),
        })
        .await;
    client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.kind == PermissionRequest)).await;
    let asked = thread.items.iter().find(|item| item.kind == PermissionRequest).unwrap().id;
    client.send(ClientMessage::Answer { thread: thread.id, item: asked, answer: Answer::AllowForSession }).await;
    client.settle(&mut thread).await;

    let result = given.lock().unwrap()[0][2]["result"].clone();
    assert_eq!((&result["behavior"], &result["updatedPermissions"]), (&json!("allow"), &json!([rule("session")])));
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
        .send(ClientMessage::Send {
            steer: None,
            thread: thread.id,
            text: "First".to_owned(),
            send_id: SendId::new().unwrap(),
            selection: None,
            attachments: Vec::new(),
        })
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

/// A message sent into a running turn goes to Claude to take up next, as T3 Code steers one, with its files as a
/// message that opens a turn carries them, and is answered in that turn: Claude ending the turn on its first reply
/// before it has taken the message up ends nothing, since it answers the message next, naming it.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_sent_into_the_turn_goes_to_claude_next_and_is_answered_in_that_turn() {
    let working = reply("Working");
    let ended_before_reading = json!({
        "type": "result", "subtype": "success", "is_error": false, "result": "Working",
        "user_message_uuids": [EARLIER_UUID], "session_id": "s"
    });
    let steered = [vec![ended_before_reading.to_string()], reply("Steered")].concat();
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(vec![vec![working[..2].to_vec(), steered]], given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;

    let id = thread.id;
    let pixels = b"\x89PNG\r\n\x1a\n pixels".to_vec();
    let shot = Upload {
        name: "shot.png".to_owned(),
        media_type: "image/png".to_owned(),
        bytes: Bytes(pixels.clone()),
        pasted: false,
    };
    let send = |text: &str, steer, attachments| ClientMessage::Send {
        thread: id,
        text: text.to_owned(),
        send_id: SendId::new().unwrap(),
        selection: None,
        attachments,
        steer,
    };
    client.send(send("First", None, Vec::new())).await;
    client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.text == "Working")).await;
    client.send(send("Second", thread.running_turn, vec![shot])).await;
    tokio::time::timeout(Duration::from_secs(10), client.settle(&mut thread)).await.expect("the turn never ended");

    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "First", false),
            (AssistantText, "Working", false),
            (UserMessage, "Second", false),
            (AssistantText, "Steered", false),
        ]
    );
    let launches: Vec<_> = given.lock().unwrap().iter().map(|launch| without_ids(launch)).collect();
    let content = launches[0][2]["message"]["content"].clone();
    let source = json!({"type": "base64", "media_type": "image/png", "data": Bytes(pixels).base64()});
    assert_eq!(content[0], json!({"type": "image", "source": source}));
    let pointed = content[1]["text"].as_str().unwrap();
    assert!(pointed.starts_with("Second\n\n[Attached image \"shot.png\" is saved at: /"), "{pointed}");
    let mut steer = user("Second");
    steer["message"]["content"] = content;
    steer["priority"] = json!("next");
    assert_eq!(launches, [vec![options(None), user("First"), steer]]);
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
        .send(ClientMessage::Send {
            steer: None,
            thread: thread.id,
            text: "First".to_owned(),
            send_id: SendId::new().unwrap(),
            selection: None,
            attachments: Vec::new(),
        })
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
    assert_eq!(launched(&launches), [spawned(options(None)), spawned(options(Some("session-1")))]);
}

/// Rewound to before its second message, a thread's next message goes to a new adapter that resumes the session at
/// Claude's last message of the first turn, as T3 Code rewinds Claude.
#[tokio::test(flavor = "multi_thread")]
async fn a_thread_rewound_to_before_a_message_resumes_the_session_at_the_turn_before_it() {
    let at = |text: &str, uuid: &str| {
        let mut lines = reply(text);
        let mut whole: Value = serde_json::from_str(&lines[1]).unwrap();
        whole["uuid"] = json!(uuid);
        lines[1] = whole.to_string();
        lines
    };
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(vec![vec![at("One", "a1"), at("Two", "a2")], vec![reply("Three")]], given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;
    client.exchange(&mut thread, "First").await;
    client.exchange(&mut thread, "Second").await;

    let second = thread.turns[1];
    client.rewind(&mut thread, second, false).await;
    client.exchange(&mut thread, "Third").await;

    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "First", false),
            (AssistantText, "One", false),
            (UserMessage, "Third", false),
            (AssistantText, "Three", false)
        ]
    );
    let mut resumed = options(Some("s"));
    resumed["resumeSessionAt"] = json!("a1");
    let started: Vec<Value> = given.lock().unwrap().iter().map(|launch| launch[0].clone()).collect();
    assert_eq!(started, [options(None), resumed]);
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
            .send(ClientMessage::Send {
                steer: None,
                thread: thread.id,
                text: "First".to_owned(),
                send_id: SendId::new().unwrap(),
                selection: None,
                attachments: Vec::new(),
            })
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

/// Sends the first message to a thread on Claude, and waits until its adapter has replied in part.
async fn partly_replied(path: &Path) -> (Client, Thread) {
    let (mut client, mut thread) = Client::with_thread(path, "claude", &temp_folder()).await;
    client
        .send(ClientMessage::Send {
            steer: None,
            thread: thread.id,
            text: "First".to_owned(),
            send_id: SendId::new().unwrap(),
            selection: None,
            attachments: Vec::new(),
        })
        .await;
    client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.text == "Partial")).await;
    (client, thread)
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

    let (home, group) = (path.home(), started.group);
    let while_ending = running.stop_after(async move {
        let opened = lithiumd::Store::open(&home).map(drop);
        claude.stop().await;
        (opened, emptied(group).await)
    });

    let (opened, emptied) = while_ending;
    assert_eq!(opened.err().map(|error| error.kind()), Some(io::ErrorKind::WouldBlock), "the state was given up");
    assert!(emptied, "the adapter's group was left with a process in it");
    assert!(lithiumd::Store::open(&path.home()).is_ok(), "the daemon kept its state once it had stopped");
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
/// first reply, naming the message as Claude does. Its first launch stops as its second argument says: `dies` exits
/// partway through the reply; `complains` does too, having first written more to its stderr than the daemon keeps;
/// `exits` exits once it has replied, having already stopped reading; `swallows` takes its second message and exits
/// without a word; and `hangs` stops partway through the reply and then neither reads nor writes again. The rest start a process that would outlive them, and write their own id,
/// which is their group's, and that process's to the file named by the first argument with `.child` after it:
/// `abandons` stops partway through the reply and exits, its process writing to the file named with `.asked` whether
/// the stand-in was still unreaped when the process was asked to end; `shields` starts its process in a group of its
/// own and hangs partway through the reply, ending that group when it is asked to end itself; `ignores` hangs
/// partway through the reply, its process and it both ignoring the request to end; and `bequeaths` finishes its reply
/// and exits, its process holding its input and output open and ignoring the request to end.
/// It is POSIX sh, for macOS as for Linux: there `wc` pads its count with spaces, which arithmetic drops, and only
/// what a test reads of its stderr is written there, since each system's shell writes its own words there when a
/// child of its is killed.
const STAND_IN: &str = r#"
LAUNCHES=$1 FIRST=$2 SENT=$3
case "$FIRST" in complains) ;; *) exec 2> /dev/null ;; esac
read -r options
printf '%s\n' "$options" >> "$LAUNCHES"
launch=$(($(wc -l < "$LAUNCHES")))
first() { [ "$launch" = 1 ] && [ "$FIRST" = "$1" ]; }
read=0
# Writes the ids of the stand-in's group and of the process it started whole, before the reply it starts, so a test that
# has seen the reply finds them.
started() {
    printf '%s %s\n' "$$" "$1" > "$LAUNCHES.child.part"
    mv "$LAUNCHES.child.part" "$LAUNCHES.child"
}
while read -r message; do
    # The daemon's call for the account's usage limits, which goes unanswered.
    case "$message" in '{"type":"usage",'*) continue ;; esac
    read=$((read + 1))
    printf '%s\n' "$message" >> "$SENT"
    # The identifier the message was sent with, which Claude names its turn's lines by.
    uuid=${message#*\"uuid\":\"}
    uuid=${uuid%%\"*}
    if first swallows && [ "$read" = 2 ]; then exit 0; fi
    if first ignores; then
        trap '' TERM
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
    if first bequeaths; then
        # Once the stand-in exits after its turn, this holds its input and output open, ignoring being asked to end.
        trap '' TERM
        sleep 600 <&0 &
        started "$!"
    fi
    if first shields; then
        # As claude runs a command, in a process group of its own, which it ends when asked to end.
        own=$(node -e 'const c = require("child_process").spawn("sleep", ["600"], {detached: true, stdio: "ignore"}); console.log(c.pid); c.unref()')
        trap 'kill -TERM -- "-$own" 2> /dev/null; exit 0' TERM
        started "$own"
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
    if first dies || first abandons; then exit 3; fi
    if first hangs; then exec sleep 600; fi
    if first shields || first ignores; then while :; do sleep 1; done; fi
    printf '%s\n' '{"type":"stream_event","parent_tool_use_id":null,"event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":" reply"}}}'
    printf '%s\n' '{"type":"stream_event","parent_tool_use_id":null,"event":{"type":"content_block_stop","index":0}}'
    if first exits; then exec 0<&-; fi
    printf '{"type":"result","subtype":"success","is_error":false,"result":"Partial reply","user_message_uuid":"%s"}\n' "$uuid"
    if first exits || first bequeaths; then exit 0; fi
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
    (thread, launched(&launches), sent)
}

/// Where [`STAND_IN`] processes that record their options in `launches` record each message they are sent.
fn sent_beside(launches: &Path) -> PathBuf {
    launches.with_file_name("sent")
}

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
    assert_eq!(launched(&launches), [spawned(options(None)), spawned(options(Some("session-1")))]);
}

/// Lithium never sends a message to Claude twice. An adapter that takes a message and stops before anything came
/// back for it fails the turn, saying it stopped, and the message is not sent again; the next goes to a new adapter
/// that resumes the session.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_an_adapter_took_before_stopping_unanswered_fails_its_turn_and_is_never_sent_again() {
    let (thread, options_given, sent) = through_processes("swallows", &["First", "Second", "Third"]).await;

    assert_eq!(sent, ["First", "Second", "Third"], "not each message was sent once");
    let conversation = conversation(&thread);
    let before =
        [(UserMessage, "First", false), (AssistantText, "Partial reply", false), (UserMessage, "Second", false)];
    assert_eq!(conversation[..3], before);
    assert_eq!(conversation[3].0, Failure);
    assert!(conversation[3].1.contains("before the turn finished"), "{:?}", conversation[3].1);
    assert_eq!(conversation[4..], [(UserMessage, "Third", false), (AssistantText, "Partial reply", false)]);
    assert_eq!(options_given, [spawned(options(None)), spawned(options(Some("session-1")))]);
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
                        while let Some(line) = sent(&mut lines).await {
                            late.push(line.to_string());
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
        .send(ClientMessage::Send {
            steer: None,
            thread: thread.id,
            text: "First".to_owned(),
            send_id: SendId::new().unwrap(),
            selection: None,
            attachments: Vec::new(),
        })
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
                    steer: None,
                    thread: thread.id,
                    text: prompt.to_owned(),
                    send_id: SendId::new().unwrap(),
                    selection: None,
                    attachments: Vec::new(),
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

/// How Lithium denies a permission request it cannot put to the user.
const UNASKABLE: &str = "The user cannot be asked while no turn is running.";

/// Lithium's denial of the adapter's request `id`, since no turn is running to ask it in.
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
    assert_eq!(thread.items[2].request.as_ref().and_then(|request| request.answer.as_ref()), None);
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

/// A real session with Claude, recorded as the daemon has it with its adapter, in a throwaway conversation in a
/// scratch folder: Claude asks two questions in one call of its question tool, one of two colours and one of three
/// fruits of which several may be chosen, and is replied to with the first colour and the first two fruits. The
/// questions are asked as the turn's questions, with no call shown for them, the replies reach Claude as the tool's
/// input with its answers added, and Claude says what was chosen. The recording keeps nothing of the account, the
/// machine, or the user's configuration: paths, the session's and every message's and call's identifiers, and all but
/// what Lithium reads of `init`, the rate limit, and the result, were replaced or left out.
#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_session_in_which_claude_asks_questions_replays_with_the_replies_as_the_tools_answers() {
    let recording = Recording::read_recorded("lithium/asked_questions.jsonl");
    let (prompt, expected) = (recording.prompts().remove(0), recording.sent.clone());
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(recording.processes, given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;

    client
        .send(ClientMessage::Send {
            steer: None,
            thread: thread.id,
            text: prompt.clone(),
            send_id: SendId::new().unwrap(),
            selection: None,
            attachments: Vec::new(),
        })
        .await;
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
/// stream and message, and all but what Lithium reads of `init`, the rate limit, and the result, were left out.
#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_turn_says_what_claude_runs_on_and_how_much_of_the_plan_is_used() {
    let recording = Recording::read_recorded("lithium/settings_and_limits.jsonl");
    let prompt = recording.prompts().remove(0);
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(recording.processes, given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;
    assert_eq!((&thread.settings, &thread.limits), (&Settings::default(), &Limits::NotYetKnown));

    client.exchange(&mut thread, &prompt).await;

    let settings = Settings {
        model: Setting::new("claude-fable-5-2"),
        mode: Setting::new("default"),
        runtime_mode: Some(RuntimeMode::ApprovalRequired),
        plan: false,
    };
    assert_eq!(thread.settings, settings);
    let Limits::Heard { windows } = &thread.limits else { panic!("no limits heard: {:?}", thread.limits) };
    let week = Window { minutes: std::num::NonZeroU32::new(7 * 24 * 60).unwrap(), models: None };
    let weekly = Limit::new(week, Used::of_percent(77.0), Some(1_767_744_000)).unwrap();
    assert_eq!(windows.iter().map(|Heard { limit, .. }| limit).collect::<Vec<_>>(), [&weekly]);
}

/// As each turn ends, the daemon asks Claude Code for the plan's limits, as T3 Code asks, and hears its answer, in
/// percent and ISO 8601, window by window: the weekly window of a family of models the plan counts apart, such as
/// Fable's, shows apart from the weekly window of every model's use, so a thread does not show room left in the week
/// that Fable has none of. A window it says nothing of, and a family Lithium does not know, are not shown.
#[tokio::test(flavor = "multi_thread")]
async fn the_limits_claude_code_answers_after_a_turn_show_fables_weekly_window_apart_from_every_models() {
    let claude = through_small_pipes(1 << 16, |mut lines, mut output| async move {
        let (_options, message) = (next(&mut lines).await, next(&mut lines).await);
        write(&mut output, &reply("One"), message["uuid"].as_str().unwrap()).await;
        let asked: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        let resets = "2026-12-04T17:59:59.94+00:00";
        let limits = json!({
            "five_hour": null,
            "seven_day": {"utilization": 90, "resets_at": resets},
            "model_scoped": [
                {"display_name": "Fable", "utilization": 100, "resets_at": resets},
                {"display_name": "Unknown family", "utilization": 5, "resets_at": resets},
            ],
        });
        let answer = json!({"type": "call_result", "id": asked["id"], "result": {"rate_limits": limits}});
        write(&mut output, &[answer.to_string()], "").await;
        let _open = (lines, output);
        std::future::pending().await
    });
    let path = SocketPath::new();
    start_daemon(&path, claude);
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;

    client.exchange(&mut thread, "First").await;
    let heard = client.follow_until(&mut thread, |thread| matches!(thread.limits, Limits::Heard { .. }));
    tokio::time::timeout(Duration::from_secs(10), heard).await.expect("no limits were heard");

    let Limits::Heard { windows } = &thread.limits else { unreachable!() };
    let week = |models| Window { minutes: std::num::NonZeroU32::new(7 * 24 * 60).unwrap(), models };
    let resets = Some(1_796_407_199);
    let every = Limit::new(week(None), Used::of_percent(90.0), resets).unwrap();
    let fable = Limit::new(week(Some(lithium_protocol::Models::Fable)), Used::of_percent(100.0), resets).unwrap();
    let heard: Vec<&Limit> = windows.iter().map(|Heard { limit, .. }| limit).collect();
    assert!(heard.len() == 2 && heard.contains(&&every) && heard.contains(&&fable), "{heard:?}");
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
        .send(ClientMessage::Send {
            steer: None,
            thread: thread.id,
            text: "First".to_owned(),
            send_id: SendId::new().unwrap(),
            selection: None,
            attachments: Vec::new(),
        })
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
        .send(ClientMessage::Send {
            steer: None,
            thread: thread.id,
            text: "First".to_owned(),
            send_id: SendId::new().unwrap(),
            selection: None,
            attachments: Vec::new(),
        })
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
        .send(ClientMessage::Send {
            steer: None,
            thread: thread.id,
            text: "First".to_owned(),
            send_id: SendId::new().unwrap(),
            selection: None,
            attachments: Vec::new(),
        })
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
        .send(ClientMessage::Send {
            steer: None,
            thread: thread.id,
            text: "First".to_owned(),
            send_id: SendId::new().unwrap(),
            selection: None,
            attachments: Vec::new(),
        })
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
/// session's and every message's and call's identifiers, and all but what Lithium reads of `init`, the rate limit,
/// and each result, were replaced or left out, and each tool's streamed input was joined into one piece.
#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_session_in_which_claude_wakes_by_itself_replays_each_turn_in_its_own_turn() {
    let recording = Recording::read_recorded("lithium/self_started_turns.jsonl");
    let (prompts, expected) = (recording.prompts(), recording.sent.clone());
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(recording.processes, given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;
    let send = |text: &String| ClientMessage::Send {
        steer: None,
        thread: thread.id,
        text: text.clone(),
        send_id: SendId::new().unwrap(),
        selection: None,
        attachments: Vec::new(),
    };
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
const LOGGING: &str = "LITHIUM_TEST_LOGGING";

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
    let noted = "lithiumd: Claude's adapter for thread 1 wrote to its stderr, which is left out of the log\n";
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
        stderr.lines().filter(|line| line.starts_with("lithiumd: skipped") && line.ends_with("adapter")).count();
    assert_eq!((between, within), (4, 1), "not each line passed over is logged once:\n{stderr}");
    let undecoded = stderr.matches("lithiumd: skipped a line from Claude's adapter, which is").count();
    assert_eq!(undecoded, 2, "not each line that could not be read is logged once:\n{stderr}");
}

/// A Claude whose adapters are [`STAND_IN`] processes that record their options in `launches`, the first of which
/// stops as `first` says.
fn stand_in(launches: &Path, first: &str) -> Claude {
    let (launches, first, sent) = (launches.to_owned(), first.to_owned(), sent_beside(launches));
    let command = move || {
        let mut command = Command::new("sh");
        command.args(["-c", STAND_IN, "stand-in"]).arg(&launches).arg(&first).arg(&sent);
        Ok(command)
    };
    Claude::spawning(command, [("PATH".into(), std::env::var_os("PATH").unwrap())], Some(PROGRAM.to_owned()))
}

/// The agents of a daemon whose `claude` runs [`STAND_IN`] processes that record their options in `launches`.
fn stand_in_agents(launches: &Path) -> Agents {
    let claude = stand_in(launches, "lasts");
    Agents::new().register("claude", move |folder, kept| Box::new(claude.agent(folder, kept)))
}

/// The text the user's own launch arguments add to Claude's prompt, from a file and inline, reaches Claude with
/// Lithium's guidance, as T3 Code carries both, since Claude Code puts the SDK's text in place of what its command line
/// adds.
#[tokio::test(flavor = "multi_thread")]
async fn the_text_the_users_launch_arguments_add_to_claudes_prompt_reaches_claude_with_lithiums_guidance() {
    let path = SocketPath::new();
    let launches = path.0.with_file_name("launches");
    let file = path.0.with_file_name("append.md");
    std::fs::write(&file, "From the file.\n").unwrap();
    let claude = stand_in(&launches, "lasts");
    let provider = Provider {
        name: "Claude".to_owned(),
        hears_limits: false,
        takes_arguments: true,
        takes_key: false,
        agent: Arc::new(move |launching| {
            let claude = claude.on(launching);
            let constructor = Arc::new(move |folder: &Path, session| Box::new(claude.agent(folder, session)) as _);
            let lister: Lister =
                Arc::new(|| Box::pin(std::future::ready(ModelList::Unavailable { reason: "-".into() })));
            let commander: Commander =
                Arc::new(|_: &Path| Box::pin(std::future::ready(CommandList::Unavailable { reason: "-".into() })));
            Provided { constructor, lister, commander, asker: None, changed: None, live: false, writer: None }
        }),
    };
    client::start_daemon(&path, Agents::new().provide("claude", provider));
    let mut client = Client::join(&path.0).await;
    let arguments = format!("--append-system-prompt-file '{}' --append-system-prompt 'Inline words.'", file.display());
    let change = AccountChange::SetArguments { account: "claude".to_owned(), arguments };
    client.send(ClientMessage::ChangeAccount { change }).await;
    while let Some(message) = client.message().await {
        match message {
            DaemonMessage::AccountChanged { .. } => break,
            DaemonMessage::Refused { .. } => panic!("the arguments were refused: {message:?}"),
            _ => {}
        }
    }
    let mut thread = client.start("claude", &temp_folder()).await;

    client.exchange(&mut thread, "First").await;

    let given: Value =
        serde_json::from_str(std::fs::read_to_string(&launches).unwrap().lines().next().unwrap()).unwrap();
    let appended = given["systemPrompt"]["append"].as_str().unwrap();
    let lithiums = appended.replace("From the file.", "").replace("Inline words.", "");
    assert!(appended.contains("From the file.") && appended.contains("Inline words."), "{appended}");
    assert!(!lithiums.trim().is_empty(), "Lithium's guidance did not reach Claude: {appended}");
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

    assert_eq!(launched(&launches), [spawned(options(None)), spawned(options(Some("session-1")))]);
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
            .send(ClientMessage::Send {
                steer: None,
                thread: thread.id,
                text: "Second".to_owned(),
                send_id: SendId::new().unwrap(),
                selection: None,
                attachments: Vec::new(),
            })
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

/// Claude Code held at its start, as by a prompt only its own machine shows, would leave the turn waiting for ever.
/// As T3 Code does, the daemon gives up on it once it has had its time, and fails the turn, letting its adapter go,
/// after any more tries in the same session, none of which loses the conversation; the next message starts another
/// adapter, which resumes the session too.
#[tokio::test(flavor = "multi_thread")]
async fn a_claude_that_never_starts_fails_the_turn_in_the_same_session_and_the_next_message_starts_another() {
    let given = Arc::new(Mutex::new(Vec::new()));
    let (let_go, mut ended) = tokio::sync::mpsc::unbounded_channel();
    let launch = {
        let (given, let_go) = (given.clone(), let_go.clone());
        move || {
            let (daemon_input, input) = tokio::io::duplex(1 << 16);
            let (mut output, daemon_output) = tokio::io::duplex(1 << 16);
            let (given, let_go) = (given.clone(), let_go.clone());
            tokio::spawn(async move {
                let mut lines = BufReader::new(input).lines();
                let (options, message) = (next(&mut lines).await, next(&mut lines).await);
                let uuid = message["uuid"].as_str().unwrap().to_owned();
                let text = message["message"]["content"].as_str().unwrap().to_owned();
                given.lock().unwrap().push(without_ids(&[unguided(options), message]));
                let initialized = [json!({"type": "initialized"}).to_string()];
                match text.as_str() {
                    // It answers, having stopped reading, and exits between turns.
                    "First" => {
                        drop(lines);
                        write(&mut output, &initialized, &uuid).await;
                        write(&mut output, &reply("One"), &uuid).await;
                    }
                    // Its Claude Code runs its start-up hook but never starts, and the adapter says once it
                    // is let go, as its input closes.
                    "Second" => {
                        let hook = json!({"type": "system", "subtype": "hook_started", "hook_event": "SessionStart"});
                        write(&mut output, &[hook.to_string()], &uuid).await;
                        while sent(&mut lines).await.is_some() {}
                        let_go.send(()).unwrap();
                    }
                    _ => {
                        write(&mut output, &initialized, &uuid).await;
                        write(&mut output, &reply("Four"), &uuid).await;
                        std::future::pending::<()>().await;
                    }
                }
            });
            Ok(Adapter::from_pipes(daemon_input, daemon_output, "Claude's adapter"))
        }
    };
    let path = SocketPath::new();
    start_daemon(&path, Claude::new(launch, Some(PROGRAM.to_owned())).starts_within(Duration::from_secs(2)));

    let prompts = ["First", "Second", "Third"].map(str::to_owned);
    let conversing = converse(&path.0, &prompts);
    let (thread, _) = tokio::time::timeout(Duration::from_secs(30), conversing).await.expect("a turn never ended");

    let mut conversation = conversation(&thread);
    let failed = conversation.remove(3);
    assert_eq!(failed.0, Failure, "{failed:?}");
    assert_eq!(
        conversation,
        [
            (UserMessage, "First", false),
            (AssistantText, "One", false),
            (UserMessage, "Second", false),
            (UserMessage, "Third", false),
            (AssistantText, "Four", false),
        ]
    );
    let given = given.lock().unwrap().clone();
    let (first, rest) = given.split_first().unwrap();
    let (last, tries) = rest.split_last().unwrap();
    assert_eq!((first, last), (&vec![options(None), user("First")], &vec![options(Some("s")), user("Third")]));
    let resumed = vec![options(Some("s")), user("Second")];
    assert!(!tries.is_empty() && tries.iter().all(|tried| *tried == resumed), "a try lost the session: {tries:?}");
    for _ in tries {
        let let_go = tokio::time::timeout(Duration::from_secs(10), ended.recv()).await;
        assert!(let_go.is_ok_and(|ended| ended.is_some()), "an adapter whose Claude Code never started was not let go");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_adapter_that_cannot_start_fails_each_turn_and_the_thread_still_takes_messages() {
    let path = SocketPath::new();
    start_daemon(&path, Claude::spawning(|| Ok(Command::new("/no/such/adapter")), [], None));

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
    let mut recording = Recording::read_recorded("lithium/interrupted_call.jsonl");
    changed(&mut recording.processes[0][2]);
    let (prompts, expected) = (recording.prompts(), recording.sent.clone());
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(recording.processes, given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;

    client
        .send(ClientMessage::Send {
            steer: None,
            thread: thread.id,
            text: prompts[0].clone(),
            send_id: SendId::new().unwrap(),
            selection: None,
            attachments: Vec::new(),
        })
        .await;
    allow_the_request(&mut client, &mut thread).await;
    let answered =
        |thread: &Thread| thread.items.iter().any(|item| item.request.as_ref().is_some_and(|r| r.answer.is_some()));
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
/// and usage figures were replaced or left out, as was all but what Lithium reads of `init`, the rate limit, and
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
        model.map(|id| lithium_protocol::Model { id: id.to_owned(), name: id.to_owned(), description: String::new() });
    Selection { model, mode, plan, ..Selection::default() }
}

/// Sends `text` to `thread` to run on what the user chose.
async fn exchange_on(client: &mut Client, thread: &mut Thread, selection: Selection, text: &str) {
    let exchanged = client.exchange_on(thread, text, Some(selection));
    tokio::time::timeout(Duration::from_secs(10), exchanged).await.expect("a turn never ended");
}

/// Claude Code takes a permission mode only as its query starts, so a change of mode starts Claude again in it,
/// resuming the session, as T3 Code does; a change of model, or of the effort or fast mode, is set on the Claude that
/// runs, which answers it, and a Claude started again is started with them, and with the context window chosen.
#[tokio::test(flavor = "multi_thread")]
async fn a_change_of_mode_starts_claude_again_in_it_and_a_change_of_model_or_its_options_is_set_on_the_claude_that_runs()
 {
    let set = |id: u64| json!({"type": "call_result", "id": id, "result": null}).to_string();
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    // The first Claude would answer a third message, were it sent one.
    // The call for the limits after the first turn takes the first id.
    let first = vec![reply("One"), vec![set(2)], vec![set(3)], reply("Two"), reply("Unsent")];
    start_daemon(&path, scripted(vec![first, vec![reply("Three")]], given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;
    let value = |id: &str| lithium_protocol::OptionValue {
        id: id.to_owned(),
        label: id.to_owned(),
        description: String::new(),
        default: false,
    };
    let options = |chosen: &[(&str, &str)]| chosen.iter().map(|&(id, chosen)| (id.to_owned(), value(chosen))).collect();
    let quick = Selection {
        options: options(&[("effort", "high"), ("fastMode", "on")]),
        ..chosen(Some("sonnet"), RuntimeMode::FullAccess, false)
    };
    let wide = options(&[("effort", "high"), ("fastMode", "on"), ("contextWindow", "1m")]);
    let asking = Selection { options: wide, ..chosen(Some("sonnet"), RuntimeMode::ApprovalRequired, false) };

    exchange_on(&mut client, &mut thread, chosen(None, RuntimeMode::FullAccess, false), "First").await;
    exchange_on(&mut client, &mut thread, quick, "Second").await;
    exchange_on(&mut client, &mut thread, asking, "Third").await;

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
    let launches = given.lock().unwrap().clone();
    let given_to =
        |text: &str| launches.iter().find(|launch| launch.iter().any(|line| line["message"] == user(text)["message"]));
    let first = given_to("Second").expect("the second message did not reach the Claude that ran");
    assert!(first.iter().any(|line| line["type"] == "set_model" && line["model"] == "sonnet"), "{first:#?}");
    let flags = json!({"effortLevel": "high", "fastMode": true});
    assert!(first.iter().any(|line| line["type"] == "apply_flag_settings" && line["settings"] == flags), "{first:#?}");
    let again = given_to("Third").expect("the third message reached no Claude");
    assert_eq!((&again[0]["permissionMode"], &again[0]["model"]), (&json!("default"), &json!("sonnet[1m]")));
    assert_eq!((&again[0]["effort"], &again[0]["settings"]), (&json!("high"), &json!({"fastMode": true})));
}

/// A model Claude Code will not change to fails the turn before its message is sent, on the Claude that runs, which
/// is kept, as T3 Code fails it; the thread runs on what it ran on, and the next message tries the model again.
#[tokio::test(flavor = "multi_thread")]
async fn a_model_claude_code_refuses_fails_the_turn_before_its_message_and_the_next_tries_it_again() {
    // The call for the limits after the first turn takes the first id.
    let refused = json!({"type": "call_error", "id": 2}).to_string();
    let set = json!({"type": "call_result", "id": 3, "result": null}).to_string();
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(vec![vec![reply("One"), vec![refused], vec![set], reply("Three")]], given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;
    let sonnet = chosen(Some("sonnet"), RuntimeMode::FullAccess, false);

    exchange_on(&mut client, &mut thread, chosen(None, RuntimeMode::FullAccess, false), "First").await;
    exchange_on(&mut client, &mut thread, sonnet.clone(), "Second").await;
    let refused_on = thread.selection.clone();
    exchange_on(&mut client, &mut thread, sonnet.clone(), "Third").await;

    let kinds: Vec<_> = conversation(&thread).into_iter().map(|(kind, ..)| kind).collect();
    assert_eq!(kinds, [UserMessage, AssistantText, UserMessage, Failure, UserMessage, AssistantText]);
    assert_eq!((refused_on, thread.selection), (Some(chosen(None, RuntimeMode::FullAccess, false)), Some(sonnet)));
    let launches = given.lock().unwrap().clone();
    let sent: Vec<_> = launches.iter().flatten().filter_map(|line| line["message"]["content"].as_str()).collect();
    assert_eq!((launches.len(), sent), (1, vec!["First", "Third"]));
}

/// A change of mode that would replace the Claude that runs, while Claude runs work of its own in the background,
/// fails the turn rather than end that work, as T3 Code does, and the Claude that runs is kept: it answers the next
/// message, in the mode it runs in.
#[tokio::test(flavor = "multi_thread")]
async fn a_change_of_mode_while_claude_works_in_the_background_fails_the_turn_and_keeps_claude() {
    let working = json!({"type": "system", "subtype": "background_tasks_changed",
        "tasks": [{"task_id": "b1", "task_type": "local_bash", "description": "Build"}]});
    let mut first = reply("One");
    first.insert(1, working.to_string());
    let path = SocketPath::new();
    let given = Arc::new(Mutex::new(Vec::new()));
    start_daemon(&path, scripted(vec![vec![first, reply("Kept")], vec![reply("Replaced")]], given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;

    let full = chosen(None, RuntimeMode::FullAccess, false);
    exchange_on(&mut client, &mut thread, full.clone(), "First").await;
    exchange_on(&mut client, &mut thread, chosen(None, RuntimeMode::ApprovalRequired, false), "Second").await;
    exchange_on(&mut client, &mut thread, full, "Third").await;

    let said: Vec<_> = conversation(&thread).into_iter().map(|(kind, text, _)| (kind, text.to_owned())).collect();
    let kinds: Vec<_> = said.iter().map(|(kind, _)| *kind).collect();
    assert_eq!(kinds, [UserMessage, AssistantText, UserMessage, Failure, UserMessage, AssistantText]);
    assert_eq!((said[5].1.as_str(), given.lock().unwrap().len()), ("Kept", 1));
}

/// The commands Claude leaves running in the background show while they run, after its turn has ended: the list
/// counts them beside the thread, and the thread names them, until Claude Code says they have ended. Its subagents,
/// which show as tasks, and what only watches count as none.
#[tokio::test(flavor = "multi_thread")]
async fn commands_claude_leaves_running_show_until_claude_code_says_they_ended() {
    let tasks = |tasks| json!({"type": "system", "subtype": "background_tasks_changed", "tasks": tasks}).to_string();
    let mut turn = reply("The build runs in the background.");
    turn.insert(
        1,
        tasks(json!([
            {"task_id": "b1", "task_type": "local_bash", "description": "npm run build"},
            {"task_id": "a1", "task_type": "local_agent", "description": "Review the change"},
            {"task_id": "m1", "task_type": "monitor", "description": "Watch the log", "ambient": true},
        ])),
    );
    turn.push(tasks(json!([])));
    let path = SocketPath::new();
    // A turn yet to come keeps the adapter open, so that only Claude Code's word ends the commands.
    start_daemon(&path, scripted(vec![vec![turn, reply("Unsent")]], Arc::default()));
    let mut watcher = Client::join(&path.0).await;
    watcher.list().await;
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;

    client.exchange(&mut thread, "Build it").await;
    let named: Vec<_> = thread.commands.iter().map(|command| command.text.as_str()).collect();
    let mut counted = Vec::new();
    loop {
        let listed = watcher.listed().await;
        if listed.id != thread.id {
            continue;
        }
        if counted.last() != Some(&listed.commands_running) {
            counted.push(listed.commands_running);
        }
        if listed.unseen && listed.commands_running == 0 {
            break;
        }
    }

    assert_eq!(named, ["npm run build"]);
    assert_eq!(counted, [0, 1, 0]);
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
/// and is told to wait for the user, as T3 Code tells it, rather than asking the user; the call denied is no failure.
#[tokio::test(flavor = "multi_thread")]
async fn claude_asking_to_leave_plan_mode_shows_its_plan_and_is_told_to_wait() {
    let request = json!({"type": "permission_request", "id": 4, "tool_name": "ExitPlanMode",
        "input": {"plan": "1. Read the code.\n2. Change it."}, "options": {"toolUseID": "toolu_plan"}});
    let call = json!({"type": "assistant", "parent_tool_use_id": null, "message": {"id": "m", "content": [
        {"type": "tool_use", "id": "toolu_plan", "name": "ExitPlanMode", "input": {"plan": "1. Read the code."}}
    ]}});
    let denied = json!({"type": "user", "parent_tool_use_id": null, "message": {"role": "user", "content": [
        {"type": "tool_result", "tool_use_id": "toolu_plan", "content": "Stop here.", "is_error": true}
    ]}});
    let mut turn = reply("Waiting.");
    let mut ended = turn.split_off(1);
    turn.extend([call.to_string(), request.to_string()]);
    ended.insert(0, denied.to_string());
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
    assert!(told.contains(warning), "Claude was not given the warning: {told}");
}

/// The models offered are those Claude's own program lists, its `default` the one a thread runs on unchosen, each
/// with what Claude says its name stands for, and with nothing else Claude says beside them, such as the account; they
/// are asked for once, while the daemon runs.
#[tokio::test(flavor = "multi_thread")]
async fn the_models_offered_are_claudes_own_and_are_asked_for_once() {
    let listed = json!({"type": "call_result", "id": 1, "result": [
        {"value": "default", "displayName": "Default (recommended)", "description": "Opus 5"},
        {"value": "sonnet", "resolvedModel": "claude-sonnet-5", "displayName": "Sonnet", "description": "Fast"},
    ]});
    let path = SocketPath::new();
    start_daemon(&path, scripted(vec![vec![vec![listed.to_string()]]], Arc::default()));
    let mut client = Client::join(&path.0).await;

    let mut lists = Vec::new();
    for _ in 0..2 {
        client.send(ClientMessage::Models { agent: "claude".to_owned() }).await;
        match client.message().await {
            Some(DaemonMessage::Models { models, .. }) => lists.push(models),
            other => panic!("the daemon did not list the models: {other:?}"),
        }
    }

    let model = |id: &str, name: &str, description: &str| lithium_protocol::Model {
        id: id.into(),
        name: name.into(),
        description: description.into(),
    };
    let listed = vec![model("default", "Default (recommended)", "Opus 5"), model("sonnet", "Sonnet", "Fast")];
    let models = lithium_protocol::ModelList::Listed {
        models: listed,
        options: Default::default(),
        default: Some("default".to_owned()),
        resolved: [("sonnet".to_owned(), vec!["claude-sonnet-5".to_owned()])].into(),
    };
    assert_eq!(lists, [models.clone(), models]);
}

/// The `count` tasks of `thread` at `path`, once there are that many and each has ended and been delivered, each with
/// its child as it shows then.
async fn subagents(path: &SocketPath, thread: &Thread, count: usize) -> Vec<(lithium_protocol::Task, Thread)> {
    let mut client = Client::join(&path.0).await;
    let mut parent = client.open(thread.id).await;
    let ended = |thread: &Thread| {
        thread.tasks.len() == count && thread.tasks.iter().all(|task| task.ended.is_some() && task.delivered.is_some())
    };
    client.follow_until(&mut parent, ended).await;
    let mut shown = Vec::new();
    for task in parent.tasks.clone() {
        let mut client = Client::join(&path.0).await;
        let mut child = client.open(task.child).await;
        client.settle(&mut child).await;
        shown.push((task, child));
    }
    shown
}

/// How `task` ended, its result as text.
fn ending(task: &lithium_protocol::Task) -> (TaskStatus, &str) {
    let ended = task.ended.as_ref().expect("the task ended");
    let Attachment::Inline { text, .. } = &ended.result else { panic!("{:?} kept its result in a file", task.title) };
    (ended.status, text)
}

/// Claude's subagents are no calls of its tools: each runs as a child of the thread, its own messages there, and
/// comes to what it last said as the result of the thread's task.
#[tokio::test(flavor = "multi_thread")]
async fn a_subagent_of_claudes_runs_as_a_child_whose_reply_ends_its_task() {
    let path = SocketPath::new();
    let (thread, _, _) = Recording::read("t3code/subagent/claude_transcript.ndjson").replay_at(&path).await;

    let calls: Vec<_> = conversation(&thread).into_iter().filter(|(kind, _, _)| *kind == ToolCall).collect();
    assert_eq!(calls, [], "a subagent showed as a call");
    let subagents = subagents(&path, &thread, 2).await;
    let titles: Vec<_> = subagents.iter().map(|(task, _)| task.title.as_str()).collect();
    assert_eq!(titles, ["Read package.json", "Read tsconfig.json"]);
    for (task, child) in &subagents {
        let file = task.title.trim_start_matches("Read ");
        let shown = conversation(child);
        let asked = format!("Read the file `{file}` in the current working directory and return its full contents.");
        assert_eq!(shown[0], (UserMessage, asked.as_str(), false));
        let read = shown.iter().any(|(kind, text, _)| *kind == ToolCall && text.ends_with(&format!("/{file}")));
        assert!(read, "the subagent's own call is not in its child: {shown:?}");
        let last = shown.iter().rfind(|(kind, _, _)| *kind == AssistantText).expect("the subagent replied");
        assert_eq!(ending(task), (TaskStatus::Completed, last.1));
        assert!(child.delegated_from.as_ref().is_some_and(|from| from.native && from.task == task.id));
    }
}

/// A subagent a subagent starts is another of the thread's, taking the model of the one that started it when it
/// asks for none, and its call shows in no conversation; and a subagent whose replies report the model they ran on
/// takes that model from then, in its task and in the thread it runs as, here by the model's id alone, as no list of
/// Claude's models is held.
#[tokio::test(flavor = "multi_thread")]
async fn a_subagents_own_subagent_is_the_threads_and_takes_its_model() {
    let path = SocketPath::new();
    let recording = Recording::read("t3code/claude_nested_subagent_model/claude_transcript.ndjson");
    let (thread, _, _) = recording.replay_at(&path).await;

    let subagents = subagents(&path, &thread, 2).await;
    let shown: Vec<_> = subagents
        .iter()
        .map(|(task, child)| {
            let model = task.selection.as_ref().and_then(|selection| Some(selection.model.as_ref()?.id.as_str()));
            let runs_on = child.selection.as_ref().and_then(|selection| Some(selection.model.as_ref()?.id.as_str()));
            assert_eq!(runs_on, model, "the child of {:?} runs on another model than its task's", task.title);
            let calls = conversation(child).iter().filter(|(kind, _, _)| *kind == ToolCall).count();
            (task.title.as_str(), model, ending(task), calls)
        })
        .collect();
    let leaf = (TaskStatus::Completed, "NESTED_LEAF_OK");
    assert_eq!(
        shown,
        [
            ("Nested subagent test", Some("claude-haiku-4-5-20251001"), leaf, 0),
            ("Test nested agent response", Some("haiku"), leaf, 0),
        ]
    );
}

/// A subagent in the background runs on once its launch returns, ends as Claude Code reports it, its child saying it
/// was stopped where it was, and runs again in another of the thread's tasks when Claude sends it a message, its card
/// where Claude sent it.
#[tokio::test(flavor = "multi_thread")]
async fn a_subagent_in_the_background_ends_as_reported_and_runs_again_when_sent_a_message() {
    let path = SocketPath::new();
    let recording = Recording::read("t3code/claude_background_subagent_lifecycle/claude_transcript.ndjson");
    let (thread, _, _) = recording.replay_at(&path).await;

    let subagents = subagents(&path, &thread, 3).await;
    let shown: Vec<_> = subagents.iter().map(|(task, _)| (task.title.as_str(), task.child, ending(task))).collect();
    let (a, b) = (subagents[0].1.id, subagents[1].1.id);
    assert_eq!(
        shown,
        [
            ("Agent A", a, (TaskStatus::Completed, "A_FIRST")),
            ("Agent B", b, (TaskStatus::Cancelled, "Agent B")),
            ("Agent A", a, (TaskStatus::Completed, "A_SECOND")),
        ]
    );
    let position = |id| thread.items.iter().position(|item| Some(item.id) == id).expect("the card follows an item");
    let launched = thread.items.iter().position(|item| item.text == "LAUNCHED").unwrap();
    assert!(position(subagents[0].0.after) < launched && position(subagents[1].0.after) < launched);
    let sent = &thread.items[position(subagents[2].0.after)];
    assert!(sent.kind == ToolCall && sent.text.starts_with("SendMessage"), "{sent:?}");
    let stopped = conversation(&subagents[1].1).last().copied();
    assert_eq!(stopped, Some((Interruption, "This subagent was stopped before it finished.", false)));
    let said: Vec<_> = conversation(&subagents[2].1)
        .into_iter()
        .filter(|(kind, _, _)| matches!(kind, UserMessage | AssistantText))
        .map(|(_, text, _)| text)
        .collect();
    assert_eq!(said, ["Reply with exactly: A_FIRST", "A_FIRST", "Reply with exactly: A_SECOND", "A_SECOND"]);
}

/// The lines of a turn that answers the message last sent: those Claude Code begins and ends it with, and `lines`
/// between.
fn turn_of(lines: Vec<Value>) -> Vec<String> {
    let ended = named(json!({"type": "result", "subtype": "success", "is_error": false, "result": "Done"}));
    [begins()].into_iter().chain(lines).chain([ended]).map(|line| line.to_string()).collect()
}

/// A message of Claude's, or with `parent` of the subagent that call started, holding `content`.
fn said(kind: &str, parent: Option<&str>, content: Value) -> Value {
    let message = match kind {
        "assistant" => json!({"id": content.to_string(), "content": content}),
        _ => json!({"role": "user", "content": content}),
    };
    json!({"type": kind, "parent_tool_use_id": parent, "message": message})
}

/// An Agent call Claude Code refuses before any subagent starts, as for a subagent type it does not have, shows as
/// a failed call, saying why, as T3 Code shows it, rather than vanishing.
#[tokio::test(flavor = "multi_thread")]
async fn an_agent_call_that_starts_no_subagent_shows_as_a_failed_call() {
    let why = "Agent type 'nope' not found.";
    let lines = vec![
        said(
            "assistant",
            None,
            json!([{"type": "tool_use", "id": "toolu_a", "name": "Agent",
            "input": {"description": "Look around", "prompt": "Look around", "subagent_type": "nope"}}]),
        ),
        said(
            "user",
            None,
            json!([{"type": "tool_result", "tool_use_id": "toolu_a", "is_error": true,
            "content": format!("<tool_use_error>{why}</tool_use_error>")}]),
        ),
    ];
    let path = SocketPath::new();
    start_daemon(&path, scripted(vec![vec![turn_of(lines)]], Arc::default()));

    let thread = converse_in_time(&path.0, &["First"]).await;

    let calls: Vec<_> = thread.items.iter().filter(|item| item.kind == ToolCall).collect();
    let [call] = &calls[..] else { panic!("{} calls", calls.len()) };
    assert!(call.state == ItemState::Failed && call.text.starts_with("Agent"), "{call:?}");
    let says = |attachment: &Attachment| match attachment {
        Attachment::Inline { text, .. } | Attachment::Stored { preview: Some(text), .. } => text.contains(why),
        _ => false,
    };
    assert!(call.attachments.iter().any(says), "{call:?}");
    assert_eq!(thread.tasks, []);
}

/// A skill that forks runs as a subagent whose start names no call and whose work comes after Claude Code says it
/// ended, under a call named for the skill, and comes to its last reply, or where Claude Code sends none, as it may
/// not, to what Claude Code said it came to.
#[tokio::test(flavor = "multi_thread")]
async fn a_forked_skill_runs_as_a_subagent_that_ends_with_its_last_reply() {
    for (reply, result) in [(true, "FORK-REPORT greetings"), (false, "/fork-probe")] {
        let fork = Some("forked-command-fork-probe");
        let mut lines = vec![
            json!({"type": "system", "subtype": "task_started", "task_id": "task-fork", "description": "/fork-probe",
                "prompt": "go", "subagent_type": "general-purpose", "task_type": "local_agent"}),
            json!({"type": "system", "subtype": "task_notification", "task_id": "task-fork", "status": "completed",
                "summary": "/fork-probe", "output_file": ""}),
            said("user", fork, json!([{"type": "text", "text": "go"}])),
            said(
                "assistant",
                fork,
                json!([{"type": "tool_use", "id": "toolu_bash", "name": "Bash",
                "input": {"command": "cat hello.txt"}}]),
            ),
            said("user", fork, json!([{"type": "tool_result", "tool_use_id": "toolu_bash", "content": "greetings"}])),
        ];
        if reply {
            lines.push(said("assistant", fork, json!([{"type": "text", "text": "FORK-REPORT greetings"}])));
        }
        let path = SocketPath::new();
        start_daemon(&path, scripted(vec![vec![turn_of(lines)]], Arc::default()));
        let thread = converse_in_time(&path.0, &["/fork-probe go"]).await;

        let shown =
            tokio::time::timeout(Duration::from_secs(5), subagents(&path, &thread, 1)).await.expect("it never ended");
        let [(task, child)] = &shown[..] else { panic!("{} subagents", shown.len()) };
        assert_eq!(ending(task), (TaskStatus::Completed, result));
        let read =
            conversation(child).iter().any(|(kind, text, _)| *kind == ToolCall && text.contains("cat hello.txt"));
        assert!(read, "the skill's own call is not in its child: {:?}", conversation(child));
    }
}

/// A subagent in the foreground that the user stops ends stopped as soon as Claude Code says it stopped, as T3 Code
/// settles it, whether the failed result of the call that started it comes first or only after the stop has had its
/// answer, which then changes nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_foreground_subagent_the_user_stops_ends_stopped_once_claude_code_says_so() {
    let stopped = json!({"type": "system", "subtype": "task_notification", "task_id": "task-a", "status": "stopped",
        "summary": "Count slowly", "tool_use_id": "toolu_a", "output_file": ""});
    let failed = said(
        "user",
        None,
        json!([{"type": "tool_result", "tool_use_id": "toolu_a", "is_error": true,
        "content": "[Request interrupted by user for tool use]"}]),
    );
    let ended = named(json!({"type": "result", "subtype": "success", "is_error": false, "result": "Done"}));
    let answered = json!({"type": "call_result", "id": 1, "result": null});
    // What Claude Code writes as the stop is asked for, and, as the turn is interrupted, after.
    let orderings = [
        (vec![answered.clone(), failed.clone(), stopped.clone()], vec![ended.clone()]),
        (vec![answered.clone(), stopped.clone()], vec![failed.clone(), ended.clone()]),
    ];
    for (on_stop, later) in orderings {
        let started = vec![
            begins(),
            said(
                "assistant",
                None,
                json!([{"type": "tool_use", "id": "toolu_a", "name": "Agent",
                "input": {"description": "Count slowly", "prompt": "Count to sixty"}}]),
            ),
            json!({"type": "system", "subtype": "task_started", "task_id": "task-a", "tool_use_id": "toolu_a",
                "description": "Count slowly", "prompt": "Count to sixty", "task_type": "local_agent"}),
        ];
        let lines = |lines: Vec<Value>| lines.into_iter().map(|line| line.to_string()).collect::<Vec<_>>();
        let path = SocketPath::new();
        start_daemon(&path, scripted(vec![vec![lines(started), lines(on_stop), lines(later)]], Arc::default()));
        let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;
        let (text, send_id) = ("Count".to_owned(), SendId::new().unwrap());
        let (steer, attachments, selection) = (None, Vec::new(), None);
        client.send(ClientMessage::Send { thread: thread.id, text, send_id, selection, steer, attachments }).await;
        client.follow_until(&mut thread, |thread| !thread.tasks.is_empty()).await;

        client.send(ClientMessage::StopSubagent { thread: thread.id, task: thread.tasks[0].id }).await;
        let stopping = async {
            loop {
                match client.message().await {
                    Some(DaemonMessage::Event { event, .. }) => {
                        thread.apply(&event);
                        if thread.tasks[0].ended.is_some() {
                            return Ok(());
                        }
                    }
                    Some(DaemonMessage::NotStopped { reason, .. }) => return Err(reason),
                    other => panic!("{other:?}"),
                }
            }
        };
        let stopped = tokio::time::timeout(Duration::from_secs(5), stopping).await.expect("the stop had no answer");
        let turn = thread.running_turn.expect("the turn runs on");
        client.send(ClientMessage::Interrupt { thread: thread.id, turn }).await;
        client.settle(&mut thread).await;

        assert_eq!(stopped, Ok(()));
        assert_eq!(ending(&thread.tasks[0]).0, TaskStatus::Cancelled);
    }
}

/// What a subagent of a recorded session said and ran, by the `SUB_` word each names, as each of `thread`'s replies and
/// calls that names one shows it.
fn named_work(thread: &Thread) -> Vec<(ItemKind, &str)> {
    let shown = thread.items.iter().filter(|item| matches!(item.kind, AssistantText | ToolCall));
    shown
        .filter_map(|item| {
            let words = item.text.split(|c: char| !c.is_ascii_alphanumeric() && c != '_');
            Some((item.kind, words.into_iter().find(|word| word.starts_with("SUB_"))?))
        })
        .collect()
}

/// A subagent in the background goes on after Claude's turn has ended, and its child holds all it says and runs then,
/// in order, and the parent none of it, as T3 Code shows it from what Claude Code says.
#[tokio::test(flavor = "multi_thread")]
async fn a_background_subagent_that_outlives_its_parents_turn_shows_all_its_work_in_its_child() {
    let path = SocketPath::new();
    let recording = Recording::read("t3code/claude_background_subagent_after_root/claude_transcript.ndjson");
    let (thread, _, _) = recording.replay_at(&path).await;

    let subagents = subagents(&path, &thread, 1).await;
    let [(task, child)] = subagents.as_slice() else { panic!("{} subagents", subagents.len()) };
    assert_eq!(ending(task), (TaskStatus::Completed, "SUB_FINAL_REPORT"));
    let steps = [
        (AssistantText, "SUB_STEP_1"),
        (ToolCall, "SUB_DONE_1"),
        (AssistantText, "SUB_STEP_2"),
        (ToolCall, "SUB_DONE_2"),
        (AssistantText, "SUB_FINAL_REPORT"),
    ];
    assert_eq!(named_work(child), steps);
    assert_eq!(named_work(&thread), [], "the subagent's work showed in its parent");
}

/// A subagent Claude sends a message to once no session of its adapter's started it, as after the adapter was replaced
/// or the daemon started again, runs again as another task in the child it had, which shows the message and all the
/// subagent does then, and ends with its report, as T3 Code finds the subagent in Claude Code's record and Lithium in
/// its own.
#[tokio::test(flavor = "multi_thread")]
async fn a_subagent_claude_runs_again_from_another_adapter_goes_on_in_the_child_it_had() {
    let path = SocketPath::new();
    let recording = Recording::read("t3code/claude_subagent_resume_after_restart/claude_transcript.ndjson");
    let (thread, _, _) = recording.replay_at(&path).await;

    let subagents = subagents(&path, &thread, 2).await;
    let [(first, _), (again, child)] = subagents.as_slice() else { panic!("{} subagents", subagents.len()) };
    assert_eq!((first.child, again.native.as_deref()), (again.child, Some("a44c0ed810da9e4f3")));
    let sent = thread.items.iter().find(|item| Some(item.id) == again.after).expect("the card follows an item");
    assert!(sent.kind == ToolCall && sent.text.starts_with("SendMessage"), "{sent:?}");
    let shown = conversation(child);
    let asked: Vec<_> = shown.iter().filter(|(kind, _, _)| *kind == UserMessage).map(|(_, text, _)| *text).collect();
    assert!(matches!(asked[..], [_, again] if again.starts_with("Look again at")), "{asked:?}");
    assert!(shown.iter().any(|(kind, text, _)| *kind == ToolCall && text.starts_with("Edit ")), "{shown:?}");
    let last = shown.iter().rfind(|(kind, _, _)| *kind == AssistantText).expect("the subagent replied");
    assert_eq!(ending(again), (TaskStatus::Completed, last.1));
}

/// Plays the recorded background subagent on a daemon that stops in the middle of the subagent's work, the user first
/// settling its thread if `settle`, and starts the daemon again with Claude answering as `answers` says. Returns the
/// daemon that runs, the thread's id, and what Claude was given.
fn restarted_under_subagent(
    path: &SocketPath,
    settle: bool,
    answers: Vec<Vec<String>>,
) -> (Run, ThreadId, Arc<Mutex<Vec<Vec<Value>>>>) {
    let recording = Recording::read("t3code/claude_background_subagent_after_root/claude_transcript.ndjson");
    let turn = &recording.processes[0][0];
    let cut = turn.iter().position(|line| line.contains("SUB_STEP_1")).unwrap() + 2;
    let begun = turn[..cut].to_vec();
    let (written, told) = std::sync::mpsc::channel();
    // It begins the subagent's work and says nothing more, keeping its pipes open.
    let launch = move || {
        let (daemon_input, input) = tokio::io::duplex(1 << 16);
        let (mut output, daemon_output) = tokio::io::duplex(1 << 16);
        let (written, begun) = (written.clone(), begun.clone());
        tokio::spawn(async move {
            let mut lines = BufReader::new(input).lines();
            let (_options, first) = (next(&mut lines).await, next(&mut lines).await);
            write(&mut output, &begun, first["uuid"].as_str().unwrap()).await;
            written.send(()).unwrap();
            let _open = (lines, output);
            std::future::pending::<()>().await
        });
        Ok(Adapter::from_pipes(daemon_input, daemon_output, "Claude's adapter"))
    };
    let silent = Claude::new(launch, Some(PROGRAM.to_owned()));
    let first =
        Run::start(path, Agents::new().register("claude", move |folder, kept| Box::new(silent.agent(folder, kept))));
    let id = first.block_on(async {
        let mut listing = Client::join(&path.0).await;
        listing.list().await;
        let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;
        client.exchange(&mut thread, "Begin").await;
        client.follow_until(&mut thread, |thread| !thread.tasks.is_empty()).await;
        while listing.listed().await.id != thread.tasks[0].child {}
        let mut client = Client::join(&path.0).await;
        let mut child = client.open(thread.tasks[0].child).await;
        client.follow_until(&mut child, |child| child.items.iter().any(|item| item.kind == ToolCall)).await;
        if settle {
            let change = Organize::Settle;
            client.send(ClientMessage::Organize { thread: thread.id, change }).await;
            while !matches!(client.message().await, Some(DaemonMessage::Organized { .. })) {}
        }
        thread.id
    });
    told.recv_timeout(Duration::from_secs(10)).expect("the subagent never began");
    first.stop();

    let given = Arc::new(Mutex::new(Vec::new()));
    let answering = scripted(vec![answers], given.clone());
    let agents = Agents::new().register("claude", move |folder, kept| Box::new(answering.agent(folder, kept)));
    (Run::start(path, agents), id, given)
}

/// The text of each user message the daemon sent Claude, in order.
fn sent_texts(given: &Mutex<Vec<Vec<Value>>>) -> Vec<String> {
    let given = given.lock().unwrap();
    let sent = given.iter().flat_map(|launch| without_ids(&launch[1..]));
    sent.map(|message| message["message"]["content"].as_str().unwrap().to_owned()).collect()
}

/// A subagent the daemon leaves running as it stops is cancelled as the daemon starts again, as T3 Code cancels one,
/// since Claude Code stopped with the daemon: its child says so, and Claude is told, with the subagent's id, in a
/// message of the daemon's that needs no word from the user.
#[test]
fn a_subagent_left_running_as_the_daemon_stops_is_cancelled_and_claude_told_of_it() {
    let path = SocketPath::new();
    let (second, id, given) = restarted_under_subagent(&path, false, vec![reply("Noted")]);
    let (thread, child) = second.block_on(async {
        let mut client = Client::join(&path.0).await;
        let mut thread = client.open(id).await;
        client.follow_until(&mut thread, Thread::settled).await;
        let child = Client::join(&path.0).await.open(thread.tasks[0].child).await;
        (thread, child)
    });
    second.stop();

    let (status, result) = ending(&thread.tasks[0]);
    assert!(status == TaskStatus::Cancelled && result.contains("a2995bfced8019363"), "{status:?}: {result}");
    let cut_short = conversation(&child).last().copied();
    assert!(matches!(cut_short, Some((Interruption, text, false)) if text.contains("daemon")), "{cut_short:?}");
    let sent = sent_texts(&given);
    let [text] = sent.as_slice() else { panic!("Claude was sent {sent:?}") };
    assert!(text.contains("a2995bfced8019363"), "Claude was not told which subagent was cancelled: {text}");
}

/// A thread the user settled is not taken up again as the daemon starts again, as T3 Code continues no settled thread
/// after a restart: its subagent is cancelled all the same, and Claude is told of it with the user's next message.
#[test]
fn a_settled_thread_whose_subagent_the_daemon_cut_short_stays_settled_until_the_user_writes() {
    let path = SocketPath::new();
    let (second, id, given) = restarted_under_subagent(&path, true, vec![reply("Noted"), reply("Nothing yet")]);
    let (settled, sent_before) = second.block_on(async {
        let mut client = Client::join(&path.0).await;
        let mut thread = client.open(id).await;
        client.follow_until(&mut thread, |thread| thread.tasks[0].ended.is_some()).await;
        let settled = thread.place.settled.is_some() && thread.running_turn.is_none() && thread.waiting.is_empty();
        let sent_before = sent_texts(&given);
        client.exchange(&mut thread, "What did it find?").await;
        client.follow_until(&mut thread, Thread::settled).await;
        (settled, sent_before)
    });
    second.stop();

    assert!(settled && sent_before.is_empty(), "the settled thread was taken up again, Claude sent {sent_before:?}");
    // Told no later than it is asked, whether in one message or two.
    let sent = sent_texts(&given);
    let told = sent.iter().position(|text| text.contains("a2995bfced8019363"));
    let asked = sent.iter().position(|text| text.contains("What did it find?"));
    assert!(matches!((told, asked), (Some(told), Some(asked)) if told <= asked), "Claude was sent {sent:?}");
}
