//! Codex's agent, driven over the daemon's real socket. Recorded sessions replay through stand-ins for the
//! app-server, and a small shell script stands in for an app-server process that stops, or writes what Lithium does
//! not expect.

mod client;

use ItemKind::{AssistantText, Failure, Interruption, Notice, PermissionRequest, Thinking, ToolCall, UserMessage};
use client::{Client, Run, SocketPath, supervised, temp_folder};
use lithium_protocol::{
    Answer, Attachment, ClientMessage, DaemonMessage, Heard, ItemId, ItemKind, ItemState, Limit, Limits, Model,
    OptionValue, Request, RuntimeMode, Selection, SendId, Setting, Settings, Takes, Task, TaskStatus, Thread, ThreadId,
    Used, Window,
};
use lithiumd::{Adapter, Agents, Codex};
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
    let lister = codex.lister();
    Agents::new().register_choosing("codex", move |folder, kept| Box::new(codex.agent(folder, kept)), lister)
}

/// Serves a daemon whose `codex` agent is `codex`, until the test's runtime ends.
fn start_daemon(path: &SocketPath, codex: Codex) {
    client::start_daemon(path, agents(codex));
}

/// Starts a thread on Codex and sends it `prompts` one turn apart, returning the thread after them.
async fn converse(path: &Path, prompts: &[&str]) -> Thread {
    let (mut client, mut thread) = Client::with_thread(path, "codex", &temp_folder()).await;
    for prompt in prompts {
        client.exchange_on(&mut thread, prompt, supervised()).await;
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
            "params": {"threadId": id, "excludeTurns": true}
        }),
        None => json!({
            "id": 2, "method": "thread/start", "params": {"cwd": temp_folder()}
        }),
    };
    [
        json!({
            "id": 0, "method": "initialize",
            "params": {
                "clientInfo": {"name": "lithium", "version": env!("CARGO_PKG_VERSION")},
                "capabilities": {"experimentalApi": true}
            }
        }),
        json!({"method": "initialized"}),
        json!({"id": 1, "method": "account/read", "params": {"refreshToken": false}}),
        loads,
    ]
}

/// The request that starts a turn of `conversation` with the message `text` in Supervised, as every message of these
/// tests is sent, for Codex to ask before it acts.
fn turn_start(id: i64, conversation: &str, text: &str) -> Value {
    json!({
        "id": id, "method": "turn/start",
        "params": {
            "threadId": conversation, "input": [{"type": "text", "text": text}],
            "approvalPolicy": "untrusted", "approvalsReviewer": "user", "sandboxPolicy": {"type": "readOnly"}
        }
    })
}

/// As [`turn_start`], in a recorded conversation, which Codex said runs on `model`, the model the turn works in as it
/// does not plan.
fn recorded_turn_start(id: i64, conversation: &str, text: &str, model: &str) -> Value {
    let mut line = turn_start(id, conversation, text);
    line["params"]["collaborationMode"] = json!({"mode": "default", "settings": {"model": model}});
    line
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

/// A session recorded at the level of the app-server's lines, in T3 Code's format, which Lithium's own recordings
/// share: for each app-server process, each line its client sent that Lithium also sends, and what the app-server
/// wrote after it. A client that did not ask who is signed in to Codex, as Lithium asks first, is taken to have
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

/// The requests T3 Code's client sends that Lithium does not: it reads Codex's settings, names its threads, and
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
        self.replay_at(&SocketPath::new(), prompts).await
    }

    /// Replays the recording as [`replay_sending`](Self::replay_sending) does, through a daemon serving at `path`.
    async fn replay_at(self, path: &SocketPath, prompts: &[&str]) -> (Thread, Vec<Vec<Value>>) {
        let given = Arc::new(Mutex::new(Vec::new()));
        start_daemon(path, scripted(self.processes, given.clone()));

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
    note(unguided(line));
    true
}

/// `line`, which the daemon sent Codex, for comparing with what these tests expect: a turn's start without the
/// guidance Lithium sends beside the user's input, whose words are the daemon's and not these tests' to hold, and which
/// must be there.
fn unguided(mut line: Value) -> Value {
    if line["method"] == "turn/start" {
        let params = line["params"].as_object_mut().unwrap();
        let guidance = params.remove("additionalContext").expect("a turn starts with Lithium's guidance");
        assert!(guidance.as_object().is_some_and(|entries| !entries.is_empty()), "no guidance in {guidance}");
    }
    line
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
    assert_eq!(given, [launch(None, [recorded_turn_start(3, conversation, prompt, "gpt-6-luna")])]);
}

