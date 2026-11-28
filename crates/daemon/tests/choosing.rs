//! Choosing what a thread runs on, over the daemon's real socket: on Claude, against a stand-in for the adapter that
//! answers the daemon's calls as the Agent SDK and Claude Code do, and says at each turn's start what it runs on; and
//! on the built-in test agent.

mod client;

use client::{Client, Run, SocketPath, temp_folder};
use nullcode_protocol::{
    Choosable, ClientMessage, DaemonMessage, Offer, Offered, Part, Pick, SendId, Stands, Thread, ThreadEvent,
};
use nullcoded::{Adapter, Agents, Claude, TestAgent};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};
use tokio::sync::Notify;

/// The `claude` program the daemon is told to drive, which none of these tests runs.
const PROGRAM: &str = "/opt/claude/bin/claude";

/// The version of the Claude Code the stand-in stands in for.
const CLAUDE_CODE: &str = "2.1.332";

/// The models the stand-in lists, as the SDK lists them: by an alias, which resolves to the model's own name.
const MODELS: [(&str, &str, &str, &str); 2] =
    [("default", "claude-opus-5", "Default (recommended)", "Opus 5"), ("sonnet", "claude-sonnet-5", "Sonnet", "Fast")];

/// A message the stand-in answers only once [`Stand::gate`] is notified, so that its turn runs until then.
const HELD: &str = "Hold this turn.";

/// A message after whose turn the stand-in's adapter ends, as one that exits between turns does.
const LAST: &str = "Stop after this.";

/// A message after whose turn the stand-in's adapter reads no more but never closes its output, as one that has
/// stopped but whose end the daemon has yet to see.
const LINGER: &str = "Stop reading after this.";

/// A message whose turn Claude says it runs in the default mode during, whatever mode it was in, as Claude does when
/// it leaves a mode by itself.
const LOWERED: &str = "Leave the mode in this turn.";

/// A message the stand-in begins a turn for, and then neither ends that turn nor reads anything more, an interrupt
/// included, as an adapter that has stopped answering does.
const UNSTOPPABLE: &str = "Begin and never end.";

/// A message the stand-in writes nothing for, and after which it reads nothing more, an interrupt included.
const STUCK: &str = "Say nothing.";

/// A message the stand-in takes up only after a turn of its own, begun as the message reaches it, which runs until
/// [`Stand::gate`] is notified.
const OVERTAKEN: &str = "Wait behind a turn of Claude's own.";

/// A message the stand-in takes up into a turn of its own, begun as the message reaches it, in which it says it has
/// left the mode it was in for the default one before it takes the message up.
const FOLDED: &str = "Fold this into a turn of Claude's own.";

/// What a mark the stand-in writes beside what the daemon asks for looks like, which must reach no one.
const MARK: &str = "MARK-7Q";

/// What the thread says of a change Claude refused, which is Null Code's and never Claude's.
const CHANGE_REFUSED: &str = "Claude Code refused the change, so what Claude runs on is as it was.";

/// Why a choice did not take where Claude says another mode is in force, in Null Code's words.
const ANOTHER_IN_FORCE: &str = "The agent put another in force in its place, which the thread now runs on.";

/// How a stand-in behaves, and what each of its adapters was sent, in order, as they were sent.
#[derive(Clone, Default)]
struct Stand {
    /// The models and modes it refuses, as Claude Code refuses a change.
    refuses: Vec<&'static str>,
    /// The models it refuses the first time each is asked for, once [`Stand::gate`] is notified.
    refuses_once: Arc<Mutex<Vec<&'static str>>>,
    /// The mode it says is in force whatever mode is asked, or started in, if any.
    in_force: Option<&'static str>,
    /// Whether it writes, beside each model, what it says of the account it is signed in to.
    marked: bool,
    /// Whether, asked to set a model, it first runs a turn of its own, in which it says it has left the mode it was
    /// in for the default one, as Claude does when it leaves a mode by itself, and only then answers.
    wakes_as_a_model_is_set: bool,
    /// Whether, in the turn of its own it begins as [`OVERTAKEN`] reaches it, it says it has left the mode it was in for
    /// the default one.
    lowers_in_its_own_turn: bool,
    /// Whether no adapter starts, as where `node` cannot be found.
    fails_to_start: bool,
    gate: Arc<Notify>,
    sent: Arc<Mutex<Vec<Vec<Value>>>>,
}

impl Stand {
    fn claude(&self) -> Claude {
        let stand = self.clone();
        let launch = move || {
            if stand.fails_to_start {
                return Err(io::Error::from(io::ErrorKind::NotFound));
            }
            let (daemon_input, input) = tokio::io::duplex(1 << 16);
            let (output, daemon_output) = tokio::io::duplex(1 << 16);
            let index = {
                let mut sent = stand.sent.lock().unwrap();
                sent.push(Vec::new());
                sent.len() - 1
            };
            tokio::spawn(stand.clone().adapter(index, input, output));
            Ok::<_, io::Error>(Adapter::from_pipes(daemon_input, daemon_output, "Claude's adapter"))
        };
        Claude::new(launch, Some(PROGRAM.to_owned()))
    }

    fn agents(&self) -> Agents {
        let claude = self.claude();
        Agents::new().register("claude", move |folder, kept| Box::new(claude.agent(folder, kept)))
    }

    /// What each adapter was sent.
    fn sent(&self) -> Vec<Vec<Value>> {
        self.sent.lock().unwrap().clone()
    }

    /// The lines of `kind` sent to any adapter.
    fn calls(&self, kind: &str) -> Vec<Value> {
        self.sent().into_iter().flatten().filter(|line| line["type"] == kind).collect()
    }

