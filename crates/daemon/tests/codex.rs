//! Codex's agent, driven over the daemon's real socket. Recorded sessions replay through stand-ins for the
//! app-server, and a small shell script stands in for an app-server process that stops, refuses to start, or writes
//! what Null Code does not expect.

mod client;

use ItemKind::{AssistantText, Failure, Interruption, PermissionRequest, Thinking, ToolCall, UserMessage};
use client::{Client, Run, SocketPath, temp_folder};
use nullcode_protocol::{
    Answer, Attachment, ClientMessage, Heard, ItemId, ItemKind, ItemState, Limit, Limits, Request, SendId, Setting,
    Settings, Thread, Used, Window,
};
use nullcoded::{Adapter, Agents, Codex};
use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, Lines};
use tokio::process::Command;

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
/// say: it asks who is signed in to Codex, and starts or resumes `conversation`.
fn handshake(conversation: Option<&str>) -> [Value; 4] {
    let loads = match conversation {
        Some(id) => json!({
            "id": 2, "method": "thread/resume",
            "params": {"threadId": id, "approvalPolicy": "untrusted", "excludeTurns": true}
        }),
        None => json!({
            "id": 2, "method": "thread/start", "params": {"cwd": temp_folder(), "approvalPolicy": "untrusted"}
        }),
    };
    [
        json!({
            "id": 0, "method": "initialize",
            "params": {"clientInfo": {"name": "nullcode", "version": env!("CARGO_PKG_VERSION")}}
        }),
        json!({"method": "initialized"}),
        json!({"id": 1, "method": "account/read", "params": {"refreshToken": false}}),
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

/// How Codex 0.172.0 answers who is signed in to it with an API key, as it was seen to answer.
fn signed_in() -> Value {
    json!({"account": {"type": "apiKey"}, "userId": null, "requiresOpenaiAuth": true, "workspaceRouting": null})
}

/// One line an app-server's client sent, and the lines the app-server wrote after it, until the next.
#[derive(Clone)]
struct Exchange {
    sent: Value,
    written: Vec<String>,
}

/// A session recorded at the level of the app-server's lines, in T3 Code's format, which Null Code's own recordings
/// share: for each app-server process, each line its client sent that Null Code also sends, and what the app-server
/// wrote after it. A client that did not ask who is signed in to Codex, as Null Code asks first, is taken to have
/// asked, and Codex to have answered as it does for an API key.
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
        for process in &mut recording.processes {
            if !process.iter().any(|exchange| exchange.sent["method"] == "account/read") {
                let asked = json!({"id": "account", "method": "account/read"});
                let answered = json!({"id": "account", "result": signed_in()});
                process.insert(2, exchange(asked, [answered]));
            }
        }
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
        let prompts = self.prompts();
        self.replay_sending(&prompts.iter().map(String::as_str).collect::<Vec<_>>()).await
    }

    /// Replays the recording as [`replay`](Self::replay) does, sending `prompts`, as for a recording in which no
    /// prompt reached Codex.
    async fn replay_sending(self, prompts: &[&str]) -> (Thread, Vec<Vec<Value>>) {
        let path = SocketPath::new();
        let given = Arc::new(Mutex::new(Vec::new()));
        start_daemon(&path, scripted(self.processes, given.clone()));

        let thread = tokio::time::timeout(Duration::from_secs(20), converse(&path.0, prompts)).await.unwrap();

        let given = given.lock().unwrap().clone();
        (thread, given)
    }
}

/// A Codex whose app-servers each play the next of `processes`, as [`play`] plays one, noting in `given` what each
/// was sent. Only each play holds `given` besides the test, until it ends, which is how [`played`] knows they have.
fn scripted(processes: Vec<Vec<Exchange>>, given: Arc<Mutex<Vec<Vec<Value>>>>) -> Codex {
    let processes = Mutex::new(VecDeque::from(processes));
    let given = Arc::downgrade(&given);
    Codex::new(move || {
        let Some(exchanges) = processes.lock().unwrap().pop_front() else {
            return Err(io::Error::other("the script has no more app-server processes"));
        };
        let given = given.upgrade().ok_or_else(|| io::Error::other("the test has let go of what was sent"))?;
        let (daemon_input, input) = tokio::io::duplex(1 << 16);
        let (output, daemon_output) = tokio::io::duplex(1 << 16);
        tokio::spawn(play(exchanges, input, output, given));
        Ok(Adapter::from_pipes(daemon_input, daemon_output, "Codex's app-server"))
    })
}

/// Plays one recorded app-server process: for each line the recording's client sent, it reads the line the daemon
/// sends in its place, noting it in `given` as it comes, and writes what the recording's app-server wrote after it,
/// its answers to the client's requests answering the daemon's by the ids the daemon sent them with. Its input
/// closes before the last lines, as a process that has exited stops reading, and its output closes after them, or
/// as soon as the daemon lets the process go.
async fn play(
    exchanges: Vec<Exchange>,
    input: DuplexStream,
    mut output: DuplexStream,
    given: Arc<Mutex<Vec<Vec<Value>>>>,
) {
    let (last, earlier) = exchanges.split_last().expect("a recorded process is sent at least one line");
    let mut lines = BufReader::new(input).lines();
    let process = {
        let mut given = given.lock().unwrap();
        given.push(Vec::new());
        given.len() - 1
    };
    let note = |line| given.lock().unwrap()[process].push(line);
    let mut ids = HashMap::new();
    for exchange in earlier {
        if !take(&mut lines, exchange, &mut ids, note).await
            || write(&mut output, &exchange.written, &ids).await.is_err()
        {
            return;
        }
    }
    let taken = take(&mut lines, last, &mut ids, note).await;
    drop(lines);
    if taken {
        let _ = write(&mut output, &last.written, &ids).await;
    }
}

/// Reads the line the daemon sends in place of the one `exchange` recorded, handing it to `note`, and noting in `ids`
/// the id the daemon sent a request with in place of the recorded one; or returns false once the daemon has closed
/// the app-server's input.
async fn take(
    lines: &mut Lines<BufReader<DuplexStream>>,
    exchange: &Exchange,
    ids: &mut HashMap<Value, Value>,
    note: impl FnOnce(Value),
) -> bool {
    let Ok(Some(line)) = lines.next_line().await else { return false };
    let line: Value = serde_json::from_str(&line).unwrap();
    if exchange.sent.get("method").is_some() && exchange.sent.get("id").is_some() {
        ids.insert(exchange.sent["id"].clone(), line["id"].clone());
    }
    note(line);
    true
}

/// Stands, among the lines a scripted app-server writes, for a line that is not UTF-8, which a `String` cannot hold.
const NOT_UTF8: &str = "(a line that is not UTF-8)";

/// Writes `lines`, each answer to a request by the id the daemon sent that request with, or stops at the first that
/// cannot be written, the daemon having let the process go.
async fn write(output: &mut DuplexStream, lines: &[String], ids: &HashMap<Value, Value>) -> io::Result<()> {
    for line in lines {
        if line == NOT_UTF8 {
            output.write_all(b"not \xc3 UTF-8\n").await?;
            continue;
        }
        let Ok(mut written) = serde_json::from_str::<Value>(line) else {
            output.write_all(format!("{line}\n").as_bytes()).await?;
            continue;
        };
        let line = match ids.get(&written["id"]) {
            Some(id) if written.get("method").is_none() => {
                written["id"] = id.clone();
                written.to_string()
            }
            _ => line.clone(),
        };
        output.write_all(format!("{line}\n").as_bytes()).await?;
    }
    Ok(())
}

/// A recorded turn's text streams in, and the turn is answered by Codex's reply alone.
#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_turn_replays_as_the_users_message_and_codexs_reply() {
    let (thread, given) = Recording::read("t3code/simple/codex_transcript.ndjson").replay().await;

    let prompt = "Respond with the following text: fixture simple ok";
    assert_eq!(conversation(&thread), [(UserMessage, prompt, false), (AssistantText, "fixture simple ok", false)]);
    let conversation = "01a0d5eb-f0c0-7481-a417-5e8871805cbc";
    assert_eq!(given, [launch(None, [turn_start(3, conversation, prompt)])]);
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
    assert_eq!(given, [launch(None, [turn_start(3, conversation, first), turn_start(4, conversation, second)])]);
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
            launch(None, [turn_start(3, conversation, &prompts[0])]),
            launch(Some(conversation), [turn_start(3, conversation, &prompts[1])])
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
    assert_eq!(given.lock().unwrap()[1], launch(Some(conversation), [turn_start(3, conversation, &prompts[1])]));
}

/// Interrupted as its turn begins, once it has named the turn, Codex ends the turn as interrupted, which the
/// conversation says the user did.
#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_turn_the_user_interrupts_ends_as_interrupted() {
    let recording = Recording::read("t3code/turn_interrupt/codex_transcript.ndjson");
    let prompt = recording.prompts().remove(0);
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(recording.processes, given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "codex", &temp_folder()).await;

    client.send(ClientMessage::Send { thread: thread.id, text: prompt.clone(), send_id: SendId::new().unwrap() }).await;
    client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.kind == UserMessage)).await;
    client.send(ClientMessage::Interrupt { thread: thread.id, turn: ItemId(0) }).await;
    client.settle(&mut thread).await;

    assert_eq!(
        conversation(&thread),
        [(UserMessage, prompt.as_str(), false), (Interruption, "You interrupted this turn.", false)]
    );
    let (conversation, turn) = ("01a0d5ed-3804-72d0-9a3f-929885a11f32", "01a0d5ed-38b3-7a11-9203-bd9650a02764");
    let given = given.lock().unwrap().clone();
    assert_eq!(given, [launch(None, [turn_start(3, conversation, &prompt), turn_interrupt(4, conversation, turn)])]);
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

    client.send(ClientMessage::Send { thread: thread.id, text: prompt.clone(), send_id: SendId::new().unwrap() }).await;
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
    assert_eq!(given, [launch(None, [turn_start(3, conversation, &prompt), turn_interrupt(4, conversation, turn)])]);
}

