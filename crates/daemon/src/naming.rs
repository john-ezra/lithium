use crate::attachments::Attached;
use crate::daemon::Daemon;
use crate::git::Git;
use crate::git_actions::branch_fragment;
use crate::rereads::Rereads;
use crate::store::Store;
use crate::thread::{FirstMessage, Thread};
use crate::writer::{Kind, WriteRequest, Writer, Writers, limited};
use lithium_protocol::{At, Attachment, Failure, Retitled, SendId};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::oneshot;

/// The title a provider gives a thread it finds nothing to title by, taken as no title.
const NEW_THREAD: &str = "New thread";

const TITLE_KEYS: &[(&str, Kind)] = &[("title", Kind::Text), ("needsRefinement", Kind::Flag)];

/// Each retry waits twice as long as the one before. A title the user asks for is not tried again.
const TITLE_RETRIES: u32 = 2;
const FIRST_RETRY: Duration = Duration::from_secs(2);

const MOST_TITLE: usize = 120;
const MOST_FAILURE: usize = 300;
const MOST_CONTEXT: usize = 8_000;
const MOST_MESSAGE: usize = 2_000;
const OMITTED: &str = "[Earlier content truncated]\n\n";
const TRUNCATED: &str = "\n[Content truncated]\n";

const BRANCH_KEYS: &[(&str, Kind)] = &[("branch", Kind::Text)];

const BRANCH_LIMIT: Duration = Duration::from_secs(20);

const BRANCH_PREFIX: &str = "lithium";

/// Numbered so that a later request, or a title the user gives meanwhile, sends what this one comes to nowhere.
pub(crate) struct TitleRequest {
    pub(crate) request: u64,
    pub(crate) from: TitledFrom,
}

pub(crate) enum TitledFrom {
    First { text: String, attachments: Vec<Attachment> },
    Conversation(Vec<ConversationMessage>),
}

pub(crate) struct ConversationMessage {
    pub(crate) user: bool,
    pub(crate) text: String,
    pub(crate) attachments: Vec<Attachment>,
}

/// Returns where the thread showed it begun, if it was; the title comes later.
pub(crate) fn title_first(daemon: &Arc<Daemon>, thread: &Arc<Thread>, send_id: SendId, agent: &str) -> At {
    let writer = daemon.writers().for_agent(agent);
    if !writer.can_write() {
        return At::default();
    }
    let Some((titling, at)) = thread.titling().begin(send_id) else { return At::default() };
    let (daemon, thread) = (Arc::clone(daemon), Arc::clone(thread));
    tokio::spawn(async move { title(&daemon, &thread, &writer, titling).await });
    at
}

/// What the provider's title came to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TitleOutcome {
    Renamed {
        title: String,
    },
    /// The provider found no better title, so the thread keeps its own.
    Kept,
    Failed {
        reason: String,
    },
}

/// With where the title, or that none came, took effect; nothing where it was overtaken, and the change that overtook it
/// says so.
pub(crate) async fn title_again(daemon: Arc<Daemon>, thread: Arc<Thread>) -> (Result<Retitled, Failure>, At) {
    let Some((agent, titling)) = thread.titling().begin_again() else {
        return (Err(Failure::not_found(crate::daemon::no_such_thread(thread.id()))), At::default());
    };
    let writer = daemon.writers().for_agent(&agent);
    match title(&daemon, &thread, &writer, titling).await {
        Some((TitleOutcome::Renamed { .. }, at)) => (Ok(Retitled::Renamed), at),
        Some((TitleOutcome::Kept, at)) => (Ok(Retitled::Kept), at),
        Some((TitleOutcome::Failed { reason }, at)) => (Err(Failure::failed(reason)), at),
        None => (Ok(Retitled::Overtaken), At::default()),
    }
}

/// `None` where the thread asked for another title since, or the user titled it.
async fn title(daemon: &Daemon, thread: &Thread, writer: &Writer, titling: TitleRequest) -> Option<(TitleOutcome, At)> {
    let retries = match titling.from {
        TitledFrom::First { .. } => TITLE_RETRIES,
        TitledFrom::Conversation(_) => 0,
    };
    let (mut tried, mut wait) = (0, FIRST_RETRY);
    let came_to = loop {
        if !thread.titling().is_current(titling.request) {
            return None;
        }
        match attempt(daemon, thread, writer, &titling.from).await {
            Ok(came_to) => break came_to,
            Err(_) if tried < retries => {
                tokio::time::sleep(wait).await;
                (tried, wait) = (tried + 1, wait * 2);
            }
            Err(error) => break TitleOutcome::Failed { reason: failure(&error) },
        }
    };
    let at = thread.titling().titled(titling.request, &came_to)?;
    Some((came_to, at))
}

