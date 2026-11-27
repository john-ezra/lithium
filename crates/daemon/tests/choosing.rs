//! Choosing what a thread runs on, over the daemon's real socket: on Claude, against a stand-in for the adapter that
//! answers the daemon's calls as the Agent SDK and Claude Code do, and says at each turn's start what it runs on; and
//! on the built-in test agent.

mod client;

use client::{Client, Run, SocketPath, temp_folder};
use nullcode_protocol::{Choosable, ClientMessage, Offer, Part, Pick, Stands, Thread};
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

/// What a mark the stand-in writes beside what the daemon asks for looks like, which must reach no one.
const MARK: &str = "MARK-7Q";

/// How a stand-in behaves, and what each of its adapters was sent, in order, as they were sent.
#[derive(Clone, Default)]
struct Stand {
    /// The models and modes it refuses, as Claude Code refuses a change.
    refuses: Vec<&'static str>,
    /// The mode it says is in force whatever mode is asked, if any.
    in_force: Option<&'static str>,
    /// Whether it writes, beside each model, what it says of the account it is signed in to.
    marked: bool,
    gate: Arc<Notify>,
    sent: Arc<Mutex<Vec<Vec<Value>>>>,
}

impl Stand {
    fn claude(&self) -> Claude {
        let stand = self.clone();
        let launch = move || {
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
            let refused = |asked: &str| format!("Claude Code refuses {asked}.");
            let written = match line["type"].as_str() {
                None => {
                    // The options, which start it.
                    if let Some(chosen) = line["model"].as_str() {
                        model = resolve(chosen);
                    }
                    mode = line["permissionMode"].as_str().unwrap().to_owned();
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
                    let result = match self.refuses.contains(&asked) {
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
                        "claude_code_version": CLAUDE_CODE, "model": model, "permissionMode": mode,
                        "user_message_uuids": [uuid]});
                    write(&mut output, &[init]).await;
                    if text == HELD {
                        self.gate.notified().await;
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
fn models() -> Vec<Choosable> {
    MODELS
        .map(|(value, resolved, name, description)| Choosable {
            id: value.to_owned(),
            name: name.to_owned(),
            description: description.to_owned(),
            skips_checks: false,
            said_as: Some(resolved.to_owned()),
        })
        .to_vec()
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
    client.send(ClientMessage::Send { thread: thread.id, text: text.to_owned() }).await;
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
    let ids: Vec<&str> = modes.iter().map(|mode| mode.id.as_str()).collect();
    assert_eq!(ids, MODES);
    let skipping: Vec<&str> = modes.iter().filter(|mode| mode.skips_checks).map(|mode| mode.id.as_str()).collect();
    assert_eq!(skipping, ["bypassPermissions"]);
    let names: Vec<&str> = modes.iter().map(|mode| mode.name.as_str()).collect();
    assert_eq!(names, ["default", "accept edits", "bypass permissions", "plan", "don't ask", "auto"]);
    let sent = stand.sent();
    assert_eq!(sent.len(), 1, "the turn started another adapter");
    let fields = json!(["value", "displayName", "description", "resolvedModel"]);
    assert_eq!(sent[0][1], json!({"type": "supported_models", "id": sent[0][1]["id"], "fields": fields}));
    assert_eq!((model(&thread), mode(&thread)), (Some("claude-opus-5"), Some("default")));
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
/// Claude answers with replaces the one the thread held, and the choice is taken, as asked or not.
#[tokio::test(flavor = "multi_thread")]
async fn the_mode_in_force_is_the_one_claude_says_even_where_it_is_not_the_one_asked() {
    let (path, stand) = (SocketPath::new(), Stand { in_force: Some("default"), ..Stand::default() });
    client::start_daemon(&path, stand.agents());
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;
    offered(&mut client, &mut thread).await;

    choose(&mut client, &mut thread, Part::Mode, "acceptEdits", |stands| *stands == Stands::Taken).await;

    assert_eq!(mode(&thread), Some("default"));
    assert_eq!(stand.calls("set_permission_mode")[0]["mode"], "acceptEdits");
    exchange(&mut client, &mut thread, "Then").await;
    assert_eq!(mode(&thread), Some("default"), "the mode asked was shown as in force");
}

/// A change Claude refuses says why, in Claude's words, and what the thread runs on is as it was.
#[tokio::test(flavor = "multi_thread")]
async fn a_change_claude_refuses_says_why_in_its_words_and_changes_nothing() {
    let (path, stand) = (SocketPath::new(), Stand { refuses: vec!["sonnet", "plan"], ..Stand::default() });
    client::start_daemon(&path, stand.agents());
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;
    offered(&mut client, &mut thread).await;
    exchange(&mut client, &mut thread, "First").await;

    choose(&mut client, &mut thread, Part::Model, "sonnet", |stands| matches!(stands, Stands::Refused { .. })).await;
    choose(&mut client, &mut thread, Part::Mode, "plan", |stands| matches!(stands, Stands::Refused { .. })).await;
    exchange(&mut client, &mut thread, "Second").await;

    let refused = |reason: &str| Stands::Refused { reason: reason.to_owned() };
    assert_eq!(stands(&thread, Part::Model), Some(&refused("Claude Code refuses sonnet.")));
    assert_eq!(stands(&thread, Part::Mode), Some(&refused("Claude Code refuses plan.")));
    assert_eq!((model(&thread), mode(&thread)), (Some("claude-opus-5"), Some("default")));
    assert_eq!(stand.sent().len(), 1);
}

/// A change made while a turn runs is not set until the turn ends, and is set before the next message reaches Claude.
#[tokio::test(flavor = "multi_thread")]
async fn a_change_made_while_a_turn_runs_is_set_once_it_ends_and_before_the_next_message() {
    let (path, stand) = (SocketPath::new(), Stand::default());
    client::start_daemon(&path, stand.agents());
    let (mut client, mut thread) = Client::with_thread(&path.0, "claude", &temp_folder()).await;
    offered(&mut client, &mut thread).await;
    client.send(ClientMessage::Send { thread: thread.id, text: HELD.to_owned() }).await;
    until(&mut client, &mut thread, "a turn that runs", |thread| thread.running_turn.is_some()).await;

    choose(&mut client, &mut thread, Part::Model, "sonnet", |stands| *stands == Stands::Waiting).await;
    client.send(ClientMessage::Send { thread: thread.id, text: "Next".to_owned() }).await;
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
    let ids = |offered: &[Choosable]| offered.iter().map(|choice| choice.id.clone()).collect::<Vec<_>>();
    assert_eq!(
        (ids(models), ids(modes)),
        (vec!["first".to_owned(), "second".to_owned()], vec!["asks".to_owned(), "skips".to_owned()])
    );
    assert_eq!(modes.iter().map(|mode| mode.skips_checks).collect::<Vec<_>>(), [false, true]);
    assert_eq!(asked, (Some("second".to_owned()), Some("asks first".to_owned())));
    assert_eq!((model(&thread), mode(&thread)), (Some("second"), Some("skips checks")));
}