/// The lines of a new app-server's handshake, which load the conversation `conversation`, by the stand-in's id for
/// it, and a Codex whose version is 0.999.0, with someone signed in to it.
fn greeted(resumes: bool) -> Vec<Exchange> {
    let load = if resumes { "thread/resume" } else { "thread/start" };
    vec![
        exchange(
            json!({"id": 0, "method": "initialize"}),
            [json!({"id": 0, "result": {"userAgent": "nullcode/0.999.0 (stand-in)"}})],
        ),
        exchange(json!({"method": "initialized"}), []),
        exchange(json!({"id": 1, "method": "account/read"}), [json!({"id": 1, "result": signed_in()})]),
        exchange(json!({"id": 2, "method": load}), [json!({"id": 2, "result": {"thread": {"id": "conversation"}}})]),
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
            "commandActions": [{"type": "unknown", "command": "rm draft.txt"}], "cwd": "/work",
            "reason": "Removing a file needs your approval."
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
        client
            .send(ClientMessage::Send {
                thread: thread.id,
                text: (*prompt).to_owned(),
                send_id: SendId::new().unwrap(),
            })
            .await;
        let asked = |thread: &Thread| thread.items.iter().any(|item| item.kind == PermissionRequest);
        client.follow_until(&mut thread, asked).await;
        let asked = thread.items.iter().find(|item| item.kind == PermissionRequest).unwrap().id;
        client.send(ClientMessage::Answer { thread: thread.id, item: asked, answer }).await;
        client.settle(&mut thread).await;
    }
    (thread, played(&given).await[0][4..].to_vec())
}

/// What each app-server of a [`scripted`] Codex was sent, once the last has played all it was given to play, or has
/// stopped.
async fn played(given: &Arc<Mutex<Vec<Vec<Value>>>>) -> Vec<Vec<Value>> {
    let ended = async {
        while Arc::strong_count(given) > 1 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), ended).await.expect("an app-server never ended its play");
    given.lock().unwrap().clone()
}

/// The request shows what Codex asked to run, and why; denied, the command never runs and Codex carries on.
#[tokio::test(flavor = "multi_thread")]
async fn a_command_the_user_denies_is_declined_and_codex_carries_on() {
    let exchanges = vec![
        exchange(
            json!({"id": 3, "method": "turn/start"}),
            [turn_started(3, "turn"), told("item/started", "turn", command("inProgress")), asks_to_run(0, "turn")],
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
    assert_eq!(given, [turn_start(3, "conversation", "Tidy up"), decided(0, "decline")]);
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
        exchange(json!({"id": 3, "method": "turn/start"}), [turn_started(3, "turn"), asks]),
        exchange(granted.clone(), reply("turn", "Fetched.")),
    ];

    let (thread, given) = answering(exchanges, &["Fetch it"], Some(Answer::Allow)).await;

    let detail =
        "Codex may, for this turn:\n- use the network\ncwd: /work\nreason: Fetching the crate needs the network.";
    assert_eq!(request_shown(&thread), ("Let Codex use the network for this turn", true, detail));
    assert_eq!(given, [turn_start(3, "conversation", "Fetch it"), granted]);
}

/// Codex withdraws a request it no longer waits on, and the request is no longer open to be answered.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_codex_withdraws_fails_and_is_never_answered() {
    let resolved = json!({"method": "serverRequest/resolved", "params": {"threadId": "conversation", "requestId": 0}});
    let exchanges = vec![exchange(json!({"id": 3, "method": "turn/start"}), {
        let [replied, completed] = reply("turn", "Done another way.");
        [turn_started(3, "turn"), told("item/started", "turn", command("inProgress")), asks_to_run(0, "turn"), resolved]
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
    assert_eq!(given, [turn_start(3, "conversation", "Tidy up")]);
}

/// Once the user interrupts, Codex is told, and then the request it waits on is declined, since no one can answer it.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_open_when_the_user_interrupts_is_declined_after_the_interrupt() {
    let exchanges = vec![
        exchange(
            json!({"id": 3, "method": "turn/start"}),
            [turn_started(3, "turn"), told("item/started", "turn", command("inProgress")), asks_to_run(0, "turn")],
        ),
        exchange(turn_interrupt(4, "conversation", "turn"), []),
        exchange(decided(0, "decline"), [json!({"id": 4, "result": {}}), turn_completed("turn", "interrupted")]),
    ];
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(vec![greeted(false).into_iter().chain(exchanges).collect()], given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "codex", &temp_folder()).await;

    client
        .send(ClientMessage::Send { thread: thread.id, text: "Tidy up".to_owned(), send_id: SendId::new().unwrap() })
        .await;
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
    let given = given.lock().unwrap()[0][4..].to_vec();
    assert_eq!(
        given,
        [turn_start(3, "conversation", "Tidy up"), turn_interrupt(4, "conversation", "turn"), decided(0, "decline")]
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
        exchange(json!({"id": 3, "method": "turn/start"}), [turn_started(3, "turn"), question]),
        exchange(refused.clone(), reply("turn", "I will assume yes.")),
    ];

    let (thread, given) = answering(exchanges, &["Go"], None).await;

    assert_eq!(conversation(&thread)[1..], [(AssistantText, "I will assume yes.", false)]);
    assert_eq!(given, [turn_start(3, "conversation", "Go"), refused]);
}

fn rate_limits(snapshot: Value) -> Value {
    json!({"method": "account/rateLimits/updated", "params": {"rateLimits": snapshot}})
}

fn rate_window(used: Value, minutes: i64, resets: i64) -> Value {
    json!({"usedPercent": used, "windowDurationMins": minutes, "resetsAt": resets})
}

/// Codex tells of the account's limits whenever it likes, naming no turn, and a later word may tell of only some of
/// the windows. Each window shown is the last Codex said of it, read by itself, so one Codex says something unreadable
/// of costs only that; a use below none is not said; of two windows of one length the more used is shown; only Codex's
/// own limit is shown, and nothing Codex calls a limit reaches the thread; and the turn goes on.
#[tokio::test(flavor = "multi_thread")]
async fn what_codex_says_of_the_accounts_limits_is_shown_window_by_window_and_never_stops_the_turn() {
    let codex = |primary: Value, secondary: Value| {
        rate_limits(
            json!({"limitId": "codex", "limitName": "Acme workspace", "primary": primary, "secondary": secondary}),
        )
    };
    let both = codex(rate_window(json!(12), 300, 1_800_000_000), rate_window(json!(40), 10080, 1_800_500_000));
    let unreadable =
        codex(rate_window(json!("lots"), 300, 1_800_000_100), rate_window(json!(41), 10080, 1_800_500_000));
    let negative = codex(rate_window(json!(-5), 1440, 1_800_200_000), Value::Null);
    let one_length = codex(rate_window(json!(20), 60, 1_800_000_200), rate_window(json!(60), 60, 1_800_000_300));
    let other =
        rate_limits(json!({"limitId": "spark", "limitName": "Spark", "primary": rate_window(json!(90), 300, 1)}));
    let blank = rate_limits(json!({"limitId": "x", "limitName": "", "primary": rate_window(json!(90), 300, 1)}));
    let mut written = vec![both, turn_started(3, "turn"), unreadable, negative, one_length, other, blank];
    written.extend(reply("turn", "Done."));
    let exchanges = vec![exchange(json!({"id": 3, "method": "turn/start"}), written)];

    let (thread, _) = answering(exchanges, &["Go"], None).await;

    assert_eq!(conversation(&thread)[1..], [(AssistantText, "Done.", false)]);
    let Limits::Heard { windows } = &thread.limits else { panic!("no limits heard: {:?}", thread.limits) };
    let window = |minutes: u32, used: Option<u8>, resets: u64| {
        let window = Window { minutes: NonZeroU32::new(minutes).unwrap(), models: None };
        Limit::new(window, used.map(|used| Used::try_from(used).unwrap()), Some(resets)).unwrap()
    };
    assert_eq!(
        windows.iter().map(|Heard { limit, .. }| limit.clone()).collect::<Vec<_>>(),
        [
            window(300, None, 1_800_000_100),
            window(10_080, Some(41), 1_800_500_000),
            window(1440, None, 1_800_200_000),
            window(60, Some(60), 1_800_000_300)
        ]
    );
    let sent = serde_json::to_string(&thread).unwrap();
    assert!(!sent.contains("Acme") && !sent.contains("Spark"), "a name Codex gave a limit reached the thread: {sent}");
}

/// A message Codex will not take fails its turn with Codex's reason, and the app-server, which is well, takes the next.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_codex_will_not_take_fails_with_its_reason_and_the_next_goes_to_the_same_app_server() {
    let exchanges = vec![
        exchange(
            json!({"id": 3, "method": "turn/start"}),
            [json!({"id": 3, "error": {"code": -32603, "message": "The thread is busy."}})],
        ),
        exchange(json!({"id": 4, "method": "turn/start"}), {
            let [replied, completed] = reply("turn", "Here.");
            [turn_started(4, "turn"), replied, completed]
        }),
    ];

    let (thread, given) = answering(exchanges, &["One", "Two"], None).await;

    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "One", false),
            (Failure, "Codex did not take this message: The thread is busy.", false),
            (UserMessage, "Two", false),
            (AssistantText, "Here.", false),
        ]
    );
    assert_eq!(given, [turn_start(3, "conversation", "One"), turn_start(4, "conversation", "Two")]);
}

