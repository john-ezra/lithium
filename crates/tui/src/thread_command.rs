//! `nullcode thread send` and `nullcode thread show`: a script sends a message to a thread, and waits for its reply
//! if it asks, or reads where a thread stands and its latest messages, as T3 Code's `t3 thread send` and `t3 thread
//! show` do. Each reads the thread as the daemon's thread tools do, by [`nullcode_protocol::runs`], and prints what it
//! read exactly, since a script reads it; only its failures are cut to a printable line.

use crate::link::Link;
use nullcode_protocol::runs::{Run, RunStatus, is_message};
use nullcode_protocol::{ClientMessage, DaemonMessage, ItemId, ItemKind, SendId, Thread, ThreadId};
use serde_json::{Value, json};
use std::ffi::OsString;
use std::io::Read;
use std::path::Path;

pub const SYNOPSIS: &str = "       \
nullcode thread send [--on <machine>] <id> <message> [--wait] [--json]
       nullcode thread show [--on <machine>] <id> [--messages <n>] [--json]";

pub const ABOUT: &str = "\
nullcode thread send sends <message>, or with - what stdin holds, to the thread <id>, which takes it as its next turn,
interrupting nothing, and prints Sent., or Queued. where a turn runs before it. With --wait it prints the agent's reply
once the turn ends, following what the turn delegated where the thread was idle, and exits 1 if the turn does not
complete and 2 if the thread waits for an answer. nullcode thread show prints the thread's title, where it stands, and
its latest <n> messages, 10 unless told. --json prints JSON instead. With --on, <id> is a thread of <machine>, a
machine this one pairs with, reached through this machine's daemon.";

/// Where a command reaches its thread: the daemon at the path, or through it the daemon of the machine named.
type Daemon<'a> = (&'a Path, Option<&'a str>);

/// What `nullcode thread` is asked to do.
#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    /// Send `message` to `thread`, or what stdin holds where it is `-`.
    Send { thread: ThreadId, message: String, wait: bool, json: bool },
    /// Show `thread` and its latest `messages` messages.
    Show { thread: ThreadId, messages: usize, json: bool },
}

/// How a command ended: what it prints, and the code it exits with, with why where it is not 0.
pub struct Outcome {
    pub printed: Option<String>,
    pub failed: Option<(u8, String)>,
}

impl Outcome {
    fn printed(printed: String) -> Self {
        Self { printed: Some(printed), failed: None }
    }

    fn failed(why: String) -> Self {
        Self { printed: None, failed: Some((1, why)) }
    }
}

/// Reads the arguments after `thread`: the machine whose thread it is, if it is another's, and the command.
pub fn command(args: impl IntoIterator<Item = OsString>) -> Result<(Option<String>, Command), String> {
    let args = args
        .into_iter()
        .map(|arg| arg.into_string().map_err(|_| "an argument is not UTF-8".to_owned()))
        .collect::<Result<Vec<_>, _>>()?;
    let mut args = args.into_iter();
    let action = args.next();
    let (mut given, mut json, mut wait, mut messages, mut on) = (Vec::new(), false, false, None, None);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--json" => json = true,
            "--on" => on = Some(args.next().ok_or("--on needs the name of a machine this one pairs with")?),
            "--wait" if action.as_deref() == Some("send") => wait = true,
            "--messages" if action.as_deref() == Some("show") => {
                let count = args.next().ok_or("--messages needs a number")?;
                messages = Some(count.parse().map_err(|_| "--messages needs a number".to_owned())?);
            }
            flag if flag.starts_with('-') && flag != "-" => return Err(format!("there is no option {flag}")),
            _ => given.push(arg),
        }
    }
    let thread = |id: &str| id.trim().parse().map(ThreadId).map_err(|_| format!("'{id}' is not a thread id."));
    let command = match (action.as_deref(), &given[..]) {
        (Some("send"), [id, message]) => Command::Send { thread: thread(id)?, message: message.clone(), wait, json },
        (Some("show"), [id]) => Command::Show { thread: thread(id)?, messages: messages.unwrap_or(10), json },
        _ => {
            return Err(
                "nullcode thread takes send with a thread's id and a message, or show with a thread's id".to_owned()
            );
        }
    };
    Ok((on, command))
}