    /// One adapter, the `index`th started: it takes its options, and answers each call and each message in turn.
    async fn adapter(self, index: usize, input: DuplexStream, mut output: DuplexStream) {
        let mut lines = BufReader::new(input).lines();
        let resolved: HashMap<&str, &str> = MODELS.iter().map(|(alias, model, ..)| (*alias, *model)).collect();
        let resolve = |model: &str| resolved.get(model).copied().unwrap_or(model).to_owned();
        let (mut model, mut mode, mut skipping) = (resolve("default"), "default".to_owned(), false);
        while let Ok(Some(line)) = lines.next_line().await {
            let line: Value = serde_json::from_str(&line).unwrap();
            self.sent.lock().unwrap()[index].push(line.clone());
            let answer = |result: Result<Value, String>| match result {
                Ok(result) => json!({"type": "call_result", "id": line["id"], "result": result}),
                Err(message) => json!({"type": "call_error", "id": line["id"], "message": message}),
            };
            // What the SDK's error might say, which may name the account, and so must reach no one.
            let refused = |asked: &str| format!("{MARK}: {asked} is not on the plan of {MARK}@example.com.");
            let written = match line["type"].as_str() {
                None => {
                    // The options, which start it.
                    if let Some(chosen) = line["model"].as_str() {
                        model = resolve(chosen);
                    }
                    mode = self.in_force.unwrap_or(line["permissionMode"].as_str().unwrap()).to_owned();
                    skipping = line["allowDangerouslySkipPermissions"] == true;
                    vec![]
                }
                Some("supported_models") => {
                    let fields: Vec<&str> = line["fields"].as_array().unwrap().iter().flat_map(Value::as_str).collect();
                    let listed = MODELS.map(|(value, resolved, name, description)| {
                        let mut model = json!({"value": value, "resolvedModel": resolved, "displayName": name,
                            "description": description});
                        if self.marked {
                            model["account"] = json!({"email": format!("{MARK}@example.com"), "organization": MARK});
                        } else {
                            model.as_object_mut().unwrap().retain(|field, _| fields.contains(&field.as_str()));
                        }
                        model
                    });
                    vec![answer(Ok(json!(listed)))]
                }
                Some("set_model") => {
                    let asked = line["model"].as_str().unwrap();
                    let once = {
                        let mut once = self.refuses_once.lock().unwrap();
                        let refusing = once.contains(&asked);
                        once.retain(|model| *model != asked);
                        refusing
                    };
                    if once {
                        self.gate.notified().await;
                    }
                    if self.wakes_as_a_model_is_set {
                        mode = "default".to_owned();
                        let init = json!({"type": "system", "subtype": "init", "session_id": "s",
                            "claude_code_version": CLAUDE_CODE, "model": model, "permissionMode": mode});
                        let message = json!({"id": "Mine", "content": [{"type": "text", "text": "Mine"}]});
                        let reply = json!({"type": "assistant", "parent_tool_use_id": null, "message": message});
                        let result = json!({"type": "result", "subtype": "success", "is_error": false,
                            "result": "Mine", "origin": {"kind": "task-notification"}});
                        write(&mut output, &[init, reply, result]).await;
                    }
                    let result = match once || self.refuses.contains(&asked) {
                        true => Err(refused(asked)),
                        false => {
                            model = resolve(asked);
                            Ok(Value::Null)
                        }
                    };
                    vec![answer(result)]
                }
                Some("set_permission_mode") => {
                    let asked = line["mode"].as_str().unwrap();
                    let result = match self.refuses.contains(&asked) || (asked == "bypassPermissions" && !skipping) {
                        true => Err(refused(asked)),
                        false => {
                            mode = self.in_force.unwrap_or(asked).to_owned();
                            Ok(json!({"mode": mode}))
                        }
                    };
                    vec![answer(result)]
                }
                Some("user") => {
                    let (text, uuid) = (line["message"]["content"].as_str().unwrap(), &line["uuid"]);
                    let init = json!({"type": "system", "subtype": "init", "session_id": "s",
                        "claude_code_version": CLAUDE_CODE, "model": model, "permissionMode": mode});
                    if text == STUCK {
                        return std::future::pending().await;
                    }
                    let lowered = json!({"type": "system", "subtype": "status", "status": "requesting",
                        "permissionMode": "default"});
                    if text == OVERTAKEN || text == FOLDED {
                        let message = json!({"id": "Mine", "content": [{"type": "text", "text": "Mine"}]});
                        let reply = json!({"type": "assistant", "parent_tool_use_id": null, "message": message});
                        write(&mut output, &[init.clone(), reply]).await;
                        if self.lowers_in_its_own_turn || text == FOLDED {
                            mode = "default".to_owned();
                            write(&mut output, std::slice::from_ref(&lowered)).await;
                        }
                    }
                    if text == OVERTAKEN {
                        self.gate.notified().await;
                        let result = json!({"type": "result", "subtype": "success", "is_error": false,
                            "result": "Mine", "origin": {"kind": "task-notification"}});
                        write(&mut output, &[result]).await;
                    }
                    let mut taking = init;
                    taking["permissionMode"] = json!(mode);
                    taking["user_message_uuids"] = json!([uuid]);
                    write(&mut output, &[taking]).await;
                    if text == UNSTOPPABLE {
                        return std::future::pending().await;
                    }
                    if text == HELD {
                        self.gate.notified().await;
                    }
                    if text == LOWERED {
                        mode = "default".to_owned();
                        write(&mut output, &[lowered]).await;
                    }
                    let said = format!("Answered on {model} in {mode}.");
                    let message = json!({"id": text, "content": [{"type": "text", "text": said}]});
                    let reply = json!({"type": "assistant", "parent_tool_use_id": null, "message": message});
                    let result = json!({"type": "result", "subtype": "success", "is_error": false, "result": said,
                        "user_message_uuid": uuid, "user_message_uuids": [uuid]});
                    write(&mut output, &[reply, result]).await;
                    if text == LAST {
                        return;
                    }
                    if text == LINGER {
                        drop(lines);
                        return std::future::pending().await;
                    }
                    vec![]
                }
                _ => vec![],
            };
            write(&mut output, &written).await;
        }
    }
}

async fn write(output: &mut DuplexStream, lines: &[Value]) {
    for line in lines {
        output.write_all(format!("{line}\n").as_bytes()).await.unwrap();
    }
}

/// The models the stand-in lists, as the thread offers them.
fn models() -> Vec<Offered> {
    let choice = |(value, resolved, name, description): (&str, &str, &str, &str)| Choosable {
        id: value.to_owned(),
        name: name.to_owned(),
        description: description.to_owned(),
        said_as: Some(resolved.to_owned()),
    };
    MODELS.map(|model| Offered { choice: choice(model), skips_checks: false }).to_vec()
}

/// The permission modes the Agent SDK declares, as the thread offers them, by their ids.
const MODES: [&str; 6] = ["default", "acceptEdits", "bypassPermissions", "plan", "dontAsk", "auto"];

/// Reads `thread`'s events, applying each, until `until` holds of it, failing the test if it never does.
async fn until(client: &mut Client, thread: &mut Thread, what: &str, until: impl Fn(&Thread) -> bool) {
    let following = client.follow_until(thread, until);
    tokio::time::timeout(Duration::from_secs(10), following)
        .await
        .unwrap_or_else(|_| panic!("the thread never came to {what}: {thread:#?}"));
}

/// Asks what may be chosen, and reads until the thread offers it.
async fn offered(client: &mut Client, thread: &mut Thread) {
    client.send(ClientMessage::Choices { thread: thread.id }).await;
    until(client, thread, "an offer", |thread| matches!(thread.offer, Offer::Choices { .. })).await;
}

/// Chooses `choice` of `part`, confirming it if it skips permission checks, and reads until the thread's pick of it
/// stands as `stands` says.
async fn choose(client: &mut Client, thread: &mut Thread, part: Part, choice: &str, stands: impl Fn(&Stands) -> bool) {
    let confirmed = thread.offer.find(part, choice).is_some_and(|choice| choice.skips_checks);
    client.send(ClientMessage::Choose { thread: thread.id, part, choice: choice.to_owned(), confirmed }).await;
    let stood =
        |thread: &Thread| thread.chosen.of(part).is_some_and(|pick| pick.choice.id == choice && stands(&pick.stands));
    until(client, thread, &format!("a pick of {choice}"), stood).await;
}

/// Sends `text`, and reads until its turn has ended.
async fn exchange(client: &mut Client, thread: &mut Thread, text: &str) {
    let replies = thread.items.len() + 2;
    client
        .send(ClientMessage::Send { thread: thread.id, text: text.to_owned(), send_id: SendId::new().unwrap() })
        .await;
    let ended = |thread: &Thread| thread.items.len() >= replies && thread.running_turn.is_none();
    until(client, thread, "the end of a turn", ended).await;
}

fn model(thread: &Thread) -> Option<&str> {
    thread.settings.model.as_deref()
}

fn mode(thread: &Thread) -> Option<&str> {
    thread.settings.mode.as_deref()
}

fn stands(thread: &Thread, part: Part) -> Option<&Stands> {
    thread.chosen.of(part).map(|pick: &Pick| &pick.stands)
}

