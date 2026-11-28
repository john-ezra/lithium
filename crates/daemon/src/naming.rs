//! A thread's title, written by the user's provider as T3 Code has its text generation write one: from the thread's
//! first message as the user sends it, in place of the first line the thread is titled by until then, and from its
//! conversation again as the user asks, each in the words T3 Code asks in.

use crate::attachments::Attached;
use crate::daemon::Daemon;
use crate::thread::Thread;
use crate::writer::{Asked, Kind, Writer, limited};
use nullcode_protocol::{Attachment, SendId};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

/// The title a provider gives a thread it finds nothing to title by, which T3 Code takes as no title.
const NEW_THREAD: &str = "New thread";

const TITLE_KEYS: &[(&str, Kind)] = &[("title", Kind::Text), ("needsRefinement", Kind::Flag)];

/// How many times a first title is tried again once it fails, the first after [`FIRST_RETRY`] and each after twice
/// as long as the one before, as T3 Code tries; a title the user asks for is not tried again.
const TITLE_RETRIES: u32 = 2;
const FIRST_RETRY: Duration = Duration::from_secs(2);

const MOST_TITLE: usize = 120;
const MOST_FAILURE: usize = 300;
/// The most of a message a title is written from.
const MOST_CONTEXT: usize = 8_000;
const TRUNCATED: &str = "\n[Content truncated]\n";

/// A title the thread has asked to be written, numbered among the thread's, so that one asked for later, or a title
/// the user gives in the meantime, has what it comes to go nowhere.
pub(crate) struct Titling {
    pub(crate) request: u64,
    pub(crate) from: TitledFrom,
}

/// What a title is written from.
pub(crate) enum TitledFrom {
    /// The thread's first message, as the user sent it.
    First { text: String, attachments: Vec<Attachment> },
}

/// What writing a title came to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Titled {
    Renamed(String),
    /// The provider found no better title than the thread's.
    Kept,
    /// No title was written, for this reason, in words for the user.
    Failed(String),
}

/// Has the user's provider title `thread` from the user's message `send_id`, as it is sent, if it is the thread's
/// first, as [`Thread::begin_title`] says, while the thread goes on. A daemon that cannot write with the provider the
/// user chose, which only one built without it is, titles nothing.
pub(crate) fn title_first(daemon: &Arc<Daemon>, thread: &Arc<Thread>, send_id: SendId) {
    let writer = daemon.writer();
    if !writer.can_write() {
        return;
    }
    let Some(titling) = thread.begin_title(send_id) else { return };
    let (daemon, thread) = (Arc::clone(daemon), Arc::clone(thread));
    tokio::spawn(async move { title(&daemon, &thread, &writer, titling).await });
}

/// Has the provider `writer` names write `thread`'s title as `titling` asks, and gives it the title, if the title is
/// still the one the thread asks for, returning what the writing came to; or `None` where the thread asked for
/// another since, or the user titled it.
pub(crate) async fn title(daemon: &Daemon, thread: &Thread, writer: &Writer, titling: Titling) -> Option<Titled> {
    let retries = TITLE_RETRIES;
    let (mut tried, mut wait) = (0, FIRST_RETRY);
    let came_to = loop {
        if !thread.is_titling(titling.request) {
            return None;
        }
        match attempt(daemon, thread, writer, &titling.from).await {
            Ok(came_to) => break came_to,
            Err(_) if tried < retries => {
                tokio::time::sleep(wait).await;
                (tried, wait) = (tried + 1, wait * 2);
            }
            Err(error) => break Titled::Failed(failure(&error)),
        }
    };
    thread.titled(titling.request, &came_to).then_some(came_to)
}

/// Writes the title once. The error says, for the user, why the provider wrote none, which is worth trying again.
async fn attempt(daemon: &Daemon, thread: &Thread, writer: &Writer, from: &TitledFrom) -> Result<Titled, String> {
    let Some(project) = daemon.project(thread.project()) else {
        return Ok(Titled::Failed("This thread's project no longer exists.".to_owned()));
    };
    let TitledFrom::First { text: message, attachments } = from;
    if message.is_empty() && attachments.is_empty() {
        return Ok(Titled::Failed("This thread has no messages to title yet.".to_owned()));
    }
    // A worktree removed by hand leaves the thread's folder gone, where no provider's program can start.
    let folder = thread.folder();
    let folder = if Path::new(&folder).is_dir() { folder } else { project.folder.clone() };
    let attached = attachments.iter().filter_map(|attachment| Attached::of(daemon.store(), attachment));
    let attached: Vec<Attached> = attached.collect();
    let prompt = title_prompt(message, &project.title, &attached);
    let asked = Asked { prompt, keys: TITLE_KEYS, images: attached, apart: true };
    let written = writer.write(Path::new(&folder), &asked).await?;
    let title = sanitized(written["title"].as_str().unwrap_or_default());
    // Some models answer with the schema's key in place of a title.
    if title.to_lowercase() == "title" {
        return Err("The model returned the placeholder title \"title\".".to_owned());
    }
    Ok(if title == NEW_THREAD { Titled::Kept } else { Titled::Renamed(title) })
}