/// An error is worth trying again, and says, for the user, why the provider wrote no title.
async fn attempt(daemon: &Daemon, thread: &Thread, writer: &Writer, from: &TitledFrom) -> Result<TitleOutcome, String> {
    let failed = |reason: &str| Ok(TitleOutcome::Failed { reason: reason.to_owned() });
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
    let asked = WriteRequest { prompt, keys: TITLE_KEYS, images: attached, apart: true };
    let written = writer.write(Path::new(&folder), &asked).await?;
    let title = sanitized(written["title"].as_str().unwrap_or_default());
    // Some models answer with the schema's key in place of a title.
    if title.to_lowercase() == "title" {
        return Err("The model returned the placeholder title \"title\".".to_owned());
    }
    let unchanged = previous.is_some_and(|previous| title == previous.trim());
    Ok(if title == NEW_THREAD || unchanged { TitleOutcome::Kept } else { TitleOutcome::Renamed { title } })
}

fn title_prompt(message: &str, project: &str, previous: Option<&str>, attached: &[Attached]) -> String {
    let prompt = match previous {
        None => format!("{}\n\nUser message:\n{}", first_title_prompt(project), limit_message(message, MOST_CONTEXT)),
        Some(previous) => {
            format!("{}\n\nThread contents:\n{}", title_again_prompt(previous, project), with_its_end(message))
        }
    };
    prompt + &attachment_metadata(attached)
}

/// The list shows the project's name beside the title, so the title leaves it out.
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
        r#"Generate a title that will help the user recognize this Lithium thread weeks later.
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
        r#"Regenerate the title for an existing Lithium thread so the user can recognize it weeks later.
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

fn context(messages: &[ConversationMessage]) -> (String, Vec<Attachment>) {
    struct Section<'a> {
        said: &'a ConversationMessage,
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

fn attachment_name(attachment: &Attachment) -> Option<String> {
    match attachment {
        Attachment::File { name, .. } => Some(name.clone()),
        _ => None,
    }
}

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

fn failure(error: &str) -> String {
    let Some(line) = error.lines().map(str::trim).rev().find(|line| !line.is_empty()) else {
        return "Title generation failed.".to_owned();
    };
    match line.chars().count() <= MOST_FAILURE {
        true => line.to_owned(),
        false => format!("{}…", line.chars().take(MOST_FAILURE - 1).collect::<String>()),
    }
}

pub(crate) struct BranchNaming {
    pub(crate) git: Git,
    pub(crate) store: Store,
    pub(crate) project: String,
    pub(crate) worktree: String,
    pub(crate) branch: String,
    pub(crate) heads: Rereads,
    pub(crate) writers: Writers,
}

/// The agent is given the first message only once the renaming has ended, whether or not it took.
pub(crate) fn name_branch(thread: &Arc<Thread>, naming: BranchNaming) {
    let (sending, sent) = oneshot::channel();
    thread.branch().name_from(sending);
    let thread = Arc::downgrade(thread);
    tokio::spawn(async move {
        let Ok(first) = sent.await else { return };
        let writer = naming.writers.for_agent(&first.agent);
        let notice = if writer.can_write() {
            let renamed = renamed(&naming, &writer, first).await;
            naming.heads.read();
            renamed
                .err()
                .map(|error| format!("Could not rename the worktree branch, so it stays {}. {error}", naming.branch))
        } else {
            None
        };
        if let Some(thread) = thread.upgrade() {
            thread.branch().named(notice);
        }
    });
}

async fn renamed(naming: &BranchNaming, writer: &Writer, first: FirstMessage) -> Result<String, String> {
    let attached = first.attachments.iter().filter_map(|attachment| Attached::of(&naming.store, attachment));
    let attached: Vec<Attached> = attached.collect();
    let asked = WriteRequest {
        prompt: branch_prompt(&first.text, &attached),
        keys: BRANCH_KEYS,
        images: attached,
        apart: false,
    };
    let writing = writer.write(Path::new(&naming.project), &asked);
    let written = tokio::time::timeout(BRANCH_LIMIT, writing)
        .await
        .map_err(|_| format!("Timed out after {} seconds.", BRANCH_LIMIT.as_secs()))??;
    let wanted = format!("{BRANCH_PREFIX}/{}", branch_fragment(written["branch"].as_str().unwrap_or_default()));
    naming.git.rename_branch(Path::new(&naming.worktree), &naming.branch, &wanted).await
}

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
