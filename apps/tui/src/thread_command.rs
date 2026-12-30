//! Scripts rely on exact output, so only plain text going to a terminal is cleaned for display.

use crate::fit::plain_text;
use lithium_client::data::runs::{Run, RunStatus, is_message};
use lithium_client::data::{ItemId, ItemKind, SendId, Thread, ThreadId};
use lithium_client::link::{Followed, Link, Opened};
use serde_json::{Value, json};
use std::io::{IsTerminal, Read};
use std::path::Path;

pub const HELP: &str = "\
Usage: lithium thread send [--on <machine>] <id> <message> [--wait] [--json]
       lithium thread show [--on <machine>] <id> [--messages <n>] [--json]

  send            Send or queue a message. Use - to read from stdin.
  show            Show the thread's title, status and latest messages.

  --on <machine>  Use a thread on a linked machine
  --wait          Print the reply. Exit 1 if incomplete or 2 if input is needed.
  --messages <n>  Show the last n messages (default 10)
  --json          Print JSON";

type Daemon<'a> = (&'a Path, Option<&'a str>);

#[derive(Debug, PartialEq, Eq)]
pub enum ThreadCommand {
    /// A `message` of `-` means what stdin holds.
    Send {
        thread: ThreadId,
        message: String,
        wait: bool,
        json: bool,
    },
    Show {
        thread: ThreadId,
        messages: usize,
        json: bool,
    },
}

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

pub fn command(args: &[&str]) -> Result<(Option<String>, ThreadCommand), String> {
    let Some((&action, rest)) = args.split_first() else {
        return Err("choose 'thread send' or 'thread show'".to_owned());
    };
    if !matches!(action, "send" | "show") {
        return Err(format!("unknown thread command '{action}'"));
    }
    let mut args = rest.iter().copied().peekable();
    let (mut given, mut json, mut wait, mut messages, mut on) = (Vec::new(), false, false, None, None);
    while let Some(arg) = args.next() {
        match arg {
            "--json" => json = true,
            "--on" => {
                on =
                    Some(args.next_if(|word| !word.starts_with("--")).ok_or("--on requires a machine name")?.to_owned())
            }
            "--wait" if action == "send" => wait = true,
            "--messages" if action == "show" => {
                let count = args.next().ok_or("--messages needs a number")?;
                messages = Some(count.parse().map_err(|_| "--messages needs a number".to_owned())?);
            }
            flag if flag.starts_with('-') && flag != "-" => return Err(format!("unknown option '{flag}'")),
            _ => given.push(arg),
        }
    }
    let thread = |id: &str| id.trim().parse().map(ThreadId).map_err(|_| format!("'{id}' is not a thread id."));
    let command = match (action, &given[..]) {
        ("send", [id, message]) => {
            ThreadCommand::Send { thread: thread(id)?, message: (*message).to_owned(), wait, json }
        }
        ("show", [id]) => ThreadCommand::Show { thread: thread(id)?, messages: messages.unwrap_or(10), json },
        ("send", _) => return Err("thread send requires a thread ID and a message".to_owned()),
        _ => return Err("thread show requires a thread ID".to_owned()),
    };
    Ok((on, command))
}

pub async fn run(command: ThreadCommand, path: &Path, on: Option<&str>) -> Outcome {
    match command {
        ThreadCommand::Send { thread, message, wait, json } => {
            let message = match read_message(message) {
                Ok(message) => message,
                Err(why) => return Outcome::failed(why),
            };
            send((path, on), thread, message, wait, json).await.unwrap_or_else(Outcome::failed)
        }
        ThreadCommand::Show { thread, messages, json } => {
            show((path, on), thread, messages, json).await.unwrap_or_else(Outcome::failed)
        }
    }
}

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

async fn open((path, on): Daemon<'_>, id: ThreadId) -> Result<(Link, Opened), String> {
    let link = match on {
        Some(on) => Link::connect_on(path, on).await,
        None => Link::connect(path).await,
    };
    let mut link = link.map_err(|error| error.to_string())?;
    let opened = link.open(id).await.map_err(|error| error.to_string())?;
    Ok((link, opened))
}

async fn follow(link: &mut Link, opened: &mut Opened) -> Result<Followed, String> {
    match link.follow(opened).await.map_err(|error| error.to_string())? {
        Followed::Gone => Err(format!("Thread {} was deleted.", opened.thread.id.0)),
        followed => Ok(followed),
    }
}

async fn send(daemon: Daemon<'_>, id: ThreadId, text: String, wait: bool, json: bool) -> Result<Outcome, String> {
    let (mut link, mut opened) = open(daemon, id).await?;
    let thread = &opened.thread;
    // Work already under way when the message is sent is not its to wait for.
    let follows_wakes = wait && thread.settled();
    // Held messages do not count: a message sent while none runs goes ahead of them.
    let queued = thread.running_turn.is_some() || thread.next_waiting().is_some();
    let send_id = SendId::new().map_err(|error| format!("cannot name the message: {error}"))?;
    link.send_message(id, text, send_id).await.map_err(|error| error.to_string())?;
    let run = loop {
        if let Some(run) = run_of(&opened.thread, send_id) {
            break run;
        }
        if let Followed::NotKept { send_id: kept, reason } = follow(&mut link, &mut opened).await?
            && kept == send_id
        {
            return Err(reason);
        }
    };
    if !wait {
        if json {
            let status = run_named(&opened.thread, run).map_or("cancelled", |run| run.status.name());
            let delivery = if queued { "queued" } else { "started" };
            let said =
                json!({"threadId": id.0, "messageId": run.0, "runId": run.0, "status": status, "delivery": delivery});
            return Ok(Outcome::printed(said.to_string()));
        }
        return Ok(Outcome::printed(if queued { "Queued." } else { "Sent." }.to_owned()));
    }
    finish(&mut link, &mut opened, run, follows_wakes, json).await
}

