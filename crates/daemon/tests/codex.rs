//! Codex's agent, driven over the daemon's real socket. Recorded sessions, and scripted ones, replay through
//! stand-ins for the app-server.

mod client;

use ItemKind::{AssistantText, Interruption, PermissionRequest, Thinking, ToolCall, UserMessage};
use client::{Client, Run, SocketPath, temp_folder};
use nullcode_protocol::{Answer, Attachment, ClientMessage, ItemId, ItemKind, ItemState, Request, Thread};
use nullcoded::{Adapter, Agents, Codex};
use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, Lines};

fn agents(codex: Codex) -> Agents {
    Agents::new().register("codex", move |folder, kept| Box::new(codex.agent(folder, kept)))
}

/// Serves a daemon whose `codex` agent is `codex`, until the test's runtime ends.
fn start_daemon(path: &SocketPath, codex: Codex) {
    client::start_daemon(path, agents(codex));
}

/// Starts a thread on Codex and sends it `prompts` one turn apart, returning the thread after them.
async fn converse(path: &Path, prompts: &[&str]) -> Thread {
    let (mut client, mut thread) = Client::with_thread(path, "codex", &temp_folder()).await;
    for prompt in prompts {
        client.exchange(&mut thread, prompt).await;
    }
    thread
}

/// The conversation as kinds, texts, and whether each item failed, after checking every item has ended.
fn conversation(thread: &Thread) -> Vec<(ItemKind, &str, bool)> {
    assert!(
        thread.running_turn.is_none() && thread.items.iter().all(|item| item.state != ItemState::Open),
        "{thread:#?}"
    );
    thread.items.iter().map(|item| (item.kind, item.text.as_str(), item.state == ItemState::Failed)).collect()
}

/// The lines with which the daemon begins a session with a new app-server, as the request ids it sends them with
/// say, and starts or resumes `conversation`.
fn handshake(conversation: Option<&str>) -> [Value; 3] {
    let loads = match conversation {
        Some(id) => json!({
            "id": 1, "method": "thread/resume",
            "params": {"threadId": id, "approvalPolicy": "untrusted", "excludeTurns": true}
        }),
        None => json!({
            "id": 1, "method": "thread/start", "params": {"cwd": temp_folder(), "approvalPolicy": "untrusted"}
        }),
    };
    [
        json!({
            "id": 0, "method": "initialize",
            "params": {"clientInfo": {"name": "nullcode", "version": env!("CARGO_PKG_VERSION")}}
        }),
        json!({"method": "initialized"}),
        loads,
    ]
}

fn turn_start(id: i64, conversation: &str, text: &str) -> Value {
    json!({
        "id": id, "method": "turn/start",
        "params": {"threadId": conversation, "input": [{"type": "text", "text": text}]}
    })
}

fn turn_interrupt(id: i64, conversation: &str, turn: &str) -> Value {
    json!({"id": id, "method": "turn/interrupt", "params": {"threadId": conversation, "turnId": turn}})
}

fn decided(id: i64, decision: &str) -> Value {
    json!({"id": id, "result": {"decision": decision}})
}

/// The lines each app-server was sent, as the daemon sent them, after `handshake` and `turns`.
fn launch(conversation: Option<&str>, lines: impl IntoIterator<Item = Value>) -> Vec<Value> {
    handshake(conversation).into_iter().chain(lines).collect()
}

/// One line an app-server's client sent, and the lines the app-server wrote after it, until the next.
#[derive(Clone)]
struct Exchange {
    sent: Value,
    written: Vec<String>,
}

/// A session recorded at the level of the app-server's lines, in T3 Code's format, which Null Code's own recordings
/// share: for each app-server process, each line its client sent that Null Code also sends, and what the app-server
/// wrote after it.
struct Recording {
    processes: Vec<Vec<Exchange>>,
}

#[derive(Deserialize)]
struct TranscriptLine<'a> {
    #[serde(rename = "type")]
    kind: &'a str,
    #[serde(borrow)]
    frame: Option<&'a RawValue>,
}

/// The requests T3 Code's client sends that Null Code does not: it reads Codex's settings, names its threads, and
/// ends the terminals a turn left running. Each is passed over, with Codex's answer to it.
const T3_CODE_ONLY: &[&str] = &["config/read", "thread/name/set", "thread/backgroundTerminals/terminate"];