/// The thread runs on what Codex confirms a turn runs on, not on what it said as it started the conversation, which
/// the turn's model and mode then changed.
#[tokio::test(flavor = "multi_thread")]
async fn a_thread_runs_on_what_codex_confirms_for_its_turn() {
    let (thread, _) = Recording::read("t3code/simple/codex_transcript.ndjson").replay().await;

    let confirmed = Settings {
        model: Setting::new("gpt-6-luna"),
        mode: Setting::new("never, full access"),
        runtime_mode: None,
        plan: false,
    };
    assert_eq!(thread.settings, confirmed);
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
    assert_eq!(
        given,
        [launch(
            None,
            [
                recorded_turn_start(3, conversation, first, "gpt-6-luna"),
                recorded_turn_start(4, conversation, second, "gpt-6-luna")
            ]
        )]
    );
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
            launch(None, [recorded_turn_start(3, conversation, &prompts[0], "gpt-6-luna")]),
            launch(Some(conversation), [recorded_turn_start(3, conversation, &prompts[1], "gpt-6-luna")])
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
        client.exchange_on(&mut thread, &prompts[0], supervised()).await;
        thread
    });
    running.stop();
    let running = Run::start(&path, agents(scripted(vec![second], given.clone())));
    let after = running.block_on(async {
        let mut client = Client::join(&path.0).await;
        let mut thread = client.open(before.id).await;
        client.exchange_on(&mut thread, &prompts[1], supervised()).await;
        thread
    });
    running.stop();

    assert_eq!(conversation(&after)[..2], conversation(&before)[..]);
    assert_eq!(conversation(&after)[3].0, AssistantText);
    let conversation = "01a0d5ef-62bd-7c20-861b-0528ff7d86bd";
    assert_eq!(
        given.lock().unwrap()[1],
        launch(Some(conversation), [recorded_turn_start(3, conversation, &prompts[1], "gpt-6-luna")])
    );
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

    client
        .send(ClientMessage::Send {
            steer: None,
            thread: thread.id,
            text: prompt.clone(),
            send_id: SendId::new().unwrap(),
            selection: supervised(),
            attachments: Vec::new(),
        })
        .await;
    client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.kind == UserMessage)).await;
    client.send(ClientMessage::Interrupt { thread: thread.id, turn: ItemId(0) }).await;
    client.settle(&mut thread).await;

    assert_eq!(
        conversation(&thread),
        [(UserMessage, prompt.as_str(), false), (Interruption, "You interrupted this turn.", false)]
    );
    let (conversation, turn) = ("01a0d5ed-3804-72d0-9a3f-929885a11f32", "01a0d5ed-38b3-7a11-9203-bd9650a02764");
    let given = given.lock().unwrap().clone();
    assert_eq!(
        given,
        [launch(
            None,
            [recorded_turn_start(3, conversation, &prompt, "gpt-6-luna"), turn_interrupt(4, conversation, turn)]
        )]
    );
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

    client
        .send(ClientMessage::Send {
            steer: None,
            thread: thread.id,
            text: prompt.clone(),
            send_id: SendId::new().unwrap(),
            selection: supervised(),
            attachments: Vec::new(),
        })
        .await;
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
    assert_eq!(
        given,
        [launch(
            None,
            [recorded_turn_start(3, conversation, &prompt, "gpt-6-luna"), turn_interrupt(4, conversation, turn)]
        )]
    );
}

/// A message sent into the running turn reaches Codex as input for that turn, named, and one Codex does not take, as
/// it does not one that comes as the turn ends, is said not to have been read, the turn ending only once Codex has
/// said so.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_sent_into_the_turn_goes_to_codex_and_one_it_refuses_as_the_turn_ends_is_said_to_be_unread() {
    let on_it = json!({"type": "agentMessage", "id": "turn-reply", "text": "On it"});
    let refused = json!({"id": 4, "error": {"code": -32600, "message": "no active turn to steer"}});
    let exchanges = vec![
        exchange(
            turn_start(3, "conversation", "First"),
            [turn_started(3, "turn"), told("item/completed", "turn", on_it)],
        ),
        exchange(json!({"id": 4, "method": "turn/steer"}), [turn_completed("turn", "completed"), refused]),
    ];
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(vec![greeted(false).into_iter().chain(exchanges).collect()], given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "codex", &temp_folder()).await;

    let id = thread.id;
    let send = |text: &str, steer| ClientMessage::Send {
        attachments: Vec::new(),
        thread: id,
        text: text.to_owned(),
        send_id: SendId::new().unwrap(),
        selection: supervised(),
        steer,
    };
    client.send(send("First", None)).await;
    client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.kind == AssistantText)).await;
    client.send(send("Second", thread.running_turn)).await;
    client.settle(&mut thread).await;

    let steer = json!({
        "id": 4, "method": "turn/steer",
        "params": {"threadId": "conversation", "expectedTurnId": "turn", "input": [{"type": "text", "text": "Second"}]}
    });
    assert_eq!(played(&given).await[0][4..], [turn_start(3, "conversation", "First"), steer]);
    let notice = "Codex did not take the message sent into this turn, so it has not read it. Send it again to have it \
                  answered. Codex said: no active turn to steer";
    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "First", false),
            (AssistantText, "On it", false),
            (UserMessage, "Second", false),
            (Notice, notice, false)
        ]
    );
}