/// What the provider is asked for a thread's title, as T3 Code asks: from its first message.
fn title_prompt(message: &str, project: &str, attached: &[Attached]) -> String {
    let message = limit_message(message, MOST_CONTEXT);
    let mut prompt = format!("{}\n\nUser message:\n{message}", first_title_prompt(project));
    let lines: Vec<String> = attached
        .iter()
        .map(|attached| format!("- {} ({}, {} bytes)", attached.name, attached.media_type, attached.size))
        .collect();
    if !lines.is_empty() {
        prompt += &format!("\n\nAttachment metadata:\n{}", limited(&lines.join("\n"), 4_000));
    }
    prompt
}

/// The rule that keeps the project's name, which the list shows beside the title, out of it.
fn avoid_rule(project: &str, others: &str) -> String {
    match project.trim() {
        "" => format!("- Avoid project names already visible in the UI, {others}."),
        name => format!(
            "- Never include the project name ({}); the UI already shows it next to the title. Avoid {others}.",
            serde_json::to_string(name).expect("a string is JSON")
        ),
    }
}

fn first_title_prompt(project: &str) -> String {
    format!(
        r#"Generate a title that will help the user recognize this Null Code thread weeks later.
Return JSON with keys title and needsRefinement.
Set needsRefinement to true only if the subject is still unknown, such as an unresolved link, "fix this", or an unexplained attachment. Otherwise set it to false.

Before answering, silently reduce the request to:
- Subject: What system, feature, or problem is this really about?
- Outcome: What does the user ultimately want to understand or change?
- Incidental instructions: What only describes how the agent should do the work?

Title the subject and outcome. Discard incidental instructions.

Editorial rules:
- 3-8 words, fewer than 40 characters.
- Use a compact noun phrase or clear action phrase.
- Capture the umbrella goal when the request lists several symptoms or steps.
- When asked about thread behavior, never include the referenced titles' topics. "[Fix login] why didn't this thread start?" means "Thread Startup Failure". Use linked topics only for requests about that work.
- Name the product change, not the mock, plan, report, branch, or PR used to produce it.
- Models, subagents, tools, output formats, and monitoring instructions do not belong in the title unless they are themselves the topic.
- For reviews, name what is being reviewed and the relevant concern. Avoid generic titles such as "Review PR 123" when linked or attached context reveals the subject.
- For research, name the question domain rather than the requested research process.
- Do not claim the work is complete.
- Do not copy and truncate the user's message.
{}
- Use attached images as primary context for UI issues.
- When a URL or attachment is the only source of the subject, use available tools to inspect it directly.
- Local git history is not evidence of what a linked PR or issue is about. Never title the thread after branch names, commit messages, or merged commits found in the checkout.
- If a linked PR or issue cannot be read, fall back to the user's stated action plus its number, such as "Take Over PR 8588". This is the one case where a PR or issue number belongs in the title."#,
        avoid_rule(project, "quotes, labels, filler, and trailing punctuation")
    )
}

/// `text`, cut in its middle to `budget` characters where it is longer, saying so there.
fn limit_message(text: &str, budget: usize) -> String {
    let length = text.chars().count();
    if length <= budget {
        return text.to_owned();
    }
    let marker = TRUNCATED.chars().count();
    if budget <= marker {
        return String::new();
    }
    let available = budget - marker;
    let (head, tail) = (available.div_ceil(2), available / 2);
    let head: String = text.chars().take(head).collect();
    let tail: String = text.chars().skip(length - tail).collect();
    format!("{head}{TRUNCATED}{tail}")
}

/// The title in what the provider wrote, as T3 Code takes it: the title of a JSON object written in its place, its
/// first line, without quotes around it or runs of spaces in it, cut to [`MOST_TITLE`] characters with an ellipsis
/// where it is longer, or [`NEW_THREAD`] where it is empty.
fn sanitized(raw: &str) -> String {
    let decoded = serde_json::from_str::<serde_json::Value>(raw).ok();
    let decoded = decoded.as_ref().and_then(|value| value.get("title")?.as_str());
    let line = decoded.unwrap_or(raw).trim().lines().next().unwrap_or_default().trim();
    let quoted = line.len() >= 2
        && line.chars().next().is_some_and(|quote| "'\"`".contains(quote) && line.ends_with(quote))
        && !line[1..line.len() - 1].contains(&line[..1]);
    let line = if quoted { &line[1..line.len() - 1] } else { line };
    let normalized = line.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.is_empty() {
        return NEW_THREAD.to_owned();
    }
    if normalized.chars().count() <= MOST_TITLE {
        return normalized;
    }
    let cut: String = normalized.chars().take(MOST_TITLE - 3).collect();
    format!("{}...", cut.trim_end())
}

/// What the user is told of a title that failed: the last line of why, cut to [`MOST_FAILURE`] characters.
fn failure(error: &str) -> String {
    let Some(line) = error.lines().map(str::trim).rev().find(|line| !line.is_empty()) else {
        return "Title generation failed.".to_owned();
    };
    match line.chars().count() <= MOST_FAILURE {
        true => line.to_owned(),
        false => format!("{}…", line.chars().take(MOST_FAILURE - 1).collect::<String>()),
    }
}