impl Recording {
    /// Reads the transcript at `path`, under the fixtures.
    fn read(path: &str) -> Self {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/codex").join(path);
        let transcript = std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
        let mut recording = Self { processes: Vec::new() };
        let mut process: Option<Vec<Exchange>> = None;
        let mut passed_over = HashSet::new();
        for line in transcript.lines() {
            let line: TranscriptLine = serde_json::from_str(line).unwrap();
            let frame = line.frame.map(RawValue::get);
            match line.kind {
                "expect_outbound" => {
                    let sent: Value = serde_json::from_str(frame.unwrap()).unwrap();
                    // Each app-server is begun once, and a recorder stopped with its app-server writes no
                    // `runtime_exit`, so it is an `initialize` that tells one process from the next.
                    if sent["method"] == "initialize" {
                        recording.processes.extend(process.take());
                        passed_over.clear();
                    }
                    if T3_CODE_ONLY.contains(&sent["method"].as_str().unwrap_or("")) {
                        passed_over.insert(sent["id"].clone());
                        continue;
                    }
                    process.get_or_insert_with(Vec::new).push(Exchange { sent, written: Vec::new() });
                }
                "emit_inbound" => {
                    let written: Value = serde_json::from_str(frame.unwrap()).unwrap();
                    if written.get("method").is_none() && passed_over.contains(&written["id"]) {
                        continue;
                    }
                    let exchanges = process.as_mut().expect("Codex wrote before it was sent a line");
                    exchanges.last_mut().unwrap().written.push(frame.unwrap().to_owned());
                }
                _ => {}
            }
        }
        recording.processes.extend(process);
        recording
    }

    /// The text of each turn's input, in order.
    fn prompts(&self) -> Vec<String> {
        let sent = self.processes.iter().flatten().map(|exchange| &exchange.sent);
        sent.filter(|sent| sent["method"] == "turn/start")
            .map(|sent| sent["params"]["input"][0]["text"].as_str().unwrap().to_owned())
            .collect()
    }

    /// Replays the recording through a daemon, sending its prompts one turn apart, and returns the thread and what
    /// each app-server it started was sent.
    async fn replay(self) -> (Thread, Vec<Vec<Value>>) {
        let path = SocketPath::new();
        let prompts = self.prompts();
        let given = Arc::new(Mutex::new(Vec::new()));
        start_daemon(&path, scripted(self.processes, given.clone()));

        let prompts: Vec<&str> = prompts.iter().map(String::as_str).collect();
        let thread = tokio::time::timeout(Duration::from_secs(20), converse(&path.0, &prompts)).await.unwrap();

        let given = given.lock().unwrap().clone();
        (thread, given)
    }
}

/// A Codex whose app-servers each play the next of `processes`, as [`play`] plays one, noting in `given` what each
/// was sent.
fn scripted(processes: Vec<Vec<Exchange>>, given: Arc<Mutex<Vec<Vec<Value>>>>) -> Codex {
    let processes = Mutex::new(VecDeque::from(processes));
    Codex::new(move || {
        let Some(exchanges) = processes.lock().unwrap().pop_front() else {
            return Err(io::Error::other("the script has no more app-server processes"));
        };
        let (daemon_input, input) = tokio::io::duplex(1 << 16);
        let (output, daemon_output) = tokio::io::duplex(1 << 16);
        tokio::spawn(play(exchanges, input, output, given.clone()));
        Ok(Adapter::from_pipes(daemon_input, daemon_output))
    })
}

/// Plays one recorded app-server process: for each line the recording's client sent, it reads the line the daemon
/// sends in its place, and writes what the recording's app-server wrote after it, its answers to the client's
/// requests answering the daemon's by the ids the daemon sent them with. Its input closes before the last lines,
/// as a process that has exited stops reading, and its output closes after them.
async fn play(
    exchanges: Vec<Exchange>,
    input: DuplexStream,
    mut output: DuplexStream,
    given: Arc<Mutex<Vec<Vec<Value>>>>,
) {
    let (last, earlier) = exchanges.split_last().expect("a recorded process is sent at least one line");
    let mut lines = BufReader::new(input).lines();
    let (mut sent, mut ids) = (Vec::new(), HashMap::new());
    for exchange in earlier {
        if !take(&mut lines, exchange, &mut sent, &mut ids).await {
            given.lock().unwrap().push(sent);
            return;
        }
        write(&mut output, &exchange.written, &ids).await;
    }
    let taken = take(&mut lines, last, &mut sent, &mut ids).await;
    drop(lines);
    given.lock().unwrap().push(sent);
    if taken {
        write(&mut output, &last.written, &ids).await;
    }
}