/// The lines of a new app-server's handshake, which load the conversation `conversation`, by the stand-in's id for
/// it, and a Codex whose version is 0.999.0, with someone signed in to it.
fn greeted(resumes: bool) -> Vec<Exchange> {
    let load = if resumes { "thread/resume" } else { "thread/start" };
    vec![
        exchange(
            json!({"id": 0, "method": "initialize"}),
            [json!({"id": 0, "result": {"userAgent": "lithium/0.999.0 (stand-in)"}})],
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
        let Some(answer) = answer.clone() else {
            client.exchange_on(&mut thread, prompt, supervised()).await;
            continue;
        };
        client
            .send(ClientMessage::Send {
                steer: None,
                thread: thread.id,
                text: (*prompt).to_owned(),
                send_id: SendId::new().unwrap(),
                selection: supervised(),
                attachments: Vec::new(),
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
        Some(Request {
            call: Some(thread.items[1].id),
            answer: Some(Answer::Deny),
            takes: Takes { session: true, words: false }
        })
    );
    let [Attachment::Inline { text, .. }] = &request.attachments[..] else { panic!("{request:#?}") };
    assert_eq!(text, "command: /bin/bash -lc 'rm draft.txt'\ncwd: /work\nreason: Removing a file needs your approval.");
    assert_eq!(given, [turn_start(3, "conversation", "Tidy up"), decided(0, "decline")]);
}

/// The commands Codex leaves running in background terminals as its turn ends show while they run: the list counts
/// them beside the thread, and the thread names them, until Codex says each ended, as it does once it ends, whether
/// in a later turn or between turns.
#[tokio::test(flavor = "multi_thread")]
async fn commands_codex_leaves_running_show_until_codex_says_they_ended() {
    let command = |id: &str, run: &str, status: &str| {
        json!({
            "type": "commandExecution", "id": id, "command": format!("/bin/bash -lc '{run}'"), "cwd": "/work",
            "commandActions": [{"type": "unknown", "command": run}], "status": status
        })
    };
    let [replied, completed] = reply("second", "Still serving.");
    let mut exchanges = greeted(false);
    exchanges.extend([
        exchange(
            json!({"id": 3, "method": "turn/start"}),
            [
                turn_started(3, "first"),
                told("item/started", "first", command("build", "npm run build", "inProgress")),
                told("item/started", "first", command("serve", "npm run dev", "inProgress")),
                turn_completed("first", "completed"),
            ],
        ),
        exchange(
            json!({"id": 4, "method": "turn/start"}),
            [
                turn_started(4, "second"),
                told("item/completed", "first", command("build", "npm run build", "completed")),
                replied,
                completed,
                told("item/completed", "first", command("serve", "npm run dev", "completed")),
            ],
        ),
        // A message yet to come keeps the app-server open, so that only Codex's word ends the commands.
        exchange(json!({"id": 5, "method": "turn/start"}), []),
    ]);
    let (path, given) = (SocketPath::new(), Arc::new(Mutex::new(Vec::new())));
    start_daemon(&path, scripted(vec![exchanges], given.clone()));
    let mut watcher = Client::join(&path.0).await;
    watcher.list().await;
    let (mut client, mut thread) = Client::with_thread(&path.0, "codex", &temp_folder()).await;
    let named = |thread: &Thread| {
        let mut named: Vec<_> = thread.commands.iter().map(|command| command.text.clone()).collect();
        named.sort();
        named
    };

    client.exchange_on(&mut thread, "Build and serve", supervised()).await;
    client.follow_until(&mut thread, |thread| thread.commands.len() == 2).await;
    let both = named(&thread);
    counts(&mut watcher, thread.id, 2).await;
    client.exchange_on(&mut thread, "Anything else?", supervised()).await;
    client.follow_until(&mut thread, |thread| thread.commands.is_empty()).await;
    counts(&mut watcher, thread.id, 0).await;

    assert_eq!(both, ["npm run build", "npm run dev"]);
}

/// Reads the list `watcher` follows until it counts `running` commands beside `thread`.
async fn counts(watcher: &mut Client, thread: ThreadId, running: u32) {
    loop {
        if let Some(DaemonMessage::Listed { thread: listed }) = watcher.message().await
            && listed.id == thread
            && listed.commands_running == running
        {
            return;
        }
    }
}

/// Once a command is allowed for the session, Codex is let run any command unasked for the rest of the session, as T3
/// Code lets it, until the mode changes, when it asks again.
#[tokio::test(flavor = "multi_thread")]
async fn commands_allowed_for_the_session_run_unasked_until_the_mode_changes() {
    let asks = |id, request, turn| exchange(json!({"id": id}), [turn_started(id, turn), asks_to_run(request, turn)]);
    let exchanges = vec![
        asks(3, 0, "one"),
        exchange(decided(0, "acceptForSession"), reply("one", "Removed.")),
        asks(4, 1, "two"),
        exchange(decided(1, "acceptForSession"), reply("two", "Removed again.")),
        asks(5, 2, "three"),
        exchange(decided(2, "accept"), reply("three", "Removed once more.")),
    ];
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(vec![greeted(false).into_iter().chain(exchanges).collect()], given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "codex", &temp_folder()).await;
    let edits = Some(Selection { mode: RuntimeMode::AutoAcceptEdits, ..Selection::default() });

    for (prompt, selection, answer) in [
        ("Tidy up", supervised(), Some(Answer::AllowForSession)),
        ("Again", supervised(), None),
        ("Once more", edits, Some(Answer::Allow)),
    ] {
        let Some(answer) = answer else {
            client.exchange_on(&mut thread, prompt, selection).await;
            continue;
        };
        let send_id = SendId::new().unwrap();
        client
            .send(ClientMessage::Send {
                thread: thread.id,
                text: prompt.to_owned(),
                send_id,
                selection,
                steer: None,
                attachments: Vec::new(),
            })
            .await;
        let open = |thread: &Thread| {
            thread.items.iter().any(|item| item.kind == PermissionRequest && item.state == ItemState::Open)
        };
        let following = tokio::time::timeout(Duration::from_secs(10), client.follow_until(&mut thread, open));
        following.await.unwrap_or_else(|_| panic!("\"{prompt}\" was not asked"));
        let asked = thread.items.iter().rfind(|item| item.kind == PermissionRequest).unwrap().id;
        client.send(ClientMessage::Answer { thread: thread.id, item: asked, answer }).await;
        client.settle(&mut thread).await;
    }

    let asked: Vec<_> = thread.items.iter().filter(|item| item.kind == PermissionRequest).collect();
    let answers: Vec<_> = asked.iter().map(|item| item.request.as_ref().unwrap().answer.clone()).collect();
    assert_eq!(answers, [Some(Answer::AllowForSession), Some(Answer::Allow)]);
    let decisions: Vec<_> =
        played(&given).await[0].iter().filter(|line| line.get("result").is_some()).cloned().collect();
    assert_eq!(decisions, [decided(0, "acceptForSession"), decided(1, "acceptForSession"), decided(2, "accept")]);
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

    let detail = "network\ncwd: /work\nreason: Fetching the crate needs the network.";
    assert_eq!(request_shown(&thread), ("Let Codex have more access for this turn", detail));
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
        .send(ClientMessage::Send {
            steer: None,
            thread: thread.id,
            text: "Tidy up".to_owned(),
            send_id: SendId::new().unwrap(),
            selection: supervised(),
            attachments: Vec::new(),
        })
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

/// A request Lithium cannot put to the user is refused in JSON-RPC's own terms, and the turn goes on.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_lithium_does_not_answer_is_refused_and_the_turn_goes_on() {
    let question = json!({
        "id": 0, "method": "item/tool/requestUserInput",
        "params": {"threadId": "conversation", "turnId": "turn", "itemId": "ask", "questions": []}
    });
    let refused = json!({"id": 0, "error": {"code": -32601, "message": "Lithium does not answer this request."}});
    let exchanges = vec![
        exchange(json!({"id": 3, "method": "turn/start"}), [turn_started(3, "turn"), question]),
        exchange(refused.clone(), reply("turn", "I will assume yes.")),
    ];

    let (thread, given) = answering(exchanges, &["Go"], None).await;

    assert_eq!(conversation(&thread)[1..], [(AssistantText, "I will assume yes.", false)]);
    assert_eq!(given, [turn_start(3, "conversation", "Go"), refused]);
}

/// A tool server's request, made as Codex makes one before it calls a tool of the daemon's, with the form `form`.
fn tool_server_asks(id: i64, form: Value) -> Value {
    json!({
        "id": id, "method": "mcpServer/elicitation/request",
        "params": {
            "threadId": "conversation", "turnId": "turn", "serverName": "lithium", "mode": "form",
            "message": "Allow the lithium MCP server to run tool \"task_status\"?", "requestedSchema": form
        }
    })
}

/// The model, mode, reasoning effort, and service tier a message is sent on reach Codex with its turn, as T3 Code tells
/// Codex of them.
#[tokio::test(flavor = "multi_thread")]
async fn the_model_mode_and_options_a_message_is_sent_on_reach_codex_with_its_turn() {
    let exchanges = vec![exchange(json!({"id": 3, "method": "turn/start"}), {
        let [replied, completed] = reply("turn", "Planned.");
        [turn_started(3, "turn"), replied, completed]
    })];
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(vec![greeted(false).into_iter().chain(exchanges).collect()], given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "codex", &temp_folder()).await;

    let model = Model { id: "gpt-6.2-sol".to_owned(), name: "GPT-6.2 Sol".to_owned(), description: String::new() };
    let value =
        |id: &str| OptionValue { id: id.to_owned(), label: id.to_owned(), description: String::new(), default: false };
    let options =
        [("reasoningEffort", "high"), ("serviceTier", "fast")].map(|(id, chosen)| (id.to_owned(), value(chosen)));
    let selection = Selection { model: Some(model), mode: RuntimeMode::Auto, plan: true, options: options.into() };
    client.exchange_on(&mut thread, "Plan it", Some(selection)).await;

    let params = &played(&given).await[0][4]["params"];
    assert_eq!(
        (&params["model"], &params["approvalPolicy"], &params["approvalsReviewer"], &params["sandboxPolicy"]),
        (&json!("gpt-6.2-sol"), &json!("on-request"), &json!("auto_review"), &json!({"type": "workspaceWrite"}))
    );
    assert_eq!((&params["effort"], &params["serviceTier"]), (&json!("high"), &json!("fast")));
    let settings = json!({"model": "gpt-6.2-sol", "reasoning_effort": "high"});
    assert_eq!(params["collaborationMode"], json!({"mode": "plan", "settings": settings}));
}

/// In Full access, where a new thread starts, a command Codex asks to run and a tool server's request are allowed
/// without asking the user, as T3 Code allows them.
#[tokio::test(flavor = "multi_thread")]
async fn in_full_access_a_command_and_a_tool_servers_request_are_allowed_without_asking() {
    let accepted = json!({"id": 1, "result": {"action": "accept", "content": {}}});
    let exchanges = vec![
        exchange(
            json!({"id": 3, "method": "turn/start"}),
            [
                turn_started(3, "turn"),
                told("item/started", "turn", command("inProgress")),
                asks_to_run(0, "turn"),
                tool_server_asks(1, json!({"type": "object", "properties": {}})),
            ],
        ),
        exchange(decided(0, "accept"), []),
        exchange(accepted.clone(), {
            let [replied, completed] = reply("turn", "Done.");
            [told("item/completed", "turn", command("completed")), replied, completed]
        }),
    ];
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(vec![greeted(false).into_iter().chain(exchanges).collect()], given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "codex", &temp_folder()).await;

    client.exchange_on(&mut thread, "Tidy up", None).await;

    assert!(thread.items.iter().all(|item| item.kind != PermissionRequest), "{thread:#?}");
    assert_eq!(played(&given).await[0][5..], [decided(0, "accept"), accepted]);
}

/// In Supervised a tool server's request is put to the user, and allowed, its form is filled in as allowing once,
/// as T3 Code fills it in.
#[tokio::test(flavor = "multi_thread")]
async fn a_tool_servers_request_the_user_allows_is_answered_with_its_form_filled_in_to_allow_once() {
    let form = json!({
        "type": "object", "required": ["approval"],
        "properties": {"approval": {"type": "string", "enum": ["allow_always", "allow", "decline"]}}
    });
    let accepted = json!({"id": 0, "result": {"action": "accept", "content": {"approval": "allow"}}});
    let exchanges = vec![
        exchange(json!({"id": 3, "method": "turn/start"}), [turn_started(3, "turn"), tool_server_asks(0, form)]),
        exchange(accepted.clone(), reply("turn", "Checked.")),
    ];

    let (thread, given) = answering(exchanges, &["Check the task"], Some(Answer::Allow)).await;

    let detail = "server: lithium\nmessage: Allow the lithium MCP server to run tool \"task_status\"?";
    assert_eq!(request_shown(&thread), ("Allow the lithium MCP server to run tool \"task_status\"?", detail));
    assert_eq!(given[1..], [accepted]);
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

/// Rewound to before its second message, a thread's conversation has Codex drop its history from that message's turn
/// on, as T3 Code rewinds Codex, and the next message follows on from the first turn.
#[tokio::test(flavor = "multi_thread")]
async fn a_thread_rewound_to_before_a_message_has_codex_drop_that_turn_and_the_rest() {
    let turn = |id: i64, turn: &str, text: &str| {
        let [replied, completed] = reply(turn, text);
        exchange(json!({"id": id, "method": "turn/start"}), [turn_started(id, turn), replied, completed])
    };
    let reverted = json!({"id": 5, "result": {"thread": {"id": "conversation"}}});
    let exchanges = [
        turn(3, "turn-1", "One."),
        turn(4, "turn-2", "Two."),
        exchange(json!({"id": 5, "method": "thread/revert"}), [reverted]),
        turn(6, "turn-3", "Three."),
    ];
    let given = Arc::new(Mutex::new(Vec::new()));
    let path = SocketPath::new();
    start_daemon(&path, scripted(vec![greeted(false).into_iter().chain(exchanges).collect()], given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "codex", &temp_folder()).await;
    client.exchange_on(&mut thread, "First", supervised()).await;
    client.exchange_on(&mut thread, "Second", supervised()).await;

    let second = thread.turns[1];
    client.rewind(&mut thread, second, false).await;
    client.exchange_on(&mut thread, "Third", supervised()).await;

    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "First", false),
            (AssistantText, "One.", false),
            (UserMessage, "Third", false),
            (AssistantText, "Three.", false)
        ]
    );
    let revert =
        json!({"id": 5, "method": "thread/revert", "params": {"threadId": "conversation", "beforeTurnId": "turn-2"}});
    assert_eq!(played(&given).await[0][6], revert);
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

/// A request that is not of a turn, such as Codex asking for its sign-in to be refreshed, is dealt with as it comes,
/// even before Codex has named the turn: Lithium does not answer it, so it is refused at once, and Codex does not
/// wait on Lithium while Lithium waits on Codex.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_of_no_turn_made_before_the_turn_is_named_is_refused_at_once() {
    let refresh = json!({"id": 9, "method": "account/chatgptAuthTokens/refresh", "params": {"reason": "unauthorized"}});
    let refused = json!({"id": 9, "error": {"code": -32601, "message": "Lithium does not answer this request."}});
    let exchanges = vec![
        exchange(json!({"id": 3, "method": "turn/start"}), [refresh]),
        exchange(refused.clone(), [turn_started(3, "turn")].into_iter().chain(reply("turn", "Done."))),
    ];

    let (thread, given) =
        tokio::time::timeout(Duration::from_secs(10), answering(exchanges, &["Go"], None)).await.unwrap();

    assert_eq!(conversation(&thread), [(UserMessage, "Go", false), (AssistantText, "Done.", false)]);
    assert_eq!(given, [turn_start(3, "conversation", "Go"), refused]);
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
/// which the user's `answer` sends, or which Lithium sends by itself when it does not put the request to the user.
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

/// The request the user was asked: its line and its detail.
fn request_shown(thread: &Thread) -> (&str, &str) {
    let request = thread.items.iter().find(|item| item.kind == PermissionRequest).expect("a request was put");
    let detail = match &request.attachments[..] {
        [Attachment::Inline { text, .. }] => text.as_str(),
        _ => "",
    };
    (request.text.as_str(), detail)
}

/// A request to reach a host over the network shows the host and the protocol, whatever call it is of.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_to_reach_a_host_shows_the_host_and_the_protocol() {
    let request = asks_command(json!({
        "networkApprovalContext": {"host": "crates.io", "protocol": "https"}, "reason": "Fetching needs the network."
    }));
    let before = vec![told("item/started", "turn", command("inProgress"))];

    let (thread, given) = put(before, request, Some(Answer::Allow), decided(0, "accept")).await;

    let detail = "network: crates.io over https\nreason: Fetching needs the network.";
    assert_eq!(request_shown(&thread), ("Run rm draft.txt", detail));
    assert_eq!(given, [decided(0, "accept")]);
}

/// Every line of what a request would run is shown: its title is the first line with something on it, and its detail
/// holds the whole command and where it runs.
#[tokio::test(flavor = "multi_thread")]
async fn every_line_of_what_a_request_would_run_is_shown() {
    let request = asks_command(json!({"command": "\necho first\necho second", "cwd": "/work"}));

    let (thread, _) = put(Vec::new(), request, Some(Answer::Deny), decided(0, "decline")).await;

    let detail = "command: \necho first\necho second\ncwd: /work";
    assert_eq!(request_shown(&thread), ("Run echo first", detail));
}

/// A request Lithium cannot read, such as one nested deeper than it reads, is refused in JSON-RPC's own terms, and
/// the turn goes on.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_lithium_cannot_read_is_refused_and_the_turn_goes_on() {
    let deep = format!("{}{}", "[".repeat(150), "]".repeat(150));
    let request = format!(
        r#"{{"id":0,"method":"item/permissions/requestApproval","params":{{"threadId":"conversation","turnId":"turn","itemId":"call","startedAtMs":0,"cwd":"/work","permissions":{{"fileSystem":{{"read":{deep}}}}}}}}}"#
    );
    let refused = json!({"id": 0, "error": {"code": -32602, "message": "Lithium cannot read this request."}});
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
    let (thread, given) = answering_recorded(&SocketPath::new(), recording, Answer::Allow).await;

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
    assert_eq!(
        given,
        [launch(None, [recorded_turn_start(3, conversation, &prompt, "gpt-6-sol"), decided(0, "accept")])]
    );
}

/// A recorded request to edit a file shows the change it would make, and allowed, the edit is made.
#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_edit_the_user_allows_shows_the_change_and_is_made() {
    let recording = Recording::read("t3code/tool_call_restricted_granular/codex_transcript.ndjson");
    let (thread, given) = answering_recorded(&SocketPath::new(), recording, Answer::Allow).await;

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
    let recording = Recording::read("lithium/allowed_refused_resumed.ndjson");
    let prompts = recording.prompts();
    let [first, second] = <[_; 2]>::try_from(recording.processes).ok().unwrap();
    let (path, given) = (SocketPath::new(), Arc::new(Mutex::new(Vec::new())));

    let running = Run::start(&path, agents(scripted(vec![first], given.clone())));
    let before = running.block_on(async {
        let (mut client, mut thread) = Client::with_thread(&path.0, "codex", &temp_folder()).await;
        client
            .send(ClientMessage::Send {
                steer: None,
                thread: thread.id,
                text: prompts[0].clone(),
                send_id: SendId::new().unwrap(),
                selection: supervised(),
                attachments: Vec::new(),
            })
            .await;
        client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.kind == PermissionRequest)).await;
        let asked = thread.items.iter().find(|item| item.kind == PermissionRequest).unwrap().id;
        client.send(ClientMessage::Answer { thread: thread.id, item: asked, answer: Answer::Allow }).await;
        client.settle(&mut thread).await;
        client.exchange_on(&mut thread, &prompts[1], supervised()).await;
        thread
    });
    running.stop();
    let running = Run::start(&path, agents(scripted(vec![second], given.clone())));
    let after = running.block_on(async {
        let mut client = Client::join(&path.0).await;
        let mut thread = client.open(before.id).await;
        assert_eq!((&thread.settings, &thread.limits), (&before.settings, &Limits::NotYetKnown), "after the restart");
        client.exchange_on(&mut thread, &prompts[2], supervised()).await;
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
    let settings = Settings {
        model: Setting::new("gpt-6.2-sol"),
        mode: Setting::new("untrusted, read-only"),
        runtime_mode: None,
        plan: false,
    };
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
        "command: /usr/bin/bash -lc \"printf 'hi\\\\n' > note.txt\"\ncwd: /tmp/codex-replay/work\nreason: \
         May I create note.txt in the current folder? The sandbox is read-only."
    );
    let conversation = "00000000-0000-7000-8000-000000000001";
    assert_eq!(
        *given.lock().unwrap(),
        [
            launch(
                None,
                [
                    recorded_turn_start(3, conversation, &prompts[0], "gpt-6.2-sol"),
                    decided(0, "accept"),
                    recorded_turn_start(4, conversation, &prompts[1], "gpt-6.2-sol")
                ]
            ),
            launch(Some(conversation), [recorded_turn_start(3, conversation, &prompts[2], "gpt-6.2-sol")]),
        ]
    );
}