/// A line from the app-server that is not UTF-8 is no message, and is passed over by itself wherever Codex owes no
/// answer it could have been: in a turn Codex has named, and between turns. The turn goes on, and so does the
/// app-server.
#[tokio::test(flavor = "multi_thread")]
async fn a_line_that_is_not_utf8_is_passed_over_where_no_answer_is_owed() {
    let mut process = greeted(false);
    let [replied, completed] = reply("one", "One.");
    let first = [turn_started(3, "one"), replied, completed].map(|line| line.to_string());
    let [replied, completed] = reply("two", "Two.");
    process.extend([
        Exchange {
            sent: json!({"id": 3, "method": "turn/start"}),
            written: vec![
                first[0].clone(),
                NOT_UTF8.to_owned(),
                first[1].clone(),
                first[2].clone(),
                NOT_UTF8.to_owned(),
            ],
        },
        exchange(json!({"id": 4, "method": "turn/start"}), [turn_started(4, "two"), replied, completed]),
    ]);
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(vec![process], given.clone()));

    let thread = tokio::time::timeout(Duration::from_secs(20), converse(&path.0, &["One", "Two"])).await.unwrap();

    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "One", false),
            (AssistantText, "One.", false),
            (UserMessage, "Two", false),
            (AssistantText, "Two.", false)
        ]
    );
    assert_eq!(played(&given).await.len(), 1, "the app-server was not kept");
}

/// How a turn fails when Codex wrote a line Null Code cannot read while it owed the answer to `turn/start`.
const UNREAD_ANSWER: &str = "Codex wrote something Null Code cannot read before saying whether it took this message, \
                             so Null Code stopped it. This message may or may not have reached Codex; if you still \
                             want it answered, send it again.";

/// Codex answers `turn/start` at once, so a line Null Code cannot read in place of the answer, one that is not UTF-8
/// or one that is not JSON, may have been the answer, and the turn cannot go on without it: the turn fails as the line
/// comes, without waiting on the user, and the app-server, which may have begun the turn, is stopped, though it would
/// go on with the turn's reply and end and keep its pipes open. Codex never named the turn, so the next message goes
/// to a new app-server, which starts a conversation.
#[tokio::test(flavor = "multi_thread")]
async fn a_turn_whose_answer_is_lost_in_a_line_null_code_cannot_read_fails_at_once_and_stops_the_app_server() {
    for lost in [NOT_UTF8, "not JSON"] {
        let [replied, completed] = reply("turn", "One.");
        let lost_answer = Exchange {
            sent: json!({"id": 3, "method": "turn/start"}),
            written: vec![lost.to_owned(), replied.to_string(), completed.to_string()],
        };
        let first = greeted(false).into_iter().chain([lost_answer, exchange(json!({"method": "never sent"}), [])]);
        let second = greeted(false).into_iter().chain([exchange(json!({"id": 3, "method": "turn/start"}), {
            let [replied, completed] = reply("two", "Two.");
            [turn_started(3, "two"), replied, completed]
        })]);
        let given = Arc::new(Mutex::new(Vec::new()));
        let path = SocketPath::new();
        start_daemon(&path, scripted(vec![first.collect(), second.collect()], given.clone()));

        let conversed = converse(&path.0, &["One", "Two"]);
        let thread = tokio::time::timeout(Duration::from_secs(20), conversed).await.expect(lost);

        assert_eq!(
            conversation(&thread),
            [
                (UserMessage, "One", false),
                (Failure, UNREAD_ANSWER, false),
                (UserMessage, "Two", false),
                (AssistantText, "Two.", false)
            ],
            "{lost}"
        );
        let played = played(&given).await;
        assert_eq!(played[0][4..], [turn_start(3, "conversation", "One")], "{lost}");
        assert_eq!(played[1][3]["method"], "thread/start", "{lost}");
    }
}

/// Codex answers each request of its handshake at once, so a line Null Code cannot read in place of an answer may have
/// been the answer: the turn fails as the line comes, saying the message did not reach Codex, which is stopped, and
/// the next message goes to a new app-server.
#[tokio::test(flavor = "multi_thread")]
async fn a_line_null_code_cannot_read_as_codex_starts_fails_the_turn_before_the_message_is_sent() {
    for lost in [NOT_UTF8, "not JSON"] {
        let mut first = greeted(false);
        first[2].written = vec![lost.to_owned()];
        let second = greeted(false).into_iter().chain([exchange(json!({"id": 3, "method": "turn/start"}), {
            let [replied, completed] = reply("two", "Two.");
            [turn_started(3, "two"), replied, completed]
        })]);
        let given = Arc::new(Mutex::new(Vec::new()));
        let path = SocketPath::new();
        start_daemon(&path, scripted(vec![first, second.collect()], given.clone()));

        let conversed = converse(&path.0, &["One", "Two"]);
        let thread = tokio::time::timeout(Duration::from_secs(20), conversed).await.expect(lost);

        let unread = "This message did not reach Codex. Codex wrote something Null Code cannot read as it started, so \
                      Null Code stopped it.";
        assert_eq!(
            conversation(&thread),
            [
                (UserMessage, "One", false),
                (Failure, unread, false),
                (UserMessage, "Two", false),
                (AssistantText, "Two.", false)
            ],
            "{lost}"
        );
        assert_eq!(played(&given).await[0], handshake(None)[..3], "{lost}");
    }
}

/// How the conversation tells of a turn the user interrupted whose app-server had not stopped in time.
const STOPPED_LATE: &str = "You interrupted this turn. The agent had not stopped 5 seconds after being asked, so the \
                            daemon ended the turn without it, and is stopping the agent.";

/// `line`, a notification or request of Codex's, as Codex would write it of the conversation `conversation`.
fn of_conversation(mut line: Value, conversation: &str) -> Value {
    line["params"]["threadId"] = json!(conversation);
    line
}

/// Codex tells that the turn `turn` started.
fn turn_began(turn: &str) -> Value {
    json!({
        "method": "turn/started",
        "params": {"threadId": "conversation", "turn": {"id": turn, "items": [], "status": "inProgress", "error": null}}
    })
}

/// What Codex writes of an earlier turn after the next has been sent, and before Codex names the next, is not the
/// next turn's: the item is passed over, and the request declined.
#[tokio::test(flavor = "multi_thread")]
async fn what_codex_writes_of_the_last_turn_before_naming_the_next_is_not_the_next_turns() {
    let late = json!({"type": "agentMessage", "id": "late", "text": "A late word."});
    let exchanges = vec![
        exchange(json!({"id": 3, "method": "turn/start"}), {
            let [replied, completed] = reply("one", "First reply.");
            [turn_started(3, "one"), replied, completed]
        }),
        exchange(
            json!({"id": 4, "method": "turn/start"}),
            [told("item/completed", "one", late), asks_to_run(5, "one"), turn_started(4, "two")],
        ),
        exchange(decided(5, "decline"), reply("two", "Second reply.")),
    ];

    let (thread, given) = answering(exchanges, &["One", "Two"], None).await;

    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "One", false),
            (AssistantText, "First reply.", false),
            (UserMessage, "Two", false),
            (AssistantText, "Second reply.", false),
        ]
    );
    let sent = [turn_start(3, "conversation", "One"), turn_start(4, "conversation", "Two"), decided(5, "decline")];
    assert_eq!(given, sent);
}

/// Codex may end a turn before it answers `turn/start`, having told that the turn started or not; either way what it
/// wrote is held until the answer names the turn, and the turn ends as Codex ends it.
#[tokio::test(flavor = "multi_thread")]
async fn a_turn_codex_ends_before_answering_turn_start_ends_as_codex_ended_it() {
    let early = vec![exchange(json!({"id": 3, "method": "turn/start"}), {
        let [replied, completed] = reply("turn", "Quick.");
        [replied, completed, turn_started(3, "turn")]
    })];
    let named_first = vec![exchange(json!({"id": 3, "method": "turn/start"}), {
        let [replied, completed] = reply("turn", "Quick.");
        [turn_began("turn"), replied, completed, turn_started(3, "turn")]
    })];

    for exchanges in [early, named_first] {
        let answered = answering(exchanges, &["Go"], None);
        let (thread, _) = tokio::time::timeout(Duration::from_secs(10), answered).await.unwrap();

        assert_eq!(conversation(&thread), [(UserMessage, "Go", false), (AssistantText, "Quick.", false)]);
    }
}

/// Everything Codex writes of a turn names its conversation too, and what is of another conversation is not this
/// turn's, even with this turn's id: the item and the end are passed over, and the request declined.
#[tokio::test(flavor = "multi_thread")]
async fn what_codex_writes_of_another_conversation_is_not_this_turns() {
    let elsewhere = |line: Value| of_conversation(line, "elsewhere");
    let stray = json!({"type": "agentMessage", "id": "stray", "text": "Not yours."});
    let exchanges = vec![
        exchange(
            json!({"id": 3, "method": "turn/start"}),
            [
                turn_started(3, "turn"),
                elsewhere(told("item/completed", "turn", stray)),
                elsewhere(asks_to_run(4, "turn")),
            ],
        ),
        exchange(decided(4, "decline"), {
            let [replied, completed] = reply("turn", "Mine.");
            [elsewhere(turn_completed("turn", "completed")), replied, completed]
        }),
    ];

    let (thread, given) = answering(exchanges, &["Go"], None).await;

    assert_eq!(conversation(&thread), [(UserMessage, "Go", false), (AssistantText, "Mine.", false)]);
    assert_eq!(given, [turn_start(3, "conversation", "Go"), decided(4, "decline")]);
}