/// Carries out `command` with the daemon at `path`, or through it with the daemon of the machine `on`, if it names one.
pub async fn run(command: Command, path: &Path, on: Option<&str>) -> Outcome {
    match command {
        Command::Send { thread, message, wait, json } => {
            let message = match read_message(message) {
                Ok(message) => message,
                Err(why) => return Outcome::failed(why),
            };
            send((path, on), thread, message, wait, json).await.unwrap_or_else(Outcome::failed)
        }
        Command::Show { thread, messages, json } => {
            show((path, on), thread, messages, json).await.unwrap_or_else(Outcome::failed)
        }
    }
}

/// The message to send: `given`, or what stdin holds where it is `-`, refused if it is nothing but white space.
fn read_message(given: String) -> Result<String, String> {
    let message = match given.as_str() {
        "-" => {
            let mut read = String::new();
            std::io::stdin().read_to_string(&mut read).map_err(|error| format!("cannot read stdin: {error}"))?;
            read
        }
        _ => given,
    };
    if message.trim().is_empty() {
        return Err("The message is empty.".to_owned());
    }
    Ok(message)
}

/// The thread `id`, followed on a link to the daemon at `path`, or through it to that of the machine `on`.
async fn opened((path, on): Daemon<'_>, id: ThreadId) -> Result<(Link, Thread), String> {
    let link = match on {
        Some(on) => Link::connect_on(path, on).await,
        None => Link::connect(path).await,
    };
    let mut link = link.map_err(|error| error.to_string())?;
    let thread = link.open(id).await.map_err(|error| error.to_string())?;
    Ok((link, thread))
}

/// Takes in the daemon's next message about `thread`, and says why following it must end, if it must.
async fn follow(link: &mut Link, thread: &mut Thread) -> Result<(), String> {
    match link.next().await.map_err(|error| error.to_string())? {
        DaemonMessage::Event { thread: id, event } if id == thread.id => thread.apply(&event),
        DaemonMessage::Snapshot { thread: now } if now.id == thread.id => *thread = now,
        DaemonMessage::Gone { thread: id } if id == thread.id => return Err(format!("Thread {} was deleted.", id.0)),
        _ => {}
    }
    Ok(())
}

async fn send(daemon: Daemon<'_>, id: ThreadId, text: String, wait: bool, json: bool) -> Result<Outcome, String> {
    let (mut link, mut thread) = opened(daemon, id).await?;
    // Work already under way when the message is sent is not its to wait for.
    let follows_wakes = wait && thread.settled();
    // A message sent while none runs goes ahead of those held.
    let queued = thread.running_turn.is_some() || thread.next_waiting().is_some();
    let send_id = SendId::new().map_err(|error| format!("cannot name the message: {error}"))?;
    let sent = ClientMessage::Send { thread: id, text, send_id, selection: None, steer: None, attachments: Vec::new() };
    link.tell(&sent).await.map_err(|error| error.to_string())?;
    let run = loop {
        if let Some(run) = run_of(&thread, send_id) {
            break run;
        }
        match link.next().await.map_err(|error| error.to_string())? {
            DaemonMessage::NotKept { send_id: kept, reason, .. } if kept == send_id => return Err(reason),
            DaemonMessage::Event { thread: of, event } if of == id => thread.apply(&event),
            DaemonMessage::Snapshot { thread: now } if now.id == id => thread = now,
            DaemonMessage::Gone { thread: of } if of == id => return Err(format!("Thread {} was deleted.", of.0)),
            _ => {}
        }
    };
    if !wait {
        if json {
            let status = run_named(&thread, run).map_or("cancelled", |run| run.status.name());
            let delivery = if queued { "queued" } else { "started" };
            let said =
                json!({"threadId": id.0, "messageId": run.0, "runId": run.0, "status": status, "delivery": delivery});
            return Ok(Outcome::printed(said.to_string()));
        }
        return Ok(Outcome::printed(if queued { "Queued." } else { "Sent." }.to_owned()));
    }
    finish(&mut link, &mut thread, run, follows_wakes, json).await
}

/// The run that the message sent as `send_id` opens, once the thread holds it.
fn run_of(thread: &Thread, send_id: SendId) -> Option<ItemId> {
    let waiting = thread.waiting.iter().find(|message| message.send_id == Some(send_id)).map(|message| message.id);
    let sent = || thread.items.iter().find(|item| item.send_id == Some(send_id)).map(|item| item.id);
    waiting.or_else(sent)
}

fn run_named(thread: &Thread, id: ItemId) -> Option<Run> {
    thread.runs().into_iter().find(|run| run.id == id)
}