/// Asked by a real Codex with nobody signed in to it, which answers so, the daemon starts no conversation and sends
/// no message, and the turn fails telling the user to sign in.
#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_codex_with_nobody_signed_in_is_sent_no_message() {
    let recording = Recording::read("lithium/no_sign_in.ndjson");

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
/// signed in, before Lithium asked who is; the replay has Codex answer that question as for an API key.
#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_turn_openai_refuses_for_want_of_a_sign_in_fails_with_what_codex_said() {
    let (thread, _) = Recording::read("lithium/unauthorized.ndjson").replay().await;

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
            [json!({"id": 0, "result": {"userAgent": "lithium/0.999.0 (stand-in)"}})],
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
    let versions = "Lithium follows codex-cli 0.173.0, and this is Codex 0.999.0.";
    let garbled = format!("Codex said whether anyone is signed in to it in a way Lithium cannot follow. {versions}");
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

/// Replays a recording of one turn in which Codex asked once, answering as `answer`, through a daemon serving at
/// `path`.
async fn answering_recorded(path: &SocketPath, recording: Recording, answer: Answer) -> (Thread, Vec<Vec<Value>>) {
    let prompt = recording.prompts().remove(0);
    let given = Arc::new(Mutex::new(Vec::new()));
    start_daemon(path, scripted(recording.processes, given.clone()));
    let (mut client, mut thread) = Client::with_thread(&path.0, "codex", &temp_folder()).await;

    client
        .send(ClientMessage::Send {
            steer: None,
            thread: thread.id,
            text: prompt,
            send_id: SendId::new().unwrap(),
            selection: supervised(),
            attachments: Vec::new(),
        })
        .await;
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
/// having already stopped reading; `swallows` takes the message and exits without a word; `mute` never says who is
/// signed in to it, and `late` says only a second after it is asked; `garbles` writes a line that is no JSON-RPC before its
/// reply; `misshapes` writes the start of an item of the turn in a shape Codex does not write it in; `waits` stops
/// partway through the reply until it is interrupted; `unanswering` takes the message and never says it took it,
/// staying open; and `ignores` starts a process, writes its own id, which is its group's, and that
/// process's to the file named by the first argument with `.child` after it, and stops partway through the reply,
/// ignoring both the interrupt and the request to end, as its process does.
/// It is POSIX sh, for macOS as for Linux.
const STAND_IN: &str = r#"
LAUNCHES=$1 FIRST=$2
case "$FIRST" in dies) ;; *) exec 2> /dev/null ;; esac
echo launch >> "$LAUNCHES"
launch=$(($(wc -l < "$LAUNCHES")))
first() { [ "$launch" = 1 ] && [ "$FIRST" = "$1" ]; }
this() { first "$1" && [ "$turns" = 1 ]; }
tell() { printf '{"method":"%s","params":{"threadId":"conversation-1","turnId":"%s",%s}}\n' "$1" "$turn" "$2"; }
turns=0
while read -r line; do
    printf '%s\n' "$line" >> "$LAUNCHES.$launch"
    id=${line#*\"id\":}
    id=${id%%[,\}]*}
    case "$line" in
    *'"method":"initialize"'*)
        printf '{"id":%s,"result":{"userAgent":"lithium/0.999.0 (stand-in)","codexHome":"/codex"}}\n' "$id" ;;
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
    sent.lines().map(|line| unguided(serde_json::from_str(line).unwrap())).collect()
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