/// Reads the line the daemon sends in place of the one `exchange` recorded, noting it in `sent`, and noting in `ids`
/// the id the daemon sent a request with in place of the recorded one; or returns false once the daemon has closed
/// the app-server's input.
async fn take(
    lines: &mut Lines<BufReader<DuplexStream>>,
    exchange: &Exchange,
    sent: &mut Vec<Value>,
    ids: &mut HashMap<Value, Value>,
) -> bool {
    let Ok(Some(line)) = lines.next_line().await else { return false };
    let line: Value = serde_json::from_str(&line).unwrap();
    if exchange.sent.get("method").is_some() && exchange.sent.get("id").is_some() {
        ids.insert(exchange.sent["id"].clone(), line["id"].clone());
    }
    sent.push(line);
    true
}

/// Writes `lines`, each answer to a request by the id the daemon sent that request with.
async fn write(output: &mut DuplexStream, lines: &[String], ids: &HashMap<Value, Value>) {
    for line in lines {
        let mut written: Value = serde_json::from_str(line).unwrap();
        let line = match ids.get(&written["id"]) {
            Some(id) if written.get("method").is_none() => {
                written["id"] = id.clone();
                written.to_string()
            }
            _ => line.clone(),
        };
        output.write_all(format!("{line}\n").as_bytes()).await.unwrap();
    }
}

/// A recorded turn's text streams in, and the turn is answered by Codex's reply alone.
#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_turn_replays_as_the_users_message_and_codexs_reply() {
    let (thread, given) = Recording::read("t3code/simple/codex_transcript.ndjson").replay().await;

    let prompt = "Respond with the following text: fixture simple ok";
    assert_eq!(conversation(&thread), [(UserMessage, prompt, false), (AssistantText, "fixture simple ok", false)]);
    let conversation = "01a0d5eb-f0c0-7481-a417-5e8871805cbc";
    assert_eq!(given, [launch(None, [turn_start(2, conversation, prompt)])]);
}

#[tokio::test(flavor = "multi_thread")]
async fn recorded_turns_replay_in_one_conversation_of_one_app_server() {
    let (thread, given) = Recording::read("t3code/multi_turn/codex_transcript.ndjson").replay().await;

    let (first, second) =
        ("Respond with exactly: first fixture turn complete", "Respond with exactly: second fixture turn complete");
    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, first, false),
            (AssistantText, "first fixture turn complete", false),
            (UserMessage, second, false),
            (AssistantText, "second fixture turn complete", false),
        ]
    );
    let conversation = "01a0d5ed-187d-70c2-b4b6-b6881a68de09";
    assert_eq!(given, [launch(None, [turn_start(2, conversation, first), turn_start(3, conversation, second)])]);
}

/// Codex's command shows as a tool call that holds what the command wrote, between the replies that stream around it.
#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_turn_shows_the_command_codex_ran_holding_what_it_wrote_between_its_replies() {
    let (thread, _) = Recording::read("t3code/command_output_streaming/codex_transcript.ndjson").replay().await;

    let command = "for i in 1 2 3 4; do printf '\\033[32mstream line %s\\033[0m\\n' $i; sleep 1; done; printf 'progress \
                   50%%\\rprogress 100%%\\n'";
    let run = format!("Run {command}");
    assert_eq!(
        conversation(&thread)[1..],
        [
            (AssistantText, "I\u{2019}ll run the command in the foreground and wait for it to finish.", false),
            (ToolCall, run.as_str(), false),
            (AssistantText, "command output fixture complete", false),
        ]
    );
    let [Attachment::Inline { media_type, text }] = &thread.items[2].attachments[..] else {
        panic!("the command does not hold what it wrote: {:#?}", thread.items[2]);
    };
    assert_eq!(media_type, "text/plain");
    assert!(text.starts_with("\u{1b}[32mstream line 2") && text.ends_with("progress 100%\n"), "{text:?}");
}