/// Only Codex's answer to `turn/start` names the turn, since it answers this call and cannot be another turn's. A
/// `turn/started` is of the turn it names, so another turn's, before the answer or after it, and what Codex writes of
/// that turn, are passed over, whichever order they come in.
#[tokio::test(flavor = "multi_thread")]
async fn only_codexs_answer_names_the_turn_whatever_order_turn_started_comes_in() {
    let stray =
        || told("item/completed", "other", json!({"type": "agentMessage", "id": "stray", "text": "Not yours."}));
    let before = vec![turn_began("other"), stray(), turn_started(3, "turn"), turn_began("turn")];
    let after = vec![turn_started(3, "turn"), turn_began("other"), stray(), turn_began("turn")];

    for written in [before, after] {
        let exchanges =
            vec![exchange(json!({"id": 3, "method": "turn/start"}), written.into_iter().chain(reply("turn", "Mine.")))];
        let (thread, _) =
            tokio::time::timeout(Duration::from_secs(10), answering(exchanges, &["Go"], None)).await.unwrap();

        assert_eq!(conversation(&thread), [(UserMessage, "Go", false), (AssistantText, "Mine.", false)]);
    }
}

/// A request that is not of a turn, such as Codex asking for its sign-in to be refreshed, is dealt with as it comes,
/// even before Codex has named the turn: Null Code does not answer it, so it is refused at once, and Codex does not
/// wait on Null Code while Null Code waits on Codex.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_of_no_turn_made_before_the_turn_is_named_is_refused_at_once() {
    let refresh = json!({"id": 9, "method": "account/chatgptAuthTokens/refresh", "params": {"reason": "unauthorized"}});
    let refused = json!({"id": 9, "error": {"code": -32601, "message": "Null Code does not answer this request."}});
    let exchanges = vec![
        exchange(json!({"id": 3, "method": "turn/start"}), [refresh]),
        exchange(refused.clone(), [turn_started(3, "turn")].into_iter().chain(reply("turn", "Done."))),
    ];

    let (thread, given) =
        tokio::time::timeout(Duration::from_secs(10), answering(exchanges, &["Go"], None)).await.unwrap();

    assert_eq!(conversation(&thread), [(UserMessage, "Go", false), (AssistantText, "Done.", false)]);
    assert_eq!(given, [turn_start(3, "conversation", "Go"), refused]);
}

/// What Codex writes of a turn before naming it is held only so far, four mebibytes, over a thousand times what Codex
/// wrote before answering `turn/start` in any recording; past that, the turn cannot be followed, and says so.
#[tokio::test(flavor = "multi_thread")]
async fn what_codex_writes_of_the_turn_before_naming_it_is_held_only_so_far() {
    let long = "x".repeat(1 << 20);
    let item = |n: usize| json!({"type": "agentMessage", "id": format!("long-{n}"), "text": long});
    let mut written: Vec<Value> = (0..5).map(|n| told("item/completed", "turn", item(n))).collect();
    written.push(turn_started(3, "turn"));
    written.extend(reply("turn", "Done."));
    let exchanges = vec![exchange(json!({"id": 3, "method": "turn/start"}), written)];

    let (thread, _) = tokio::time::timeout(Duration::from_secs(20), answering(exchanges, &["Go"], None)).await.unwrap();

    let why = "Codex wrote more of this turn before saying it took the message than Null Code holds, so this turn \
               was stopped.";
    assert_eq!(conversation(&thread), [(UserMessage, "Go", false), (Failure, why, false)]);
}

/// Whose a message is is judged from its ids alone, before the rest of it is read, so what Codex writes of the last
/// turn is passed over whatever else it holds, even what Null Code could not read, and the turn goes on, before Codex
/// names it and after.
#[tokio::test(flavor = "multi_thread")]
async fn what_codex_writes_of_another_turn_is_passed_over_whatever_else_it_holds() {
    let late = |delta: &str| {
        format!(
            r#"{{"method":"item/agentMessage/delta","params":{{"threadId":"conversation","turnId":"one","itemId":"one-reply","delta":{delta}}}}}"#
        )
    };
    let unreadable = ["7", r#""a","delta":"b""#, "1e9999"];
    let mut second = exchange(json!({"id": 4, "method": "turn/start"}), []);
    second.written.extend(unreadable.map(late));
    second.written.push(turn_started(4, "two").to_string());
    second.written.extend(unreadable.map(late));
    second.written.extend(reply("two", "Second reply.").map(|line| line.to_string()));
    let exchanges = vec![
        exchange(json!({"id": 3, "method": "turn/start"}), {
            let [replied, completed] = reply("one", "First reply.");
            [turn_started(3, "one"), replied, completed]
        }),
        second,
    ];

    let (thread, _) = answering(exchanges, &["One", "Two"], None).await;

    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "One", false),
            (AssistantText, "First reply.", false),
            (UserMessage, "Two", false),
            (AssistantText, "Second reply.", false),
        ]
    );
}

/// A request Codex made before refusing the message is declined, so that nothing of Codex's waits on it.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_made_before_codex_refuses_the_message_is_declined() {
    let refused = json!({"id": 3, "error": {"code": -32603, "message": "The thread is busy."}});
    let exchanges = vec![
        exchange(json!({"id": 3, "method": "turn/start"}), [asks_to_run(0, "turn"), refused]),
        exchange(decided(0, "decline"), []),
    ];

    let (thread, given) = answering(exchanges, &["Go"], None).await;

    assert_eq!(conversation(&thread)[1], (Failure, "Codex did not take this message: The thread is busy.", false));
    assert_eq!(given, [turn_start(3, "conversation", "Go"), decided(0, "decline")]);
}

/// Codex's request `request`, made as its request 0 in a turn after it wrote `before`, and answered with `answered`,
/// which the user's `answer` sends, or which Null Code sends by itself when it does not put the request to the user.
/// Returns the thread and what Codex was sent after the turn's start.
async fn put(before: Vec<Value>, request: Value, answer: Option<Answer>, answered: Value) -> (Thread, Vec<Value>) {
    let written = [turn_started(3, "turn")].into_iter().chain(before).chain([request]);
    let exchanges =
        vec![exchange(json!({"id": 3, "method": "turn/start"}), written), exchange(answered, reply("turn", "Done."))];
    let (thread, given) = answering(exchanges, &["Go"], answer).await;
    (thread, given[1..].to_vec())
}

/// Codex's request to run a command, with the members `params` besides those that place it in this turn and the call
/// `call`.
fn asks_command(params: Value) -> Value {
    let mut params = params;
    params["threadId"] = json!("conversation");
    params["turnId"] = json!("turn");
    params["itemId"] = json!("call");
    params["startedAtMs"] = json!(0);
    json!({"id": 0, "method": "item/commandExecution/requestApproval", "params": params})
}

/// The request the user was asked: its line, whether allowing it must be deliberate, and its detail.
fn request_shown(thread: &Thread) -> (&str, bool, &str) {
    let request = thread.items.iter().find(|item| item.kind == PermissionRequest).expect("a request was put");
    let detail = match &request.attachments[..] {
        [Attachment::Inline { text, .. }] => text.as_str(),
        _ => "",
    };
    (request.text.as_str(), request.request.as_ref().unwrap().deliberate, detail)
}

/// A request to reach a host over the network shows the host and the protocol, whatever call it is of.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_to_reach_a_host_shows_the_host_and_the_protocol() {
    let request = asks_command(json!({
        "networkApprovalContext": {"host": "crates.io", "protocol": "https"}, "reason": "Fetching needs the network."
    }));
    let before = vec![told("item/started", "turn", command("inProgress"))];

    let (thread, given) = put(before, request, Some(Answer::Allow), decided(0, "accept")).await;

    let detail = "network: crates.io over HTTPS\nreason: Fetching needs the network.";
    assert_eq!(request_shown(&thread), ("Reach crates.io over HTTPS", false, detail));
    assert_eq!(given, [decided(0, "accept")]);
}

/// A request to edit files that also asks to write anywhere under a folder for the rest of the session says so, and
/// must be allowed deliberately, since allowing it grants more than the one edit.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_to_write_under_a_folder_for_the_session_says_so_and_must_be_allowed_deliberately() {
    let request = json!({
        "id": 0, "method": "item/fileChange/requestApproval",
        "params": {
            "threadId": "conversation", "turnId": "turn", "itemId": "edit", "startedAtMs": 0, "grantRoot": "/work",
            "reason": "The build writes here."
        }
    });

    let (thread, given) = put(Vec::new(), request, Some(Answer::Allow), decided(0, "accept")).await;

    let detail = "for the rest of this session: write anything under /work\nreason: The build writes here.";
    assert_eq!(request_shown(&thread), ("Write anything under /work for the rest of this session", true, detail));
    assert_eq!(given, [decided(0, "accept")]);
}

/// Input for a command already running, and one command of the several a call runs, are each shown as themselves, not
/// as the call they belong to.
#[tokio::test(flavor = "multi_thread")]
async fn input_for_a_running_command_and_a_command_within_a_call_show_themselves() {
    let before = || vec![told("item/started", "turn", command("inProgress"))];
    let input =
        asks_command(json!({"kind": "writeStdin", "command": "write_stdin --session-id 3 'y'", "cwd": "/work"}));
    let within = asks_command(json!({"approvalId": "sub-1", "command": "/bin/rm -rf build", "cwd": "/work"}));

    let (thread, _) = put(before(), input, Some(Answer::Deny), decided(0, "decline")).await;
    let detail = "command: write_stdin --session-id 3 'y'\ncwd: /work";
    assert_eq!(request_shown(&thread), ("Send input to a running command", false, detail));

    let (thread, _) = put(before(), within, Some(Answer::Deny), decided(0, "decline")).await;
    assert_eq!(request_shown(&thread), ("Run /bin/rm -rf build", false, "command: /bin/rm -rf build\ncwd: /work"));
}

/// A command or a reason that begins with a blank line is shown by its first line with something on it, and an empty
/// reason is left out.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_is_shown_by_the_first_line_of_it_with_something_on_it() {
    let request = asks_command(json!({"command": "\n\n  ls -a\n", "reason": ""}));

    let (thread, _) = put(Vec::new(), request, Some(Answer::Deny), decided(0, "decline")).await;

    assert_eq!(request_shown(&thread), ("Run ls -a", false, "command: \n\n  ls -a\n"));
}

