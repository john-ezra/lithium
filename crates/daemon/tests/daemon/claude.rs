//! Recorded sessions replay through the Claude Code stream protocol. Shell scripts stand in for processes that die.

use crate::client::{Client, Run, SocketPath, conversation, ending, subagents, temp_folder};
use ItemKind::{
    AssistantText, Failure, Interruption, PermissionRequest, Question, Thinking, ToolCall, UserMessage, Wake,
};
use lithium_protocol::request;
use lithium_protocol::{
    AcceptedAnswers, AccountChange, Answer, Attachment, Bytes, CommandList, DaemonLine, Item, ItemId, ItemKind,
    ItemState, Limit, LimitReading, Limits, ModelList, OrganizeAction, Reply, Request, RuntimeMode, Selection, SendId,
    Setting, Settings, Streamed, TaskStatus, Thread, ThreadEvent, ThreadId, ThreadUpdate, Todo, TodoState, Upload,
    UsedPercent, Window,
};
use lithiumd::{Adapter, Agents, Claude, Commander, Lister, Provider, ProviderParts, TestAgent};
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

fn start_daemon(path: &SocketPath, claude: Claude) {
    crate::client::start_daemon(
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

async fn converse(path: &Path, prompts: &[String]) -> (Thread, Vec<ThreadEvent>) {
    let prompts: Vec<_> = prompts.iter().map(|prompt| (prompt.clone(), 1)).collect();
    converse_in(path, RuntimeMode::FullAccess, &prompts).await
}

/// Each prompt comes with the number of turns to wait for once it is sent.
async fn converse_in(path: &Path, mode: RuntimeMode, prompts: &[(String, usize)]) -> (Thread, Vec<ThreadEvent>) {
    let (mut client, mut thread) = Client::with_thread(path, "claude", &temp_folder()).await;
    let selection = Some(Selection { mode, ..Selection::default() });
    let mut events = Vec::new();
    for (prompt, turns) in prompts {
        client.say_on(thread.id, prompt, selection.clone()).await;
        for _ in 0..*turns {
            for event in client.events_until_turn_completes(thread.id).await {
                thread.apply(&event);
                events.push(event);
            }
        }
    }
    (thread, events)
}

async fn converse_in_time(path: &Path, prompts: &[&str]) -> Thread {
    let prompts: Vec<_> = prompts.iter().map(|&prompt| prompt.to_owned()).collect();
    let conversing = converse(path, &prompts);
    tokio::time::timeout(Duration::from_secs(10), conversing).await.expect("a turn never ended").0
}

fn options(session: Option<&str>) -> Value {
    let mut flags = json!({"cwd": temp_folder(), "permission-mode": "bypassPermissions"});
    if let Some(session) = session {
        flags["resume"] = json!(session);
    }
    flags
}

/// Only the flags that govern which session Claude runs and what the user asked it to run with.
fn launch_flags(command: &Command) -> Value {
    let mut flags = json!({"cwd": command.as_std().get_current_dir()});
    let mut args = command.as_std().get_args();
    while let Some(arg) = args.next() {
        match arg.to_str().unwrap() {
            "--fork-session" => flags["fork-session"] = json!(true),
            "--settings" => {
                let settings: Value = serde_json::from_str(args.next().unwrap().to_str().unwrap()).unwrap();
                if let Some(fast) = settings.get("fastMode") {
                    flags["fastMode"] = fast.clone();
                }
            }
            flag @ ("--resume" | "--resume-session-at" | "--permission-mode" | "--effort" | "--model") => {
                flags[&flag[2..]] = json!(args.next().unwrap().to_str().unwrap());
            }
            _ => {}
        }
    }
    flags
}

fn launched(launches: &Path) -> Vec<String> {
    std::fs::read_to_string(launches).unwrap().lines().map(str::to_owned).collect()
}

fn control(id: &str, request: Value) -> Value {
    json!({"type": "control_request", "request_id": id, "request": request})
}

fn success(id: &str, response: Value) -> Value {
    json!({"type": "control_response", "response": {"subtype": "success", "request_id": id, "response": response}})
}

async fn initialize(lines: &mut Lines<BufReader<DuplexStream>>, output: &mut DuplexStream) {
    let request = next(lines).await;
    assert_eq!(request["request"]["subtype"], "initialize");
    let answer = success(request["request_id"].as_str().unwrap(), json!({}));
    write(output, &[answer.to_string()], "").await;
}

/// Stands, in a line a scripted Claude writes, for the identifier of the last message the daemon sent, as Claude
/// echoes it.
const MESSAGE_UUID: &str = "MESSAGE-UUID";

/// As [`MESSAGE_UUID`], for the message sent before the last.
const EARLIER_UUID: &str = "EARLIER-UUID";

/// One that names the message each turn answers.
const CLAUDE_CODE: &str = "2.1.332";

/// From 2.1.246 on, Claude Code names in each turn's result the message the turn answers.
fn names_its_turns(version: &str) -> bool {
    let numbers: Vec<u32> = version.split('.').map(|number| number.parse().unwrap()).collect();
    numbers[..] >= [2, 1, 246][..]
}

/// How Claude Code begins a turn it starts by itself.
fn init() -> Value {
    json!({"type": "system", "subtype": "init", "session_id": "s", "claude_code_version": CLAUDE_CODE})
}

/// Names the message last sent, and so takes it up.
fn begins() -> Value {
    let mut begun = init();
    begun["user_message_uuids"] = json!([MESSAGE_UUID]);
    begun
}

fn without_ids(lines: &[Value]) -> Vec<Value> {
    let mut lines = lines.to_vec();
    for line in &mut lines {
        let fields = line.as_object_mut().unwrap();
        fields.remove("uuid");
        if fields.get("type").is_some_and(|kind| kind == "control_request") {
            assert!(fields.remove("request_id").is_some_and(|id| id.is_string()));
        }
    }
    lines
}

struct Recording {
    /// As the daemon writes them, without its messages' identifiers.
    sent: Vec<Value>,
    /// Per Claude process, per line sent after initialization, the lines written in answer; the last sent message's
    /// identifier is [`MESSAGE_UUID`].
    processes: Vec<Vec<Vec<String>>>,
    /// Per user message, how many turns Claude began by itself after the one that answered it.
    woken: Vec<usize>,
}

/// Both sets of recordings captured the SDK callback. Restore Claude Code's request with an opaque ID of its own.
fn recorded_permission(id: u64, frame: &Value) -> String {
    let options = &frame["options"];
    let mut request = json!({
        "subtype": "can_use_tool",
        "tool_name": frame.get("toolName").unwrap_or(&frame["tool_name"]),
        "tool_use_id": options["toolUseID"],
        "input": frame["input"],
    });
    for (field, name) in [
        ("suggestions", "permission_suggestions"),
        ("agentID", "agent_id"),
        ("blockedPath", "blocked_path"),
        ("displayName", "display_name"),
        ("description", "description"),
        ("requiresUserInteraction", "requires_user_interaction"),
    ] {
        if let Some(value) = options.get(field) {
            request[name] = value.clone();
        }
    }
    control(&format!("ask-{id}"), request).to_string()
}

fn interrupt() -> Value {
    json!({"type": "control_request", "request": {"subtype": "interrupt"}})
}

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
    /// In the transcript format that `borrowed/SOURCES.md` describes.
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
                    // The identifier recorded with the message, where Lithium chooses its own.
                    let uuid = offer["message"].as_object_mut().unwrap().remove("uuid");
                    message_uuid = uuid.and_then(|uuid| Some(uuid.as_str()?.to_owned()));
                    recording.sent.push(offer["message"].take());
                    recording.processes.last_mut().unwrap().push(Vec::new());
                    recording.woken.push(0);
                }
                ("expect_outbound", "query.interrupt") => {
                    recording.sent.push(interrupt());
                    recording.processes.last_mut().unwrap().push(Vec::new());
                }
                ("emit_inbound", "permission.request") => {
                    let frame = serde_json::from_str(frame.unwrap()).unwrap();
                    requests += 1;
                    let line = recorded_permission(requests, &frame);
                    let turns = recording.processes.last_mut().unwrap();
                    turns.last_mut().unwrap().push(line);
                }
                ("expect_outbound", "permission.response") => {
                    let response: Value = serde_json::from_str(frame.unwrap()).unwrap();
                    let result = match response["result"]["behavior"].as_str().unwrap() {
                        "allow" => json!({"behavior": "allow", "updatedInput": response["result"]["updatedInput"]}),
                        _ => json!({"behavior": "deny", "message": DENIED}),
                    };
                    recording.sent.push(success(&format!("ask-{requests}"), result));
                    recording.processes.last_mut().unwrap().push(Vec::new());
                }
                // Lithium forks a session by starting Claude with --fork-session, which gives no such answer.
                ("emit_inbound", "session.forked") => {}
                ("emit_inbound", _) => {
                    let mut frame = match &message_uuid {
                        Some(uuid) => frame.unwrap().replace(uuid.as_str(), MESSAGE_UUID),
                        None => frame.unwrap().to_owned(),
                    };
                    // Each turn answers the message just sent, but for those Claude began by itself. A result names the
                    // message only if it was sent with an identifier, which not every recorded one was. A Claude Code
                    // too old to name its turns replays as the version Lithium's recording was made with, naming the
                    // message in the line that begins the turn.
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

    /// Lithium now records Claude Code's own messages. Earlier recordings captured the SDK host instead.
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
                    sent.as_object_mut().unwrap().remove("request_id");
                    let sent = match sent["type"].as_str() {
                        Some("permission_result") => success(&format!("ask-{}", sent["id"]), sent["result"].take()),
                        Some("interrupt") => interrupt(),
                        _ => sent,
                    };
                    recording.sent.push(sent);
                    recording.processes[0].push(Vec::new());
                }
                RecordedLine::Written(line) => {
                    let line = match &message_uuid {
                        Some(uuid) => line.get().replace(uuid.as_str(), MESSAGE_UUID),
                        None => line.get().to_owned(),
                    };
                    let frame: Value = serde_json::from_str(&line).unwrap();
                    let line = if frame["type"] == "permission_request" {
                        recorded_permission(frame["id"].as_u64().unwrap(), &frame)
                    } else {
                        line
                    };
                    let turns = &mut recording.processes[0];
                    turns.last_mut().expect("Claude wrote before it was sent a message").push(line);
                }
            }
        }
        recording
    }

    /// Full access where Claude Code said as it began that it bypassed permissions; otherwise Supervised, which asks
    /// Claude Code for no mode it could refuse.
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

    async fn replay(self) -> (Thread, Vec<ThreadEvent>, Vec<Vec<Value>>) {
        self.replay_at(&SocketPath::new()).await
    }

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

/// A process of no turns is one that cannot be started.
fn scripted(processes: Vec<Vec<Vec<String>>>, given: Arc<Mutex<Vec<Vec<Value>>>>) -> Claude {
    let processes = Mutex::new(VecDeque::from(processes));
    let launch = move |command: &Command| {
        let Some(turns) = processes.lock().unwrap().pop_front() else {
            return Err(io::Error::other("the script has no more Claude processes"));
        };
        if turns.is_empty() {
            return Err(io::Error::other("the script has this Claude process fail to start"));
        }
        let (daemon_input, input) = tokio::io::duplex(1 << 16);
        let (output, daemon_output) = tokio::io::duplex(1 << 16);
        tokio::spawn(play(launch_flags(command), turns, input, output, given.clone()));
        Ok(Adapter::from_pipes(daemon_input, daemon_output, "Claude Code"))
    };
    Claude::new(launch)
}