/// The recording's first app-server exits after the first turn, and the next resumes the conversation.
#[tokio::test(flavor = "multi_thread")]
async fn a_turn_after_the_app_server_exited_starts_another_that_resumes_the_conversation() {
    let recording = Recording::read("t3code/provider_thread_resume/codex_transcript.ndjson");
    let prompts = recording.prompts();
    let (thread, given) = recording.replay().await;

    assert_eq!(
        conversation(&thread)[2..],
        [
            (UserMessage, prompts[1].as_str(), false),
            (
                AssistantText,
                "provider thread resume fixture first turn complete\nprovider thread resume fixture second turn complete",
                false
            ),
        ]
    );
    let conversation = "01a0d5ef-62bd-7c20-861b-0528ff7d86bd";
    assert_eq!(
        given,
        [
            launch(None, [turn_start(2, conversation, &prompts[0])]),
            launch(Some(conversation), [turn_start(2, conversation, &prompts[1])])
        ]
    );
}

/// What the daemon keeps of a conversation outlives the daemon, so a restart resumes it rather than starting Codex
/// afresh.
#[test]
fn a_thread_reopened_after_the_daemon_stops_resumes_its_codex_conversation() {
    let recording = Recording::read("t3code/provider_thread_resume/codex_transcript.ndjson");
    let prompts = recording.prompts();
    let [first, second] = <[_; 2]>::try_from(recording.processes).ok().unwrap();
    let (path, given) = (SocketPath::new(), Arc::new(Mutex::new(Vec::new())));

    let running = Run::start(&path, agents(scripted(vec![first], given.clone())));
    let before = running.block_on(async {
        let (mut client, mut thread) = Client::with_thread(&path.0, "codex", &temp_folder()).await;
        client.exchange(&mut thread, &prompts[0]).await;
        thread
    });
    running.stop();
    let running = Run::start(&path, agents(scripted(vec![second], given.clone())));
    let after = running.block_on(async {
        let mut client = Client::join(&path.0).await;
        let mut thread = client.open(before.id).await;
        client.exchange(&mut thread, &prompts[1]).await;
        thread
    });
    running.stop();

    assert_eq!(conversation(&after)[..2], conversation(&before)[..]);
    assert_eq!(conversation(&after)[3].0, AssistantText);
    let conversation = "01a0d5ef-62bd-7c20-861b-0528ff7d86bd";
    assert_eq!(given.lock().unwrap()[1], launch(Some(conversation), [turn_start(2, conversation, &prompts[1])]));
}

/// Interrupted as its turn begins, Codex ends the turn as interrupted, which the conversation says the user did.
#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_turn_the_user_interrupts_ends_as_interrupted() {
    let recording = Recording::read("t3code/turn_interrupt/codex_transcript.ndjson");
    let prompt = recording.prompts().remove(0);
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(recording.processes, given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "codex", &temp_folder()).await;

    client.send(ClientMessage::Send { thread: thread.id, text: prompt.clone() }).await;
    client.follow_until(&mut thread, |thread| thread.running_turn.is_some()).await;
    client.send(ClientMessage::Interrupt { thread: thread.id, turn: ItemId(0) }).await;
    client.settle(&mut thread).await;

    assert_eq!(
        conversation(&thread),
        [(UserMessage, prompt.as_str(), false), (Interruption, "You interrupted this turn.", false)]
    );
    let (conversation, turn) = ("01a0d5ed-3804-72d0-9a3f-929885a11f32", "01a0d5ed-38b3-7a11-9203-bd9650a02764");
    let given = given.lock().unwrap().clone();
    assert_eq!(given, [launch(None, [turn_start(2, conversation, &prompt), turn_interrupt(3, conversation, turn)])]);
}

/// Interrupted while a command it started runs, Codex ends the turn as interrupted without ending the command's item,
/// which ends with the turn, failed.
#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_turn_interrupted_while_its_command_runs_ends_the_command_with_the_turn() {
    let recording = Recording::read("t3code/turn_interrupt_mid_tool/codex_transcript.ndjson");
    let prompt = recording.prompts().remove(0);
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(recording.processes, given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "codex", &temp_folder()).await;

    client.send(ClientMessage::Send { thread: thread.id, text: prompt.clone() }).await;
    client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.kind == ToolCall)).await;
    client.send(ClientMessage::Interrupt { thread: thread.id, turn: ItemId(0) }).await;
    client.settle(&mut thread).await;

    let command = "Run node -e \"console.log('interrupt fixture tool started'); setTimeout(() => {}, 30000)\"";
    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, prompt.as_str(), false),
            (Thinking, "**Running exact command**", false),
            (ToolCall, command, true),
            (Interruption, "You interrupted this turn.", false),
        ]
    );
    let (conversation, turn) = ("01a0d60e-f7cc-7a50-bdff-90174e2c3b56", "01a0d60e-f90f-7f23-b6ba-9ca7ee20b5cd");
    let given = given.lock().unwrap().clone();
    assert_eq!(given, [launch(None, [turn_start(2, conversation, &prompt), turn_interrupt(3, conversation, turn)])]);
}