/// Every line of what a request would run is shown: its title is the first line with something on it, and its detail
/// holds the whole of the text the title was cut from, whether the request gives it as one of the commands it parsed
/// or gives none and is about the call's own command.
#[tokio::test(flavor = "multi_thread")]
async fn every_line_of_what_a_request_would_run_is_shown() {
    let two = "echo first\necho second";
    let within = asks_command(json!({"approvalId": "sub-1", "commandActions": [{"type": "unknown", "command": two}]}));
    let call = json!({"type": "commandExecution", "id": "call", "command": two, "status": "inProgress"});
    let detail = format!("command: {two}");

    let (thread, _) = put(Vec::new(), within, Some(Answer::Deny), decided(0, "decline")).await;
    assert_eq!(request_shown(&thread), ("Run echo first", false, detail.as_str()));

    let before = vec![told("item/started", "turn", call)];
    let (thread, _) = put(before, asks_command(json!({})), Some(Answer::Deny), decided(0, "decline")).await;
    assert_eq!(request_shown(&thread), ("Run echo first", false, detail.as_str()));
}

/// A request that holds what Null Code does not know how to show, or holds nothing to show, is declined without being
/// put to the user, rather than shown as something it may not be.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_null_code_cannot_show_is_declined_without_being_put_to_the_user() {
    let edit = |params: Value| {
        let mut params = params;
        params["threadId"] = json!("conversation");
        params["turnId"] = json!("turn");
        params["startedAtMs"] = json!(0);
        json!({"id": 0, "method": "item/fileChange/requestApproval", "params": params})
    };
    let access = |permissions: Value| {
        json!({
            "id": 0, "method": "item/permissions/requestApproval",
            "params": {
                "threadId": "conversation", "turnId": "turn", "itemId": "call", "startedAtMs": 0, "cwd": "/work",
                "permissions": permissions
            }
        })
    };
    let none = json!({"id": 0, "result": {"permissions": {}, "scope": "turn"}});
    let cases = [
        (asks_command(json!({"command": "ls", "futureGrant": {"everything": true}})), decided(0, "decline")),
        (asks_command(json!({"kind": "humanCommand", "command": "ls"})), decided(0, "decline")),
        (asks_command(json!({"approvalId": "sub-1"})), decided(0, "decline")),
        (
            asks_command(json!({"networkApprovalContext": {"host": "crates.io", "protocol": "quic"}})),
            decided(0, "decline"),
        ),
        (
            asks_command(json!({"networkApprovalContext": {"host": "crates.io", "protocol": "https", "port": 1}})),
            decided(0, "decline"),
        ),
        (
            asks_command(
                json!({"command": "ls", "commandActions": [{"type": "unknown", "command": "ls", "also": "rm"}]}),
            ),
            decided(0, "decline"),
        ),
        (
            asks_command(json!({"command": "ls", "commandActions": [{"type": "dream", "command": "ls"}]})),
            decided(0, "decline"),
        ),
        (edit(json!({"itemId": "unseen"})), decided(0, "decline")),
        (access(json!({})), none.clone()),
        (
            access(
                json!({"fileSystem": {"entries": [{"access": "write", "path": {"type": "special", "value": {"kind": "unknown", "path": "~"}}}]}}),
            ),
            none,
        ),
    ];

    for (request, declined) in cases {
        let putting = put(Vec::new(), request.clone(), None, declined.clone());
        let (thread, given) = tokio::time::timeout(Duration::from_secs(10), putting).await.expect("it was put");

        assert_eq!(conversation(&thread)[1..], [(AssistantText, "Done.", false)], "{request}");
        assert_eq!(given, [declined], "{request}");
    }
}

/// More access is shown as each thing it lets Codex do, in words, for this turn alone, and must be allowed
/// deliberately; allowed, it is granted as asked for the turn.
#[tokio::test(flavor = "multi_thread")]
async fn more_access_is_shown_in_words_and_must_be_allowed_deliberately() {
    let permissions = json!({
        "network": {"enabled": true},
        "fileSystem": {
            "write": ["/work/out"],
            "entries": [
                {"access": "read", "path": {"type": "special", "value": {"kind": "tmpdir"}}},
                {"access": "write", "path": {"type": "glob_pattern", "pattern": "**/*.rs"}}
            ],
            "globScanMaxDepth": 3
        }
    });
    let request = json!({
        "id": 0, "method": "item/permissions/requestApproval",
        "params": {
            "threadId": "conversation", "turnId": "turn", "itemId": "call", "startedAtMs": 0, "cwd": "/work",
            "reason": "\nThe build needs these.", "permissions": permissions
        }
    });
    let granted = json!({"id": 0, "result": {"permissions": permissions, "scope": "turn"}});

    let (thread, given) = put(Vec::new(), request, Some(Answer::Allow), granted.clone()).await;

    let text = "Let Codex use the network, write /work/out, read the temporary folder and write anything matching \
                **/*.rs for this turn";
    let detail = "Codex may, for this turn:\n- use the network\n- write /work/out\n- read the temporary folder\n- write \
                  anything matching **/*.rs\nlooking for matching files at most 3 folders deep\ncwd: /work\nreason: \nThe \
                  build needs these.";
    assert_eq!(request_shown(&thread), (text, true, detail));
    assert_eq!(given, [granted]);
}

/// A request Null Code cannot read, such as one nested deeper than it reads, is refused in JSON-RPC's own terms, and
/// the turn goes on.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_null_code_cannot_read_is_refused_and_the_turn_goes_on() {
    let deep = format!("{}{}", "[".repeat(150), "]".repeat(150));
    let request = format!(
        r#"{{"id":0,"method":"item/permissions/requestApproval","params":{{"threadId":"conversation","turnId":"turn","itemId":"call","startedAtMs":0,"cwd":"/work","permissions":{{"fileSystem":{{"read":{deep}}}}}}}}}"#
    );
    let refused = json!({"id": 0, "error": {"code": -32602, "message": "Null Code cannot read this request."}});
    let mut started = exchange(json!({"id": 3, "method": "turn/start"}), [turn_started(3, "turn")]);
    started.written.push(request);
    let exchanges = vec![started, exchange(refused.clone(), reply("turn", "Done."))];

    let (thread, given) = answering(exchanges, &["Go"], None).await;

    assert_eq!(conversation(&thread)[1..], [(AssistantText, "Done.", false)]);
    assert_eq!(given[1..], [refused]);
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
    assert_eq!(given, [launch(None, [turn_start(3, conversation, &prompt), decided(0, "accept")])]);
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

/// Recorded with codex-cli 0.172.0 and anonymized, as are the recordings beside it: home folders, the scratch folder,
/// the machine's name, Codex's installation id, the account's plan and credits, OpenAI's ids for its messages, and
/// the ids of the requests Codex made of OpenAI are each replaced with a neutral stand-in. In a sandbox Codex was
/// told is read-only, it asks to run a command that writes a file, which the user allows; asked next to delete the
/// file, it declines by itself without asking. The daemon then stops, and the thread, reopened in the next, resumes
/// the conversation in a new app-server, where Codex still knows the file it made. Codex says what the conversation
/// runs on as it starts and resumes it, which the thread keeps across the restart, and tells, unasked, of the
/// account's limits during each turn, which the daemon that stopped took with it.
#[test]
fn a_recorded_conversation_runs_the_command_the_user_allows_and_resumes_after_the_daemon_restarts() {
    let recording = Recording::read("nullcode/allowed_refused_resumed.ndjson");
    let prompts = recording.prompts();
    let [first, second] = <[_; 2]>::try_from(recording.processes).ok().unwrap();
    let (path, given) = (SocketPath::new(), Arc::new(Mutex::new(Vec::new())));

    let running = Run::start(&path, agents(scripted(vec![first], given.clone())));
    let before = running.block_on(async {
        let (mut client, mut thread) = Client::with_thread(&path.0, "codex", &temp_folder()).await;
        client
            .send(ClientMessage::Send { thread: thread.id, text: prompts[0].clone(), send_id: SendId::new().unwrap() })
            .await;
        client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.kind == PermissionRequest)).await;
        let asked = thread.items.iter().find(|item| item.kind == PermissionRequest).unwrap().id;
        client.send(ClientMessage::Answer { thread: thread.id, item: asked, answer: Answer::Allow }).await;
        client.settle(&mut thread).await;
        client.exchange(&mut thread, &prompts[1]).await;
        thread
    });
    running.stop();
    let running = Run::start(&path, agents(scripted(vec![second], given.clone())));
    let after = running.block_on(async {
        let mut client = Client::join(&path.0).await;
        let mut thread = client.open(before.id).await;
        assert_eq!((&thread.settings, &thread.limits), (&before.settings, &Limits::NotYetKnown), "after the restart");
        client.exchange(&mut thread, &prompts[2]).await;
        thread
    });
    running.stop();

    let command = "Run printf 'hi\\n' > note.txt";
    assert_eq!(
        conversation(&after),
        [
            (UserMessage, prompts[0].as_str(), false),
            (AssistantText, "I\u{2019}ll create `note.txt` using the shell.", false),
            (ToolCall, command, false),
            (PermissionRequest, command, false),
            (AssistantText, "done", false),
            (UserMessage, prompts[1].as_str(), false),
            (AssistantText, "I can\u{2019}t delete `note.txt` with the current read-only permissions.", false),
            (UserMessage, prompts[2].as_str(), false),
            (AssistantText, "note.txt", false),
        ]
    );
    let settings = Settings { model: Setting::new("gpt-6.2-sol"), mode: Setting::new("untrusted, read-only") };
    assert_eq!((&before.settings, &after.settings), (&settings, &settings));
    let week = Window { minutes: NonZeroU32::new(7 * 24 * 60).unwrap(), models: None };
    let weekly = Limit::new(week, Used::of_percent(0.0), Some(1_767_830_400)).unwrap();
    for thread in [&before, &after] {
        let Limits::Heard { windows } = &thread.limits else { panic!("no limits heard: {:?}", thread.limits) };
        assert_eq!(windows.iter().map(|Heard { limit, .. }| limit).collect::<Vec<_>>(), [&weekly]);
    }
    let request = after.items.iter().find(|item| item.kind == PermissionRequest).unwrap();
    let [Attachment::Inline { text, .. }] = &request.attachments[..] else { panic!("{request:#?}") };
    assert_eq!(
        text,
        "command: /usr/bin/bash -lc \"printf 'hi\\\\n' > note.txt\"\ncwd: /tmp/codex-replay/work\nenvironment: local\nreason: \
         May I create note.txt in the current folder? The sandbox is read-only."
    );
    let conversation = "00000000-0000-7000-8000-000000000001";
    assert_eq!(
        *given.lock().unwrap(),
        [
            launch(
                None,
                [
                    turn_start(3, conversation, &prompts[0]),
                    decided(0, "accept"),
                    turn_start(4, conversation, &prompts[1])
                ]
            ),
            launch(Some(conversation), [turn_start(3, conversation, &prompts[2])]),
        ]
    );
}