/// Its input closes before the last turn's lines, as a process that has exited stops reading, so that a daemon that
/// writes to it again sees it gone. [`EARLIER_UUID`] is the message before the last, sent to this process or the one
/// before it.
async fn play(
    flags: Value,
    turns: Vec<Vec<String>>,
    input: DuplexStream,
    mut output: DuplexStream,
    given: Arc<Mutex<Vec<Vec<Value>>>>,
) {
    let (last, earlier) = turns.split_last().expect("a recorded process answers at least one message");
    let mut lines = BufReader::new(input).lines();
    initialize(&mut lines, &mut output).await;
    let mut launch = vec![flags];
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

async fn next(lines: &mut Lines<BufReader<DuplexStream>>) -> Value {
    sent(lines).await.expect("the daemon sent a line")
}

/// The scripted conversations leave requests for limits and running totals unanswered, as Claude Code may.
async fn sent(lines: &mut Lines<BufReader<DuplexStream>>) -> Option<Value> {
    loop {
        let line: Value = serde_json::from_str(&lines.next_line().await.unwrap()?).unwrap();
        if line["request"]["subtype"] != "get_usage" {
            return Some(line);
        }
    }
}

async fn write(output: &mut DuplexStream, lines: &[String], uuid: &str) {
    for line in lines {
        output.write_all(format!("{}\n", line.replace(MESSAGE_UUID, uuid)).as_bytes()).await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn recorded_turns_replay_in_one_claude_session() {
    let (thread, _, given) = Recording::read("borrowed/multi_turn/claude_transcript.ndjson").replay().await;

    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "Respond with exactly: first fixture turn complete", false),
            (AssistantText, "first fixture turn complete", false),
            (UserMessage, "Respond with exactly: second fixture turn complete", false),
            (AssistantText, "second fixture turn complete", false),
        ]
    );
    assert_eq!(given.len(), 1, "Claude Code was started again");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_turn_after_claude_exits_resumes_the_session() {
    let (thread, _, given) = Recording::read("borrowed/multi_turn_restart/claude_transcript.ndjson").replay().await;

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

/// The fork shows the conversation through the reply it was forked from, and Claude carries on from Claude's own copy
/// of it, cut at that reply, leaving the session forked from as it was. Rewound to its first message, the fork shows
/// that conversation still, so Claude must carry on from it again.
#[tokio::test(flavor = "multi_thread")]
async fn a_fork_from_an_earlier_reply_carries_on_from_claudes_session_cut_at_that_reply_and_does_again_once_rewound() {
    let recording = Recording::read("borrowed/thread_fork_native_prior_turn/claude_transcript.ndjson");
    let prompts = recording.prompts();
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    // The fork's turn is played again once the fork is rewound to it.
    let mut processes = recording.processes;
    processes.push(processes[1].clone());
    start_daemon(&path, scripted(processes, given.clone()));
    let (mut client, mut source) = Client::with_thread(&path.0, "claude", &temp_folder()).await;
    let full_access = || Some(Selection { mode: RuntimeMode::FullAccess, ..Selection::default() });
    for prompt in &prompts[..2] {
        client.exchange_on(&mut source, prompt, full_access()).await;
    }

    // On a connection of its own, which hears nothing of the thread forked from.
    let mut forking = Client::join(&path.0).await;
    let mut fork = forking.fork(source.id, source.items[1].id).await;
    forking.exchange_on(&mut fork, &prompts[2], full_access()).await;

    let shown = conversation(&fork);
    assert_eq!(
        shown[..3],
        [
            (UserMessage, prompts[0].as_str(), false),
            (AssistantText, "fork boundary alpha", false),
            (UserMessage, prompts[2].as_str(), false),
        ]
    );
    assert!(!shown.iter().any(|(_, text, _)| text.contains("beta")), "{shown:#?}");
    let mut forked = options(Some("a91391e1-0de3-4107-a7c9-db7b1bbd8b99"));
    forked["resume-session-at"] = json!("be0e3276-8c27-44bf-8ed0-0b4424e9f902");
    forked["fork-session"] = json!(true);
    let source = Client::join(&path.0).await.open(source.id).await;
    assert_eq!(conversation(&source).len(), 4, "the thread forked from changed");

    // Rewound to its first message, the fork is one yet to be sent a message, and Claude is asked as it was then.
    let first = fork.turns[0];
    forking.rewind(&mut fork, first, false).await;
    forking.exchange_on(&mut fork, &prompts[2], full_access()).await;
    let launches = given.lock().unwrap().clone();
    assert_eq!(launches.len(), 3);
    assert_eq!((&launches[1][0], &launches[2][0]), (&forked, &forked));
}

#[tokio::test(flavor = "multi_thread")]
async fn recorded_tool_calls_show_what_ran_and_complete_with_their_results() {
    let (thread, _, _) = Recording::read("borrowed/tool_call_read_only/claude_transcript.ndjson").replay().await;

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

#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_streamed_turn_replays_as_pieces_shown_once() {
    let (thread, events, _) =
        Recording::read("borrowed/command_output_streaming/claude_transcript.ndjson").replay().await;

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
    let streamed = |event: &ThreadEvent| matches!(event, ThreadEvent::TextAppended { item, .. } if *item == reply);
    assert!(events.iter().any(streamed), "the reply came whole, not as it was written");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_turn_that_claude_failed_says_why_and_the_next_turn_answers() {
    let (thread, _, given) = Recording::read("borrowed/claude_result_is_error/claude_transcript.ndjson").replay().await;

    let lost = "Failed to authenticate. API Error: 401 Invalid authentication credentials";
    let said = conversation(&thread);
    assert_eq!(
        said[..2],
        [(UserMessage, "Say hello before the credentials expire.", false), (AssistantText, lost, false)]
    );
    assert!(matches!(said[2], (Failure, _, false)));
    assert_eq!(
        said[3..],
        [
            (UserMessage, "Try again now that auth is back.", false),
            (AssistantText, "claude result is_error fixture recovered", false),
        ]
    );
    assert_eq!(given.len(), 1, "Claude Code was started again");
}

fn user(text: &str) -> Value {
    json!({"type": "user", "message": {"role": "user", "content": text}, "parent_tool_use_id": null})
}

/// The interface holds a choice only until the daemon takes the message that carries it, and sends the next message
/// with none.
#[tokio::test(flavor = "multi_thread")]
async fn a_thread_whose_first_message_claude_never_started_for_runs_the_next_on_what_the_first_chose() {
    let path = SocketPath::new();
    let given = Arc::new(Mutex::new(Vec::new()));
    start_daemon(&path, scripted(vec![Vec::new(), vec![reply("Two")]], given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;
    let model = Some("sample".to_owned());
    let chosen = Selection { model, mode: RuntimeMode::ApprovalRequired, ..Selection::default() };

    // As the interface sends a new thread's first message, naming the agent the choice is of.
    let (agent, send_id) = (Some("claude".to_owned()), SendId::new().unwrap());
    let (text, selection, attachments) = ("First".to_owned(), Some(chosen), Vec::new());
    client.send(request::Send { thread: thread.id, text, send_id, agent, selection, steer: None, attachments }).await;
    for event in client.events_until_turn_completes(thread.id).await {
        thread.apply(&event);
    }
    client.exchange(&mut thread, "Second").await;

    let given = given.lock().unwrap().clone();
    let [launch] = &given[..] else { panic!("Claude Code was started {} times", given.len()) };
    assert_eq!(without_ids(&launch[1..]), [user("Second")], "the first message reached Claude Code");
    assert_eq!((&launch[0]["permission-mode"], &launch[0]["model"]), (&json!("default"), &json!("sample")));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_interrupt_mid_tool_call_ends_the_turn_and_the_next_message_resumes_the_session() {
    let mut recording = Recording::read("borrowed/turn_interrupt_mid_tool/claude_transcript.ndjson");
    let prompt = recording.prompts().remove(0);
    let expected = recording.sent.clone();
    recording.processes.push(vec![reply("After")]);
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(recording.processes, given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;

    client.say(thread.id, &prompt).await;
    client.follow_until(&mut thread, |thread| thread.running_turn.is_some()).await;
    client.send(request::Interrupt { thread: thread.id, turn: ItemId(0) }).await;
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
    let launches = given.lock().unwrap().clone();
    assert_eq!(without_ids(&launches[0][1..]), expected, "the daemon's lines differ from the recording's");
    assert_eq!(without_ids(&launches[1]), [options(Some("7d29f78b-4ff3-4147-b35f-4d0f89c5d7f5")), user("Next")]);
}

async fn replay_answering(path: &str, answer: Answer) -> (Thread, Item) {
    let (thread, asked, sent, expected) = replay_answered(path, answer).await;
    assert_eq!(sent, expected, "the daemon's lines differ from the recording's");
    (thread, asked)
}

async fn replay_answered(path: &str, answer: Answer) -> (Thread, Item, Vec<Value>, Vec<Value>) {
    let recording = Recording::read(path);
    let (prompt, expected) = (recording.prompts().remove(0), recording.sent.clone());
    let selection = Some(Selection { mode: recording.mode(), ..Selection::default() });
    let given = Arc::new(Mutex::new(Vec::new()));
    let socket = SocketPath::new();
    start_daemon(&socket, scripted(recording.processes, given.clone()));
    let (mut client, mut thread) = Client::with_thread(&socket.0, "claude", &temp_folder()).await;

    client.say_on(thread.id, &prompt, selection).await;
    let asked = |thread: &Thread| thread.items.iter().any(|item| item.kind == PermissionRequest);
    client.follow_until(&mut thread, asked).await;
    let asked = thread.items.iter().find(|item| item.kind == PermissionRequest).unwrap().clone();
    client.send(request::Answer { thread: thread.id, item: asked.id, answer }).await;
    client.settle(&mut thread).await;

    let launches = given.lock().unwrap().clone();
    (thread, asked, without_ids(&launches[0][1..]), expected)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_request_the_user_allows_lets_the_call_run() {
    let (thread, asked) =
        replay_answering("borrowed/tool_call_read_only_on_request/claude_transcript.ndjson", Answer::Allow).await;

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
        Some(Request { call, answer: Some(Answer::Allow), takes: AcceptedAnswers { session: true, words: true } })
    );
    let [Attachment::Inline { text, .. }] = &request.attachments[..] else { panic!("{request:#?}") };
    assert!(text.contains("printf 'codex app-server approval fixture' > .codex-probe-write-action.txt"), "{text}");
    assert_eq!(asked.attachments, request.attachments, "the request was asked without its input");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_request_the_user_denies_fails_the_call_and_claude_carries_on() {
    let (thread, _) = replay_answering("borrowed/tool_call_denied_write/claude_transcript.ndjson", Answer::Deny).await;

    let write = "Write /tmp/claude-replay-tool_call_denied_write/.claude-denied-write.txt";
    assert_eq!(
        conversation(&thread)[1..],
        [(ToolCall, write, true), (PermissionRequest, write, false), (AssistantText, "write permission denied", false)]
    );
    let call = Some(thread.items[1].id);
    assert_eq!(
        thread.items[2].request,
        Some(Request { call, answer: Some(Answer::Deny), takes: AcceptedAnswers { session: true, words: true } })
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_denied_with_words_tells_claude_the_words() {
    let path = "borrowed/tool_call_denied_write/claude_transcript.ndjson";
    let words = "  Write it to notes.md instead\n";
    let (thread, _, sent, _) = replay_answered(path, Answer::DenyWith(words.to_owned())).await;

    let result = &sent.iter().find(|line| line["type"] == "control_response").unwrap()["response"]["response"];
    let told = "The user declined this tool call and said:\nWrite it to notes.md instead";
    assert_eq!(result, &json!({"behavior": "deny", "message": told}));
    assert_eq!(thread.items[2].request.as_ref().unwrap().answer, Some(Answer::DenyWith(words.to_owned())));
}

#[tokio::test(flavor = "multi_thread")]
async fn claude_session_approval_applies_only_the_offered_changes_for_this_session() {
    let changes = |destination| {
        json!([
            {"type": "addRules", "behavior": "allow", "destination": destination, "rules": [
                {"toolName": "Bash", "ruleContent": "npm test:*"},
                {"toolName": "Read", "ruleContent": "/tests/**"},
                {"toolName": "Glob"},
            ]},
            {"type": "addDirectories", "directories": ["/work/lib"], "destination": destination},
        ])
    };
    let offered = changes("localSettings");
    for (options, session) in [
        (json!({}), false),
        (json!({"permission_suggestions": offered, "matched_ask_rule": {"tool_name": "Bash"}}), false),
        (json!({"permission_suggestions": offered, "suppress_always_allow_rule": true}), false),
        (json!({"permission_suggestions": offered}), true),
    ] {
        let request = ask_for_bash("npm test", options.clone());
        let turn = vec![begins().to_string(), request.to_string()];
        let given = Arc::new(Mutex::new(Vec::new()));
        let path = SocketPath::new();
        start_daemon(&path, scripted(vec![vec![turn, reply("Ran it.").split_off(1)]], given.clone()));
        let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;

        client.say_on(thread.id, "Test", None).await;
        client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.kind == PermissionRequest)).await;
        let asked = thread.items.iter().find(|item| item.kind == PermissionRequest).unwrap();
        assert_eq!(asked.request.as_ref().unwrap().takes.session, session, "{options}");
        if session {
            let [Attachment::Inline { text, .. }] = &asked.attachments[..] else { panic!("{asked:#?}") };
            for scope in ["npm test:*", "/tests/**", "Glob", "/work/lib"] {
                assert!(text.contains(scope), "{text}");
            }
        }
        let answer = if session { Answer::AllowForSession } else { Answer::Allow };
        client.send(request::Answer { thread: thread.id, item: asked.id, answer }).await;
        client.settle(&mut thread).await;

        let result = given.lock().unwrap()[0][2]["response"]["response"].clone();
        assert_eq!(result["behavior"], "allow");
        assert_eq!(result.get("updatedPermissions").cloned(), session.then(|| changes("session")));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn choosing_approval_again_after_a_session_mode_change_restores_it() {
    let request = control(
        "ask-write",
        json!({"subtype": "can_use_tool", "tool_name": "Write", "tool_use_id": "toolu_write",
        "input": {"file_path": "a"}, "permission_suggestions": [{"type": "setMode", "mode": "acceptEdits", "destination": "session"}]}),
    );
    let changed = json!({"type": "system", "subtype": "status", "permissionMode": "acceptEdits"});
    let mut approved = reply("One");
    approved[0] = changed.to_string();
    let first = vec![vec![begins().to_string(), request.to_string()], approved, reply("Two"), reply("Still editing")];
    let path = SocketPath::new();
    let given = Arc::new(Mutex::new(Vec::new()));
    start_daemon(&path, scripted(vec![first, vec![reply("Asking")]], given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;
    let asking = chosen(None, RuntimeMode::ApprovalRequired, false);
    client.say_on(thread.id, "Edit", Some(asking.clone())).await;
    client.follow_until(&mut thread, |t| t.items.iter().any(|item| item.kind == PermissionRequest)).await;
    let item = thread.items.iter().find(|item| item.kind == PermissionRequest).unwrap().id;
    client.send(request::Answer { thread: thread.id, item, answer: Answer::AllowForSession }).await;
    client.settle(&mut thread).await;
    assert_eq!(thread.settings.runtime_mode, Some(RuntimeMode::AutoAcceptEdits));
    client.exchange_on(&mut thread, "Continue", None).await;
    exchange_on(&mut client, &mut thread, asking, "Ask first").await;
    let replies: Vec<_> = conversation(&thread).into_iter().filter(|(kind, ..)| *kind == AssistantText).collect();
    assert_eq!(
        replies,
        [(AssistantText, "One", false), (AssistantText, "Two", false), (AssistantText, "Asking", false)]
    );
    let launches = given.lock().unwrap();
    let last = launches.iter().find(|lines| lines[1]["message"] == user("Ask first")["message"]).unwrap();
    assert_eq!(last[0]["permission-mode"], "default");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_supervised_message_sent_during_full_access_reaches_claude_only_under_supervision() {
    let path = SocketPath::new();
    let given = Arc::new(Mutex::new(Vec::new()));
    let first = vec![vec![begins().to_string(), asks_for_ls(1)], reply("One").split_off(1)];
    start_daemon(&path, scripted(vec![first, vec![reply("Two")]], given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;

    client.say_on(thread.id, "First", Some(chosen(None, RuntimeMode::FullAccess, false))).await;
    client.follow_until(&mut thread, |t| t.items.iter().any(|item| item.kind == PermissionRequest)).await;
    let steer = request::Send {
        thread: thread.id,
        text: "Second".to_owned(),
        send_id: SendId::new().unwrap(),
        agent: Some("claude".to_owned()),
        selection: crate::client::supervised(),
        attachments: Vec::new(),
        steer: thread.running_turn,
    };
    client.call(steer).await.unwrap();
    allow_every_request(&mut client, &mut thread, 1).await;
    client.settle(&mut thread).await;

    let given = given.lock().unwrap();
    let mut delivered = Vec::new();
    for launch in given.iter() {
        for line in launch {
            if let Some(text) = line["message"]["content"].as_str() {
                delivered.push((text, &launch[0]["permission-mode"]));
            }
        }
    }
    assert_eq!(delivered, [("First", &json!("bypassPermissions")), ("Second", &json!("default"))]);
}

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

/// Claude Code goes on to what it holds unread the moment it is interrupted, and passes over without a word a message
/// under a UUID it has seen, so either would lose the message or have it answered twice.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_claude_has_yet_to_read_as_the_user_interrupts_is_taken_back_and_given_to_it_anew() {
    let mut stopped = json!({
        "type": "result", "subtype": "error_during_execution", "is_error": true,
        "errors": ["Request was aborted."], "session_id": "s"
    });
    stopped["user_message_uuids"] = json!([EARLIER_UUID]);
    let turns = vec![
        partial(),
        vec![lifecycle("queued")],
        vec![lifecycle("cancelled")],
        vec![stopped.to_string()],
        reply("Two"),
    ];
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(vec![turns], given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;
    let id = thread.id;

    let conversing = async {
        client.say(id, "First").await;
        client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.text == "Partial")).await;
        let steer = request::Send {
            agent: None,
            thread: id,
            text: "Second".to_owned(),
            send_id: SendId::new().unwrap(),
            selection: None,
            attachments: Vec::new(),
            steer: thread.running_turn,
        };
        client.send(steer).await;
        client.follow_until(&mut thread, |thread| thread.waiting.iter().any(|message| message.steering)).await;
        client.send(request::Interrupt { thread: id, turn: ItemId(0) }).await;
        client.follow_until(&mut thread, |thread| thread.running_turn.is_none()).await;
        client.send(request::Resume { thread: id }).await;
        client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.text == "Two")).await;
        client.settle(&mut thread).await;
    };
    tokio::time::timeout(Duration::from_secs(10), conversing).await.expect("the message was never answered");

    let items = conversation(&thread);
    assert!(
        matches!(
            items[..],
            [
                (UserMessage, "First", false),
                (AssistantText, "Partial", true),
                (Interruption, _, false),
                (UserMessage, "Second", false),
                (AssistantText, "Two", false),
            ]
        ),
        "{items:?}"
    );
    let launches = given.lock().unwrap().clone();
    let [launch] = &launches[..] else { panic!("Claude Code was let go: {launches:?}") };
    let (steered, anew) = (&launch[2]["uuid"], &launch[5]["uuid"]);
    assert_ne!(steered, anew, "Claude Code would pass over the message");
    let mut steer = user("Second");
    steer["priority"] = json!("next");
    let withdraw =
        json!({"type": "control_request", "request": {"subtype": "cancel_async_message", "message_uuid": steered}});
    assert_eq!(without_ids(launch), [options(None), user("First"), steer, withdraw, interrupt(), user("Second")]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_sent_into_the_turn_goes_to_claude_next_waiting_for_no_subagent_and_is_answered_in_that_turn() {
    let mut working = reply("Working")[..2].to_vec();
    working.extend([
        json!({"type": "assistant", "message": {"role": "assistant", "content": [{"type": "tool_use", "id": "toolu_a",
            "name": "Agent", "input": {"description": "Count slowly", "prompt": "Count to sixty"}}]}})
        .to_string(),
        json!({"type": "system", "subtype": "task_started", "task_id": "task-a", "tool_use_id": "toolu_a",
            "description": "Count slowly", "prompt": "Count to sixty", "task_type": "local_agent"})
        .to_string(),
    ]);
    let ended_before_reading = json!({
        "type": "result", "subtype": "success", "is_error": false, "result": "Working",
        "user_message_uuids": [EARLIER_UUID], "session_id": "s"
    });
    let steered = [vec![ended_before_reading.to_string()], reply("Steered")].concat();
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(vec![vec![working, Vec::new(), steered]], given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;

    let id = thread.id;
    let pixels = b"\x89PNG\r\n\x1a\n pixels".to_vec();
    let shot = Upload {
        name: "shot.png".to_owned(),
        media_type: "image/png".to_owned(),
        bytes: Bytes(pixels.clone()),
        pasted: false,
    };
    let send = |text: &str, steer, attachments| request::Send {
        agent: None,
        thread: id,
        text: text.to_owned(),
        send_id: SendId::new().unwrap(),
        selection: None,
        attachments,
        steer,
    };
    client.send(send("First", None, Vec::new())).await;
    client.follow_until(&mut thread, |thread| !thread.tasks.is_empty()).await;
    client.send(send("Second", thread.running_turn, vec![shot.into()])).await;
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
    let content = launches[0][3]["message"]["content"].clone();
    let source = json!({"type": "base64", "media_type": "image/png", "data": Bytes(pixels).base64()});
    assert_eq!(content[0], json!({"type": "image", "source": source}));
    let pointed = content[1]["text"].as_str().unwrap();
    let saved = pointed.strip_prefix("Second\n\n[Attached image \"shot.png\" is saved at: ").expect(pointed);
    assert!(Path::new(saved).is_absolute(), "{pointed}");
    let mut steer = user("Second");
    steer["message"]["content"] = content;
    steer["priority"] = json!("next");
    let background =
        json!({"type": "control_request", "request": {"subtype": "background_tasks", "tool_use_id": "toolu_a"}});
    assert_eq!(launches, [vec![options(None), user("First"), background, steer]]);
}

/// Sends the message into the running turn, and has it read now once Claude Code holds it unread.
async fn send_now(client: &mut Client, thread: &mut Thread, text: &str) {
    let steer = request::Send {
        agent: None,
        thread: thread.id,
        text: text.to_owned(),
        send_id: SendId::new().unwrap(),
        selection: None,
        attachments: Vec::new(),
        steer: thread.running_turn,
    };
    client.send(steer).await;
    client.follow_until(thread, |thread| thread.waiting.iter().any(|message| message.steering)).await;
    let (item, turn) = (thread.waiting[0].id, thread.running_turn.unwrap());
    client.send(request::SendNow { thread: thread.id, item, turn }).await;
}

/// As Claude Code 2.1.358 answered the request: it ends what the turn runs, says so in a result that names the turn's
/// first message, and goes on to the message it held.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_claude_holds_unread_is_read_now_in_the_same_turn_once_sent_now() {
    let working = reply("Working")[..2].to_vec();
    let broke_off = json!({
        "type": "result", "subtype": "error_during_execution", "is_error": true, "terminal_reason": "aborted_tools",
        "user_message_uuids": [EARLIER_UUID], "session_id": "s"
    });
    let read = [vec![broke_off.to_string()], reply("Read")].concat();
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(vec![vec![working, Vec::new(), read]], given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;

    let conversing = async {
        client.say(thread.id, "First").await;
        client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.text == "Working")).await;
        send_now(&mut client, &mut thread, "Second").await;
        client.settle(&mut thread).await;
    };
    tokio::time::timeout(Duration::from_secs(10), conversing).await.expect("the message was never read");

    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "First", false),
            (AssistantText, "Working", false),
            (UserMessage, "Second", false),
            (AssistantText, "Read", false),
        ]
    );
    let launches = given.lock().unwrap().clone();
    let [launch] = &launches[..] else { panic!("Claude Code was let go: {launches:?}") };
    let mut steer = user("Second");
    steer["priority"] = json!("next");
    let read_now = json!({"type": "control_request", "request": {
        "subtype": "interrupt", "send_now": true, "message_uuid": launch[2]["uuid"]
    }});
    assert_eq!(without_ids(launch), [options(None), user("First"), steer, read_now]);
}

/// As Claude Code 2.1.358 does: it moves no command that has only just started, and says when it can. It then ends the
/// command's call, leaving the command to run, and reads the message.
#[tokio::test(flavor = "multi_thread")]
async fn a_command_claude_waits_on_goes_on_in_the_background_when_a_message_is_sent_now() {
    let mut working = reply("Working")[..2].to_vec();
    working.push(
        json!({"type": "assistant", "message": {"id": "msg-b", "role": "assistant", "content": [{"type": "tool_use", "id": "toolu_b",
            "name": "Bash", "input": {"command": "cargo build"}}]}})
        .to_string(),
    );
    let movable = json!({"type": "system", "subtype": "task_started", "task_id": "task-b", "tool_use_id": "toolu_b",
        "description": "Build", "is_backgrounded": false, "task_type": "local_bash"});
    let moved = json!({"type": "user", "message": {"role": "user", "content": [{"type": "tool_result",
        "tool_use_id": "toolu_b", "content": "Command was manually backgrounded by user with ID: task-b."}]}});
    let read = [vec![moved.to_string()], reply("Read")].concat();
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    let turns = vec![working, Vec::new(), vec![movable.to_string()], read];
    start_daemon(&path, scripted(vec![turns], given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;

    let conversing = async {
        client.say(thread.id, "First").await;
        client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.kind == ToolCall)).await;
        send_now(&mut client, &mut thread, "Second").await;
        client.settle(&mut thread).await;
    };
    tokio::time::timeout(Duration::from_secs(10), conversing).await.expect("the message was never read");

    let launches = given.lock().unwrap().clone();
    let mut steer = user("Second");
    steer["priority"] = json!("next");
    let moves =
        json!({"type": "control_request", "request": {"subtype": "background_tasks", "tool_use_id": "toolu_b"}});
    assert_eq!(without_ids(&launches[0]), [options(None), user("First"), steer, moves.clone(), moves]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_claude_process_that_does_not_stop_when_interrupted_is_ended_and_the_next_message_resumes_the_session() {
    let path = SocketPath::new();
    let launches: PathBuf = path.folder().join("launches");
    start_daemon(&path, stand_in(&launches, "hangs"));
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;

    client.say(thread.id, "First").await;
    client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.text == "Partial")).await;
    client.send(request::Interrupt { thread: thread.id, turn: ItemId(0) }).await;
    client.settle(&mut thread).await;
    client.exchange(&mut thread, "Second").await;

    let items = conversation(&thread);
    assert!(
        matches!(
            items[..],
            [
                (UserMessage, "First", false),
                (AssistantText, "Partial", true),
                (Interruption, _, false),
                (UserMessage, "Second", false),
                (AssistantText, "Partial reply", false),
            ]
        ),
        "{items:?}"
    );
    let sent = std::fs::read_to_string(sent_beside(&launches)).unwrap();
    let sent: Vec<Value> = sent.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    assert_eq!(without_ids(&sent), [user("First"), user("Second")], "not each message was sent once");
    assert_eq!(launched(&launches), ["", "session-1"]);
}

/// A shell script in `claude`'s place.
fn shell(script: &'static str) -> Claude {
    Claude::spawning(move || {
        let mut command = Command::new(lithium_testing::tool("sh"));
        command.env("PATH", lithium_testing::tools_path()).args(["-c", script]);
        Ok(command)
    })
}

/// Stops `turn`, and gives what the thread says of the stop.
async fn stopped_turn(client: &mut Client, thread: &mut Thread, turn: ItemId, within: Duration) -> String {
    client.send(request::Interrupt { thread: thread.id, turn }).await;
    let ended =
        client.follow_until(thread, |thread| thread.turns.last() == Some(&turn) && thread.running_turn.is_none());
    tokio::time::timeout(within, ended).await.expect("the turn went on after its stop");
    thread.items.last().unwrap().text.clone()
}

/// Stops the turn of the message waiting, and gives what the thread says of the stop.
async fn stopped(client: &mut Client, thread: &mut Thread, within: Duration) -> String {
    client.follow_until(thread, |thread| !thread.waiting.is_empty()).await;
    // Long enough for the daemon to be waiting on `claude`.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let turn = thread.waiting[0].id;
    stopped_turn(client, thread, turn, within).await
}

const AT_ONCE: Duration = Duration::from_secs(4);

#[tokio::test(flavor = "multi_thread")]
async fn a_turn_stopped_while_claude_starts_ends_at_once() {
    let path = SocketPath::new();
    start_daemon(&path, shell("cat > /dev/null"));
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;
    client.say(thread.id, "First").await;
    assert_eq!(stopped(&mut client, &mut thread, AT_ONCE).await, "You interrupted this turn.");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_turn_stopped_while_claude_has_yet_to_change_its_model_ends_at_once() {
    let path = SocketPath::new();
    start_daemon(&path, shell(ANSWERING_ALL_BUT_A_MODEL));
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;
    let on = |model| Some(chosen(Some(model), RuntimeMode::FullAccess, false));
    client.exchange_on(&mut thread, "First", on("sonnet")).await;
    client.say_on(thread.id, "Second", on("opus")).await;
    assert_eq!(stopped(&mut client, &mut thread, AT_ONCE).await, "You interrupted this turn.");
}

#[tokio::test(flavor = "multi_thread")]
async fn what_claude_runs_in_the_background_outlives_a_stop_while_it_lists_its_skills() {
    let path = SocketPath::new();
    start_daemon(&path, shell(SLOW_TO_LIST_SKILLS));
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;
    client.exchange(&mut thread, "Start the server").await;
    client.say(thread.id, "Use $review").await;
    assert_eq!(stopped(&mut client, &mut thread, AT_ONCE).await, "You interrupted this turn.");
    client.exchange(&mut thread, "Third").await;
    let running: Vec<_> = thread.commands.iter().map(|command| command.text.as_str()).collect();
    assert_eq!(running, ["npm run dev"]);
}

const SLOW_TO_LIST_SKILLS: &str = r#"
read -r _
printf '%s\n' '{"type":"control_response","response":{"request_id":"initialize","subtype":"success","response":{}}}'
while read -r message; do
    case "$message" in
        *'"subtype":"reload_skills"'*)
            id=${message##*'"request_id":"'}
            sleep 1
            printf '{"type":"control_response","response":{"request_id":"%s","subtype":"success","response":{"skills":[]}}}\n' "${id%%'"'*}" ;;
        *'"type":"user"'*)
            uuid=${message##*'"uuid":"'}
            uuid=${uuid%%'"'*}
            printf '{"type":"system","subtype":"init","session_id":"s","user_message_uuids":["%s"]}\n' "$uuid"
            case "$message" in *'Start the server'*)
                printf '%s\n' '{"type":"system","subtype":"background_tasks_changed","tasks":[{"task_id":"b1","task_type":"local_bash","description":"npm run dev"}]}'
            esac
            printf '{"type":"result","subtype":"success","is_error":false,"result":"Done","user_message_uuids":["%s"]}\n' "$uuid" ;;
    esac
done
"#;

const ANSWERING_ALL_BUT_A_MODEL: &str = r#"
read -r _
printf '%s\n' '{"type":"control_response","response":{"request_id":"initialize","subtype":"success","response":{}}}'
while read -r message; do
    case "$message" in *'"type":"user"'*) ;; *) continue ;; esac
    uuid=${message##*'"uuid":"'}
    uuid=${uuid%%'"'*}
    printf '{"type":"system","subtype":"init","session_id":"s","user_message_uuids":["%s"]}\n' "$uuid"
    printf '{"type":"result","subtype":"success","is_error":false,"result":"One","user_message_uuids":["%s"]}\n' "$uuid"
done
"#;

#[tokio::test(flavor = "multi_thread")]
async fn a_claude_that_never_stops_writing_is_ended_once_its_turn_is_stopped() {
    let path = SocketPath::new();
    let flooding = r#"
read -r _
printf '%s\n' '{"type":"control_response","response":{"request_id":"initialize","subtype":"success","response":{}}}'
read -r message
uuid=${message##*'"uuid":"'}
printf '{"type":"system","subtype":"init","session_id":"s","user_message_uuids":["%s"]}\n' "${uuid%%'"'*}"
yes '{"type":"system","subtype":"status"}'"#;
    start_daemon(&path, shell(flooding));
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;
    client.say(thread.id, "First").await;
    // Claude writes without end once it has taken the message up. A turn stopped while Claude starts ends at once.
    client.follow_until(&mut thread, |thread| thread.running_turn.is_some()).await;
    let turn = thread.running_turn.unwrap();
    let said = stopped_turn(&mut client, &mut thread, turn, Duration::from_secs(20)).await;
    assert!(said.contains("the daemon ended the turn without it"), "{said}");
}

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
    resumed["resume-session-at"] = json!("a1");
    let started: Vec<Value> = given.lock().unwrap().iter().map(|launch| launch[0].clone()).collect();
    assert_eq!(started, [options(None), resumed]);
}

#[cfg(unix)]
fn started_by(launches: &Path) -> SpawnedGroup {
    let file = format!("{}.child", launches.display());
    let ids = std::fs::read_to_string(file).unwrap();
    let [group, child] = ids.split_whitespace().map(|id| id.parse().unwrap()).collect::<Vec<_>>()[..] else {
        panic!("not two ids: {ids:?}");
    };
    SpawnedGroup { group, child }
}

/// Killed with whatever is still in the group once the test is over, so that a test that fails leaves nothing behind.
#[cfg(unix)]
struct SpawnedGroup {
    group: libc::pid_t,
    child: libc::pid_t,
}

#[cfg(unix)]
impl Drop for SpawnedGroup {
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

/// The daemon reaps Claude Code once its group is empty, and only then is the group gone.
#[cfg(unix)]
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

/// A process killed is gone once its parent, here whichever process adopted it, has reaped it.
#[cfg(unix)]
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

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_claude_process_that_stops_mid_turn_takes_the_processes_it_started_with_it() {
    let path = SocketPath::new();
    let launches: PathBuf = path.folder().join("launches");
    start_daemon(&path, stand_in(&launches, "abandons"));

    let (thread, _) = converse(&path.0, &["First".to_owned()]).await;

    assert_eq!(conversation(&thread)[2].0, Failure);
    let started = started_by(&launches);
    let (group, child) = (started.group, started.child);
    assert!(gone(child).await, "the process Claude Code started outlived it");
    assert!(emptied(group).await, "Claude Code's group was left with a process in it");
    // Until Claude Code is reaped no other group can take its group's id, so the signal cannot reach a stranger.
    let asked = std::fs::read_to_string(format!("{}.asked", launches.display())).unwrap();
    assert_eq!(asked.trim(), "unreaped", "the group was signalled after Claude Code was reaped");
}

#[cfg(unix)]
#[test]
fn a_daemon_that_stops_ends_claude_and_the_processes_it_started() {
    let path = SocketPath::new();
    let launches = path.folder().join("launches");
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
        client.say(thread.id, "First").await;
        client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.text == "Partial")).await;
    });
    let started = started_by(&launches);
    let (group, apart) = (started.group, started.child);
    // SAFETY: getpgid takes a process id and touches no memory.
    assert_eq!(unsafe { libc::getpgid(apart) }, apart, "the command did not get its own process group");

    running.stop_after(claude.stop());

    let checking = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
    assert!(checking.block_on(gone(apart)), "the command run in a group of its own outlived the daemon");
    assert!(checking.block_on(emptied(group)), "Claude Code's group was left with a process in it");
}

#[cfg(unix)]
async fn partly_replied(path: &Path) -> (Client, Thread) {
    let (mut client, mut thread) = Client::with_thread(path, "claude", &temp_folder()).await;
    client.say(thread.id, "First").await;
    client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.text == "Partial")).await;
    (client, thread)
}

#[cfg(unix)]
#[test]
fn a_daemon_that_is_stopping_keeps_its_state_until_claude_has_stopped() {
    let path = SocketPath::new();
    let launches = path.folder().join("launches");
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
    assert!(emptied, "Claude Code's group was left with a process in it");
    assert!(lithiumd::Store::open(&path.home()).is_ok(), "the daemon kept its state once it had stopped");
}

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

/// POSIX sh, for macOS as for Linux: there `wc` pads its count with spaces, which arithmetic drops. Stderr is silenced
/// but where a test reads it, since each system's shell writes its own words there when a child of its is killed.
const STAND_IN: &str = r#"
LAUNCHES=$1 FIRST=$2 SENT=$3
case "$FIRST" in complains) ;; *) exec 2> /dev/null ;; esac
shift 3
resume=
while [ "$#" -gt 0 ]; do
    if [ "$1" = --resume ]; then shift; resume=$1; fi
    shift
done
read -r initialize
printf '%s\n' "$initialize" >> "$LAUNCHES.init"
printf '%s\n' "$resume" >> "$LAUNCHES"
printf '%s\n' '{"type":"control_response","response":{"request_id":"initialize","subtype":"success","response":{}}}'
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
    case "$message" in *'"type":"control_request"'*) continue ;; esac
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
        own=$(bash -c 'set -m; sleep 600 </dev/null >/dev/null 2>&1 & echo "$!"; disown')
        trap 'kill -s TERM "$own" 2> /dev/null; exit 0' TERM
        started "$own"
    fi
    printf '{"type":"system","subtype":"init","claude_code_version":"2.1.332","session_id":"session-1","user_message_uuids":["%s"]}\n' "$uuid"
    if [ "$FIRST" = limited ]; then
        printf '{"type":"result","subtype":"success","is_error":true,"api_error_status":429,"result":"Usage limit reached","user_message_uuid":"%s"}\n' "$uuid"
        continue
    fi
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
    if first exits; then
        pid "$$" > "$LAUNCHES.pid.part"
        mv "$LAUNCHES.pid.part" "$LAUNCHES.pid"
    fi
    printf '{"type":"result","subtype":"success","is_error":false,"result":"Partial reply","user_message_uuid":"%s"}\n' "$uuid"
    if first exits || first bequeaths; then exit 0; fi