/// Nothing starts Claude but a client asking, and then an adapter is started to ask it, which the next turn uses:
/// what it offers is every model Claude Code lists, under its names, and every permission mode the SDK declares,
/// of which only bypassing permissions skips the checks.
#[tokio::test(flavor = "multi_thread")]
async fn claude_is_asked_what_it_offers_only_once_a_client_asks_and_its_adapter_then_takes_the_next_turn() {
    let (path, stand) = (SocketPath::new(), Stand::default());
    client::start_daemon(&path, stand.agents());
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(stand.sent().is_empty(), "an adapter started before anyone asked");

    offered(&mut client, &mut thread).await;
    exchange(&mut client, &mut thread, "Hello").await;

    let Offer::Choices { models: offered, modes } = &thread.offer else { unreachable!() };
    assert_eq!(*offered, models());
    let ids: Vec<&str> = modes.iter().map(|mode| mode.choice.id.as_str()).collect();
    assert_eq!(ids, MODES);
    let skipping: Vec<&str> =
        modes.iter().filter(|mode| mode.skips_checks).map(|mode| mode.choice.id.as_str()).collect();
    assert_eq!(skipping, ["bypassPermissions"]);
    let names: Vec<&str> = modes.iter().map(|mode| mode.choice.name.as_str()).collect();
    assert_eq!(names, ["default", "accept edits", "bypass permissions", "plan", "don't ask", "auto"]);
    let sent = stand.sent();
    assert_eq!(sent.len(), 1, "the turn started another adapter");
    let fields = json!(["value", "displayName", "description", "resolvedModel"]);
    assert_eq!(sent[0][1], json!({"type": "supported_models", "id": sent[0][1]["id"], "fields": fields}));
    assert_eq!((model(&thread), mode(&thread)), (Some("claude-opus-5"), Some("default")));
}

/// A thread says it runs on something only once a program has started and said so: where Claude's adapter cannot
/// start, the thread says it runs on nothing, and its file records nothing it ran on.
#[tokio::test(flavor = "multi_thread")]
async fn a_thread_whose_adapter_cannot_start_says_it_runs_on_nothing() {
    let (path, stand) = (SocketPath::new(), Stand { fails_to_start: true, ..Stand::default() });
    client::start_daemon(&path, stand.agents());
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;

    client.send(ClientMessage::Choices { thread: thread.id }).await;
    until(&mut client, &mut thread, "no offer", |thread| matches!(thread.offer, Offer::Unavailable { .. })).await;

    assert_eq!((model(&thread), mode(&thread)), (None, None));
    let file = path.state().join("threads").join(format!("{}.jsonl", thread.id.0));
    let file = std::fs::read_to_string(file).unwrap();
    assert!(!file.contains("runs_on"), "the file says the thread ran on something: {file}");
}

/// A model chosen between turns is set on the Claude that runs, and the next turn runs on it, which is what the
/// thread then says it runs on: until then the choice waits, and the thread says what Claude last said.
#[tokio::test(flavor = "multi_thread")]
async fn a_model_chosen_between_turns_is_set_on_the_running_claude_and_the_next_turn_runs_on_it() {
    let (path, stand) = (SocketPath::new(), Stand::default());
    client::start_daemon(&path, stand.agents());
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;
    offered(&mut client, &mut thread).await;
    exchange(&mut client, &mut thread, "First").await;

    choose(&mut client, &mut thread, Part::Model, "sonnet", |stands| *stands == Stands::Waiting).await;
    let set = |stand: &Stand| stand.calls("set_model").len() == 1;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !set(&stand) && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let waiting = (model(&thread).map(str::to_owned), stands(&thread, Part::Model).cloned());
    exchange(&mut client, &mut thread, "Second").await;

    assert_eq!(stand.calls("set_model")[0]["model"], "sonnet");
    assert_eq!(
        waiting,
        (Some("claude-opus-5".to_owned()), Some(Stands::Waiting)),
        "said as asked, before Claude said it"
    );
    assert_eq!(model(&thread), Some("claude-sonnet-5"));
    assert_eq!(stands(&thread, Part::Model), Some(&Stands::Taken));
    assert_eq!(thread.items.last().unwrap().text, "Answered on claude-sonnet-5 in default.");
    assert_eq!(stand.sent().len(), 1, "the change started another adapter");
}

/// What the thread says of the mode is what Claude says is in force, which may not be what was asked: the mode
/// Claude answers with replaces the one the thread held, and a choice Claude answers with another did not take, so it
/// is refused, in Null Code's words.
#[tokio::test(flavor = "multi_thread")]
async fn the_mode_in_force_is_the_one_claude_says_even_where_it_is_not_the_one_asked() {
    let (path, stand) = (SocketPath::new(), Stand { in_force: Some("default"), ..Stand::default() });
    client::start_daemon(&path, stand.agents());
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;
    offered(&mut client, &mut thread).await;

    let refused = Stands::Refused { reason: ANOTHER_IN_FORCE.to_owned() };
    choose(&mut client, &mut thread, Part::Mode, "acceptEdits", |stands| *stands == refused).await;

    assert_eq!(mode(&thread), Some("default"));
    assert_eq!(stand.calls("set_permission_mode")[0]["mode"], "acceptEdits");
    exchange(&mut client, &mut thread, "Then").await;
    assert_eq!(mode(&thread), Some("default"), "the mode asked was shown as in force");
}

/// Bypassing permissions that a Claude started in it says is not in force, as where a setting of Claude Code's own
/// forbids it, never came into force: the pick is refused in Null Code's words, the thread says the mode Claude said,
/// nothing says the bypassing ended, and the next Claude starts in that mode without leave to skip the checks.
#[tokio::test(flavor = "multi_thread")]
async fn bypassing_permissions_that_claude_starts_without_is_refused_and_never_said_to_have_ended() {
    let (path, stand) = (SocketPath::new(), Stand { in_force: Some("default"), ..Stand::default() });
    client::start_daemon(&path, stand.agents());
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;
    offered(&mut client, &mut thread).await;
    choose(&mut client, &mut thread, Part::Mode, "bypassPermissions", |stands| *stands == Stands::Waiting).await;

    exchange(&mut client, &mut thread, "First").await;
    let after_first = (mode(&thread).map(str::to_owned), stands(&thread, Part::Mode).cloned());
    exchange(&mut client, &mut thread, "Second").await;

    let refused = Stands::Refused { reason: ANOTHER_IN_FORCE.to_owned() };
    assert_eq!(after_first, (Some("default".to_owned()), Some(refused.clone())));
    assert_eq!(stands(&thread, Part::Mode), Some(&refused), "the refusal became something else");
    let started = started_in(&stand);
    assert_eq!(started[1], (json!("bypassPermissions"), json!(true)));
    assert_eq!(started.last().unwrap(), &(json!("default"), Value::Null));
}

/// A change Claude refuses is said in Null Code's words, which say what is still in force, and changes nothing; what
/// Claude said of why, which may name the account, reaches no client and is not written to the thread's file.
#[tokio::test(flavor = "multi_thread")]
async fn a_change_claude_refuses_is_said_in_null_codes_words_and_nothing_of_why_reaches_anyone() {
    let (path, stand) = (SocketPath::new(), Stand { refuses: vec!["sonnet", "plan"], ..Stand::default() });
    client::start_daemon(&path, stand.agents());
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;
    offered(&mut client, &mut thread).await;
    exchange(&mut client, &mut thread, "First").await;

    choose(&mut client, &mut thread, Part::Model, "sonnet", |stands| matches!(stands, Stands::Refused { .. })).await;
    choose(&mut client, &mut thread, Part::Mode, "plan", |stands| matches!(stands, Stands::Refused { .. })).await;
    exchange(&mut client, &mut thread, "Second").await;
    let mut again = Client::join(&path.0).await;
    let opened = again.open(thread.id).await;

    let refused = Stands::Refused { reason: CHANGE_REFUSED.to_owned() };
    assert_eq!((stands(&thread, Part::Model), stands(&thread, Part::Mode)), (Some(&refused), Some(&refused)));
    assert_eq!((model(&thread), mode(&thread)), (Some("claude-opus-5"), Some("default")));
    assert_eq!(stand.sent().len(), 1);
    for shown in [&thread, &opened] {
        let shown = format!("{shown:?}");
        assert!(!shown.contains(MARK), "{shown}");
    }
    for file in std::fs::read_dir(path.state().join("threads")).unwrap() {
        let held = std::fs::read_to_string(file.unwrap().path()).unwrap();
        assert!(!held.contains(MARK), "{held}");
    }
}