/// Lithium never sends a message to Codex twice. An app-server that takes a message and stops before saying it
/// took it fails the turn, and the message is not sent again. Codex cannot resume a conversation that has no turn, so
/// the next message starts another.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_an_app_server_took_before_stopping_unanswered_fails_its_turn_and_is_never_sent_again() {
    let (thread, _path, launches) = through_processes("swallows", &["First", "Second"]).await;

    assert_eq!(
        conversation(&thread),
        [
            (UserMessage, "First", false),
            (Failure, "Codex stopped before the turn finished.", false),
            (UserMessage, "Second", false),
            (AssistantText, "Partial reply", false),
        ]
    );
    assert_eq!(sent_to(&launches, 1), launch(None, [turn_start(3, "conversation-1", "First")]));
    assert_eq!(sent_to(&launches, 2), launch(None, [turn_start(3, "conversation-1", "Second")]));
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
            .send(ClientMessage::Send {
                steer: None,
                thread: thread.id,
                text: "First".to_owned(),
                send_id: SendId::new().unwrap(),
                selection: supervised(),
                attachments: Vec::new(),
            })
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

/// A message of a kind Lithium reads that is not of the shape it reads it in cannot be followed: what it would have
/// told may be what the turn waits on. The turn fails at once, naming the Codex that wrote it, and the next message
/// goes to a new app-server, which resumes the conversation.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_lithium_cannot_follow_fails_the_turn_naming_both_codexes_and_the_next_resumes() {
    let (thread, _path, launches) = through_processes("misshapes", &["First", "Second"]).await;

    assert_eq!(
        conversation(&thread)[1..],
        [
            (
                Failure,
                "Codex wrote what Lithium cannot follow, so this turn was stopped. Lithium follows codex-cli \
                 0.173.0, and this is Codex 0.999.0.",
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
        .send(ClientMessage::Send {
            steer: None,
            thread: thread.id,
            text: "First".to_owned(),
            send_id: SendId::new().unwrap(),
            selection: supervised(),
            attachments: Vec::new(),
        })
        .await;
    client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.text == "Partial")).await;
    client.send(ClientMessage::Interrupt { thread: thread.id, turn: ItemId(0) }).await;
    client.settle(&mut thread).await;
    client.exchange_on(&mut thread, "Second", supervised()).await;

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
        .send(ClientMessage::Send {
            steer: None,
            thread: thread.id,
            text: "First".to_owned(),
            send_id: SendId::new().unwrap(),
            selection: supervised(),
            attachments: Vec::new(),
        })
        .await;
    client.follow_until(&mut thread, |thread| !thread.waiting.is_empty()).await;
    until("Codex was sent the message", || sent_to(&launches, 1).len() == 5).await;
    let interrupted = std::time::Instant::now();
    client.send(ClientMessage::Interrupt { thread: thread.id, turn: ItemId(0) }).await;
    client.settle(&mut thread).await;
    let ended = interrupted.elapsed();
    client.exchange_on(&mut thread, "Second", supervised()).await;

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
        .send(ClientMessage::Send {
            steer: None,
            thread: thread.id,
            text: "First".to_owned(),
            send_id: SendId::new().unwrap(),
            selection: supervised(),
            attachments: Vec::new(),
        })
        .await;
    client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.text == "Partial")).await;
    let started = started_by(&launches);

    client.send(ClientMessage::Interrupt { thread: thread.id, turn: ItemId(0) }).await;
    client.settle(&mut thread).await;
    let ended = emptied(started.group).await;
    client.exchange_on(&mut thread, "Second", supervised()).await;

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
            .send(ClientMessage::Send {
                steer: None,
                thread: thread.id,
                text: "First".to_owned(),
                send_id: SendId::new().unwrap(),
                selection: supervised(),
                attachments: Vec::new(),
            })
            .await;
        client.follow_until(&mut thread, |thread| thread.items.iter().any(|item| item.text == "Partial")).await;
    });
    let started = started_by(&launches);

    running.stop_after(codex.stop());

    let checking = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
    assert!(checking.block_on(emptied(started.group)), "the app-server's group was left with a process in it");
}