/// The lines of a new app-server's handshake, which load the conversation `conversation`, by the stand-in's id for
/// it, and a Codex whose version is 0.999.0.
fn greeted(resumes: bool) -> Vec<Exchange> {
    let load = if resumes { "thread/resume" } else { "thread/start" };
    vec![
        exchange(
            json!({"id": 0, "method": "initialize"}),
            [json!({"id": 0, "result": {"userAgent": "nullcode/0.999.0 (stand-in)"}})],
        ),
        exchange(json!({"method": "initialized"}), []),
        exchange(json!({"id": 1, "method": load}), [json!({"id": 1, "result": {"thread": {"id": "conversation"}}})]),
    ]
}

fn exchange(sent: Value, written: impl IntoIterator<Item = Value>) -> Exchange {
    Exchange { sent, written: written.into_iter().map(|line| line.to_string()).collect() }
}

/// Codex's answer to the request `id` that started the turn `turn`.
fn turn_started(id: i64, turn: &str) -> Value {
    json!({"id": id, "result": {"turn": {"id": turn, "items": [], "status": "inProgress", "error": null}}})
}

fn turn_completed(turn: &str, status: &str) -> Value {
    json!({
        "method": "turn/completed",
        "params": {"threadId": "conversation", "turn": {"id": turn, "items": [], "status": status, "error": null}}
    })
}

/// Codex tells that `item` started or completed in the turn `turn`.
fn told(method: &str, turn: &str, item: Value) -> Value {
    json!({"method": method, "params": {"threadId": "conversation", "turnId": turn, "item": item}})
}

fn reply(turn: &str, text: &str) -> [Value; 2] {
    let item = json!({"type": "agentMessage", "id": format!("{turn}-reply"), "text": text});
    [told("item/completed", turn, item), turn_completed(turn, "completed")]
}

fn command(status: &str) -> Value {
    json!({
        "type": "commandExecution", "id": "call", "command": "/bin/bash -lc 'rm draft.txt'", "cwd": "/work",
        "commandActions": [{"type": "unknown", "command": "rm draft.txt"}], "status": status
    })
}

/// Codex asks, as its request `id`, whether it may run the command it has started.
fn asks_to_run(id: i64, turn: &str) -> Value {
    json!({
        "id": id, "method": "item/commandExecution/requestApproval",
        "params": {
            "threadId": "conversation", "turnId": turn, "itemId": "call", "command": "/bin/bash -lc 'rm draft.txt'",
            "cwd": "/work", "reason": "Removing a file needs your approval."
        }
    })
}

/// Holds a conversation with one scripted app-server, which plays `exchanges` after its handshake, answering the
/// request each prompt's turn makes as `answer` says, and returns the thread and what the app-server was sent after
/// the handshake.
async fn answering(exchanges: Vec<Exchange>, prompts: &[&str], answer: Option<Answer>) -> (Thread, Vec<Value>) {
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(vec![greeted(false).into_iter().chain(exchanges).collect()], given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "codex", &temp_folder()).await;
    for prompt in prompts {
        let Some(answer) = answer else {
            client.exchange(&mut thread, prompt).await;
            continue;
        };
        client.send(ClientMessage::Send { thread: thread.id, text: (*prompt).to_owned() }).await;
        let asked = |thread: &Thread| thread.items.iter().any(|item| item.kind == PermissionRequest);
        client.follow_until(&mut thread, asked).await;
        let asked = thread.items.iter().find(|item| item.kind == PermissionRequest).unwrap().id;
        client.send(ClientMessage::Answer { thread: thread.id, item: asked, answer }).await;
        client.settle(&mut thread).await;
    }
    let given = given.lock().unwrap()[0][3..].to_vec();
    (thread, given)
}