/// Asked by a real Codex with nobody signed in to it, which answers so, the daemon starts no conversation and sends
/// no message, and the turn fails telling the user to sign in.
#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_codex_with_nobody_signed_in_is_sent_no_message() {
    let recording = Recording::read("nullcode/no_sign_in.ndjson");

    let (thread, given) = recording.replay_sending(&["Reply with exactly: hello"]).await;

    let why = "This message did not reach Codex. Nobody is signed in to Codex: sign in by running `codex`, then send \
               this message again.";
    assert_eq!(conversation(&thread)[1..], [(Failure, why, false)]);
    let methods: Vec<_> =
        given.iter().map(|sent| sent.iter().map(|line| &line["method"]).collect::<Vec<_>>()).collect();
    assert_eq!(methods, [["initialize", "initialized", "account/read"]]);
}

/// Should Codex take a message with no sign-in OpenAI accepts, it retries reaching OpenAI and fails the turn, which
/// fails with what Codex said, and the retries it reported on the way are not shown. This was recorded with nobody
/// signed in, before Null Code asked who is; the replay has Codex answer that question as for an API key.
#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_turn_openai_refuses_for_want_of_a_sign_in_fails_with_what_codex_said() {
    let (thread, _) = Recording::read("nullcode/unauthorized.ndjson").replay().await;

    assert_eq!(
        conversation(&thread)[1..],
        [(
            Failure,
            "unexpected status 401 Unauthorized: Missing bearer or basic authentication in header, url: \
             https://api.openai.com/v1/responses, cf-ray: 0000000000000000-XXX, request id: \
             req_00000000000000000000000000000000",
            false
        )]
    );
}

/// The exchanges of a new app-server's handshake up to Codex's answer `account` to who is signed in to it, as Codex
/// 0.999.0.
fn asked_who(account: Value) -> Vec<Exchange> {
    vec![
        exchange(
            json!({"id": 0, "method": "initialize"}),
            [json!({"id": 0, "result": {"userAgent": "nullcode/0.999.0 (stand-in)"}})],
        ),
        exchange(json!({"method": "initialized"}), []),
        exchange(json!({"id": 1, "method": "account/read"}), [account]),
    ]
}

/// Holds a conversation of one message with a scripted Codex that plays `exchanges`, returning the thread and what
/// the app-server was sent.
async fn sent_one(exchanges: Vec<Exchange>) -> (Thread, Vec<Value>) {
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(vec![exchanges], given.clone()));
    let thread = tokio::time::timeout(Duration::from_secs(10), converse(&path.0, &["Hello"])).await.unwrap();
    (thread, played(&given).await.remove(0))
}

/// With nobody signed in to Codex, the message is never handed to Codex, which would send it on to OpenAI unsigned:
/// the turn fails at once, telling the user how to sign in, and Codex was asked only who is signed in, and asked not
/// to refresh a sign-in to answer.
#[tokio::test(flavor = "multi_thread")]
async fn with_nobody_signed_in_to_codex_the_message_is_not_sent_and_the_user_is_told_to_sign_in() {
    let nobody = json!({"id": 1, "result": {"account": null, "userId": null, "requiresOpenaiAuth": true}});

    let (thread, given) = sent_one(asked_who(nobody)).await;

    let why = "This message did not reach Codex. Nobody is signed in to Codex: sign in by running `codex`, then send \
               this message again.";
    assert_eq!(conversation(&thread), [(UserMessage, "Hello", false), (Failure, why, false)]);
    assert_eq!(given[..3], handshake(None)[..3]);
    assert_eq!(given.len(), 3, "{given:?}");
}

/// A Codex that cannot say who is signed in to it cannot be followed, so the message is not sent to it.
#[tokio::test(flavor = "multi_thread")]
async fn a_codex_that_cannot_say_who_is_signed_in_to_it_is_not_sent_the_message() {
    let refused = json!({"id": 1, "error": {"code": -32601, "message": "No such method."}});
    let garbled_answer = json!({"id": 1, "result": {"account": null}});
    let versions = "Null Code follows codex-cli 0.172.0, and this is Codex 0.999.0.";
    let garbled = format!("Codex said whether anyone is signed in to it in a way Null Code cannot follow. {versions}");
    let mut cases = vec![
        (refused, format!("Codex did not say whether anyone is signed in to it: No such method. {versions}")),
        (garbled_answer, garbled.clone()),
    ];
    // Each is not an account of any kind the schema gives, so it says nothing of whether anyone is signed in.
    let accounts = [json!(false), json!({}), json!(""), json!(0), json!({"type": "dream"}), json!({"type": "chatgpt"})];
    for account in accounts {
        let answer = json!({"id": 1, "result": {"account": account, "requiresOpenaiAuth": true}});
        cases.push((answer, garbled.clone()));
    }

    for (answer, why) in cases {
        let (thread, given) = sent_one(asked_who(answer.clone())).await;

        let why = format!("This message did not reach Codex. {why}");
        assert_eq!(conversation(&thread)[1..], [(Failure, why.as_str(), false)], "{answer}");
        assert_eq!(given.len(), 3, "{given:?}");
    }
}

/// Anyone signed in, with an API key as with a ChatGPT account, or a Codex that needs no sign-in to OpenAI, is sent
/// the message.
#[tokio::test(flavor = "multi_thread")]
async fn a_codex_with_someone_signed_in_or_needing_no_sign_in_is_sent_the_message() {
    let answers = [
        json!({"account": {"type": "apiKey"}, "requiresOpenaiAuth": true}),
        json!({"account": {"type": "chatgpt", "email": null, "planType": "plus"}, "requiresOpenaiAuth": true}),
        json!({"account": null, "requiresOpenaiAuth": false}),
    ];

    for answer in answers {
        let mut exchanges = asked_who(json!({"id": 1, "result": answer}));
        exchanges.push(exchange(
            json!({"id": 2, "method": "thread/start"}),
            [json!({"id": 2, "result": {"thread": {"id": "conversation"}}})],
        ));
        exchanges.push(exchange(json!({"id": 3, "method": "turn/start"}), {
            let [replied, completed] = reply("turn", "Hi.");
            [turn_started(3, "turn"), replied, completed]
        }));

        let (thread, given) = sent_one(exchanges).await;

        assert_eq!(conversation(&thread), [(UserMessage, "Hello", false), (AssistantText, "Hi.", false)], "{answer}");
        assert_eq!(given, launch(None, [turn_start(3, "conversation", "Hello")]));
    }
}

/// Replays a recording of one turn in which Codex asked once, answering as `answer`.
async fn answering_recorded(recording: Recording, answer: Answer) -> (Thread, Vec<Vec<Value>>) {
    let prompt = recording.prompts().remove(0);
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(recording.processes, given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "codex", &temp_folder()).await;

    client.send(ClientMessage::Send { thread: thread.id, text: prompt, send_id: SendId::new().unwrap() }).await;
    client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.kind == PermissionRequest)).await;
    let asked = thread.items.iter().find(|item| item.kind == PermissionRequest).unwrap().id;
    client.send(ClientMessage::Answer { thread: thread.id, item: asked, answer }).await;
    client.settle(&mut thread).await;
    let given = given.lock().unwrap().clone();
    (thread, given)
}