/// Replays the recording at `path`, under the fixtures, as [`answering_recorded`] does where it asks once, allowing
/// it, and else as [`Recording::replay`] does, through a daemon serving at `at`.
async fn replayed_at(at: &SocketPath, path: &str) -> Thread {
    let recording = Recording::read(path);
    let asks = recording.processes.iter().flatten().any(|exchange| exchange.sent.get("method").is_none());
    if asks {
        return answering_recorded(at, recording, Answer::Allow).await.0;
    }
    let prompts = recording.prompts();
    recording.replay_at(at, &prompts.iter().map(String::as_str).collect::<Vec<_>>()).await.0
}

/// The `count` tasks of the thread `thread`, once there are that many and each has ended and been delivered, each
/// with its child as it shows then.
async fn subagents(path: &SocketPath, thread: ThreadId, count: usize) -> Vec<(Task, Thread)> {
    let mut client = Client::join(&path.0).await;
    let mut parent = client.open(thread).await;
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
fn ending(task: &Task) -> (TaskStatus, &str) {
    let ended = task.ended.as_ref().expect("the task ended");
    let Attachment::Inline { text, .. } = &ended.result else { panic!("{:?} kept its result in a file", task.title) };
    (ended.status, text)
}

/// Codex's subagents are no calls in its conversation: each runs as a child of the thread, holding what it was asked
/// and what it did there, and comes to its answer as the result of the thread's task.
#[tokio::test(flavor = "multi_thread")]
async fn a_subagent_of_codexs_runs_as_a_child_whose_answer_ends_its_task() {
    let path = SocketPath::new();
    let thread = replayed_at(&path, "t3code/subagent/codex_transcript.ndjson").await;

    let kinds: Vec<_> = conversation(&thread).into_iter().map(|(kind, ..)| kind).collect();
    assert!(!kinds.contains(&ToolCall), "a subagent showed as a call: {thread:#?}");
    let subagents = subagents(&path, thread.id, 2).await;
    for ((task, child), file) in subagents.iter().zip(["package.json", "tsconfig.json"]) {
        let shown = conversation(child);
        assert!(shown[0].0 == UserMessage && shown[0].1.starts_with(&format!("Read {file} ")), "{shown:?}");
        assert!(task.title.starts_with(&format!("Read {file} ")), "{task:?}");
        let read = |text: &str| text.starts_with("Run sed ") && text.ends_with(file);
        assert!(shown.iter().any(|(kind, text, _)| *kind == ToolCall && read(text)), "{shown:?}");
        // The recording's anonymized paths differ between what Codex streamed and its whole answer, which is the
        // result.
        let (kind, answer, _) = shown.last().unwrap();
        let (status, result) = ending(task);
        assert_eq!(
            (*kind, status, result.lines().next()),
            (AssistantText, TaskStatus::Completed, answer.lines().next())
        );
        assert!(task.native.is_some() && child.delegated_from.as_ref().is_some_and(|from| from.native));
    }
}

/// A subagent Codex sends more to runs again as a new task of the thread on the same child, which shows what it was
/// sent, and comes to its new answer.
#[tokio::test(flavor = "multi_thread")]
async fn a_subagent_codex_sends_more_runs_again_as_a_new_task_on_its_child() {
    let path = SocketPath::new();
    let thread = replayed_at(&path, "t3code/subagent_continue/codex_transcript.ndjson").await;

    let subagents = subagents(&path, thread.id, 2).await;
    let [(first, child), (again, _)] = &subagents[..] else { panic!("{subagents:#?}") };
    assert_eq!(first.child, again.child);
    assert_eq!(ending(first), (TaskStatus::Completed, "initial subagent response"));
    assert_eq!(ending(again), (TaskStatus::Completed, "continued subagent response"));
    assert_eq!(
        conversation(child),
        [
            (UserMessage, "Reply exactly: initial subagent response", false),
            (AssistantText, "initial subagent response", false),
            (UserMessage, "Reply exactly: continued subagent response", false),
            (AssistantText, "continued subagent response", false),
        ]
    );
}

/// A subagent a subagent starts is a task of the child of the one that started it, as T3 Code shows it.
#[tokio::test(flavor = "multi_thread")]
async fn a_subagents_own_subagent_is_a_task_of_its_child() {
    let path = SocketPath::new();
    let mut thread = replayed_at(&path, "t3code/subagent_v2_nested/codex_transcript.ndjson").await;

    let mut titles = Vec::new();
    for _ in 0..3 {
        let subagents = subagents(&path, thread.id, 1).await;
        let [(task, child)] = &subagents[..] else { panic!("{subagents:#?}") };
        assert_eq!(ending(task), (TaskStatus::Completed, "Hello."));
        assert_eq!(child.delegated_from.as_ref().map(|from| from.thread), Some(thread.id));
        titles.push(task.title.clone());
        thread = child.clone();
    }
    assert!(thread.tasks.is_empty());
    let expected =
        ["/root/chain_level_1", "/root/chain_level_1/chain_level_2", "/root/chain_level_1/chain_level_2/say_hello"];
    assert_eq!(titles, expected);
}

/// What a subagent's subagent asks is asked in the thread's turn, as T3 Code asks it in the top-level parent's, and
/// the answer goes to Codex; the subagent that asked runs the command in its own child.
#[tokio::test(flavor = "multi_thread")]
async fn what_a_subagents_subagent_asks_is_asked_in_the_threads_turn() {
    let path = SocketPath::new();
    let thread = replayed_at(&path, "t3code/subagent_v2_nested_approval/codex_transcript.ndjson").await;

    let command = "Run printf 'nested approval fixture' > nested-approval.txt";
    let asked: Vec<_> = conversation(&thread).into_iter().filter(|(kind, ..)| *kind == PermissionRequest).collect();
    assert_eq!(asked, [(PermissionRequest, command, false)]);
    let relays = subagents(&path, thread.id, 1).await;
    let [(_, relay)] = &relays[..] else { panic!("{relays:#?}") };
    let nested = subagents(&path, relay.id, 1).await;
    let [(task, writer)] = &nested[..] else { panic!("{nested:#?}") };
    assert_eq!(ending(task), (TaskStatus::Completed, "Written."));
    assert_eq!(conversation(writer)[1], (ToolCall, command, false));
    assert!(!conversation(writer).iter().any(|(kind, ..)| *kind == PermissionRequest));
}

/// A subagent of the thread's own that finishes once the thread's turn has ended, which Codex leaves unread, wakes the
/// thread's agent with its answer, as T3 Code wakes it.
#[tokio::test(flavor = "multi_thread")]
async fn a_subagent_that_finishes_after_its_parents_turn_wakes_the_parent_with_its_answer() {
    let mut recording = Recording::read("t3code/subagent_continue/codex_transcript.ndjson");
    let prompt = recording.prompts().remove(0);
    // The turn waits on the subagent no more, and the subagent answers after the turn ends.
    let first = recording.processes[0].iter_mut().find(|exchange| exchange.sent["method"] == "turn/start").unwrap();
    let thread_own = first.sent["params"]["threadId"].clone();
    let read = |line: &String| serde_json::from_str::<Value>(line).unwrap();
    let unwaited = first.written.drain(..).filter(|line| read(line)["params"]["item"]["tool"] != "wait");
    let (late, kept): (Vec<String>, Vec<String>) = unwaited.partition(|line| {
        let line = read(line);
        let of = &line["params"]["threadId"];
        of.is_string() && *of != thread_own && line["method"] != "turn/started"
    });
    first.written = kept.into_iter().chain(late).collect();
    let path = SocketPath::new();
    let given = Arc::new(Mutex::new(Vec::new()));
    start_daemon(&path, scripted(recording.processes, given.clone()));

    tokio::time::timeout(Duration::from_secs(20), converse(&path.0, &[&prompt])).await.unwrap();
    let wake = async {
        loop {
            let started = given.lock().unwrap()[0].iter().filter(|line| line["method"] == "turn/start").nth(1).cloned();
            match started {
                Some(wake) => return wake,
                None => tokio::time::sleep(Duration::from_millis(20)).await,
            }
        }
    };
    let wake = tokio::time::timeout(Duration::from_secs(20), wake).await.expect("the thread's agent was not woken");
    let text = wake["params"]["input"][0]["text"].as_str().unwrap();
    assert!(text.lines().any(|line| line == "initial subagent response"), "{text}");
}