fn run_of(thread: &Thread, send_id: SendId) -> Option<ItemId> {
    let waiting = thread.waiting.iter().find(|message| message.send_id == Some(send_id)).map(|message| message.id);
    let sent = || thread.items.iter().find(|item| item.send_id == Some(send_id)).map(|item| item.id);
    waiting.or_else(sent)
}

fn run_named(thread: &Thread, id: ItemId) -> Option<Run> {
    thread.runs().into_iter().find(|run| run.id == id)
}

enum WaitOutcome {
    Ended(ItemId, &'static str),
    NeedsInput,
}

async fn finish(
    link: &mut Link,
    opened: &mut Opened,
    run: ItemId,
    follows_wakes: bool,
    json: bool,
) -> Result<Outcome, String> {
    let waited = loop {
        if let Some(waited) = waited(&opened.thread, run, follows_wakes) {
            break waited;
        }
        follow(link, opened).await?;
    };
    let thread = &opened.thread;
    let id = thread.id;
    let (ended, status) = match waited {
        WaitOutcome::Ended(ended, status) => (ended, status),
        WaitOutcome::NeedsInput => (run, "waiting"),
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
        false => reply.map(plain_text),
    };
    let failed = match waited {
        WaitOutcome::NeedsInput => {
            Some((2, format!("Thread {} is waiting for an answer. Open it in Lithium to respond.", id.0)))
        }
        WaitOutcome::Ended(..) if status != "completed" => {
            let reason = error.map_or(".".to_owned(), |error| format!(": {error}"));
            Some((1, format!("Thread {} stopped with status {status}{reason}", id.0)))
        }
        WaitOutcome::Ended(..) => None,
    };
    Ok(Outcome { printed, failed })
}

fn waited(thread: &Thread, run: ItemId, follows_wakes: bool) -> Option<WaitOutcome> {
    let runs = thread.runs();
    let Some(at) = runs.iter().position(|found| found.id == run) else {
        // A message taken out of the queue leaves no trace, so its run was cancelled.
        return Some(WaitOutcome::Ended(run, "cancelled"));
    };
    let own = &runs[at];
    let pending = thread.pending_requests() > 0;
    if !own.status.ended() {
        return pending.then_some(WaitOutcome::NeedsInput);
    }
    if !follows_wakes || own.status != RunStatus::Completed {
        return Some(WaitOutcome::Ended(run, own.status.name()));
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
        return Some(WaitOutcome::Ended(last.id, last.status.name()));
    }
    pending.then_some(WaitOutcome::NeedsInput)
}

fn last_of(thread: &Thread, run: ItemId, kind: ItemKind) -> Option<String> {
    let run = run_named(thread, run)?;
    thread.items[run.items].iter().rev().find(|item| item.kind == kind).map(|item| item.text.clone())
}

async fn show(daemon: Daemon<'_>, id: ThreadId, count: usize, json: bool) -> Result<Outcome, String> {
    let (_link, Opened { thread, .. }) = open(daemon, id).await?;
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
    let agent = if std::io::stdout().is_terminal() {
        lithium_client::models::provider_name(&thread.agent)
    } else {
        &thread.agent
    };
    let mut shown = vec![
        thread.title().into_owned(),
        format!("{}  {}  {agent}{model}", id.0, detail["status"].as_str().unwrap_or_default()),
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
    Ok(Outcome::printed(plain_text(shown.join("\n"))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TestDirectory;
    use lithium_protocol::request;
    use lithium_protocol::{Choice, Question};
    use lithiumd::{Agent, Agents, FromUser, Git, LocalSocket, REPLY, Store, Terminals, TestAgent, Turn, TurnStart};
    use lithiumd::{TurnFuture, serve};

    struct Asks(TestAgent);

    impl Agent for Asks {
        fn run_turn<'a>(&'a mut self, start: TurnStart<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
            if start != TurnStart::Message("Ask.") {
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

    #[test]
    fn a_send_that_waits_prints_the_reply_or_exits_2_on_a_question() {
        let places = TestDirectory::new("thread-command");
        let (socket, home, folder) = (places.socket("lithiumd.sock"), places.0.join("home"), places.0.join("folder"));
        std::fs::create_dir_all(&folder).unwrap();
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let store = Store::open(&home).unwrap();
        let listening = runtime.block_on(async { LocalSocket::bind(&socket) }).unwrap();
        let agents = Agents::new().register("test", |_, _| Box::new(Asks(TestAgent::new(std::time::Duration::ZERO))));
        let terminals = Terminals::with_shell(["/bin/false"]);
        runtime.spawn(serve(
            listening,
            store,
            agents,
            Git::with_settings("/dev/null"),
            terminals,
            Vec::new(),
            lithiumd::SleepRequests::Disabled,
        ));
        let thread = runtime.block_on(async {
            let mut link = Link::connect(&socket).await.unwrap();
            let folder = folder.into_os_string().into_string().unwrap();
            let start = request::Start {
                selection: None,
                agent: None,
                folder,
                worktree: None,
                first: None,
                send_id: SendId::new().unwrap(),
            };
            link.call(start).await.unwrap();
            link.list().await.unwrap().1[0].id
        });
        let send = |message: &str| ThreadCommand::Send { thread, message: message.to_owned(), wait: true, json: false };

        let replied = runtime.block_on(run(send("Say hello."), &socket, None));
        let asked = runtime.block_on(run(send("Ask."), &socket, None));

        assert_eq!((replied.printed.as_deref(), replied.failed), (Some(REPLY), None));
        assert_eq!(asked.printed, None);
        assert_eq!(asked.failed.map(|(code, _)| code), Some(2));
    }
}
