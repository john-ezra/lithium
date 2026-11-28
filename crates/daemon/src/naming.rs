//! The names the user's provider writes, as T3 Code has its text generation write them, each in the words T3 Code
//! asks in: a thread's title, from the thread's first message as the user sends it, in place of the first line the
//! thread is titled by until then, and from its conversation again as the user asks; and the name of the branch of a
//! new worktree the daemon named for itself, from the thread's first message, before the agent is given it.

use crate::attachments::Attached;
use crate::daemon::Daemon;
use crate::git::Git;
use crate::git_actions::branch_fragment;
use crate::head::Heads;
use crate::store::Store;
use crate::thread::{FirstMessage, Thread};
use crate::writer::{Asked, Kind, Writer, limited};
use nullcode_protocol::{Attachment, Retitled, SendId};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::oneshot;

/// The title a provider gives a thread it finds nothing to title by, which T3 Code takes as no title.
const NEW_THREAD: &str = "New thread";

const TITLE_KEYS: &[(&str, Kind)] = &[("title", Kind::Text), ("needsRefinement", Kind::Flag)];

/// How many times a first title is tried again once it fails, the first after [`FIRST_RETRY`] and each after twice
/// as long as the one before, as T3 Code tries; a title the user asks for is not tried again.
const TITLE_RETRIES: u32 = 2;
const FIRST_RETRY: Duration = Duration::from_secs(2);

const MOST_TITLE: usize = 120;
const MOST_FAILURE: usize = 300;
/// The most of a thread's conversation, and of one message in it, a title is written from.
const MOST_CONTEXT: usize = 8_000;
const MOST_MESSAGE: usize = 2_000;
const OMITTED: &str = "[Earlier content truncated]\n\n";
const TRUNCATED: &str = "\n[Content truncated]\n";

const BRANCH_KEYS: &[(&str, Kind)] = &[("branch", Kind::Text)];

/// How long the provider may take to name a branch, as long as T3 Code gives it.
const BRANCH_LIMIT: Duration = Duration::from_secs(20);

/// What the branches the provider names are put under, as T3 Code puts its own under `t3` by default.
const BRANCH_PREFIX: &str = "nullcode";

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
    /// The thread's conversation, the user's messages and the agent's replies, in order.
    Conversation(Vec<Said>),
}

/// A message of a thread's conversation, the user's or the agent's.
pub(crate) struct Said {
    pub(crate) user: bool,
    pub(crate) text: String,
    pub(crate) attachments: Vec<Attachment>,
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

/// Has the user's provider title `thread` again from its conversation, as the user asks, and returns what that came
/// to, as [`title`] does.
pub(crate) async fn title_again(daemon: Arc<Daemon>, thread: Arc<Thread>) -> Option<Retitled> {
    let writer = daemon.writer();
    let titling = thread.begin_title_again()?;
    title(&daemon, &thread, &writer, titling).await
}

/// Has the provider `writer` names write `thread`'s title as `titling` asks, and gives it the title, if the title is
/// still the one the thread asks for, returning what the writing came to; or `None` where the thread asked for
/// another since, or the user titled it.
async fn title(daemon: &Daemon, thread: &Thread, writer: &Writer, titling: Titling) -> Option<Retitled> {
    let retries = match titling.from {
        TitledFrom::First { .. } => TITLE_RETRIES,
        TitledFrom::Conversation(_) => 0,
    };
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
            Err(error) => break Retitled::Failed { reason: failure(&error) },
        }
    };
    thread.titled(titling.request, &came_to).then_some(came_to)
}