/// How waiting on a run ended.
enum Waited {
    /// The run, or the last of those it woke, ended, with this status.
    Ended(ItemId, &'static str),
    /// A request waits for the user's answer before the run can end.
    NeedsInput,
}

/// Waits for `run` of `thread` to end, and then, if `follows_wakes`, for the runs what it delegated wakes, while no
/// one sends the thread anything else; then prints its reply, and says how it ended, as `t3 thread send --wait` does.
async fn finish(
    link: &mut Link,
    thread: &mut Thread,
    run: ItemId,
    follows_wakes: bool,
    json: bool,
) -> Result<Outcome, String> {
    let waited = loop {
        if let Some(waited) = waited(thread, run, follows_wakes) {
            break waited;
        }
        follow(link, thread).await?;
    };
    let id = thread.id;
    let (ended, status) = match waited {
        Waited::Ended(ended, status) => (ended, status),
        Waited::NeedsInput => (run, "waiting"),
    };
    let reply = (status == "completed").then(|| last_of(thread, ended, ItemKind::AssistantText)).flatten();
    let error = match status {
        "completed" | "waiting" => None,
        _ => last_of(thread, ended, ItemKind::Failure),
    };
    let printed = match json {
        true => Some(
            json!({"threadId": id.0, "runId": ended.0, "status": status, "reply": reply, "error": error}).to_string(),
        ),
        false => reply.clone(),
    };
    let failed = match waited {
        Waited::NeedsInput => {
            Some((2, format!("Thread {} is waiting for an answer. Open it in Null Code to respond.", id.0)))
        }
        Waited::Ended(..) if status != "completed" => {
            let reason = error.map_or(".".to_owned(), |error| format!(": {error}"));
            Some((1, format!("Thread {} stopped with status {status}{reason}", id.0)))
        }
        Waited::Ended(..) => None,
    };
    Ok(Outcome { printed, failed })
}

/// How waiting on `run` of `thread` has ended, if it has.
fn waited(thread: &Thread, run: ItemId, follows_wakes: bool) -> Option<Waited> {
    let runs = thread.runs();
    let Some(at) = runs.iter().position(|found| found.id == run) else {
        // Taken out of the queue, it leaves no trace.
        return Some(Waited::Ended(run, "cancelled"));
    };
    let own = &runs[at];
    let pending = thread.pending_requests() > 0;
    if !own.status.ended() {
        return pending.then_some(Waited::NeedsInput);
    }
    if !follows_wakes || own.status != RunStatus::Completed {
        return Some(Waited::Ended(run, own.status.name()));
    }
    // A run the daemon's wake opens is what the delegated work came to; one anyone else sent is another request.
    let woken = |later: &&Run| match later.status {
        RunStatus::Queued => !thread.users_waiting(later.id),
        _ => thread.items.get(later.items.start).is_some_and(|item| item.kind == ItemKind::Wake),
    };
    let later = &runs[at + 1..];
    let woke: Vec<&Run> = later.iter().take_while(woken).collect();
    let last = woke.iter().rev().find(|run| run.status.ended()).copied().unwrap_or(own);
    if woke.len() < later.len() || thread.settled() {
        return Some(Waited::Ended(last.id, last.status.name()));
    }
    pending.then_some(Waited::NeedsInput)
}

/// The text of the last item of `kind` in `run` of `thread`, if it has one.
fn last_of(thread: &Thread, run: ItemId, kind: ItemKind) -> Option<String> {
    let run = run_named(thread, run)?;
    thread.items[run.items].iter().rev().find(|item| item.kind == kind).map(|item| item.text.clone())
}

async fn show(daemon: Daemon<'_>, id: ThreadId, count: usize, json: bool) -> Result<Outcome, String> {
    let (_link, thread) = opened(daemon, id).await?;
    let runs = thread.runs();
    let run_of = |at: usize| runs.iter().find(|run| run.items.contains(&at)).map(|run| run.id.0);
    let positions: Vec<usize> = (0..thread.items.len()).filter(|&at| is_message(thread.items[at].kind)).collect();
    let latest = &positions[positions.len().saturating_sub(count)..];
    let messages: Vec<(&str, Option<u64>, &str)> = latest
        .iter()
        .map(|&at| {
            let item = &thread.items[at];
            let role = match item.kind {
                ItemKind::AssistantText => "assistant",
                ItemKind::Wake => "system",
                _ => "user",
            };
            (role, run_of(at), item.text.as_str())
        })
        .collect();
    // The latest run's error, where it ended without completing.
    let last = runs.iter().rfind(|run| run.status != RunStatus::Queued);
    let failed = last.filter(|run| run.status.ended() && run.status != RunStatus::Completed);
    let error = failed.and_then(|run| last_of(&thread, run.id, ItemKind::Failure));
    let detail = thread.detail();
    if json {
        let messages: Vec<Value> =
            messages.iter().map(|(role, run, text)| json!({"role": role, "runId": run, "text": text})).collect();
        return Ok(Outcome::printed(json!({"thread": detail, "messages": messages, "error": error}).to_string()));
    }
    let model = detail["model"].as_str().map_or(String::new(), |model| format!("/{model}"));
    let mut shown = vec![
        thread.title().into_owned(),
        format!("{}  {}  {}{model}", id.0, detail["status"].as_str().unwrap_or_default(), thread.agent),
    ];
    if thread.worktree {
        shown.push(format!("{}  {}", detail["branch"].as_str().unwrap_or("(no branch)"), thread.folder));
    }
    if thread.pending_requests() > 0 {
        shown.push(format!("Waiting for {} answer(s).", thread.pending_requests()));
    }
    if let Some(error) = error {
        shown.push(format!("Error: {error}"));
    }
    for (role, _, text) in messages {
        shown.push(format!("\n[{role}]\n{text}"));
    }
    Ok(Outcome::printed(shown.join("\n")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TestDirectory;
    use nullcode_protocol::{Choice, Question};
    use nullcoded::{Agent, Agents, FromUser, Git, LocalSocket, REPLY, Start, Store, Terminals, TestAgent, Turn};
    use nullcoded::{TurnFuture, serve};

    /// The test agent, but for the message "Ask.", which it answers with a question it waits on until interrupted.
    struct Asks(TestAgent);

    impl Agent for Asks {
        fn run_turn<'a>(&'a mut self, start: Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
            if start != Start::Message("Ask.") {
                return self.0.run_turn(start, turn);
            }
            Box::pin(async move {
                let choice = Choice { label: "Yes".to_owned(), description: String::new() };
                let question = Question {
                    header: "Go".to_owned(),
                    text: "Go on?".to_owned(),
                    choices: vec![choice],
                    several: false,
                };
                let _asking = turn.ask_questions(vec![question]);
                while turn.from_user().await != FromUser::Interrupt {}
                Ok(())
            })
        }
    }

    /// A script's `send --wait` prints the reply once its turn completes, and exits 2, with nothing to print, where the
    /// thread waits for an answer instead.
    #[test]
    fn a_send_that_waits_prints_the_reply_or_exits_2_on_a_question() {
        let places = TestDirectory::new("thread-command");
        let (socket, state, folder) =
            (places.socket("nullcoded.sock"), places.0.join("state"), places.0.join("folder"));
        std::fs::create_dir_all(&folder).unwrap();
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let store = Store::open(&state).unwrap();
        let listening = runtime.block_on(async { LocalSocket::bind(&socket) }).unwrap();
        let agents = Agents::new().register("test", |_, _| Box::new(Asks(TestAgent::default())));
        let terminals = Terminals::with_shell(["/bin/false"]);
        runtime.spawn(serve(listening, store, agents, Git::with_settings("/dev/null"), terminals, Vec::new()));
        let thread = runtime.block_on(async {
            let mut link = Link::connect(&socket).await.unwrap();
            let folder = folder.into_os_string().into_string().unwrap();
            let start = ClientMessage::Start {
                agent: None,
                folder,
                worktree: None,
                first: None,
                send_id: SendId::new().unwrap(),
            };
            link.tell(&start).await.unwrap();
            loop {
                if let DaemonMessage::Opened { thread } = link.next().await.unwrap() {
                    break thread.id;
                }
            }
        });
        let send = |message: &str| Command::Send { thread, message: message.to_owned(), wait: true, json: false };

        let replied = runtime.block_on(run(send("Say hello."), &socket, None));
        let asked = runtime.block_on(run(send("Ask."), &socket, None));

        assert_eq!((replied.printed.as_deref(), replied.failed), (Some(REPLY), None));
        assert_eq!(asked.printed, None);
        assert_eq!(asked.failed.map(|(code, _)| code), Some(2));
    }
}