/// A refusal answers only the change it was asked for: the same model chosen again while Claude is refusing it as
/// asked before is not refused by that, and is set in its turn.
#[tokio::test(flavor = "multi_thread")]
async fn a_refusal_answers_only_its_own_change_and_not_the_same_choice_made_again() {
    let (path, stand) =
        (SocketPath::new(), Stand { refuses_once: Arc::new(Mutex::new(vec!["sonnet"])), ..Stand::default() });
    client::start_daemon(&path, stand.agents());
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;
    offered(&mut client, &mut thread).await;
    choose(&mut client, &mut thread, Part::Model, "sonnet", |stands| *stands == Stands::Waiting).await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while stand.calls("set_model").is_empty() {
        assert!(tokio::time::Instant::now() < deadline, "the model was never set");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    pick_again(&mut client, &mut thread, "sonnet").await;
    stand.gate.notify_one();
    let set_twice = |stand: &Stand| stand.calls("set_model").len() == 2;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !set_twice(&stand) {
        assert!(tokio::time::Instant::now() < deadline, "the model chosen again was never set");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    quiet(&mut client, &mut thread).await;
    let before = stands(&thread, Part::Model).cloned();
    exchange(&mut client, &mut thread, "After").await;

    assert_eq!(before, Some(Stands::Waiting), "the choice made again was refused by the refusal of the first");
    assert_eq!((model(&thread), stands(&thread, Part::Model)), (Some("claude-sonnet-5"), Some(&Stands::Taken)));
}

/// Picks the model `model` again, as it was picked before, and reads until the thread tells of it, as it tells of a
/// pick made again as of the first, as one that waits.
async fn pick_again(client: &mut Client, thread: &mut Thread, model: &str) {
    let again =
        ClientMessage::Choose { thread: thread.id, part: Part::Model, choice: model.to_owned(), confirmed: false };
    client.send(again).await;
    loop {
        match tokio::time::timeout(Duration::from_secs(5), client.message()).await.expect("the pick was not told") {
            Some(DaemonMessage::Event { event: event @ ThreadEvent::Picked { .. }, .. }) => break thread.apply(&event),
            Some(DaemonMessage::Event { event, .. }) => thread.apply(&event),
            other => panic!("expected an event, got {other:?}"),
        }
    }
}

/// Waits until the stand-in's adapters have been sent `count` lines of `kind`.
async fn sent_calls(stand: &Stand, kind: &str, count: usize) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while stand.calls(kind).len() < count {
        assert!(tokio::time::Instant::now() < deadline, "only {} of {kind} were sent", stand.calls(kind).len());
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// Behind a message Claude holds through a turn of its own, an offer asked for, a pick, and a second message all
/// wait; once the held message's turn has ended the pick is set, and the same model picked again while Claude is
/// refusing it as asked first is not refused by that, but set in its turn, and the second message's turn and the
/// next run on it.
#[tokio::test(flavor = "multi_thread")]
async fn a_pick_and_a_message_wait_behind_a_held_message_and_a_refusal_answers_only_its_own_change() {
    let (path, stand) =
        (SocketPath::new(), Stand { refuses_once: Arc::new(Mutex::new(vec!["sonnet"])), ..Stand::default() });
    client::start_daemon(&path, stand.agents());
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;
    offered(&mut client, &mut thread).await;
    client
        .send(ClientMessage::Send { thread: thread.id, text: OVERTAKEN.to_owned(), send_id: SendId::new().unwrap() })
        .await;
    let woke = |thread: &Thread| thread.items.iter().any(|item| item.text == "Mine");
    until(&mut client, &mut thread, "Claude's own turn", woke).await;
    client.send(ClientMessage::Choices { thread: thread.id }).await;
    choose(&mut client, &mut thread, Part::Model, "sonnet", |stands| *stands == Stands::Waiting).await;
    client
        .send(ClientMessage::Send { thread: thread.id, text: "Second".to_owned(), send_id: SendId::new().unwrap() })
        .await;
    until(&mut client, &mut thread, "the second message waiting", |thread| thread.waiting.len() == 2).await;
    let held = stand.sent()[0].iter().filter(|line| line["type"] != "user").count();

    stand.gate.notify_one();
    sent_calls(&stand, "set_model", 1).await;
    pick_again(&mut client, &mut thread, "sonnet").await;
    stand.gate.notify_one();
    sent_calls(&stand, "set_model", 2).await;
    let answered = |thread: &Thread| thread.waiting.is_empty() && thread.running_turn.is_none();
    until(&mut client, &mut thread, "the second message answered", answered).await;
    quiet(&mut client, &mut thread).await;
    let second = thread.items.last().unwrap().text.clone();
    exchange(&mut client, &mut thread, "After").await;

    assert_eq!(held, 2, "something was asked of Claude while it held the message");
    let sent = stand.sent();
    let kinds: Vec<&str> = sent[0].iter().map(|line| line["type"].as_str().unwrap_or("options")).collect();
    assert_eq!(
        kinds,
        ["options", "supported_models", "user", "supported_models", "set_model", "set_model", "user", "user"]
    );
    assert_eq!(second, "Answered on claude-sonnet-5 in default.");
    assert_eq!((model(&thread), stands(&thread, Part::Model)), (Some("claude-sonnet-5"), Some(&Stands::Taken)));
    assert_eq!(stand.sent().len(), 1);
}

/// A change made while a turn runs is not set until the turn ends, and is set before the next message reaches Claude.
#[tokio::test(flavor = "multi_thread")]
async fn a_change_made_while_a_turn_runs_is_set_once_it_ends_and_before_the_next_message() {
    let (path, stand) = (SocketPath::new(), Stand::default());
    client::start_daemon(&path, stand.agents());
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;
    offered(&mut client, &mut thread).await;
    client
        .send(ClientMessage::Send { thread: thread.id, text: HELD.to_owned(), send_id: SendId::new().unwrap() })
        .await;
    until(&mut client, &mut thread, "a turn that runs", |thread| thread.running_turn.is_some()).await;

    choose(&mut client, &mut thread, Part::Model, "sonnet", |stands| *stands == Stands::Waiting).await;
    client
        .send(ClientMessage::Send { thread: thread.id, text: "Next".to_owned(), send_id: SendId::new().unwrap() })
        .await;
    until(&mut client, &mut thread, "the next message waiting", |thread| !thread.waiting.is_empty()).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    let while_running = stand.calls("set_model").len();
    stand.gate.notify_one();
    let answered = |thread: &Thread| thread.items.len() == 4 && thread.running_turn.is_none();
    until(&mut client, &mut thread, "both turns answered", answered).await;

    assert_eq!(while_running, 0, "the turn that ran was changed");
    let sent = stand.sent();
    let kinds: Vec<&str> = sent[0].iter().map(|line| line["type"].as_str().unwrap_or("options")).collect();
    assert_eq!(kinds, ["options", "supported_models", "user", "set_model", "user"]);
    assert_eq!(model(&thread), Some("claude-sonnet-5"));
    assert_eq!(stands(&thread, Part::Model), Some(&Stands::Taken));
}

/// Claude's adapter may end between turns, and the next one starts on what was chosen, resuming the session: a change
/// survives the adapter's restart.
#[tokio::test(flavor = "multi_thread")]
async fn a_change_survives_its_adapter_ending_and_the_next_adapter_starts_on_it() {
    let (path, stand) = (SocketPath::new(), Stand::default());
    client::start_daemon(&path, stand.agents());
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;
    offered(&mut client, &mut thread).await;

    choose(&mut client, &mut thread, Part::Model, "sonnet", |stands| *stands == Stands::Waiting).await;
    choose(&mut client, &mut thread, Part::Mode, "plan", |stands| *stands == Stands::Taken).await;
    exchange(&mut client, &mut thread, LAST).await;
    exchange(&mut client, &mut thread, "Again").await;

    let sent = stand.sent();
    assert_eq!(sent.len(), 2);
    let options = &sent[1][0];
    let started = (&options["model"], &options["permissionMode"], &options["resume"]);
    assert_eq!(started, (&json!("sonnet"), &json!("plan"), &json!("s")));
    assert_eq!(options.get("allowDangerouslySkipPermissions"), None);
    assert_eq!(thread.items.last().unwrap().text, "Answered on claude-sonnet-5 in plan.");
}

/// A change survives the daemon's restart: the thread says what it last ran on and what was chosen, a change that
/// waited still waits, and is taken by the next turn, and nothing is asked of Claude until a message is sent.
#[test]
fn a_change_survives_the_daemon_restarting_and_a_change_that_waited_is_taken_by_the_next_turn() {
    let (path, stand) = (SocketPath::new(), Stand::default());
    let run = Run::start(&path, stand.agents());
    let id = run.block_on(async {
        let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;
        offered(&mut client, &mut thread).await;
        choose(&mut client, &mut thread, Part::Model, "sonnet", |stands| *stands == Stands::Waiting).await;
        exchange(&mut client, &mut thread, LAST).await;
        // No Claude runs now, so this waits for the next.
        choose(&mut client, &mut thread, Part::Mode, "plan", |stands| *stands == Stands::Waiting).await;
        thread.id
    });
    assert!(run.stop());

    let again = Stand::default();
    let run = Run::start(&path, again.agents());
    run.block_on(async {
        let mut client = Client::join(&path.0).await;
        let mut thread = client.open(id).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        let opened = (model(&thread).map(str::to_owned), stands(&thread, Part::Mode).cloned(), again.sent().len());
        exchange(&mut client, &mut thread, "After").await;

        assert_eq!(opened, (Some("claude-sonnet-5".to_owned()), Some(Stands::Waiting), 0));
        let options = &again.sent()[0][0];
        assert_eq!((&options["model"], &options["permissionMode"]), (&json!("sonnet"), &json!("plan")));
        assert_eq!(mode(&thread), Some("plan"));
        assert_eq!(stands(&thread, Part::Mode), Some(&Stands::Taken));
    });
    assert!(run.stop());
}

/// Bypassing permissions is reached only by a choice the user confirmed, which starts the next Claude in it, with
/// leave to skip the checks, and lasts as long as that Claude: once it ends, the thread says the mode has lapsed, and
/// the next Claude starts as it would have without it, with no leave to skip them. No other Claude is started so.
#[tokio::test(flavor = "multi_thread")]
async fn bypassing_permissions_is_reached_only_by_a_confirmed_choice_and_ends_with_the_claude_that_took_it() {
    let (path, stand) = (SocketPath::new(), Stand::default());
    client::start_daemon(&path, stand.agents());
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;
    offered(&mut client, &mut thread).await;
    let unconfirmed = ClientMessage::Choose {
        thread: thread.id,
        part: Part::Mode,
        choice: "bypassPermissions".to_owned(),
        confirmed: false,
    };
    client.send(unconfirmed).await;
    choose(&mut client, &mut thread, Part::Mode, "acceptEdits", |stands| *stands == Stands::Taken).await;

    choose(&mut client, &mut thread, Part::Mode, "bypassPermissions", |stands| *stands == Stands::Waiting).await;
    exchange(&mut client, &mut thread, LAST).await;
    let taken = (mode(&thread).map(str::to_owned), stands(&thread, Part::Mode).cloned());
    until(&mut client, &mut thread, "the mode lapsed", |thread| stands(thread, Part::Mode) == Some(&Stands::Lapsed))
        .await;
    exchange(&mut client, &mut thread, "After").await;

    assert_eq!(taken, (Some("bypass permissions".to_owned()), Some(Stands::Taken)));
    let sent = stand.sent();
    let started: Vec<(&Value, &Value)> = sent
        .iter()
        .map(|adapter| {
            (&adapter[0]["permissionMode"], adapter[0].get("allowDangerouslySkipPermissions").unwrap_or(&Value::Null))
        })
        .collect();
    assert_eq!(
        started,
        [
            (&json!("default"), &Value::Null),
            (&json!("bypassPermissions"), &json!(true)),
            (&json!("acceptEdits"), &Value::Null)
        ]
    );
    assert!(stand.calls("set_permission_mode").iter().all(|call| call["mode"] != "bypassPermissions"));
    assert_eq!(mode(&thread), Some("accept edits"));
}

/// An adapter that bypassed permissions and that the next message finds stopped, before the thread heard it stop,
/// ends the mode as one heard stopping between turns does: the thread says so, and the next adapter starts without it.
#[tokio::test(flavor = "multi_thread")]
async fn bypassing_permissions_ends_with_an_adapter_the_next_message_finds_stopped() {
    let (path, stand) = (SocketPath::new(), Stand::default());
    client::start_daemon(&path, stand.agents());
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;
    offered(&mut client, &mut thread).await;
    choose(&mut client, &mut thread, Part::Mode, "bypassPermissions", |stands| *stands == Stands::Waiting).await;
    exchange(&mut client, &mut thread, LINGER).await;
    let taken = stands(&thread, Part::Mode).cloned();

    exchange(&mut client, &mut thread, "After").await;

    assert_eq!(taken, Some(Stands::Taken));
    assert_eq!(stands(&thread, Part::Mode), Some(&Stands::Lapsed));
    let options = &stand.sent()[2][0];
    assert_eq!((&options["permissionMode"], options.get("allowDangerouslySkipPermissions")), (&json!("default"), None));
    assert_eq!(mode(&thread), Some("default"));
}

/// A thread loaded again after the daemon stopped while it bypassed permissions says the mode has lapsed, before
/// anything is sent, and the next Claude starts without it.
#[test]
fn bypassing_permissions_lapses_as_the_daemon_restarts() {
    let (path, stand) = (SocketPath::new(), Stand::default());
    let run = Run::start(&path, stand.agents());
    let id = run.block_on(async {
        let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;
        offered(&mut client, &mut thread).await;
        choose(&mut client, &mut thread, Part::Mode, "bypassPermissions", |stands| *stands == Stands::Waiting).await;
        exchange(&mut client, &mut thread, "Skip them").await;
        assert_eq!(stands(&thread, Part::Mode), Some(&Stands::Taken));
        thread.id
    });
    assert!(run.stop());

    let again = Stand::default();
    let run = Run::start(&path, again.agents());
    run.block_on(async {
        let mut client = Client::join(&path.0).await;
        let mut thread = client.open(id).await;
        assert_eq!(stands(&thread, Part::Mode), Some(&Stands::Lapsed));
        exchange(&mut client, &mut thread, "After").await;

        let options = &again.sent()[0][0];
        assert_eq!(
            (&options["permissionMode"], options.get("allowDangerouslySkipPermissions")),
            (&json!("default"), None)
        );
        assert_eq!(mode(&thread), Some("default"));
    });
    assert!(run.stop());
}

/// Two clients on one thread see the offer and each change of the choice as either makes it, and one that only
/// follows changes nothing.
#[tokio::test(flavor = "multi_thread")]
async fn two_clients_on_one_thread_each_see_the_offer_and_every_change_of_the_choice() {
    let (path, stand) = (SocketPath::new(), Stand::default());
    client::start_daemon(&path, stand.agents());
    let (mut choosing, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;
    let mut following = Client::join(&path.0).await;
    let mut followed = following.open(thread.id).await;

    offered(&mut choosing, &mut thread).await;
    choose(&mut choosing, &mut thread, Part::Mode, "plan", |stands| *stands == Stands::Taken).await;
    let seen = |thread: &Thread| stands(thread, Part::Mode) == Some(&Stands::Taken) && mode(thread) == Some("plan");
    until(&mut following, &mut followed, "the change", seen).await;

    assert_eq!(followed.offer, thread.offer);
    assert_eq!(followed.chosen, thread.chosen);
    assert_eq!(stand.calls("set_permission_mode").len(), 1);
}

/// What Claude says beside what the daemon asks for, such as the account it is signed in to, reaches no client and
/// is not written to the thread's file.
#[tokio::test(flavor = "multi_thread")]
async fn what_claude_says_beside_what_the_daemon_asks_for_reaches_no_one() {
    let (path, stand) = (SocketPath::new(), Stand { marked: true, ..Stand::default() });
    client::start_daemon(&path, stand.agents());
    let mut client = Client::join(&path.0).await;
    let thread = client.start("claude", &temp_folder()).await;
    client.send(ClientMessage::Choices { thread: thread.id }).await;

    let mut lines = Vec::new();
    while !lines.iter().any(|line: &String| line.contains("\"choices\"")) {
        let line = tokio::time::timeout(Duration::from_secs(10), client.line()).await.expect("no offer came").unwrap();
        lines.push(line);
    }
    client.send(ClientMessage::Open { thread: thread.id }).await;
    let mut again = Client::join(&path.0).await;
    again.send(ClientMessage::Open { thread: thread.id }).await;
    lines.push(again.line().await.unwrap());

    assert!(lines.iter().all(|line| !line.contains(MARK)), "{lines:#?}");
    assert!(lines.iter().any(|line| line.contains("claude-sonnet-5")), "{lines:#?}");
    let state = std::fs::read_dir(path.state().join("threads")).unwrap();
    for file in state {
        let held = std::fs::read_to_string(file.unwrap().path()).unwrap();
        assert!(!held.contains(MARK), "{held}");
    }
}

/// The adapters started so far, each as the mode it was started in and whether it was given leave to skip the checks.
fn started_in(stand: &Stand) -> Vec<(Value, Value)> {
    let skipping = |options: &Value| options.get("allowDangerouslySkipPermissions").cloned().unwrap_or(Value::Null);
    stand.sent().iter().map(|adapter| (adapter[0]["permissionMode"].clone(), skipping(&adapter[0]))).collect()
}

/// Reads `thread`'s events, applying each, until none comes for a while.
async fn quiet(client: &mut Client, thread: &mut Thread) {
    while let Ok(message) = tokio::time::timeout(Duration::from_millis(100), client.message()).await {
        match message {
            Some(DaemonMessage::Event { thread: id, event }) if id == thread.id => thread.apply(&event),
            other => panic!("expected an event of thread {:?}, got {other:?}", thread.id),
        }
    }
}

/// Waits until `count` adapters have been started, and then reads until the thread is quiet.
async fn adapters(client: &mut Client, thread: &mut Thread, stand: &Stand, count: usize) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while stand.sent().len() < count {
        assert!(tokio::time::Instant::now() < deadline, "only {} adapters started", stand.sent().len());
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    quiet(client, thread).await;
}

/// A Claude started while bypassing permissions waits, to ask what Claude offers, starts in that mode, and the thread
/// never says meanwhile that it runs in a mode that asks more; a milder mode chosen then is not set on it but starts
/// the next, without leave to skip the checks, which the one started with it does not outlive the mode by.
#[tokio::test(flavor = "multi_thread")]
async fn a_claude_started_bypassing_permissions_to_ask_what_it_offers_is_never_said_to_ask_more_and_ends_with_it() {
    let (path, stand) = (SocketPath::new(), Stand::default());
    client::start_daemon(&path, stand.agents());
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;
    offered(&mut client, &mut thread).await;
    exchange(&mut client, &mut thread, "First").await;
    choose(&mut client, &mut thread, Part::Mode, "bypassPermissions", |stands| *stands == Stands::Waiting).await;
    adapters(&mut client, &mut thread, &stand, 1).await;

    client.send(ClientMessage::Choices { thread: thread.id }).await;
    adapters(&mut client, &mut thread, &stand, 2).await;
    let asking = (mode(&thread).map(str::to_owned), stands(&thread, Part::Mode).cloned());
    choose(&mut client, &mut thread, Part::Mode, "plan", |stands| *stands == Stands::Waiting).await;
    quiet(&mut client, &mut thread).await;
    let picked = (mode(&thread).map(str::to_owned), stands(&thread, Part::Mode).cloned());
    exchange(&mut client, &mut thread, "After").await;

    assert_eq!(asking, (None, Some(Stands::Waiting)), "said to run in a mode other than the one it started in");
    assert_eq!(picked, (None, Some(Stands::Waiting)), "plan was taken by a Claude started bypassing permissions");
    let started =
        [(json!("default"), Value::Null), (json!("bypassPermissions"), json!(true)), (json!("plan"), Value::Null)];
    assert_eq!(started_in(&stand), started);
    assert!(stand.calls("set_permission_mode").is_empty());
    assert_eq!((mode(&thread), stands(&thread, Part::Mode)), (Some("plan"), Some(&Stands::Taken)));
}

/// Interrupts the turn that answers the message `text`, and reads until it has ended, as it does once the daemon
/// stops waiting for an adapter that does not stop.
async fn interrupt_unheeded(client: &mut Client, thread: &mut Thread, text: &str) {
    let sent = |thread: &Thread| {
        let waiting = thread.waiting.iter().find(|message| message.text == text).map(|message| message.id);
        waiting.or_else(|| thread.items.iter().find(|item| item.text == text).map(|item| item.id))
    };
    until(client, thread, "the message sent", |thread| sent(thread).is_some()).await;
    client.send(ClientMessage::Interrupt { thread: thread.id, turn: sent(thread).unwrap() }).await;
    let ended = |thread: &Thread| thread.running_turn.is_none() && thread.waiting.is_empty();
    let following = client.follow_until(thread, |thread| {
        ended(thread) && thread.items.last().is_some_and(|item| item.kind == nullcode_protocol::ItemKind::Interruption)
    });
    tokio::time::timeout(Duration::from_secs(15), following).await.expect("the interrupted turn never ended");
}

/// Bypassing permissions lasts as long as the Claude that took it however that Claude ends, as one the daemon stops
/// waiting for after an interrupt does, whether it had said it runs in the mode or not: the mode has lapsed, and the
/// next Claude starts in the default mode, without leave to skip the checks. No Claude has said it ran in any other
/// mode, so the thread says nothing of the mode until that one does.
#[tokio::test(flavor = "multi_thread")]
async fn bypassing_permissions_lapses_with_a_claude_that_did_not_stop_when_interrupted() {
    for (text, said) in [(UNSTOPPABLE, Some(Stands::Taken)), (STUCK, Some(Stands::Waiting))] {
        let (path, stand) = (SocketPath::new(), Stand::default());
        client::start_daemon(&path, stand.agents());
        let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;
        offered(&mut client, &mut thread).await;
        choose(&mut client, &mut thread, Part::Mode, "bypassPermissions", |stands| *stands == Stands::Waiting).await;
        client
            .send(ClientMessage::Send { thread: thread.id, text: text.to_owned(), send_id: SendId::new().unwrap() })
            .await;
        adapters(&mut client, &mut thread, &stand, 2).await;
        // What Claude says as it starts comes in its own time, after the adapter has started.
        let stood = |thread: &Thread| stands(thread, Part::Mode) == said.as_ref();
        until(&mut client, &mut thread, "the pick standing as Claude said", stood).await;

        interrupt_unheeded(&mut client, &mut thread, text).await;
        let after = (mode(&thread).map(str::to_owned), stands(&thread, Part::Mode).cloned());
        exchange(&mut client, &mut thread, "After").await;

        assert_eq!(after, (None, Some(Stands::Lapsed)), "when the message is {text:?}");
        assert_eq!(started_in(&stand)[2], (json!("default"), Value::Null), "when the message is {text:?}");
        assert_eq!(mode(&thread), Some("default"));
    }
}

/// While Claude holds a message it has yet to take up, as it does through a turn of its own begun as the message
/// reached it, nothing chosen meanwhile reaches it, of either part: the message's turn runs as it was, and only once
/// it has ended is the model set, which the thread takes only once Claude says it runs on it, and the next Claude
/// starts bypassing permissions.
#[tokio::test(flavor = "multi_thread")]
async fn a_change_waits_behind_a_message_claude_holds_through_a_turn_of_its_own() {
    let (path, stand) = (SocketPath::new(), Stand::default());
    client::start_daemon(&path, stand.agents());
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;
    offered(&mut client, &mut thread).await;
    client
        .send(ClientMessage::Send { thread: thread.id, text: OVERTAKEN.to_owned(), send_id: SendId::new().unwrap() })
        .await;
    let woke = |thread: &Thread| thread.items.iter().any(|item| item.text == "Mine");
    until(&mut client, &mut thread, "Claude's own turn", woke).await;

    choose(&mut client, &mut thread, Part::Model, "sonnet", |stands| *stands == Stands::Waiting).await;
    choose(&mut client, &mut thread, Part::Mode, "bypassPermissions", |stands| *stands == Stands::Waiting).await;
    stand.gate.notify_one();
    let answered = |thread: &Thread| {
        thread.items.iter().any(|item| item.text == "Answered on claude-opus-5 in default.")
            && thread.running_turn.is_none()
    };
    until(&mut client, &mut thread, "the message answered", answered).await;
    quiet(&mut client, &mut thread).await;
    let between = stands(&thread, Part::Model).cloned();
    exchange(&mut client, &mut thread, "After").await;

    let sent = stand.sent();
    let kinds: Vec<&str> = sent[0].iter().map(|line| line["type"].as_str().unwrap_or("options")).collect();
    assert_eq!(kinds, ["options", "supported_models", "user", "set_model"]);
    assert_eq!(between, Some(Stands::Waiting), "the model was taken before Claude said it ran on it");
    assert_eq!(
        (&sent[1][0]["model"], &sent[1][0]["allowDangerouslySkipPermissions"]),
        (&json!("sonnet"), &json!(true))
    );
    assert_eq!(thread.items.last().unwrap().text, "Answered on claude-sonnet-5 in bypassPermissions.");
    assert_eq!(
        (stands(&thread, Part::Model), stands(&thread, Part::Mode)),
        (Some(&Stands::Taken), Some(&Stands::Taken))
    );
}

/// A Claude started with leave to skip the checks, which leaves the mode in a turn of its own while it holds a message
/// it has yet to take up, answers that message, as no other Claude has it, whether its turn ends before it takes the
/// message up or takes it up as it goes on; and then it is let go, so that the next message starts another, without
/// leave to skip the checks.
#[tokio::test(flavor = "multi_thread")]
async fn a_claude_that_left_bypassing_permissions_in_a_turn_of_its_own_answers_the_message_it_holds_and_no_more() {
    for text in [OVERTAKEN, FOLDED] {
        let (path, stand) = (SocketPath::new(), Stand { lowers_in_its_own_turn: true, ..Stand::default() });
        client::start_daemon(&path, stand.agents());
        let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;
        offered(&mut client, &mut thread).await;
        choose(&mut client, &mut thread, Part::Mode, "bypassPermissions", |stands| *stands == Stands::Waiting).await;
        client
            .send(ClientMessage::Send { thread: thread.id, text: text.to_owned(), send_id: SendId::new().unwrap() })
            .await;
        let woke = |thread: &Thread| thread.items.iter().any(|item| item.text == "Mine");
        until(&mut client, &mut thread, "Claude's own turn", woke).await;
        stand.gate.notify_one();
        let answered = |thread: &Thread| thread.running_turn.is_none() && thread.waiting.is_empty();
        until(&mut client, &mut thread, "the message's turn ended", answered).await;
        quiet(&mut client, &mut thread).await;
        let reply = thread.items.last().unwrap().text.clone();
        let started = stand.sent().len();
        exchange(&mut client, &mut thread, "After").await;

        assert_eq!(reply, "Answered on claude-opus-5 in default.", "when the message is {text:?}");
        assert_eq!(started, 2, "the message was not answered by the Claude that held it, when it is {text:?}");
        assert_eq!(started_in(&stand)[2], (json!("default"), Value::Null), "when the message is {text:?}");
        assert_eq!(stand.sent()[2].len(), 2, "when the message is {text:?}");
    }
}

/// Runs `before` on a thread on Claude, stops the daemon, and starts another, which sends a message on the thread and
/// returns what that message's Claude was started with and what the thread then says of it, opened and answered.
fn across_a_restart(
    stand: Stand,
    before: impl AsyncFnOnce(&mut Client, &mut Thread, &Stand),
) -> (Value, Thread, Thread) {
    let path = SocketPath::new();
    let run = Run::start(&path, stand.agents());
    let id = run.block_on(async {
        let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;
        before(&mut client, &mut thread, &stand).await;
        thread.id
    });
    assert!(run.stop());

    let again = Stand::default();
    let run = Run::start(&path, again.agents());
    let after = run.block_on(async {
        let mut client = Client::join(&path.0).await;
        let mut thread = client.open(id).await;
        let opened = thread.clone();
        exchange(&mut client, &mut thread, "After").await;
        (again.sent()[0][0].clone(), opened, thread)
    });
    assert!(run.stop());
    after
}

/// What the thread runs on is kept apart from what became of the user's last pick: a mode that lapsed, after the
/// daemon stopped, leaves the thread in the mode taken before it, which the row says beside the lapse, and the next
/// Claude starts in that.
#[test]
fn a_mode_that_lapsed_leaves_the_thread_in_the_mode_taken_before_it_through_a_restart() {
    let (options, opened, after) = across_a_restart(Stand::default(), async |client, thread, _| {
        offered(client, thread).await;
        choose(client, thread, Part::Mode, "acceptEdits", |stands| *stands == Stands::Taken).await;
        choose(client, thread, Part::Mode, "bypassPermissions", |stands| *stands == Stands::Waiting).await;
        exchange(client, thread, "Skip them").await;
        assert_eq!(stands(thread, Part::Mode), Some(&Stands::Taken));
    });

    assert_eq!((mode(&opened), stands(&opened, Part::Mode)), (Some("accept edits"), Some(&Stands::Lapsed)));
    assert_eq!(
        (&options["permissionMode"], options.get("allowDangerouslySkipPermissions")),
        (&json!("acceptEdits"), None)
    );
    assert_eq!(mode(&after), Some("accept edits"));
}

/// A model refused leaves the thread on the model taken before it, after the daemon has stopped too.
#[test]
fn a_model_refused_leaves_the_thread_on_the_model_taken_before_it_through_a_restart() {
    let stand = Stand { refuses: vec!["default"], ..Stand::default() };
    let (options, opened, after) = across_a_restart(stand, async |client, thread, _| {
        offered(client, thread).await;
        choose(client, thread, Part::Model, "sonnet", |stands| *stands == Stands::Waiting).await;
        exchange(client, thread, "First").await;
        choose(client, thread, Part::Model, "default", |stands| matches!(stands, Stands::Refused { .. })).await;
    });

    assert_eq!(model(&opened), Some("claude-sonnet-5"));
    assert_eq!(options["model"], "sonnet");
    assert_eq!(model(&after), Some("claude-sonnet-5"));
}

/// A mode Claude says it left by itself is left: what the thread runs on follows what Claude said, so the next Claude,
/// after the daemon has stopped, does not start in the mode the user chose before.
#[test]
fn a_mode_claude_left_by_itself_is_not_put_back_by_a_restart() {
    let (options, opened, after) = across_a_restart(Stand::default(), async |client, thread, _| {
        offered(client, thread).await;
        choose(client, thread, Part::Mode, "acceptEdits", |stands| *stands == Stands::Taken).await;
        exchange(client, thread, LOWERED).await;
        assert_eq!(mode(thread), Some("default"));
    });

    assert_eq!(mode(&opened), Some("default"));
    assert_eq!(options["permissionMode"], "default");
    assert_eq!(mode(&after), Some("default"));
}

/// An answer to a call about one part says nothing of the other: a mode Claude said it left for another, in a turn
/// of its own it wrote while a model was being set, is the mode the thread runs in, so that the next Claude, after the
/// daemon has stopped, starts in the mode Claude said and not in the one it left.
#[test]
fn a_mode_claude_said_while_a_model_was_being_set_is_kept_once_the_model_is_set() {
    let stand = Stand { wakes_as_a_model_is_set: true, ..Stand::default() };
    let (options, opened, _) = across_a_restart(stand, async |client, thread, _| {
        offered(client, thread).await;
        exchange(client, thread, "First").await;
        choose(client, thread, Part::Mode, "acceptEdits", |stands| *stands == Stands::Taken).await;
        choose(client, thread, Part::Model, "sonnet", |stands| *stands == Stands::Waiting).await;
        let woke =
            |thread: &Thread| thread.items.iter().any(|item| item.text == "Mine") && thread.running_turn.is_none();
        until(client, thread, "Claude's own turn ended", woke).await;
        quiet(client, thread).await;
        assert_eq!(mode(thread), Some("default"), "the mode Claude said was dropped");
    });

    assert_eq!(mode(&opened), Some("default"));
    assert_eq!(options["permissionMode"], "default");
}

/// A daemon whose `test` agent replies at once.
fn testing(path: &SocketPath) {
    client::start_daemon(path, Agents::new().register("test", |_, _| Box::new(TestAgent::new(Duration::ZERO))));
}

/// The test agent offers models and modes as Claude does, one of them skipping the checks, and runs on a choice as
/// soon as it is handed over, which the thread then says it runs on; a mode that skips the checks only once confirmed.
#[tokio::test(flavor = "multi_thread")]
async fn the_test_agent_offers_models_and_modes_and_runs_on_a_choice_as_soon_as_it_is_handed_over() {
    let path = SocketPath::new();
    testing(&path);
    let (mut client, mut thread) = Client::with_thread(&path.0, "test", &temp_folder()).await;

    offered(&mut client, &mut thread).await;
    choose(&mut client, &mut thread, Part::Model, "second", |stands| *stands == Stands::Taken).await;
    let unconfirmed =
        ClientMessage::Choose { thread: thread.id, part: Part::Mode, choice: "skips".to_owned(), confirmed: false };
    client.send(unconfirmed).await;
    choose(&mut client, &mut thread, Part::Mode, "asks", |stands| *stands == Stands::Taken).await;
    let asked = (model(&thread).map(str::to_owned), mode(&thread).map(str::to_owned));
    choose(&mut client, &mut thread, Part::Mode, "skips", |stands| *stands == Stands::Taken).await;
    exchange(&mut client, &mut thread, "Hello").await;

    let Offer::Choices { models, modes } = &thread.offer else { unreachable!() };
    let ids = |offered: &[Offered]| offered.iter().map(|offered| offered.choice.id.clone()).collect::<Vec<_>>();
    assert_eq!(
        (ids(models), ids(modes)),
        (vec!["first".to_owned(), "second".to_owned()], vec!["asks".to_owned(), "skips".to_owned()])
    );
    assert_eq!(modes.iter().map(|mode| mode.skips_checks).collect::<Vec<_>>(), [false, true]);
    assert_eq!(asked, (Some("second".to_owned()), Some("asks first".to_owned())));
    assert_eq!((model(&thread), mode(&thread)), (Some("second"), Some("skips checks")));
}

/// The test agent's program is followed wherever it runs, a message's turn included: a pick made while a turn ran,
/// and still waiting as the daemon stopped, is taken by the next message's program after the daemon starts again.
#[test]
fn a_pick_of_the_test_agents_left_waiting_as_the_daemon_stopped_is_taken_by_the_next_message() {
    let path = SocketPath::new();
    let agents = |delay| Agents::new().register("test", move |_, _| Box::new(TestAgent::new(delay)));
    let run = Run::start(&path, agents(Duration::from_millis(100)));
    let id = run.block_on(async {
        let (mut client, mut thread) = Client::with_thread(&path.0, "test", &temp_folder()).await;
        offered(&mut client, &mut thread).await;
        client
            .send(ClientMessage::Send { thread: thread.id, text: "Run".to_owned(), send_id: SendId::new().unwrap() })
            .await;
        until(&mut client, &mut thread, "a turn running", |thread| thread.running_turn.is_some()).await;
        choose(&mut client, &mut thread, Part::Model, "second", |stands| *stands == Stands::Waiting).await;
        thread.id
    });
    assert!(run.stop());

    let run = Run::start(&path, agents(Duration::ZERO));
    let (opened, after) = run.block_on(async {
        let mut client = Client::join(&path.0).await;
        let mut thread = client.open(id).await;
        let opened = stands(&thread, Part::Model).cloned();
        exchange(&mut client, &mut thread, "After").await;
        quiet(&mut client, &mut thread).await;
        (opened, thread)
    });
    assert!(run.stop());

    assert_eq!(opened, Some(Stands::Waiting));
    assert_eq!((model(&after), stands(&after, Part::Model)), (Some("second"), Some(&Stands::Taken)));
}