/// The request shows what Codex asked to run, and why; denied, the command never runs and Codex carries on.
#[tokio::test(flavor = "multi_thread")]
async fn a_command_the_user_denies_is_declined_and_codex_carries_on() {
    let exchanges = vec![
        exchange(
            json!({"id": 2, "method": "turn/start"}),
            [turn_started(2, "turn"), told("item/started", "turn", command("inProgress")), asks_to_run(0, "turn")],
        ),
        exchange(decided(0, "decline"), {
            let [replied, completed] = reply("turn", "I left the file alone.");
            [told("item/completed", "turn", command("declined")), replied, completed]
        }),
    ];

    let (thread, given) = answering(exchanges, &["Tidy up"], Some(Answer::Deny)).await;

    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "Tidy up", false),
            (ToolCall, "Run rm draft.txt", true),
            (PermissionRequest, "Run rm draft.txt", false),
            (AssistantText, "I left the file alone.", false),
        ]
    );
    let request = &thread.items[2];
    assert_eq!(
        request.request,
        Some(Request { call: Some(thread.items[1].id), deliberate: false, answer: Some(Answer::Deny) })
    );
    let [Attachment::Inline { text, .. }] = &request.attachments[..] else { panic!("{request:#?}") };
    assert_eq!(text, "command: /bin/bash -lc 'rm draft.txt'\ncwd: /work\nreason: Removing a file needs your approval.");
    assert_eq!(given, [turn_start(2, "conversation", "Tidy up"), decided(0, "decline")]);
}

/// Allowed, Codex is granted what it asked for, for this turn alone.
#[tokio::test(flavor = "multi_thread")]
async fn more_access_the_user_allows_is_granted_as_asked_for_the_turn() {
    let permissions = json!({"network": {"enabled": true}});
    let asks = json!({
        "id": 0, "method": "item/permissions/requestApproval",
        "params": {
            "threadId": "conversation", "turnId": "turn", "itemId": "call", "cwd": "/work",
            "reason": "Fetching the crate needs the network.", "permissions": permissions
        }
    });
    let granted = json!({"id": 0, "result": {"permissions": permissions, "scope": "turn"}});
    let exchanges = vec![
        exchange(json!({"id": 2, "method": "turn/start"}), [turn_started(2, "turn"), asks]),
        exchange(granted.clone(), reply("turn", "Fetched.")),
    ];

    let (thread, given) = answering(exchanges, &["Fetch it"], Some(Answer::Allow)).await;

    assert_eq!(conversation(&thread)[1].1, "Fetching the crate needs the network.");
    assert_eq!(given, [turn_start(2, "conversation", "Fetch it"), granted]);
}

/// Codex withdraws a request it no longer waits on, and the request is no longer open to be answered.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_codex_withdraws_fails_and_is_never_answered() {
    let resolved = json!({"method": "serverRequest/resolved", "params": {"threadId": "conversation", "requestId": 0}});
    let exchanges = vec![exchange(json!({"id": 2, "method": "turn/start"}), {
        let [replied, completed] = reply("turn", "Done another way.");
        [turn_started(2, "turn"), told("item/started", "turn", command("inProgress")), asks_to_run(0, "turn"), resolved]
            .into_iter()
            .chain([told("item/completed", "turn", command("declined")), replied, completed])
    })];

    let (thread, given) = answering(exchanges, &["Tidy up"], None).await;

    assert_eq!(
        conversation(&thread)[1..],
        [
            (ToolCall, "Run rm draft.txt", true),
            (PermissionRequest, "Run rm draft.txt", true),
            (AssistantText, "Done another way.", false)
        ]
    );
    assert_eq!(given, [turn_start(2, "conversation", "Tidy up")]);
}

/// Once the user interrupts, Codex is told, and then the request it waits on is declined, since no one can answer it.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_open_when_the_user_interrupts_is_declined_after_the_interrupt() {
    let exchanges = vec![
        exchange(
            json!({"id": 2, "method": "turn/start"}),
            [turn_started(2, "turn"), told("item/started", "turn", command("inProgress")), asks_to_run(0, "turn")],
        ),
        exchange(turn_interrupt(3, "conversation", "turn"), []),
        exchange(decided(0, "decline"), [json!({"id": 3, "result": {}}), turn_completed("turn", "interrupted")]),
    ];
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(vec![greeted(false).into_iter().chain(exchanges).collect()], given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "codex", &temp_folder()).await;

    client.send(ClientMessage::Send { thread: thread.id, text: "Tidy up".to_owned() }).await;
    client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.kind == PermissionRequest)).await;
    client.send(ClientMessage::Interrupt { thread: thread.id, turn: ItemId(0) }).await;
    client.settle(&mut thread).await;

    assert_eq!(
        conversation(&thread)[1..],
        [
            (ToolCall, "Run rm draft.txt", true),
            (PermissionRequest, "Run rm draft.txt", true),
            (Interruption, "You interrupted this turn.", false)
        ]
    );
    let given = given.lock().unwrap()[0][3..].to_vec();
    assert_eq!(
        given,
        [turn_start(2, "conversation", "Tidy up"), turn_interrupt(3, "conversation", "turn"), decided(0, "decline")]
    );
}