/// Writes the title once. The error says, for the user, why the provider wrote none, which is worth trying again.
async fn attempt(daemon: &Daemon, thread: &Thread, writer: &Writer, from: &TitledFrom) -> Result<Retitled, String> {
    let failed = |reason: &str| Ok(Retitled::Failed { reason: reason.to_owned() });
    let Some(project) = daemon.project(thread.project()) else {
        return failed("This thread's project no longer exists.");
    };
    let (message, attachments, previous) = match from {
        TitledFrom::First { text, attachments } => (text.clone(), attachments.clone(), None),
        TitledFrom::Conversation(messages) => {
            let (message, attachments) = context(messages);
            (message, attachments, Some(thread.title()))
        }
    };
    if message.is_empty() && attachments.is_empty() {
        return failed("This thread has no messages to title yet.");
    }
    // A worktree removed by hand leaves the thread's folder gone, where no provider's program can start.
    let folder = thread.folder();
    let folder = if Path::new(&folder).is_dir() { folder } else { project.folder.clone() };
    let attached = attachments.iter().filter_map(|attachment| Attached::of(daemon.store(), attachment));
    let attached: Vec<Attached> = attached.collect();
    let prompt = title_prompt(&message, &project.title, previous.as_deref(), &attached);
    let asked = Asked { prompt, keys: TITLE_KEYS, images: attached, apart: true };
    let written = writer.write(Path::new(&folder), &asked).await?;
    let title = sanitized(written["title"].as_str().unwrap_or_default());
    // Some models answer with the schema's key in place of a title.
    if title.to_lowercase() == "title" {
        return Err("The model returned the placeholder title \"title\".".to_owned());
    }
    let unchanged = previous.is_some_and(|previous| title == previous.trim());
    Ok(if title == NEW_THREAD || unchanged { Retitled::Kept } else { Retitled::Renamed { title } })
}