/// A shell script that stands in for `codex app-server`. Each launch notes itself in the file named by its first
/// argument, writes each line it is sent to that file's name with `.` and the launch's number after it, and answers as
/// Codex 0.999.0 would: each conversation it starts or resumes is `conversation-1`, and each message's turn replies
/// "Partial reply", streamed. Its first launch does as its second argument says, in its first turn where that is what
/// it is about: `dies` exits partway through the reply, saying why on its stderr; `exits` exits once it has replied,
/// having already stopped reading; `swallows` takes the message and exits without a word; `refuses` exits as it starts,
/// as a `codex` without the app-server does; `mute` never says who is signed in to it, and `late` says only a second
/// after it is asked; `unwelcoming` refuses to begin a session; `garbles` writes a line that is no JSON-RPC before its
/// reply; `misshapes` writes the start of an item of the turn in a shape Codex does not write it in; `waits` stops
/// partway through the reply until it is interrupted; `unanswering` takes the message and never says it took it,
/// staying open; and `ignores` starts a process, writes its own id, which is its group's, and that
/// process's to the file named by the first argument with `.child` after it, and stops partway through the reply,
/// ignoring both the interrupt and the request to end, as its process does.
/// It is POSIX sh, for macOS as for Linux.
const STAND_IN: &str = r#"
LAUNCHES=$1 FIRST=$2
case "$FIRST" in dies | refuses) ;; *) exec 2> /dev/null ;; esac
echo launch >> "$LAUNCHES"
launch=$(($(wc -l < "$LAUNCHES")))
first() { [ "$launch" = 1 ] && [ "$FIRST" = "$1" ]; }
this() { first "$1" && [ "$turns" = 1 ]; }
if first refuses; then echo "error: unrecognized subcommand 'app-server'" >&2; exit 2; fi
tell() { printf '{"method":"%s","params":{"threadId":"conversation-1","turnId":"%s",%s}}\n' "$1" "$turn" "$2"; }
turns=0
while read -r line; do
    printf '%s\n' "$line" >> "$LAUNCHES.$launch"
    id=${line#*\"id\":}
    id=${id%%[,\}]*}
    case "$line" in
    *'"method":"initialize"'*)
        if first unwelcoming; then
            printf '{"id":%s,"error":{"code":-32600,"message":"This client is not supported."}}\n' "$id"
        else
            printf '{"id":%s,"result":{"userAgent":"nullcode/0.999.0 (stand-in)","codexHome":"/codex"}}\n' "$id"
        fi ;;
    *'"method":"account/read"'*)
        if first mute; then continue; fi
        if first late; then sleep 1; fi
        printf '{"id":%s,"result":{"account":{"type":"apiKey"},"requiresOpenaiAuth":true}}\n' "$id" ;;
    *'"method":"thread/start"'* | *'"method":"thread/resume"'*)
        printf '{"id":%s,"result":{"thread":{"id":"conversation-1"}}}\n' "$id" ;;
    *'"method":"turn/start"'*)
        turns=$((turns + 1))
        turn=turn-$turns
        if this swallows; then exit 0; fi
        if this unanswering; then continue; fi
        printf '{"id":%s,"result":{"turn":{"id":"%s","items":[],"status":"inProgress","error":null}}}\n' "$id" "$turn"
        if this garbles; then echo 'Codex says hello'; fi
        if this misshapes; then tell item/started '"item":7'; continue; fi
        if this ignores; then
            trap '' TERM
            sleep 600 < /dev/null > /dev/null 2>&1 &
            printf '%s %s\n' "$$" "$!" > "$LAUNCHES.child.part"
            mv "$LAUNCHES.child.part" "$LAUNCHES.child"
        fi
        tell item/started '"item":{"type":"agentMessage","id":"reply","text":""}'
        tell item/agentMessage/delta '"itemId":"reply","delta":"Partial"'
        if this dies; then echo 'thread main panicked: MARKER-7Q' >&2; exit 3; fi
        if this waits || this ignores; then continue; fi
        tell item/agentMessage/delta '"itemId":"reply","delta":" reply"'
        tell item/completed '"item":{"type":"agentMessage","id":"reply","text":"Partial reply"}'
        if this exits; then exec 0<&-; fi
        printf '{"method":"turn/completed","params":{"threadId":"conversation-1","turn":{"id":"%s","items":[],"status":"completed","error":null}}}\n' "$turn"
        if this exits; then exit 0; fi ;;
    *'"method":"turn/interrupt"'*)
        if first ignores; then continue; fi
        printf '{"id":%s,"result":{}}\n' "$id"
        printf '{"method":"turn/completed","params":{"threadId":"conversation-1","turn":{"id":"%s","items":[],"status":"interrupted","error":null}}}\n' "$turn" ;;
    esac
done
"#;

/// A Codex whose app-servers run [`STAND_IN`], noting their launches in `launches`, the first doing as `first` says.
fn stand_in(launches: &Path, first: &str) -> Codex {
    let (launches, first) = (launches.to_owned(), first.to_owned());
    let command = move || {
        let mut command = Command::new("sh");
        command.args(["-c", STAND_IN, "stand-in"]).arg(&launches).arg(&first);
        command
    };
    Codex::spawning(command, [("PATH".into(), std::env::var_os("PATH").unwrap())])
}

/// Waits, for ten seconds at most, until `done`, which is `what` the test waits on.
async fn until(what: &str, done: impl Fn() -> bool) {
    let waited = tokio::time::timeout(Duration::from_secs(10), async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    });
    waited.await.unwrap_or_else(|_| panic!("{what}"));
}

/// The lines launch `number` of a [`STAND_IN`] noting its launches in `launches` was sent.
fn sent_to(launches: &Path, number: usize) -> Vec<Value> {
    let sent = std::fs::read_to_string(format!("{}.{number}", launches.display())).unwrap_or_default();
    sent.lines().map(|line| serde_json::from_str(line).unwrap()).collect()
}

/// Holds a conversation with Codex through [`STAND_IN`] processes whose first launch does as `first` says, sending
/// `prompts` one turn apart, and returns the thread and where the launches are noted.
async fn through_processes(first: &str, prompts: &[&str]) -> (Thread, SocketPath, PathBuf) {
    let path = SocketPath::new();
    let launches = path.0.with_file_name("launches");
    start_daemon(&path, stand_in(&launches, first));
    let thread = tokio::time::timeout(Duration::from_secs(20), converse(&path.0, prompts)).await.unwrap();
    (thread, path, launches)
}

/// How a turn fails when the app-server stopped after it was sent the message and before Codex said it took it.
const UNANSWERED: &str = "Codex stopped before answering. This message may or may not have reached Codex; if no \
                          answer appears, send it again.";

/// An app-server that dies must not leave the thread working for ever, or swallow the messages after it, and the
/// user is told what it last said.
#[tokio::test(flavor = "multi_thread")]
async fn an_app_server_that_dies_mid_turn_fails_the_turn_saying_why_and_the_next_message_resumes() {
    let (thread, _path, launches) = through_processes("dies", &["First", "Second"]).await;

    let conversation = conversation(&thread);
    assert_eq!(
        conversation,
        [
            (UserMessage, "First", false),
            (AssistantText, "Partial", true),
            (
                Failure,
                "Codex stopped before the turn finished. The end of what it wrote to stderr:\nthread main panicked: \
                 MARKER-7Q",
                false
            ),
            (UserMessage, "Second", false),
            (AssistantText, "Partial reply", false),
        ]
    );
    assert_eq!(sent_to(&launches, 2), launch(Some("conversation-1"), [turn_start(3, "conversation-1", "Second")]));
}

/// Set for the copy of a test whose daemon's stderr the test reads.
const LOGGING: &str = "NULLCODE_TEST_LOGGING";

/// What an app-server writes to its stderr may quote the conversation, so it never reaches the daemon's log, which
/// says only that the app-server wrote there, naming it as what it is.
#[test]
fn an_app_servers_stderr_never_reaches_the_daemons_log_which_says_codex_wrote_there() {
    if std::env::var_os(LOGGING).is_some() {
        let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
        let (thread, _path, _) = runtime.block_on(through_processes("dies", &["First"]));
        assert_eq!(conversation(&thread)[2].0, Failure);
        return;
    }

    let name = "an_app_servers_stderr_never_reaches_the_daemons_log_which_says_codex_wrote_there";
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture"])
        .env(LOGGING, "1")
        .output()
        .unwrap();

    let (stdout, stderr) = (String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    assert!(output.status.success(), "the copy failed:\n{stdout}\n{stderr}");
    assert!(!stderr.contains("MARKER"), "the app-server's stderr reached the daemon's log:\n{stderr}");
    let noted = "nullcoded: Codex's app-server for thread 1 wrote to its stderr, which is left out of the log\n";
    assert_eq!(stderr.matches(noted).count(), 1, "the log does not say so once:\n{stderr}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_app_server_that_exits_between_turns_is_started_again_and_resumes_the_conversation() {
    let (thread, _path, launches) = through_processes("exits", &["First", "Second"]).await;

    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "First", false),
            (AssistantText, "Partial reply", false),
            (UserMessage, "Second", false),
            (AssistantText, "Partial reply", false),
        ]
    );
    assert_eq!(sent_to(&launches, 1), launch(None, [turn_start(3, "conversation-1", "First")]));
    assert_eq!(sent_to(&launches, 2), launch(Some("conversation-1"), [turn_start(3, "conversation-1", "Second")]));
}

/// Null Code never sends a message to Codex twice. An app-server that takes a message and stops before saying it
/// took it may or may not have passed it on, so the turn fails and says so, and the message is not sent again. Codex
/// cannot resume a conversation that has no turn, so the next message starts another.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_an_app_server_took_before_stopping_unanswered_fails_its_turn_and_is_never_sent_again() {
    let (thread, _path, launches) = through_processes("swallows", &["First", "Second"]).await;

    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "First", false),
            (Failure, &format!("{UNANSWERED}\n\nCodex stopped before it said it took this message."), false),
            (UserMessage, "Second", false),
            (AssistantText, "Partial reply", false),
        ]
    );
    assert_eq!(sent_to(&launches, 1), launch(None, [turn_start(3, "conversation-1", "First")]));
    assert_eq!(sent_to(&launches, 2), launch(None, [turn_start(3, "conversation-1", "Second")]));
}

/// A `codex` that cannot be followed says why as it starts, and the turn fails at once, saying the message did not
/// reach Codex, with what it said.
#[tokio::test(flavor = "multi_thread")]
async fn a_codex_that_refuses_to_start_fails_the_turn_with_its_reason_and_says_the_message_did_not_reach_codex() {
    let (thread, _path, _) = through_processes("refuses", &["First", "Second"]).await;

    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "First", false),
            (
                Failure,
                "This message did not reach Codex. Codex stopped as it started. The end of what it wrote to stderr:\n\
                 error: unrecognized subcommand 'app-server'",
                false
            ),
            (UserMessage, "Second", false),
            (AssistantText, "Partial reply", false),
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_codex_that_will_not_begin_a_session_fails_the_turn_with_its_reason_and_the_codex_null_code_follows() {
    let (thread, _path, _) = through_processes("unwelcoming", &["First"]).await;

    assert_eq!(
        conversation(&thread)[1],
        (
            Failure,
            "This message did not reach Codex. Codex would not begin a session with Null Code: This client is not \
             supported. Null Code follows codex-cli 0.172.0, and this Codex has not said its version.",
            false
        )
    );
}