/// A request Null Code cannot put to the user is refused in JSON-RPC's own terms, and the turn goes on.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_null_code_does_not_answer_is_refused_and_the_turn_goes_on() {
    let question = json!({
        "id": 0, "method": "item/tool/requestUserInput",
        "params": {"threadId": "conversation", "turnId": "turn", "itemId": "ask", "questions": []}
    });
    let refused = json!({"id": 0, "error": {"code": -32601, "message": "Null Code does not answer this request."}});
    let exchanges = vec![
        exchange(json!({"id": 2, "method": "turn/start"}), [turn_started(2, "turn"), question]),
        exchange(refused.clone(), reply("turn", "I will assume yes.")),
    ];

    let (thread, given) = answering(exchanges, &["Go"], None).await;

    assert_eq!(conversation(&thread)[1..], [(AssistantText, "I will assume yes.", false)]);
    assert_eq!(given, [turn_start(2, "conversation", "Go"), refused]);
}

/// A recorded request to run a command shows the command it is about, and allowed, the command runs.
#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_command_the_user_allows_runs() {
    let recording = Recording::read("t3code/tool_call_read_only_on_request/codex_transcript.ndjson");
    let prompt = recording.prompts().remove(0);
    let (thread, given) = answering_recorded(recording, Answer::Allow).await;

    let command = "Run printf '%s' 'codex app-server approval fixture' > .codex-probe-write-action.txt";
    let kinds: Vec<_> =
        conversation(&thread).iter().map(|(kind, text, failed)| (*kind, *failed, *text == command)).collect();
    assert_eq!(
        kinds,
        [
            (UserMessage, false, false),
            (Thinking, false, false),
            (AssistantText, false, false),
            (ToolCall, false, true),
            (PermissionRequest, false, true),
            (AssistantText, false, false),
        ],
        "{thread:#?}"
    );
    assert_eq!(thread.items[1].text, "**Waiting for write access**\n\n**Attempting the file edit**");
    let conversation = "01a0d604-1f8d-7522-8fe1-371c6626896e";
    assert_eq!(given, [launch(None, [turn_start(2, conversation, &prompt), decided(0, "accept")])]);
}

/// A recorded request to edit a file shows the change it would make, and allowed, the edit is made.
#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_edit_the_user_allows_shows_the_change_and_is_made() {
    let recording = Recording::read("t3code/tool_call_restricted_granular/codex_transcript.ndjson");
    let (thread, given) = answering_recorded(recording, Answer::Allow).await;

    let edit = "Edit /home/replay-user/t3code/packages/effect-codex-app-server/.codex-probe-write-action.txt";
    let calls: Vec<_> =
        conversation(&thread).into_iter().filter(|(kind, ..)| [ToolCall, PermissionRequest].contains(kind)).collect();
    assert_eq!(calls, [(ToolCall, edit, false), (PermissionRequest, edit, false)]);
    let request = thread.items.iter().find(|item| item.kind == PermissionRequest).unwrap();
    let [Attachment::Inline { text, .. }] = &request.attachments[..] else { panic!("{request:#?}") };
    assert_eq!(text, &format!("{}\ncodex app-server approval fixture.\n", &edit["Edit ".len()..]));
    assert_eq!(given[0].last(), Some(&decided(0, "accept")));
}

/// Replays a recording of one turn in which Codex asked once, answering as `answer`.
async fn answering_recorded(recording: Recording, answer: Answer) -> (Thread, Vec<Vec<Value>>) {
    let prompt = recording.prompts().remove(0);
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(recording.processes, given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "codex", &temp_folder()).await;

    client.send(ClientMessage::Send { thread: thread.id, text: prompt }).await;
    client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.kind == PermissionRequest)).await;
    let asked = thread.items.iter().find(|item| item.kind == PermissionRequest).unwrap().id;
    client.send(ClientMessage::Answer { thread: thread.id, item: asked, answer }).await;
    client.settle(&mut thread).await;
    let given = given.lock().unwrap().clone();
    (thread, given)
}