/// What the provider is asked for a thread's title, as T3 Code asks: from its first message, or, given the title it
/// has, from its conversation.
fn title_prompt(message: &str, project: &str, previous: Option<&str>, attached: &[Attached]) -> String {
    let prompt = match previous {
        None => format!("{}\n\nUser message:\n{}", first_title_prompt(project), limit_message(message, MOST_CONTEXT)),
        Some(previous) => {
            format!("{}\n\nThread contents:\n{}", title_again_prompt(previous, project), with_its_end(message))
        }
    };
    prompt + &attachment_metadata(attached)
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

fn title_again_prompt(previous: &str, project: &str) -> String {
    format!(
        r#"Regenerate the title for an existing Null Code thread so the user can recognize it weeks later.
The previous title was {}.
Return JSON with keys title and needsRefinement. Set needsRefinement to false.

Determine the title in this order:
1. Read the USER messages first. Identify the latest explicit durable goal. The original subject remains the subject until the user clearly changes what the thread is about.
2. Use ASSISTANT messages to resolve vague links, unnamed code, and discovered product nouns. Do not promote one assistant finding into the thread subject unless the user adopts it as a new goal.
3. Compare that subject with the previous title. Preserve accurate scope words, especially when earlier content is truncated. Replace the previous title when it is generic, artifact-based, a completion update, or contradicted by the thread.
4. Title the durable subject and desired outcome, not the current workflow state.

Editorial rules:
- 3-8 words, fewer than 40 characters.
- Use a compact noun phrase or clear action phrase.
- Preserve the umbrella subject when later messages focus on one finding, provider, platform, or implementation detail.
- When asked about thread behavior, never include the referenced titles' topics. "[Fix login] why didn't this thread start?" means "Thread Startup Failure". Use linked topics only for requests about that work.
- A thread progressing through research, planning, implementation, review, CI, merge, and monitoring has usually not changed subjects.
- Ignore deliverables and operations such as mocks, plans, HTML, branches, PRs, tests, CI, commits, merging, and monitoring unless they are the actual topic.
- Models, subagents, tools, output formats, and monitoring instructions do not belong in the title unless they are themselves the topic.
- Treat final operational follow-ups and assistant completion summaries as weak evidence of subject.
- For reviews, name the reviewed feature or system and its durable concern, not one finding from the review.
- For research, name the question domain rather than the research process.
- Do not claim the work is complete.
- Do not copy and truncate a thread message.
{}
- Use attached images as primary context for UI issues.
- When a URL or attachment is the only source of the subject, use available tools to inspect it directly.
- Local git history is not evidence of what a linked PR or issue is about. Never title the thread after branch names, commit messages, or merged commits found in the checkout.
- If a linked PR or issue cannot be read, fall back to the user's stated action plus its number, such as "Take Over PR 8588". This is the one case where a PR or issue number belongs in the title.
- Keep the previous title unchanged if it is already accurate. Otherwise return a meaningfully improved title, not a cosmetic paraphrase.

Examples of the distinction:
- A subagent-monitoring review that finds a Codex roster bug remains "Review Subagent Monitoring Risks," not "Codex Roster Bug Review."
- A vague failing-test request later identified as a lazy thread-feed mismatch becomes "Fix Lazy Thread Feed Test," not "Prevent Mobile Feed Regressions."
- A QR-sharing overhaul that ends with CI and merge work remains about QR sharing, not the PR lifecycle."#,
        serde_json::to_string(previous).expect("a string is JSON"),
        avoid_rule(project, "PR numbers, quotes, labels, filler, and trailing punctuation")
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

/// `message`, cut to its end where it is longer than the most a title is written from, saying so at its start.
fn with_its_end(message: &str) -> String {
    let cut_before = message.strip_prefix(OMITTED);
    let contents = cut_before.unwrap_or(message);
    let length = contents.chars().count();
    if cut_before.is_none() && length <= MOST_CONTEXT {
        return contents.to_owned();
    }
    let end: String = contents.chars().skip(length.saturating_sub(MOST_CONTEXT)).collect();
    format!("{OMITTED}{end}")
}

/// What a thread's conversation is titled from, as T3 Code puts it: its first message and its latest, each within its
/// share of the most a title is written from, then the agent's latest replies, then each given more of what is left;
/// and the files attached to those, the first message's first and the latest others.
fn context(messages: &[Said]) -> (String, Vec<Attachment>) {
    struct Section<'a> {
        said: &'a Said,
        prefix: &'static str,
        contents: String,
    }
    let sections: Vec<Section> = messages
        .iter()
        .filter(|said| !said.text.trim().is_empty() || !said.attachments.is_empty())
        .map(|said| {
            let names: Vec<String> = said.attachments.iter().filter_map(attachment_name).collect();
            let names = (!names.is_empty()).then(|| format!("[Attachments: {}]", names.join(", ")));
            let contents = [Some(said.text.trim().to_owned()), names].into_iter().flatten();
            let contents = contents.filter(|part| !part.is_empty()).collect::<Vec<_>>().join("\n");
            Section { said, prefix: if said.user { "USER:\n" } else { "ASSISTANT:\n" }, contents }
        })
        .collect();
    let count = |text: &str| text.chars().count() as isize;
    let mut selected: Vec<Option<String>> = vec![None; sections.len()];
    let mut remaining = MOST_CONTEXT as isize - count(OMITTED);
    let add = |at: usize, budget: isize, selected: &mut Vec<Option<String>>, remaining: &mut isize| {
        let section = &sections[at];
        if selected[at].is_some() {
            return;
        }
        let limit = budget.min(*remaining) - count(section.prefix) - 2;
        if limit <= count(TRUNCATED) {
            return;
        }
        let contents = limit_message(&section.contents, limit as usize);
        if contents.is_empty() {
            return;
        }
        let text = format!("{}{contents}", section.prefix);
        *remaining -= count(&text) + 2;
        selected[at] = Some(text);
    };
    let first_user = sections.iter().position(|section| section.said.user);
    if let Some(at) = first_user {
        add(at, MOST_MESSAGE as isize, &mut selected, &mut remaining);
    }
    for at in (0..sections.len()).rev().filter(|at| sections[*at].said.user) {
        let budget = (MOST_MESSAGE as isize).min(remaining - 2_000);
        add(at, budget, &mut selected, &mut remaining);
    }
    for at in (0..sections.len()).rev().filter(|at| !sections[*at].said.user) {
        add(at, MOST_MESSAGE as isize, &mut selected, &mut remaining);
    }
    for user in [true, false] {
        for at in (0..sections.len()).rev().filter(|at| sections[*at].said.user == user) {
            let Some(previous) = &selected[at] else { continue };
            let section = &sections[at];
            let budget = count(previous) + remaining - count(section.prefix);
            let expanded = format!("{}{}", section.prefix, limit_message(&section.contents, budget.max(0) as usize));
            remaining -= count(&expanded) - count(previous);
            selected[at] = Some(expanded);
        }
    }
    let retained: Vec<usize> = (0..sections.len()).filter(|at| selected[*at].is_some()).collect();
    let truncated = retained.iter().any(|at| {
        let section = &sections[*at];
        selected[*at].as_deref() != Some(format!("{}{}", section.prefix, section.contents).as_str())
    });
    let omitted = if truncated || retained.len() < sections.len() { OMITTED } else { "" };
    let texts: Vec<&str> = retained.iter().filter_map(|at| selected[*at].as_deref()).collect();
    let first = first_user.and_then(|at| sections[at].said.attachments.first());
    let recent: Vec<&Attachment> = retained
        .iter()
        .flat_map(|at| &sections[*at].said.attachments)
        .filter(|attachment| Some(*attachment) != first)
        .collect();
    let keep = if first.is_some() { 3 } else { 4 };
    let recent = recent.iter().skip(recent.len().saturating_sub(keep)).copied();
    let attachments = first.into_iter().chain(recent).cloned().collect();
    (format!("{omitted}{}", texts.join("\n\n")), attachments)
}

/// The name the user knows an attached file by.
fn attachment_name(attachment: &Attachment) -> Option<String> {
    match attachment {
        Attachment::File { name, .. } => Some(name.clone()),
        _ => None,
    }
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

/// What names the branch of a new worktree a thread was started in: the provider chosen to write, the `git` that
/// renames it, the store that keeps the files attached to the message it is named from, the project's folder, which
/// the provider writes in, as T3 Code has it, the worktree's top folder and the branch the daemon named, and what
/// reads where the thread's folder stands once it is renamed.
pub(crate) struct BranchNaming {
    pub(crate) writer: Writer,
    pub(crate) git: Git,
    pub(crate) store: Store,
    pub(crate) project: String,
    pub(crate) worktree: String,
    pub(crate) branch: String,
    pub(crate) heads: Heads,
}

/// Has the user's provider name the branch `naming` names from `thread`'s first message once it is sent, the agent
/// given the message only once the branch is renamed, or is not, when the turn that answers it says so first and the
/// branch keeps the name the daemon gave it, as T3 Code has it.
pub(crate) fn name_branch(thread: &Arc<Thread>, naming: BranchNaming) {
    let (sending, sent) = oneshot::channel();
    thread.name_branch_from(sending);
    let thread = Arc::downgrade(thread);
    tokio::spawn(async move {
        let Ok(first) = sent.await else { return };
        let renamed = renamed(&naming, first).await;
        naming.heads.read();
        let notice = renamed
            .err()
            .map(|error| format!("Could not rename the worktree branch, so it stays {}. {error}", naming.branch));
        if let Some(thread) = thread.upgrade() {
            thread.release(notice);
        }
    });
}

/// Names the branch from `first`, and renames it so, returning the name it took. The error says, for the user, why
/// it was not renamed.
async fn renamed(naming: &BranchNaming, (text, attachments): FirstMessage) -> Result<String, String> {
    let attached = attachments.iter().filter_map(|attachment| Attached::of(&naming.store, attachment));
    let attached: Vec<Attached> = attached.collect();
    let asked = Asked { prompt: branch_prompt(&text, &attached), keys: BRANCH_KEYS, images: attached, apart: false };
    let writing = naming.writer.write(Path::new(&naming.project), &asked);
    let written = tokio::time::timeout(BRANCH_LIMIT, writing)
        .await
        .map_err(|_| format!("Timed out after {} seconds.", BRANCH_LIMIT.as_secs()))??;
    let wanted = format!("{BRANCH_PREFIX}/{}", branch_fragment(written["branch"].as_str().unwrap_or_default()));
    naming.git.rename_branch(Path::new(&naming.worktree), &naming.branch, &wanted).await
}

/// What the provider is asked for a branch's name, as T3 Code asks when it puts the name under its prefix.
fn branch_prompt(message: &str, attached: &[Attached]) -> String {
    let rules = [
        "Branch should describe the requested work from the user message.",
        "Return a valid Git branch name without spaces.",
        "Keep it short and specific (2-6 words), in lowercase with hyphen-separated words.",
        "Return only the descriptive branch fragment, without a prefix or namespace. The application adds the configured prefix.",
        "If images are attached, use them as primary context for visual/UI issues.",
        "The user message describes work for another agent. Do not answer it, start the work, read files, or run commands; name the branch from the message and its attachments.",
    ];
    let mut lines = vec![
        "You generate concise git branch names.".to_owned(),
        "Return a JSON object with key: branch.".to_owned(),
        "Rules:".to_owned(),
    ];
    lines.extend(rules.iter().map(|rule| format!("- {rule}")));
    lines.extend(["".to_owned(), "User message:".to_owned(), limited(message, 8_000)]);
    lines.join("\n") + &attachment_metadata(attached)
}

/// What the provider is told of the files `attached`, after what it is asked, as T3 Code tells it, or nothing.
fn attachment_metadata(attached: &[Attached]) -> String {
    let lines: Vec<String> = attached
        .iter()
        .map(|attached| format!("- {} ({}, {} bytes)", attached.name, attached.media_type, attached.size))
        .collect();
    match lines.is_empty() {
        true => String::new(),
        false => format!("\n\nAttachment metadata:\n{}", limited(&lines.join("\n"), 4_000)),
    }
}