done
"#;

async fn two_turns_through_processes(first: &str) -> (Thread, Vec<String>) {
    let (thread, options, _) = through_processes(first, &["First", "Second"]).await;
    (thread, options)
}

async fn through_processes(first: &str, prompts: &[&str]) -> (Thread, Vec<String>, Vec<String>) {
    let path = SocketPath::new();
    let launches: PathBuf = path.folder().join("launches");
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

fn sent_beside(launches: &Path) -> PathBuf {
    launches.with_file_name("sent")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_claude_process_that_dies_mid_turn_fails_the_turn_and_the_next_turn_resumes_the_session() {
    let (thread, options_given) = two_turns_through_processes("dies").await;

    let conversation = conversation(&thread);
    assert_eq!(conversation[..2], [(UserMessage, "First", false), (AssistantText, "Partial", true)]);
    assert_eq!(conversation[2].0, Failure);
    assert!(conversation[2].1.contains(&lithium_testing::exit(3)), "{:?}", conversation[2].1);
    assert_eq!(conversation[3..], [(UserMessage, "Second", false), (AssistantText, "Partial reply", false)]);
    assert_eq!(options_given, ["", "session-1"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_claude_process_that_exits_between_turns_is_started_again_and_resumes_the_session() {
    let path = SocketPath::new();
    let launches: PathBuf = path.folder().join("launches");
    start_daemon(&path, stand_in(&launches, "exits"));
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;
    client.exchange(&mut thread, "First").await;
    assert!(exited(recorded_pid(&launches)).await, "Claude Code did not exit");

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
    assert_eq!(launched(&launches), ["", "session-1"]);
}

async fn exited(pid: u32) -> bool {
    for _ in 0..100 {
        if lithium_testing::exited(pid) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    false
}

fn recorded_pid(launches: &Path) -> u32 {
    std::fs::read_to_string(format!("{}.pid", launches.display())).unwrap().trim().parse().unwrap()
}

/// A process Claude Code leaves behind holds its pipes open, standing in for a program started for another thread.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_claude_process_that_exits_between_turns_is_replaced_though_its_pipes_are_held_open() {
    let path = SocketPath::new();
    let launches: PathBuf = path.folder().join("launches");
    start_daemon(&path, stand_in(&launches, "bequeaths"));
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;
    client.exchange(&mut thread, "First").await;
    let started = started_by(&launches);
    assert!(exited(started.group as u32).await, "Claude Code did not exit");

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
    assert_eq!(launched(&launches), ["", "session-1"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_claude_took_before_stopping_unanswered_fails_its_turn_and_is_never_sent_again() {
    let (thread, options_given, sent) = through_processes("swallows", &["First", "Second", "Third"]).await;

    assert_eq!(sent, ["First", "Second", "Third"], "not each message was sent once");
    let conversation = conversation(&thread);
    let before =
        [(UserMessage, "First", false), (AssistantText, "Partial reply", false), (UserMessage, "Second", false)];
    assert_eq!(conversation[..3], before);
    assert_eq!(conversation[3].0, Failure);
    assert!(conversation[3].1.contains("before the turn finished"), "{:?}", conversation[3].1);
    assert_eq!(conversation[4..], [(UserMessage, "Third", false), (AssistantText, "Partial reply", false)]);
    assert_eq!(options_given, ["", "session-1"]);
}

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

fn named(mut result: Value) -> Value {
    result["user_message_uuid"] = json!(MESSAGE_UUID);
    result["user_message_uuids"] = json!([MESSAGE_UUID]);
    result
}

fn unnamed_reply(text: &str) -> String {
    reply(text)[1].clone()
}

const ANSWERED: [(ItemKind, &str, bool); 4] = [
    (UserMessage, "First", false),
    (AssistantText, "One", false),
    (UserMessage, "Second", false),
    (AssistantText, "Two", false),
];

fn status() -> String {
    json!({"type": "system", "subtype": "status", "status": null}).to_string()
}

/// Its output closes while it is still reading.
#[tokio::test(flavor = "multi_thread")]
async fn a_claude_that_ends_between_turns_is_replaced_before_the_next_message_reaches_it() {
    let given = Arc::new(Mutex::new(Vec::new()));
    let (report, late) = tokio::sync::oneshot::channel();
    let failing = Mutex::new(Some(report));
    let launch = {
        let given = given.clone();
        move |command: &Command| {
            let (daemon_input, input) = tokio::io::duplex(1 << 16);
            let (mut output, daemon_output) = tokio::io::duplex(1 << 16);
            if let Some(report) = failing.lock().unwrap().take() {
                tokio::spawn(async move {
                    let mut lines = BufReader::new(input).lines();
                    initialize(&mut lines, &mut output).await;
                    let message = next(&mut lines).await;
                    write(&mut output, &reply("One"), message["uuid"].as_str().unwrap()).await;
                    drop(output);
                    let _ = report.send(sent(&mut lines).await);
                });
            } else {
                tokio::spawn(play(launch_flags(command), vec![reply("Two")], input, output, given.clone()));
            }
            Ok(Adapter::from_pipes(daemon_input, daemon_output, "Claude Code"))
        }
    };
    let path = SocketPath::new();
    start_daemon(&path, Claude::new(launch));

    let (thread, _) = converse(&path.0, &["First".to_owned(), "Second".to_owned()]).await;

    assert_eq!(conversation(&thread), ANSWERED);
    assert_eq!(given.lock().unwrap()[0][0], options(Some("s")), "the second Claude does not resume the session");
    assert_eq!(late.await.unwrap(), None, "the process that ended was sent the message");
}

fn notified(summary: &str) -> String {
    let notification = json!({
        "type": "system", "subtype": "task_notification", "task_id": "b1", "status": "completed",
        "output_file": "/tmp/b1.output", "summary": summary, "session_id": "s"
    });
    notification.to_string()
}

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

/// Version 8 is the version for a UUID made as its maker chooses.
fn of_version_8(uuid: &str) -> bool {
    let groups: Vec<_> = uuid.split('-').map(str::len).collect();
    let hex = uuid.chars().all(|digit| digit == '-' || digit.is_ascii_digit() || ('a'..='f').contains(&digit));
    groups == [8, 4, 4, 4, 12] && hex && uuid[14..15] == *"8" && "89ab".contains(&uuid[19..20])
}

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

    client.say(thread.id, "First").await;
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

async fn converse_settled(path: &Path, prompts: &[&str]) -> Thread {
    let conversing = async {
        let (mut client, mut thread) = Client::with_thread(path, "claude", &temp_folder()).await;
        for &prompt in prompts {
            client.say(thread.id, prompt).await;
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

fn lifecycle(state: &str) -> String {
    json!({"type": "command_lifecycle", "command_uuid": MESSAGE_UUID, "state": state}).to_string()
}

fn stamped(mut line: Value) -> String {
    line["user_message_uuid"] = json!(MESSAGE_UUID);
    line["user_message_uuids"] = json!([MESSAGE_UUID]);
    line.to_string()
}

/// Claude Code 2.1.332 names the message in its way through the queue and in the line that begins its turn; 2.1.282
/// names it first in the turn's first reply.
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

#[tokio::test(flavor = "multi_thread")]
async fn a_message_turn_ends_only_at_the_result_that_names_its_message_if_claude_names_any() {
    let plain = || json!({"type": "result", "subtype": "success", "is_error": false, "result": "Mine"}).to_string();
    let older = |mut line: Value, version: &str| {
        line["claude_code_version"] = json!(version);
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
    let unnamed = [&own[..2], &own[4..]].concat();
    let mut reply_of_older = reply("Two");
    reply_of_older[0] = older(init(), "2.1.281");
    let cases = [
        ([own_turn(Some("Mine"), succeeded()), reply("Two")].concat(), &own[..]),
        (vec![init().to_string(), unnamed_reply("Mine"), plain()].into_iter().chain(reply("Two")).collect(), &own),
        (vec![unnamed_reply("Mine"), plain()].into_iter().chain(reply("Two")).collect(), &within),
        ([vec![older(init(), "2.1.281"), unnamed_reply("Mine"), plain()], reply_of_older].concat(), &within),
        (vec![older(init(), "2.1.245"), unnamed_reply("Two"), plain()], &unnamed),
    ];
    for (second, expected) in cases {
        let path = SocketPath::new();
        start_daemon(&path, scripted(vec![vec![reply("One"), second.clone(), reply("Three")]], Arc::default()));

        let thread = converse_settled(&path.0, &["First", "Second", "Third"]).await;

        let shown: Vec<_> = conversation(&thread).iter().map(|&(kind, text, _)| (kind, text)).collect();
        assert_eq!(shown, expected, "when Claude writes {second:#?}");
    }
}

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

const REFUSED: &str = "Claude Code did not start, so this message did not reach Claude.";

#[tokio::test(flavor = "multi_thread")]
async fn a_start_claude_code_refuses_fails_the_turn_with_its_reason_and_says_the_message_did_not_reach_claude() {
    let why = "Your organization does not allow Claude Code for this account.";
    let path = SocketPath::new();
    let refused = json!({"type": "result", "subtype": "error_during_execution", "is_error": true,
        "errors": [why], "startup_failure_reason": "org_config_refused"});
    let claude = through_small_pipes(1 << 16, move |mut lines, mut output| async move {
        next(&mut lines).await;
        write(&mut output, &[refused.to_string()], "").await;
    });
    start_daemon(&path, claude);

    let thread = converse_in_time(&path.0, &["First"]).await;

    let failed = format!("{REFUSED}\n\n{why}");
    assert_eq!(conversation(&thread), [(UserMessage, "First", false), (Failure, failed.as_str(), false)]);
}

fn ask_for_bash(command: &str, mut request: Value) -> Value {
    request["subtype"] = json!("can_use_tool");
    request["tool_name"] = json!("Bash");
    request["tool_use_id"] = json!("toolu_bash");
    request["input"] = json!({"command": command});
    control("ask-bash", request)
}

fn asks_for_ls(id: u64) -> String {
    control(
        &format!("ask-{id}"),
        json!({"subtype": "can_use_tool", "tool_name": "Bash", "input": {"command": "ls"},
        "tool_use_id": "toolu_sub", "agent_id": "agent-1"}),
    )
    .to_string()
}

fn allows_ls(id: u64) -> Value {
    success(&format!("ask-{id}"), json!({"behavior": "allow", "updatedInput": {"command": "ls"}}))
}

async fn allow_every_request(client: &mut Client, thread: &mut Thread, open: usize) {
    let asking = |thread: &Thread| {
        let open = |item: &&Item| item.kind == PermissionRequest && item.state == ItemState::Open;
        thread.items.iter().filter(open).map(|item| item.id).collect::<Vec<_>>()
    };
    client.follow_until(thread, |thread| asking(thread).len() == open).await;
    for item in asking(thread) {
        client.send(request::Answer { thread: thread.id, item, answer: Answer::Allow }).await;
    }
}

/// The second request comes only once Claude has ended the turn, so both are open only in a turn that outlasted that.
/// Claude is in no turn then, so a message sent into this one would be answered in a turn Claude began after it.
#[tokio::test(flavor = "multi_thread")]
async fn requests_open_after_claude_ends_its_turn_keep_it_open_for_their_answers_and_a_message_sent_into_it_waits() {
    let mut first = reply("One");
    first.insert(2, asks_for_ls(1));
    first.push(asks_for_ls(2));
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(vec![vec![first, vec![], vec![], reply("Two")]], given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;
    let id = thread.id;
    let send = |text: &str, steer| request::Send {
        agent: None,
        steer,
        thread: id,
        text: text.to_owned(),
        send_id: SendId::new().unwrap(),
        selection: None,
        attachments: Vec::new(),
    };

    let conversing = async {
        client.send(send("First", None)).await;
        let open = |thread: &Thread| thread.items.iter().filter(|item| item.state == ItemState::Open).count();
        client.follow_until(&mut thread, |thread| open(thread) == 2).await;
        client.send(send("Second", thread.running_turn)).await;
        allow_every_request(&mut client, &mut thread, 2).await;
        client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.text == "Two")).await;
        client.settle(&mut thread).await;
    };
    tokio::time::timeout(Duration::from_secs(10), conversing).await.expect("a turn never ended");

    let asked = (PermissionRequest, "Bash ls", false);
    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "First", false),
            (AssistantText, "One", false),
            asked,
            asked,
            (UserMessage, "Second", false),
            (AssistantText, "Two", false),
        ]
    );
    assert_eq!(thread.turns.len(), 2, "the requests were not asked in the turn of the message");
    let launches: Vec<_> = given.lock().unwrap().iter().map(|launch| without_ids(launch)).collect();
    assert_eq!(launches, [vec![options(None), user("First"), allows_ls(1), allows_ls(2), user("Second")]]);
}

/// The recording keeps nothing of the account, the machine, or the user's configuration: paths and identifiers were
/// replaced, all but what Lithium reads was left out, and the Agent tool's streamed input was joined into one piece.
/// Claude's background agent asks to write a file only after Claude has ended the turn that started it.
#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_request_of_a_background_agent_between_turns_opens_a_turn_and_its_answer_reaches_claude() {
    let recording = Recording::read_recorded("lithium/background_request.jsonl");
    let (prompt, expected) = (recording.prompts().remove(0), recording.sent.clone());
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(recording.processes, given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;
    let send = request::Send {
        agent: None,
        steer: None,
        thread: thread.id,
        text: prompt.clone(),
        send_id: SendId::new().unwrap(),
        selection: crate::client::supervised(),
        attachments: Vec::new(),
    };
    let reported = "The subagent finished: it reports creating `c.txt` with \"alpha\" on the first line and \"beta\" on \
                    the second, read from `a.txt` and `b.txt`. I have not opened the file myself to confirm.";

    let conversing = async {
        client.send(send).await;
        allow_every_request(&mut client, &mut thread, 1).await;
        client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.text == reported)).await;
        client.settle(&mut thread).await;
    };
    tokio::time::timeout(Duration::from_secs(10), conversing).await.expect("a turn never ended");

    let launches = given.lock().unwrap().clone();
    assert_eq!(without_ids(&launches[0][1..]), expected, "the daemon's lines differ from the recording's");
    let finished = "I've created `/work/project/c.txt`. `a.txt` held \"alpha\" and `b.txt` held \"beta\", so the new \
                    file has \"alpha\" on the first line and \"beta\" on the second.";
    let shown = conversation(&thread);
    let (asked, rest) = (shown[2], [&shown[..2], &shown[3..]].concat());
    assert_eq!(
        rest,
        [
            (UserMessage, prompt.as_str(), false),
            (AssistantText, "started", false),
            (PermissionRequest, "Write /work/project/c.txt", false),
            (Wake, finished, false),
            (AssistantText, reported, false),
        ]
    );
    assert!(asked.0 == Wake && asked.1.contains("\"Combine a.txt and b.txt\""), "{asked:?} does not say who asks");
    let request = thread.items[3].request.as_ref();
    assert_eq!(request.and_then(|request| request.answer.as_ref()), Some(&Answer::Allow));
}

/// The recording keeps nothing of the account, the machine, or the user's configuration: paths and identifiers were
/// replaced, and all but what Lithium reads was left out.
#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_session_in_which_claude_asks_questions_replays_with_the_replies_as_the_tools_answers() {
    let recording = Recording::read_recorded("lithium/asked_questions.jsonl");
    let (prompt, expected) = (recording.prompts().remove(0), recording.sent.clone());
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(recording.processes, given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;

    client.say(thread.id, &prompt).await;
    let asking = |thread: &Thread| thread.items.iter().find(|item| item.kind == Question).map(|item| item.id);
    client.follow_until(&mut thread, |thread| asking(thread).is_some()).await;
    let replies = vec![Reply::Chose(vec![0]), Reply::Chose(vec![0, 1])];
    let item = asking(&thread).unwrap();
    client.send(request::Reply { thread: thread.id, item, first: 0, replies: replies.clone() }).await;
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

/// Recorded from Claude Code 2.1.336 on Sonnet 4.6, which gives Claude its task tools, and again with them switched off,
/// when it gives Claude `TodoWrite` instead. The recordings keep nothing of the account, the machine, or the user's
/// configuration: paths and identifiers were replaced, and all but what Lithium reads was left out.
#[tokio::test(flavor = "multi_thread")]
async fn claudes_list_of_its_work_shows_as_its_tools_last_left_it_whichever_tools_it_has() {
    let done = |texts: [&str; 3]| texts.map(|text| Todo { text: text.to_owned(), state: TodoState::Done }).to_vec();
    let cases = [
        ("lithium/task_tools.jsonl", done(["Create a.txt", "Create b.txt", "Create c.txt"])),
        (
            "lithium/todo_write.jsonl",
            done([
                "Create a.txt containing 'a.txt'",
                "Create b.txt containing 'b.txt'",
                "Create c.txt containing 'c.txt'",
            ]),
        ),
    ];
    for (recorded, last) in cases {
        let recording = Recording::read_recorded(recorded);
        let (prompt, expected) = (recording.prompts().remove(0), recording.sent.clone());
        let given = Arc::new(Mutex::new(Vec::new()));
        let path = SocketPath::new();
        start_daemon(&path, scripted(recording.processes, given.clone()));
        let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;

        client.exchange(&mut thread, &prompt).await;

        let lists: Vec<&[Todo]> =
            thread.items.iter().filter(|item| item.kind == ItemKind::Todos).map(|item| &item.todos[..]).collect();
        assert_eq!(lists, [&last[..]], "{recorded}");
        let launches = given.lock().unwrap().clone();
        assert_eq!(
            without_ids(&launches[0][1..]),
            expected,
            "{recorded}: the daemon's lines differ from the recording's"
        );
    }
}

/// The recording keeps nothing of the account, the machine, the user's configuration, or what Claude wrote. The moment
/// the window resets was moved to 2026-01-07 00:00:00 UTC.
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
    let weekly = Limit::new(week, UsedPercent::of_percent(77.0), Some(1_767_744_000)).unwrap();
    assert_eq!(windows.iter().map(|LimitReading { limit, .. }| limit).collect::<Vec<_>>(), [&weekly]);
}

#[tokio::test(flavor = "multi_thread")]
async fn claudes_subagents_count_before_the_parent_finishes_and_only_once_afterwards() {
    let (finish, finishing) = tokio::sync::oneshot::channel();
    let claude = through_small_pipes(1 << 16, move |mut lines, mut output| async move {
        initialize(&mut lines, &mut output).await;
        let message = next(&mut lines).await;
        let uuid = message["uuid"].as_str().unwrap();
        let recorded = Recording::read("borrowed/claude_nested_subagent_model/claude_transcript.ndjson");
        let (result, work) = recorded.processes[0][0].split_last().unwrap();
        write(&mut output, work, uuid).await;

        let asked: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(asked["request"], json!({"subtype": "get_usage", "skip_behaviors": true}));
        let result_line: Value = serde_json::from_str(result).unwrap();
        let haiku = "claude-haiku-4-5-20251001";
        let session = json!({"model_usage": {haiku: result_line["modelUsage"][haiku]}});
        let answer = success(asked["request_id"].as_str().unwrap(), json!({"session": session}));
        write(&mut output, &[answer.to_string()], uuid).await;
        finishing.await.unwrap();
        write(&mut output, std::slice::from_ref(result), uuid).await;
    });
    let path = SocketPath::new();
    start_daemon(&path, claude);
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;

    client.say(thread.id, "Delegate").await;
    let live = client.follow_until(&mut thread, |thread| !thread.usage.is_empty());
    tokio::time::timeout(Duration::from_secs(30), live).await.expect("no cost while the parent worked");
    let cost = |thread: &Thread| thread.usage.iter().map(|used| used.cost.unwrap()).sum::<u64>();
    assert_eq!(cost(&thread), 77_090_700);
    finish.send(()).unwrap();
    client.settle(&mut thread).await;
    assert_eq!(cost(&thread), 322_476_600);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_limits_claude_code_answers_after_a_turn_show_fables_weekly_window_apart_from_every_models() {
    let claude = through_small_pipes(1 << 16, |mut lines, mut output| async move {
        initialize(&mut lines, &mut output).await;
        let message = next(&mut lines).await;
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
        let answer = success(asked["request_id"].as_str().unwrap(), json!({"rate_limits": limits}));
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
    let every = Limit::new(week(None), UsedPercent::of_percent(90.0), resets).unwrap();
    let fable =
        Limit::new(week(Some(lithium_protocol::Models::Fable)), UsedPercent::of_percent(100.0), resets).unwrap();
    let heard: Vec<&Limit> = windows.iter().map(|LimitReading { limit, .. }| limit).collect();
    assert!(heard.len() == 2 && heard.contains(&&every) && heard.contains(&&fable), "{heard:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_permission_request_claude_withdrew_is_not_denied_when_its_turn_ends() {
    let mut first = reply("One");
    first.splice(2..2, [asks_for_ls(1), json!({"type": "control_cancel_request", "request_id": "ask-1"}).to_string()]);
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(vec![vec![first, reply("Two")]], given.clone()));

    let thread = converse_in_time(&path.0, &["First", "Second"]).await;

    let shown = conversation(&thread);
    assert_eq!(shown[2], (PermissionRequest, "Bash ls", true), "the request was not withdrawn");
    let launches: Vec<_> = given.lock().unwrap().iter().map(|launch| without_ids(launch)).collect();
    assert_eq!(launches, [vec![options(None), user("First"), user("Second")]]);
}

/// `holds` is the size in bytes of the pipe to Claude Code; its output's holds 64.
fn through_small_pipes<Playing: Future<Output = ()> + Send + 'static>(
    holds: usize,
    play: impl FnOnce(Lines<BufReader<DuplexStream>>, DuplexStream) -> Playing + Send + 'static,
) -> Claude {
    let play = Mutex::new(Some(play));
    let launch = move |_: &Command| {
        let play = play.lock().unwrap().take().ok_or_else(|| io::Error::other("the script has no more processes"))?;
        let (daemon_input, input) = tokio::io::duplex(holds);
        let (output, daemon_output) = tokio::io::duplex(64);
        tokio::spawn(play(BufReader::new(input).lines(), output));
        Ok(Adapter::from_pipes(daemon_input, daemon_output, "Claude Code"))
    };
    Claude::new(launch)
}

async fn answered_writing_in_the_turn(not_utf8: &'static [u8]) -> Thread {
    let claude = through_small_pipes(1 << 16, move |mut lines, mut output| async move {
        initialize(&mut lines, &mut output).await;
        let message = next(&mut lines).await;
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

#[tokio::test(flavor = "multi_thread")]
async fn a_line_that_is_not_utf8_in_a_turn_is_passed_over_and_the_turn_goes_on() {
    let thread = answered_writing_in_the_turn(b"not \xc3 UTF-8\n").await;

    assert_eq!(conversation(&thread), ANSWERED);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_claude_process_that_writes_while_not_reading_is_still_read_and_hears_the_interrupt_once_it_reads() {
    // Still thousands of times the 8-byte pipe buffer, while finishing well within `STOP_WITHIN` under parallel tests.
    let pieces = 200;
    let (go, told) = tokio::sync::oneshot::channel::<()>();
    let claude = through_small_pipes(8, move |mut lines, mut output| async move {
        initialize(&mut lines, &mut output).await;
        let message = next(&mut lines).await;
        let uuid = message["uuid"].as_str().unwrap().to_owned();
        write(&mut output, &partial(), &uuid).await;
        told.await.unwrap();
        let piece = json!({"type": "stream_event", "parent_tool_use_id": null,
            "event": {"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "x"}}});
        write(&mut output, &vec![piece.to_string(); pieces], &uuid).await;
        let why = match next(&mut lines).await {
            line if line["request"]["subtype"] == "interrupt" => "Request was aborted.".to_owned(),
            line => format!("Claude Code was sent {line} instead of the interrupt."),
        };
        let stopped = json!({"type": "result", "subtype": "error_during_execution", "is_error": true, "errors": [why]});
        write(&mut output, &[named(stopped).to_string()], &uuid).await;
        let _open = (lines, output);
        std::future::pending().await
    });
    let path = SocketPath::new();
    start_daemon(&path, claude);
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;

    client.say(thread.id, "First").await;
    client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.text == "Partial")).await;
    client.send(request::Interrupt { thread: thread.id, turn: ItemId(0) }).await;
    go.send(()).unwrap();
    client.settle(&mut thread).await;

    let said = format!("Partial{}", "x".repeat(pieces));
    let items = conversation(&thread);
    assert!(
        matches!(items[..], [
            (UserMessage, "First", false),
            (AssistantText, reply, true),
            (Interruption, _, false),
        ] if reply == said),
        "{items:?}"
    );
}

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

    client.say(thread.id, "First").await;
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
        control(
            "ask-1",
            json!({"subtype": "can_use_tool", "tool_name": "Bash", "input": {"command": "ls"},
            "tool_use_id": "toolu_1"}),
        )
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

    client.say(thread.id, "First").await;
    client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.kind == PermissionRequest)).await;
    let asked = thread.items.iter().find(|item| item.kind == PermissionRequest).unwrap().id;
    client.send(request::Answer { thread: thread.id, item: asked, answer: Answer::Allow }).await;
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
    let allowed = allows_ls(1);
    let launches: Vec<_> = given.lock().unwrap().iter().map(|launch| without_ids(launch)).collect();
    assert_eq!(launches, [vec![options(None), user("First"), allowed, user("Second")]]);
}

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

    client.say(thread.id, "First").await;
    client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.text == "Partial")).await;
    let woken = thread.running_turn.unwrap();
    client.send(request::Interrupt { thread: thread.id, turn: woken }).await;
    client.settle(&mut thread).await;
    client.exchange(&mut thread, "Second").await;

    assert_eq!(thread.items.iter().find(|item| item.id == woken).map(|item| item.kind), Some(Wake));
    let items = conversation(&thread);
    assert!(
        matches!(
            items[..],
            [
                (UserMessage, "First", false),
                (AssistantText, "One", false),
                (Wake, "Command \"Wait\" completed", false),
                (AssistantText, "Partial", true),
                (Interruption, _, false),
                (UserMessage, "Second", false),
                (AssistantText, "Two", false),
            ]
        ),
        "{items:?}"
    );
    let launches: Vec<_> = given.lock().unwrap().iter().map(|launch| without_ids(launch)).collect();
    assert_eq!(launches, [vec![options(None), user("First"), interrupt(), user("Second")]]);
}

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
    client.send(request::Answer { thread: thread.id, item, answer: Answer::Allow }).await;
}

fn woken(thread: &Thread) -> bool {
    let opened = |turn| thread.items.iter().any(|item| item.id == turn && item.kind == Wake);
    thread.running_turn.is_some_and(opened)
}

/// The recording keeps nothing of the account, the machine, or the user's configuration. Each tool's streamed input was
/// joined into one piece.
#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_session_in_which_claude_wakes_by_itself_replays_each_turn_in_its_own_turn() {
    let recording = Recording::read_recorded("lithium/self_started_turns.jsonl");
    let (prompts, expected) = (recording.prompts(), recording.sent.clone());
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(recording.processes, given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;
    let send = |text: &String| request::Send {
        agent: None,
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
    client.send(request::Interrupt { thread: thread.id, turn: thread.running_turn.unwrap() }).await;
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
    let conversation = conversation(&thread);
    let [previous @ .., (Interruption, _, false)] = &conversation[..] else { panic!("{conversation:#?}") };
    let shown: Vec<_> = previous.iter().map(|&(kind, text, _)| (kind, text.to_owned())).collect();
    assert_eq!(shown, turns);
    assert!(conversation.iter().all(|&(_, _, failed)| !failed), "{conversation:#?}");
    let launches: Vec<_> = given.lock().unwrap().iter().map(|launch| without_ids(launch)).collect();
    assert_eq!(launches, [[vec![options(None)], expected].concat()], "the daemon's lines differ from the recording's");
}

/// Set for the copy of a test whose daemon's stderr the test reads.
const LOGGING: &str = "LITHIUM_TEST_LOGGING";

#[test]
fn claudes_stderr_is_shown_in_a_turn_it_fails_and_never_in_the_daemons_log() {
    if std::env::var_os(LOGGING).is_some() {
        let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
        let (thread, _) = runtime.block_on(two_turns_through_processes("complains"));
        let conversation = conversation(&thread);
        assert_eq!(conversation[..2], [(UserMessage, "First", false), (AssistantText, "Partial", true)]);
        let (kind, why, _) = conversation[2];
        assert_eq!(kind, Failure);
        assert!(why.contains(&lithium_testing::exit(3)) && why.ends_with("MARKER-7Q complaint 99"), "{why}");
        assert!(!why.contains("complaint 0\n"), "more of stderr was kept than the end: {why}");
        assert_eq!(conversation[3..], [(UserMessage, "Second", false), (AssistantText, "Partial reply", false)]);
        return;
    }

    let current = std::thread::current();
    let name = current.name().unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture"])
        .env(LOGGING, "1")
        .output()
        .unwrap();

    let (stdout, stderr) = (String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    assert!(output.status.success(), "the copy failed:\n{stdout}\n{stderr}");
    assert!(!stderr.contains("MARKER"), "Claude Code's stderr reached the daemon's log:\n{stderr}");
    let noted = "lithiumd: Claude Code for thread 1 wrote to its stderr, which is left out of the log\n";
    assert_eq!(stderr.matches(noted).count(), 1, "the log does not say so once:\n{stderr}");
}

#[test]
fn a_line_from_claude_that_is_passed_over_is_logged_by_where_and_how_never_by_what_it_holds() {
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

    let current = std::thread::current();
    let name = current.name().unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture"])
        .env(LOGGING, "1")
        .output()
        .unwrap();

    let (stdout, stderr) = (String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    assert!(output.status.success(), "the copy failed:\n{stdout}\n{stderr}");
    assert!(!stderr.contains("MARKER"), "a line's own words reached the daemon's log:\n{stderr}");
    let between = stderr.lines().filter(|line| line.ends_with("from Claude Code between turns")).count();
    let within =
        stderr.lines().filter(|line| line.starts_with("lithiumd: skipped") && line.ends_with("Claude Code")).count();
    assert_eq!((between, within), (4, 1), "not each line passed over is logged once:\n{stderr}");
    let undecoded = stderr.matches("lithiumd: skipped a line from Claude Code, which is").count();
    assert_eq!(undecoded, 2, "not each line that could not be read is logged once:\n{stderr}");
}

fn stand_in(launches: &Path, first: &str) -> Claude {
    stand_in_inheriting(launches, first, "", &[])
}

/// A stand-in whose shell runs `before` as it starts, with the launches' file as its first argument, started by a
/// daemon whose own environment holds each of `inherited`.
pub(crate) fn stand_in_inheriting(
    launches: &Path,
    first: &str,
    before: &'static str,
    inherited: &'static [(&'static str, &'static str)],
) -> Claude {
    let (launches, first, sent) = (launches.to_owned(), first.to_owned(), sent_beside(launches));
    let command = move || {
        // `tool("sh")` runs Git's shell directly on Windows, without the `bin\sh.exe` wrapper that otherwise keeps
        // the pipes open and hides the shell's own process id.
        let mut command = Command::new(lithium_testing::tool("sh"));
        command
            .envs(inherited.iter().copied())
            .env("PATH", lithium_testing::tools_path())
            .arg("-c")
            .arg(format!("{}{before}{STAND_IN}", lithium_testing::NAMING))
            .arg("stand-in")
            .arg(&launches)
            .arg(&first)
            .arg(&sent);
        Ok(command)
    };
    Claude::spawning(command)
}

/// Who a stand-in for Claude Code says is signed in to it as it starts, and how much of the week it says they have used.
#[derive(Clone, Copy)]
pub(crate) struct SignedIn {
    pub(crate) address: &'static str,
    pub(crate) when_asked: u32,
    pub(crate) in_a_turn: u32,
    /// How many times it has been asked for the limits.
    pub(crate) asked: usize,
}

/// Claude as the daemon provides it, whose every program is signed in as `who` says when it starts, and goes on
/// telling of that sign-in's use whoever signs in after.
pub(crate) fn signed_in(who: Arc<Mutex<SignedIn>>) -> Provider {
    let claude = Claude::new(move |_: &Command| {
        let (daemon_input, input) = tokio::io::duplex(1 << 16);
        let (mut output, daemon_output) = tokio::io::duplex(1 << 16);
        let (who, mine) = (who.clone(), *who.lock().unwrap());
        tokio::spawn(async move {
            let mut lines = BufReader::new(input).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let sent: Value = serde_json::from_str(&line).unwrap();
                let answer = match sent["request"]["subtype"].as_str() {
                    Some("initialize") => json!({"account": {"email": mine.address, "subscriptionType": "max"}}),
                    Some("get_usage") => {
                        who.lock().unwrap().asked += 1;
                        json!({"rate_limits": {"seven_day": {"utilization": mine.when_asked}}})
                    }
                    Some(_) => json!({}),
                    None => json!({"rateLimitType": "seven_day", "utilization": f64::from(mine.in_a_turn) / 100.0}),
                };
                let said = match sent["request_id"].as_str() {
                    Some(id) => vec![success(id, answer).to_string()],
                    None => {
                        let mut said = reply("One");
                        said.insert(1, json!({"type": "rate_limit_event", "rate_limit_info": answer}).to_string());
                        said
                    }
                };
                write(&mut output, &said, sent["uuid"].as_str().unwrap_or_default()).await;
            }
        });
        Ok(Adapter::from_pipes(daemon_input, daemon_output, "Claude Code"))
    });
    Provider {
        hears_limits: true,
        agent: Arc::new(move |launching| {
            let parts = (with_launch_options(claude.clone()).agent)(launching.clone());
            ProviderParts { asker: Some(claude.on(launching).asker()), ..parts }
        }),
        ..with_launch_options(Claude::installed())
    }
}

/// Claude as the daemon provides it, with accounts that have launch options, and nothing but conversations started.
pub(crate) fn with_launch_options(claude: Claude) -> Provider {
    Provider {
        name: "Claude".to_owned(),
        programs: &[],
        hears_limits: false,
        takes_arguments: true,
        standard_speed: None,
        agent: Arc::new(move |launching| {
            let claude = claude.on(launching);
            let constructor = Arc::new(move |folder: &Path, session| Box::new(claude.agent(folder, session)) as _);
            let lister: Lister =
                Arc::new(|| Box::pin(std::future::ready(ModelList::Unavailable { reason: "-".into() })));
            let commander: Commander =
                Arc::new(|_: &Path| Box::pin(std::future::ready(CommandList::Unavailable { reason: "-".into() })));
            ProviderParts {
                constructor,
                lister,
                commander,
                asker: None,
                sign_in: None,
                changed: None,
                live: false,
                writer: None,
            }
        }),
    }
}

fn stand_in_agents(launches: &Path) -> Agents {
    let claude = stand_in(launches, "lasts");
    Agents::new().register("claude", move |folder, kept| Box::new(claude.agent(folder, kept)))
}

#[tokio::test(flavor = "multi_thread")]
async fn the_text_the_users_launch_arguments_add_to_claudes_prompt_reaches_claude_with_lithiums_guidance() {
    let path = SocketPath::new();
    let launches = path.folder().join("launches");
    let file = path.folder().join("append.md");
    std::fs::write(&file, "From the file.\n").unwrap();
    let provider = with_launch_options(stand_in(&launches, "lasts"));
    crate::client::start_daemon(&path, Agents::new().provide("claude", provider));
    let mut client = Client::join(&path.0).await;
    let change = AccountChange::SetProviderEnabled { provider: "claude".to_owned(), enabled: true };
    client.call(request::ChangeAccount { change }).await.unwrap_or_else(|failure| panic!("{}", failure.message));
    let arguments = format!("--append-system-prompt-file '{}' --append-system-prompt 'Inline words.'", file.display());
    let change = AccountChange::SetArguments { account: "claude".to_owned(), arguments };
    let changed = client.call(request::ChangeAccount { change }).await;
    changed.unwrap_or_else(|failure| panic!("the arguments were refused: {}", failure.message));
    let mut thread = client.start("claude", &temp_folder()).await;

    client.exchange(&mut thread, "First").await;

    let given: Value =
        serde_json::from_str(std::fs::read_to_string(launches.with_extension("init")).unwrap().lines().next().unwrap())
            .unwrap();
    let appended = given["request"]["appendSystemPrompt"].as_str().unwrap();
    let lithiums = appended.replace("From the file.", "").replace("Inline words.", "");
    assert!(appended.contains("From the file.") && appended.contains("Inline words."), "{appended}");
    assert!(!lithiums.trim().is_empty(), "Lithium's guidance did not reach Claude: {appended}");
}

#[test]
fn a_thread_reopened_after_the_daemon_stops_resumes_its_claude_session() {
    let path = SocketPath::new();
    let launches = path.folder().join("launches");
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

    assert_eq!(launched(&launches), ["", "session-1"]);
    assert_eq!(reopened, before, "what the agent keeps reached the thread clients see");
    assert_eq!(conversation(&after)[2..], [(UserMessage, "Second", false), (AssistantText, "Partial reply", false)]);
    let file = std::fs::read_to_string(path.state().join("threads").join(format!("{}.jsonl", before.id.0))).unwrap();
    assert_eq!(file.matches("session-1").count(), 1, "the same session was kept more than once:\n{file}");
}

const HANDED_BEFORE_STOPPING: &str = "The daemon stopped after handing this message to the agent, so it does not \
                                      know whether the agent took it, and has not sent it again.";

#[test]
fn a_message_handed_to_claude_as_the_daemon_stopped_is_never_sent_again_and_its_turn_says_so() {
    let path = SocketPath::new();
    let (handed, told) = std::sync::mpsc::channel();
    // It answers the first message, and says nothing of the second, keeping its pipes open.
    let launch = move |_: &Command| {
        let (daemon_input, input) = tokio::io::duplex(1 << 16);
        let (mut output, daemon_output) = tokio::io::duplex(1 << 16);
        let handed = handed.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(input).lines();
            initialize(&mut lines, &mut output).await;
            let first = next(&mut lines).await;
            write(&mut output, &reply("One"), first["uuid"].as_str().unwrap()).await;
            let _second = next(&mut lines).await;
            handed.send(()).unwrap();
            let _open = (lines, output);
            std::future::pending::<()>().await
        });
        Ok(Adapter::from_pipes(daemon_input, daemon_output, "Claude Code"))
    };
    let silent = Claude::new(launch);
    let first =
        Run::start(&path, Agents::new().register("claude", move |folder, kept| Box::new(silent.agent(folder, kept))));
    let id = first.block_on(async {
        let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;
        client.exchange(&mut thread, "First").await;
        client.say(thread.id, "Second").await;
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
async fn a_claude_that_never_starts_fails_the_turn_in_the_same_session_and_the_next_message_starts_another() {
    let given = Arc::new(Mutex::new(Vec::new()));
    let (let_go, mut ended) = tokio::sync::mpsc::unbounded_channel();
    let (block, blocked) = tokio::sync::watch::channel(false);
    let launch = {
        let given = given.clone();
        move |command: &Command| {
            let (daemon_input, input) = tokio::io::duplex(1 << 16);
            let (mut output, daemon_output) = tokio::io::duplex(1 << 16);
            let (given, let_go) = (given.clone(), let_go.clone());
            let waiting = *blocked.borrow();
            let flags = launch_flags(command);
            tokio::spawn(async move {
                let mut lines = BufReader::new(input).lines();
                if waiting {
                    let request = next(&mut lines).await;
                    assert_eq!(request["request"]["subtype"], "initialize");
                    given.lock().unwrap().push(vec![flags]);
                    let hook = json!({"type": "system", "subtype": "hook_started", "hook_event": "SessionStart"});
                    write(&mut output, &[hook.to_string()], "").await;
                    let_go.send(sent(&mut lines).await).unwrap();
                    return;
                }
                initialize(&mut lines, &mut output).await;
                let message = next(&mut lines).await;
                drop(lines);
                let uuid = message["uuid"].as_str().unwrap();
                let text = if message["message"]["content"] == "First" { "One" } else { "Four" };
                given.lock().unwrap().push(without_ids(&[flags, message.clone()]));
                write(&mut output, &reply(text), uuid).await;
            });
            Ok(Adapter::from_pipes(daemon_input, daemon_output, "Claude Code"))
        }
    };
    let path = SocketPath::new();
    start_daemon(&path, Claude::new(launch).starts_within(Duration::from_millis(500)));
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;

    client.exchange(&mut thread, "First").await;
    block.send(true).unwrap();
    client.exchange(&mut thread, "Second").await;
    block.send(false).unwrap();
    client.exchange(&mut thread, "Third").await;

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
    let resumed = vec![options(Some("s"))];
    assert!(tries.len() > 1, "the failed start was never retried");
    assert!(tries.iter().all(|tried| *tried == resumed), "a try lost the session: {tries:?}");
    for _ in tries {
        let let_go = tokio::time::timeout(Duration::from_secs(10), ended.recv()).await;
        assert_eq!(
            let_go.unwrap(),
            Some(None),
            "a message reached Claude before initialization or the input stayed open"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_claude_process_that_cannot_start_fails_each_turn_and_the_thread_still_takes_messages() {
    let path = SocketPath::new();
    start_daemon(&path, Claude::spawning(|| Ok(Command::new("/no/such/claude"))));

    let (thread, _) = converse(&path.0, &["First".to_owned(), "Second".to_owned()]).await;

    let kinds: Vec<_> = conversation(&thread).into_iter().map(|(kind, ..)| kind).collect();
    assert_eq!(kinds, [UserMessage, Failure, UserMessage, Failure]);
}

async fn replay_interrupted_call(changed: impl FnOnce(&mut Vec<String>)) -> Thread {
    let mut recording = Recording::read_recorded("lithium/interrupted_call.jsonl");
    changed(&mut recording.processes[0][2]);
    let (prompts, expected) = (recording.prompts(), recording.sent.clone());
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(recording.processes, given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;

    client.say(thread.id, &prompts[0]).await;
    allow_the_request(&mut client, &mut thread).await;
    let answered =
        |thread: &Thread| thread.items.iter().any(|item| item.request.as_ref().is_some_and(|r| r.answer.is_some()));
    client.follow_until(&mut thread, answered).await;
    client.send(request::Interrupt { thread: thread.id, turn: thread.running_turn.unwrap() }).await;
    client.settle(&mut thread).await;

    let launches = given.lock().unwrap().clone();
    assert_eq!(without_ids(&launches[0][1..]), expected, "the daemon's lines differ from the recording's");
    thread
}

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

/// Recorded from Claude Code 2.1.332. The recording keeps nothing of the account, the machine, or the user's
/// configuration.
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

/// `model` by its Claude Code name.
fn chosen(model: Option<&str>, mode: RuntimeMode, plan: bool) -> Selection {
    Selection { model: model.map(str::to_owned), mode, plan, ..Selection::default() }
}

async fn exchange_on(client: &mut Client, thread: &mut Thread, selection: Selection, text: &str) {
    let exchanged = client.exchange_on(thread, text, Some(selection));
    tokio::time::timeout(Duration::from_secs(10), exchanged).await.expect("a turn never ended");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_of_mode_starts_claude_again_in_it_and_a_change_of_model_or_its_options_is_set_on_the_claude_that_runs()
 {
    let set = |id: u64| success(&id.to_string(), json!({})).to_string();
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
    assert!(
        first.iter().any(|line| line["request"]["subtype"] == "set_model" && line["request"]["model"] == "sonnet"),
        "{first:#?}"
    );
    let flags = json!({"effortLevel": "high", "fastMode": true});
    assert!(
        first
            .iter()
            .any(|line| line["request"]["subtype"] == "apply_flag_settings" && line["request"]["settings"] == flags),
        "{first:#?}"
    );
    let again = given_to("Third").expect("the third message reached no Claude");
    assert_eq!((&again[0]["permission-mode"], &again[0]["model"]), (&json!("default"), &json!("sonnet[1m]")));
    assert_eq!((&again[0]["effort"], &again[0]["fastMode"]), (&json!("high"), &json!(true)));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_model_claude_code_refuses_fails_the_turn_before_its_message_and_the_next_tries_it_again() {
    // The call for the limits after the first turn takes the first id.
    let refused = json!({"type": "control_response", "response": {"request_id": "2", "subtype": "error", "error": "unavailable"}}).to_string();
    let set = success("3", json!({})).to_string();
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(vec![vec![reply("One"), vec![refused], vec![set], reply("Three")]], given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;
    let sonnet = chosen(Some("sonnet"), RuntimeMode::FullAccess, false);

    exchange_on(&mut client, &mut thread, chosen(None, RuntimeMode::FullAccess, false), "First").await;
    exchange_on(&mut client, &mut thread, sonnet.clone(), "Second").await;
    let refused_on = thread.selection.clone();
    client.exchange(&mut thread, "Third").await;

    let kinds: Vec<_> = conversation(&thread).into_iter().map(|(kind, ..)| kind).collect();
    assert_eq!(kinds, [UserMessage, AssistantText, UserMessage, Failure, UserMessage, AssistantText]);
    assert_eq!((refused_on, thread.selection), (Some(sonnet.clone()), Some(sonnet)));
    let launches = given.lock().unwrap().clone();
    let sent: Vec<_> = launches.iter().flatten().filter_map(|line| line["message"]["content"].as_str()).collect();
    assert_eq!((launches.len(), sent), (1, vec!["First", "Third"]));
}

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
    let refused_on = thread.selection.clone();
    client.exchange(&mut thread, "Third").await;

    let said: Vec<_> = conversation(&thread).into_iter().map(|(kind, text, _)| (kind, text.to_owned())).collect();
    let kinds: Vec<_> = said.iter().map(|(kind, _)| *kind).collect();
    assert_eq!(kinds, [UserMessage, AssistantText, UserMessage, Failure, UserMessage, AssistantText]);
    assert_eq!((said[5].1.as_str(), given.lock().unwrap().len()), ("Kept", 1));
    assert_eq!(refused_on, Some(full), "the thread says it runs on a mode the Claude it kept does not run on");
}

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
    // A turn yet to come keeps Claude Code open, so that only Claude Code's word ends the commands.
    let claude = scripted(vec![vec![turn, reply("Unsent")]], Arc::default());
    // The models are asked for as the watcher follows, which Claude's own lister would start the one Claude Code for.
    let agents = Agents::new().register_choosing(
        "claude",
        move |folder, kept| Box::new(claude.agent(folder, kept)),
        TestAgent::lister(),
    );
    crate::client::start_daemon(&path, agents);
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

#[tokio::test(flavor = "multi_thread")]
async fn claude_asking_to_leave_plan_mode_shows_its_plan_and_is_told_to_wait() {
    let request = control(
        "ask-plan",
        json!({"subtype":"can_use_tool", "tool_name": "ExitPlanMode",
        "input": {"plan": "1. Read the code.\n2. Change it."}, "tool_use_id": "toolu_plan"}),
    );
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
    assert_eq!(
        (&launch[0]["permission-mode"], &launch[2]["response"]["request_id"]),
        (&json!("plan"), &json!("ask-plan"))
    );
    assert_eq!(launch[2]["response"]["response"]["behavior"], "deny");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_removal_claude_code_flags_in_full_access_is_denied_with_its_warning_without_asking() {
    let warning = "Dangerous rm operation detected: rm -rf /";
    let request = ask_for_bash("rm -rf /", json!({"decision_reason": format!("\u{1b}[1m{warning}\u{1b}[0m")}));
    let mut turn = reply("Kept it.");
    let ended = turn.split_off(1);
    turn.push(request.to_string());
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(vec![vec![turn, ended]], given.clone()));

    let thread = converse_in_time(&path.0, &["Remove it"]).await;

    assert_eq!(conversation(&thread), [(UserMessage, "Remove it", false), (AssistantText, "Kept it.", false)]);
    let denied = given.lock().unwrap()[0][2]["response"].clone();
    assert_eq!((&denied["request_id"], &denied["response"]["behavior"]), (&json!("ask-bash"), &json!("deny")));
    let told = denied["response"]["message"].as_str().unwrap();
    assert!(told.contains(warning), "Claude was not given the warning: {told}");
}

#[tokio::test(flavor = "multi_thread")]
async fn selecting_auto_leaves_every_request_claude_passes_back_to_the_user() {
    for (mode, effective, command, options) in [
        (
            "auto",
            RuntimeMode::Auto,
            "git push",
            json!({
                "matched_ask_rule": {"source": "userSettings", "tool_name": "Bash", "rule_content": "git push"}
            }),
        ),
        ("auto", RuntimeMode::Auto, "npm test", json!({})),
        (
            "auto",
            RuntimeMode::Auto,
            "rm -rf /",
            json!({"decision_reason": "Dangerous rm operation detected: rm -rf /"}),
        ),
        ("default", RuntimeMode::ApprovalRequired, "npm test", json!({})),
    ] {
        let mut init = begins();
        init["permissionMode"] = json!(mode);
        let request = ask_for_bash(command, options);
        let turn = vec![init.to_string(), request.to_string()];
        let given = Arc::new(Mutex::new(Vec::new()));
        let path = SocketPath::new();
        start_daemon(&path, scripted(vec![vec![turn, reply("Skipped.").split_off(1)]], given.clone()));
        let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;

        let selection = Some(Selection { mode: RuntimeMode::Auto, ..Selection::default() });
        client.say_on(thread.id, command, selection).await;
        client
            .follow_until(&mut thread, |thread| {
                thread.items.iter().any(|item| matches!(item.kind, PermissionRequest | AssistantText))
            })
            .await;
        let item = thread
            .items
            .iter()
            .find(|item| item.kind == PermissionRequest)
            .unwrap_or_else(|| panic!("{command} was never put to the user"))
            .id;
        assert_eq!(thread.settings.runtime_mode, Some(effective));
        client.send(request::Answer { thread: thread.id, item, answer: Answer::Deny }).await;
        client.settle(&mut thread).await;

        let given = given.lock().unwrap();
        assert_eq!(given[0][0]["permission-mode"], "auto");
        let answered = &given[0][2]["response"];
        assert_eq!((&answered["request_id"], &answered["response"]["behavior"]), (&json!("ask-bash"), &json!("deny")));
    }
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_model_lookup_keeps_claudes_standard_error_out_of_delegation() {
    let claude = Claude::spawning(|| {
        let mut command = Command::new("sh");
        command.args(["-c", "read -r request; echo PRIVATE_DIAGNOSTIC >&2; exit 1"]);
        Ok(command)
    });
    let ModelList::Unavailable { reason } = claude.lister()().await else { panic!("unexpected model list") };
    assert!(!reason.contains("PRIVATE_DIAGNOSTIC"));
    claude.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_models_offered_are_claudes_own_and_are_asked_for_once() {
    let listed = json!({"models": [
        {"value": "default", "displayName": "Default (recommended)", "description": "Opus 5"},
        {"value": "sonnet", "resolvedModel": "claude-sonnet-5", "displayName": "Sonnet", "description": "Fast"},
    ]});
    let path = SocketPath::new();
    let claude = through_small_pipes(1 << 16, move |mut lines, mut output| async move {
        let request = next(&mut lines).await;
        assert_eq!(request["request"]["subtype"], "initialize");
        let answer = success(request["request_id"].as_str().unwrap(), listed);
        write(&mut output, &[answer.to_string()], "").await;
    });
    start_daemon(&path, claude);
    let mut client = Client::join(&path.0).await;

    let mut lists = Vec::new();
    for _ in 0..2 {
        let models = client.call(request::Models { agent: "claude".to_owned() }).await;
        lists.push(models.unwrap_or_else(|failure| panic!("the daemon did not list the models: {}", failure.message)));
    }

    let model = |id: &str, name: &str, description: &str| lithium_protocol::Model {
        id: id.into(),
        name: name.into(),
        description: description.into(),
        project: None,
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

#[tokio::test(flavor = "multi_thread")]
async fn a_subagent_of_claudes_runs_as_a_child_whose_reply_ends_its_task() {
    let path = SocketPath::new();
    let (thread, _, _) = Recording::read("borrowed/subagent/claude_transcript.ndjson").replay_at(&path).await;

    let calls: Vec<_> = conversation(&thread).into_iter().filter(|(kind, _, _)| *kind == ToolCall).collect();
    assert_eq!(calls, [], "a subagent showed as a call");
    let subagents = subagents(&path, thread.id, 2).await;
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

#[tokio::test(flavor = "multi_thread")]
async fn a_subagents_own_subagent_is_the_threads_and_takes_its_model() {
    let path = SocketPath::new();
    let recording = Recording::read("borrowed/claude_nested_subagent_model/claude_transcript.ndjson");
    let (thread, _, _) = recording.replay_at(&path).await;

    let subagents = subagents(&path, thread.id, 2).await;
    let shown: Vec<_> = subagents
        .iter()
        .map(|(task, child)| {
            let model = task.selection.as_ref().and_then(|selection| selection.model.as_deref());
            let runs_on = child.selection.as_ref().and_then(|selection| selection.model.as_deref());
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

#[tokio::test(flavor = "multi_thread")]
async fn a_subagent_in_the_background_ends_as_reported_and_runs_again_when_sent_a_message() {
    let path = SocketPath::new();
    let recording = Recording::read("borrowed/claude_background_subagent_lifecycle/claude_transcript.ndjson");
    let (thread, _, _) = recording.replay_at(&path).await;

    let subagents = subagents(&path, thread.id, 3).await;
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

fn turn_of(lines: Vec<Value>) -> Vec<String> {
    let ended = named(json!({"type": "result", "subtype": "success", "is_error": false, "result": "Done"}));
    [begins()].into_iter().chain(lines).chain([ended]).map(|line| line.to_string()).collect()
}

fn said(kind: &str, parent: Option<&str>, content: Value) -> Value {
    let message = match kind {
        "assistant" => json!({"id": content.to_string(), "content": content}),
        _ => json!({"role": "user", "content": content}),
    };
    json!({"type": kind, "parent_tool_use_id": parent, "message": message})
}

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
            tokio::time::timeout(Duration::from_secs(5), subagents(&path, thread.id, 1)).await.expect("it never ended");
        let [(task, child)] = &shown[..] else { panic!("{} subagents", shown.len()) };
        assert_eq!(ending(task), (TaskStatus::Completed, result));
        let read =
            conversation(child).iter().any(|(kind, text, _)| *kind == ToolCall && text.contains("cat hello.txt"));
        assert!(read, "the skill's own call is not in its child: {:?}", conversation(child));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_task_claude_code_calls_ambient_starts_no_subagent() {
    let lines = vec![
        json!({"type": "system", "subtype": "task_started", "task_id": "task-watch", "ambient": true,
            "description": "live updates for artifact https://claude.ai/artifact/example"}),
        // Started after it, so that its end comes only once any subagent made of the first would show.
        json!({"type": "system", "subtype": "task_started", "task_id": "task-fork", "description": "/fork-probe",
            "prompt": "go", "subagent_type": "general-purpose", "task_type": "local_agent"}),
        json!({"type": "system", "subtype": "task_notification", "task_id": "task-fork", "status": "completed",
            "summary": "/fork-probe", "output_file": ""}),
    ];
    let path = SocketPath::new();
    start_daemon(&path, scripted(vec![vec![turn_of(lines)]], Arc::default()));
    let thread = converse_in_time(&path.0, &["/fork-probe go"]).await;

    let mut client = Client::join(&path.0).await;
    let mut parent = client.open(thread.id).await;
    let ended = |thread: &Thread| thread.tasks.iter().any(|task| task.ended.is_some());
    tokio::time::timeout(Duration::from_secs(5), client.follow_until(&mut parent, ended)).await.expect("none ended");
    let titles: Vec<_> = parent.tasks.iter().map(|task| task.title.as_str()).collect();
    assert_eq!(titles, ["/fork-probe"]);
}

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
    let answered = success("1", json!({}));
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
        client
            .send(request::Send { agent: None, thread: thread.id, text, send_id, selection, steer, attachments })
            .await;
        client.follow_until(&mut thread, |thread| !thread.tasks.is_empty()).await;

        let asked = client.send(request::StopSubagent { thread: thread.id, task: thread.tasks[0].id }).await;
        let stopping = async {
            loop {
                match client.said().await {
                    Some(DaemonLine::Stream { line, .. }) => {
                        if let Ok(Streamed::Item(ThreadUpdate::Event { event })) = line.read::<ThreadUpdate, ()>() {
                            thread.apply(&event);
                        }
                        if thread.tasks[0].ended.is_some() {
                            return Ok::<(), String>(());
                        }
                    }
                    Some(DaemonLine::Reply(replied)) if replied.request == asked => {
                        replied.read::<()>().map_err(|failure| failure.message)?;
                    }
                    Some(DaemonLine::Reply(_)) => {}
                    other => panic!("{other:?}"),
                }
            }
        };
        let stopped = tokio::time::timeout(Duration::from_secs(5), stopping).await.expect("the stop had no answer");
        let turn = thread.running_turn.expect("the turn runs on");
        client.send(request::Interrupt { thread: thread.id, turn }).await;
        client.settle(&mut thread).await;

        assert_eq!(stopped, Ok(()));
        assert_eq!(ending(&thread.tasks[0]).0, TaskStatus::Cancelled);
    }
}

/// Recorded subagent work is told apart by the `SUB_` word each reply and call names.
fn named_work(thread: &Thread) -> Vec<(ItemKind, &str)> {
    let shown = thread.items.iter().filter(|item| matches!(item.kind, AssistantText | ToolCall));
    shown
        .filter_map(|item| {
            let words = item.text.split(|c: char| !c.is_ascii_alphanumeric() && c != '_');
            Some((item.kind, words.into_iter().find(|word| word.starts_with("SUB_"))?))
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_background_subagent_that_outlives_its_parents_turn_shows_all_its_work_in_its_child() {
    let path = SocketPath::new();
    let recording = Recording::read("borrowed/claude_background_subagent_after_root/claude_transcript.ndjson");
    let (thread, _, _) = recording.replay_at(&path).await;

    let subagents = subagents(&path, thread.id, 1).await;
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

#[tokio::test(flavor = "multi_thread")]
async fn a_subagent_claude_runs_again_from_another_process_goes_on_in_the_child_it_had() {
    let path = SocketPath::new();
    let recording = Recording::read("borrowed/claude_subagent_resume_after_restart/claude_transcript.ndjson");
    let (thread, _, _) = recording.replay_at(&path).await;

    let subagents = subagents(&path, thread.id, 2).await;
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

fn restarted_under_subagent(
    path: &SocketPath,
    settle: bool,
    answers: Vec<Vec<String>>,
) -> (Run, ThreadId, Arc<Mutex<Vec<Vec<Value>>>>) {
    let recording = Recording::read("borrowed/claude_background_subagent_after_root/claude_transcript.ndjson");
    let turn = &recording.processes[0][0];
    let cut = turn.iter().position(|line| line.contains("SUB_STEP_1")).unwrap() + 2;
    let begun = turn[..cut].to_vec();
    let (written, told) = std::sync::mpsc::channel();
    // It begins the subagent's work and says nothing more, keeping its pipes open.
    let launch = move |_: &Command| {
        let (daemon_input, input) = tokio::io::duplex(1 << 16);
        let (mut output, daemon_output) = tokio::io::duplex(1 << 16);
        let (written, begun) = (written.clone(), begun.clone());
        tokio::spawn(async move {
            let mut lines = BufReader::new(input).lines();
            initialize(&mut lines, &mut output).await;
            let first = next(&mut lines).await;
            write(&mut output, &begun, first["uuid"].as_str().unwrap()).await;
            written.send(()).unwrap();
            let _open = (lines, output);
            std::future::pending::<()>().await
        });
        Ok(Adapter::from_pipes(daemon_input, daemon_output, "Claude Code"))
    };
    let silent = Claude::new(launch);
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
            let change = OrganizeAction::Settle;
            client.call(request::Organize { thread: thread.id, change }).await.expect("not settled");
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

fn sent_texts(given: &Mutex<Vec<Vec<Value>>>) -> Vec<String> {
    let given = given.lock().unwrap();
    let sent = given.iter().flat_map(|launch| without_ids(&launch[1..]));
    sent.map(|message| message["message"]["content"].as_str().unwrap().to_owned()).collect()
}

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