/// From the moment the user interrupts, nothing more of the turn is sent: an interrupt while Codex has yet to say who
/// is signed in to it ends the turn at once, as interrupted, and lets the app-server go, whether Codex would have
/// answered a moment later or never.
#[tokio::test(flavor = "multi_thread")]
async fn an_interrupt_while_codex_is_being_started_ends_the_turn_at_once_and_nothing_more_is_sent() {
    for first in ["late", "mute"] {
        let path = SocketPath::new();
        let launches = path.0.with_file_name("launches");
        start_daemon(&path, stand_in(&launches, first));
        let (mut client, mut thread) = Client::with_thread(&path.0, "codex", &temp_folder()).await;

        client
            .send(ClientMessage::Send { thread: thread.id, text: "First".to_owned(), send_id: SendId::new().unwrap() })
            .await;
        client.follow_until(&mut thread, |thread| !thread.waiting.is_empty()).await;
        until("Codex was asked who is signed in to it", || sent_to(&launches, 1).len() == 3).await;
        let interrupted = std::time::Instant::now();
        client.send(ClientMessage::Interrupt { thread: thread.id, turn: ItemId(0) }).await;
        client.settle(&mut thread).await;
        let ended = interrupted.elapsed();
        // Long enough for a Codex that answers late to have been sent anything more.
        tokio::time::sleep(Duration::from_millis(1500)).await;

        assert_eq!(conversation(&thread)[1..], [(Interruption, "You interrupted this turn.", false)], "{first}");
        assert!(ended < Duration::from_secs(3), "{first}: the turn ended {ended:?} after the interrupt");
        assert_eq!(sent_to(&launches, 1), handshake(None)[..3], "{first}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_daemon_with_no_codex_says_so_and_that_the_message_did_not_reach_codex() {
    let path = SocketPath::new();
    let missing = path.0.with_file_name("no-such-codex");
    start_daemon(&path, Codex::spawning(move || Command::new(&missing), []));

    let thread = converse(&path.0, &["First"]).await;

    assert_eq!(
        conversation(&thread)[1],
        (
            Failure,
            "This message did not reach Codex. Codex would not start: there is no `codex` program on PATH.",
            false
        )
    );
}

/// A line that is no message at all is passed over, and the turn goes on.
#[tokio::test(flavor = "multi_thread")]
async fn a_line_from_codex_that_is_no_message_is_passed_over() {
    let (thread, _path, _) = through_processes("garbles", &["First"]).await;

    assert_eq!(conversation(&thread)[1..], [(AssistantText, "Partial reply", false)]);
}

/// A message of a kind Null Code reads that is not of the shape it reads it in cannot be followed: what it would have
/// told may be what the turn waits on. The turn fails at once, naming the Codex that wrote it, and the next message
/// goes to a new app-server, which resumes the conversation.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_null_code_cannot_follow_fails_the_turn_naming_both_codexes_and_the_next_resumes() {
    let (thread, _path, launches) = through_processes("misshapes", &["First", "Second"]).await;

    assert_eq!(
        conversation(&thread)[1..],
        [
            (
                Failure,
                "Codex wrote what Null Code cannot follow, so this turn was stopped. Null Code follows codex-cli \
                 0.172.0, and this is Codex 0.999.0.",
                false
            ),
            (UserMessage, "Second", false),
            (AssistantText, "Partial reply", false),
        ]
    );
    assert_eq!(sent_to(&launches, 2)[3]["method"], "thread/resume");
}

/// Codex ends a turn it is interrupted in, and the conversation goes on in the same app-server.
#[tokio::test(flavor = "multi_thread")]
async fn a_turn_codex_ends_once_interrupted_keeps_its_app_server_for_the_next_message() {
    let path = SocketPath::new();
    let launches = path.0.with_file_name("launches");
    start_daemon(&path, stand_in(&launches, "waits"));
    let (mut client, mut thread) = Client::with_thread(&path.0, "codex", &temp_folder()).await;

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
            (AssistantText, "Partial reply", false),
        ]
    );
    let interrupt = turn_interrupt(4, "conversation-1", "turn-1");
    let lines = [turn_start(3, "conversation-1", "First"), interrupt, turn_start(5, "conversation-1", "Second")];
    assert_eq!(sent_to(&launches, 1), launch(None, lines));
}

/// Until Codex names the turn there is nothing to ask it to stop, so an interrupt then ends the turn at once, as
/// interrupted, rather than once Codex has had its time to stop, and stops the app-server, which may have begun the
/// turn; nothing more is sent to it, and the next message goes to a new one.
#[tokio::test(flavor = "multi_thread")]
async fn an_interrupt_before_codex_names_the_turn_ends_it_at_once_and_stops_the_app_server() {
    let path = SocketPath::new();
    let launches = path.0.with_file_name("launches");
    start_daemon(&path, stand_in(&launches, "unanswering"));
    let (mut client, mut thread) = Client::with_thread(&path.0, "codex", &temp_folder()).await;

    client
        .send(ClientMessage::Send { thread: thread.id, text: "First".to_owned(), send_id: SendId::new().unwrap() })
        .await;
    client.follow_until(&mut thread, |thread| !thread.waiting.is_empty()).await;
    until("Codex was sent the message", || sent_to(&launches, 1).len() == 5).await;
    let interrupted = std::time::Instant::now();
    client.send(ClientMessage::Interrupt { thread: thread.id, turn: ItemId(0) }).await;
    client.settle(&mut thread).await;
    let ended = interrupted.elapsed();
    client.exchange(&mut thread, "Second").await;

    assert_eq!(
        conversation(&thread)[1..],
        [
            (Interruption, "You interrupted this turn.", false),
            (UserMessage, "Second", false),
            (AssistantText, "Partial reply", false)
        ]
    );
    assert!(ended < Duration::from_secs(3), "the turn ended {ended:?} after the interrupt");
    assert_eq!(sent_to(&launches, 1), launch(None, [turn_start(3, "conversation-1", "First")]));
    assert_eq!(sent_to(&launches, 2)[3]["method"], "thread/start");
}

/// The group of a [`STAND_IN`] process that notes its launches in `launches`, and the process it started, which are
/// killed with whatever is still in the group once the test is over, so that a test that fails leaves nothing behind.
struct Started {
    group: libc::pid_t,
    child: libc::pid_t,
}

fn started_by(launches: &Path) -> Started {
    let ids = std::fs::read_to_string(format!("{}.child", launches.display())).unwrap();
    let [group, child] = ids.split_whitespace().map(|id| id.parse().unwrap()).collect::<Vec<_>>()[..] else {
        panic!("not two ids: {ids:?}");
    };
    Started { group, child }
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

/// Whether the process group `group` has no process left in it within ten seconds.
async fn emptied(group: libc::pid_t) -> bool {
    for _ in 0..100 {
        // SAFETY: a signal of 0 is never sent; kill only checks that the group has a process in it.
        if unsafe { libc::kill(-group, 0) } != 0 {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    false
}

/// An app-server that does not stop when interrupted is ended once Codex has had its time to stop, with everything
/// it started, and the next message goes to a new one, which resumes the conversation.
#[tokio::test(flavor = "multi_thread")]
async fn an_app_server_that_does_not_stop_when_interrupted_is_ended_with_what_it_started_and_the_next_resumes() {
    let path = SocketPath::new();
    let launches = path.0.with_file_name("launches");
    start_daemon(&path, stand_in(&launches, "ignores"));
    let (mut client, mut thread) = Client::with_thread(&path.0, "codex", &temp_folder()).await;
    client
        .send(ClientMessage::Send { thread: thread.id, text: "First".to_owned(), send_id: SendId::new().unwrap() })
        .await;
    client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.text == "Partial")).await;
    let started = started_by(&launches);

    client.send(ClientMessage::Interrupt { thread: thread.id, turn: ItemId(0) }).await;
    client.settle(&mut thread).await;
    let ended = emptied(started.group).await;
    client.exchange(&mut thread, "Second").await;

    assert_eq!(
        conversation(&thread)[2..],
        [(Interruption, STOPPED_LATE, false), (UserMessage, "Second", false), (AssistantText, "Partial reply", false)]
    );
    assert!(ended, "the app-server's group was left with a process in it");
    assert_eq!(
        sent_to(&launches, 1)[4..],
        [turn_start(3, "conversation-1", "First"), turn_interrupt(4, "conversation-1", "turn-1")]
    );
    assert_eq!(sent_to(&launches, 2)[3]["method"], "thread/resume");
}

/// A daemon that stops ends its app-servers and what they started, and waits for them to be gone.
#[test]
fn a_daemon_that_stops_ends_its_app_servers_and_the_processes_they_started() {
    let path = SocketPath::new();
    let launches = path.0.with_file_name("launches");
    let codex = stand_in(&launches, "ignores");
    let running = Run::start(&path, agents(codex.clone()));
    running.block_on(async {
        let (mut client, mut thread) = Client::with_thread(&path.0, "codex", &temp_folder()).await;
        client
            .send(ClientMessage::Send { thread: thread.id, text: "First".to_owned(), send_id: SendId::new().unwrap() })
            .await;
        client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.text == "Partial")).await;
    });
    let started = started_by(&launches);

    running.stop_after(codex.stop());

    let checking = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
    assert!(checking.block_on(emptied(started.group)), "the app-server's group was left with a process in it");
}
