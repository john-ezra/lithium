//! The words the conversation says of what is not the agent's own text: its notes, a wake, a failed turn, and the
//! cards of the tasks it delegated. A name or title from elsewhere goes through `line`, which each app gives to say how
//! it fits outside text on one line.

use crate::agents::task_name;
use crate::data::{Attachment, BackgroundCommand, Item, ItemId, ItemKind, Switch, Task, TaskStatus, Thread};
use crate::models::provider_name;
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use std::ops::Range;

/// Text from outside on one line, its runs of white space each a space, as an app that shapes its own text shows it.
pub fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// How long something has run, as `7s`, `3m 04s` or `2h 05m`.
pub fn elapsed(ms: u64) -> String {
    let seconds = ms / 1000;
    match (seconds / 3600, seconds / 60) {
        (0, 0) => format!("{seconds}s"),
        (0, minutes) => format!("{minutes}m {:02}s", seconds % 60),
        (hours, minutes) => format!("{hours}h {:02}m", minutes % 60),
    }
}

/// Decimal units, as `812 B` or `48.2 kB`.
pub fn size_in_words(bytes: u64) -> String {
    if bytes < 1000 {
        return format!("{bytes} B");
    }
    let mut size = bytes as f64 / 1000.0;
    for unit in ["kB", "MB", "GB"] {
        // Rounded to one place, anything from 999.95 up would read as 1000.0.
        if size < 999.95 {
            return format!("{size:.1} {unit}");
        }
        size /= 1000.0;
    }
    format!("{size:.1} TB")
}

/// A note's words, which mark where a new provider session started, where the thread went on with another, and where
/// its context was compacted; `None` for a note that says its own text.
pub fn note(item: &Item, line: impl Fn(&str) -> String) -> Option<String> {
    match (&item.switch, item.kind) {
        (Some(Switch { from, to }), _) => {
            Some(format!("Context handoff · {} → {}", line(provider_name(from)), line(provider_name(to))))
        }
        (None, ItemKind::Cleared) => Some("New session".to_owned()),
        (None, ItemKind::UserMessage) => Some(COMPACTION.to_owned()),
        (None, _) => None,
    }
}

/// What a message that asks for compaction says, sent or waiting.
pub const COMPACTION: &str = "Context compaction";

pub fn failure(thread: &Thread, item: &Item) -> String {
    let mut said = format!("Turn failed: {}", item.text);
    if let Some(recovery) = thread.limits.pool().and_then(|pool| pool.recovery)
        && recovery.failure == item.id
    {
        let mut time = crate::amounts::clock(recovery.at);
        if !recovery.at.is_multiple_of(60) {
            time.push_str(&format!(":{:02}", recovery.at % 60));
        }
        said.push_str(&format!("\nNext proxy account available at {time}."));
    }
    said
}

/// What to say over a message no person typed into the thread, so that it is not taken for the user's own: a child
/// thread's task from its parent, or a scheduled task's prompt.
pub fn sent_by(thread: &Thread, item: &Item, line: impl Fn(&str) -> String) -> Option<String> {
    if thread.parent_task() == Some(item.id) {
        return Some("Task from its parent".to_owned());
    }
    item.scheduled_task.as_deref().map(|title| scheduled(title, &item.text, line))
}

/// A scheduled task's prompt, sent or waiting, by the task's title. A task given no title has the opening of its
/// prompt for one, which the prompt beneath already says.
pub fn scheduled(title: &str, prompt: &str, line: impl Fn(&str) -> String) -> String {
    let opening = prompt.lines().map(str::trim).find(|line| !line.is_empty());
    match opening.is_some_and(|opening| opening.starts_with(title)) {
        true => "Scheduled task".to_owned(),
        false => format!("Scheduled task · {}", line(title)),
    }
}

/// What woke the agent for `message`: a pull request it watches, a question a task it delegated asks, or tasks it
/// delegated that ended.
pub fn wake(thread: &Thread, message: ItemId, line: impl Fn(&str) -> String) -> Option<String> {
    if let Some(wake) = thread.watch_wake(message) {
        return Some(format!("Lithium PR watch · {}", line(&wake.summary)));
    }
    if let Some(task) = thread.asked_by(message) {
        return Some(format!("Delegated task \"{}\" asked a question", line(task_name(task))));
    }
    let tasks: Vec<&Task> = thread.woken_by(message).collect();
    let statuses = || tasks.iter().filter_map(|task| task.ended.as_ref().map(|ended| ended.status));
    let verb = match () {
        () if statuses().any(|status| status == TaskStatus::Failed) => "failed",
        () if statuses().any(|status| outcome(status) == "stopped") => "stopped",
        () => "finished",
    };
    let (one, many) = match tasks.iter().all(|task| task.is_native()) {
        true => ("Subagent", "subagents"),
        false => ("Delegated task", "delegated tasks"),
    };
    match &tasks[..] {
        [] => None,
        [task] => Some(format!("{one} \"{}\" {verb}", line(task_name(task)))),
        tasks => {
            let titles: Vec<String> = tasks.iter().map(|task| line(task_name(task))).collect();
            Some(format!("{} {many} {verb}: {}", tasks.len(), titles.join(", ")))
        }
    }
}

/// One command by its opening line, as [`Thread::wait_reason`] names the one waited for, and more by their number.
pub fn left_running(commands: &[BackgroundCommand]) -> Option<String> {
    match commands {
        [] => None,
        [only] => Some(format!("Running {}", only.text.lines().next().unwrap_or_default())),
        several => Some(format!("Running {} commands", several.len())),
    }
}

pub fn outcome(status: TaskStatus) -> &'static str {
    match status {
        TaskStatus::Completed => "finished",
        TaskStatus::Failed => "failed",
        TaskStatus::Cancelled | TaskStatus::Interrupted => "stopped",
    }
}

/// A task card's first line, as `Subagent · running · 12s`. `now` is in milliseconds since the Unix epoch.
pub fn card_standing(task: &Task, now: u64) -> String {
    let kind = if task.is_native() { "Subagent" } else { "Delegated task" };
    let state = task.ended.as_ref().map_or("running", |ended| outcome(ended.status));
    let ran = task.ran_for(now).map(|ran| format!(" · {}", elapsed(ran))).unwrap_or_default();
    format!("{kind} · {state}{ran}")
}

/// Whether the time a card of `tasks` says goes on counting.
pub fn counts(tasks: &[Task]) -> bool {
    tasks.iter().any(|task| task.ended.is_none())
}

/// What a task card says the task runs on: its agent, its model, and the machine where that is not this one. `model`
/// is the selected model's name, where the task selected one and its name is known.
pub fn runs_on(task: &Task, model: Option<String>, machine: Option<&str>, line: impl Fn(&str) -> String) -> String {
    let on = match &task.selection {
        Some(_) => model.unwrap_or_else(|| "its default model".to_owned()),
        None => "its own defaults".to_owned(),
    };
    let runs_on = format!("{} · {}", line(provider_name(&task.agent)), line(&on));
    match machine {
        Some(machine) => format!("{runs_on} · on {}", line(machine)),
        None => runs_on,
    }
}

/// The lines of its result a task card shows, or of its progress while it runs.
pub const RESULT_LINES: usize = 3;

/// What a task card shows under its title: the opening of its result as plain text, or else what it last said of its
/// progress; `line` takes the progress, which is one line.
pub fn card_detail(task: &Task, line: impl Fn(&str) -> String) -> Vec<String> {
    let result = task.ended.as_ref().map(|ended| match &ended.result {
        Attachment::Inline { text, .. } => preview(text),
        Attachment::Stored { preview: shown, .. } => shown.as_deref().map(preview).unwrap_or_default(),
        Attachment::File { .. } => String::new(),
    });
    let detail = result.or_else(|| task.progress.as_deref().map(line)).unwrap_or_default();
    detail.lines().take(RESULT_LINES).map(str::to_owned).collect()
}

/// What a group of task cards says of them, as `3 subagents · Claude, Codex`.
pub fn group_heading(tasks: &[&Task]) -> String {
    let mut agents: Vec<&str> = Vec::new();
    for task in tasks {
        let name = provider_name(&task.agent);
        if !agents.contains(&name) {
            agents.push(name);
        }
    }
    format!("{} subagents · {}", tasks.len(), agents.join(", "))
}

/// How long the tasks ran together, from the first start to the last end. `now` is in milliseconds since the Unix
/// epoch. None where the tasks' times are unknown.
pub fn ran_together(tasks: &[&Task], now: u64) -> Option<u64> {
    let start = tasks.iter().filter_map(|task| task.started).min()?;
    let end = match tasks.iter().any(|task| task.ended.is_none()) {
        true => now,
        false => tasks
            .iter()
            .map(|task| task.ended.as_ref().and_then(|ended| ended.at))
            .collect::<Option<Vec<_>>>()?
            .into_iter()
            .max()?,
    };
    Some(end.saturating_sub(start))
}

/// How a group's tasks stand, counted, as `2 working · 1 done`.
pub fn group_standing(tasks: &[&Task]) -> String {
    let mut counts = [("working", 0), ("done", 0), ("failed", 0), ("stopped", 0)];
    for task in tasks {
        let at = match task.ended.as_ref().map(|ended| ended.status) {
            None => 0,
            Some(TaskStatus::Completed) => 1,
            Some(TaskStatus::Failed) => 2,
            Some(TaskStatus::Cancelled | TaskStatus::Interrupted) => 3,
        };
        counts[at].1 += 1;
    }
    let counted = counts.iter().filter(|(_, count)| *count > 0);
    counted.map(|(word, count)| format!("{count} {word}")).collect::<Vec<_>>().join(" · ")
}

/// Replies are written as CommonMark with GitHub's tables, strikethrough and task lists.
pub(crate) const WRITTEN_AS: Options =
    Options::ENABLE_TABLES.union(Options::ENABLE_STRIKETHROUGH).union(Options::ENABLE_TASKLISTS);

/// Plain text for previews, keeping the contents of code spans and links.
pub fn preview(markdown: &str) -> String {
    let mut shown = String::new();
    for event in Parser::new_ext(markdown, WRITTEN_AS) {
        match event {
            Event::Text(text) | Event::Code(text) | Event::InlineHtml(text) | Event::Html(text) => {
                shown.push_str(&text)
            }
            Event::SoftBreak | Event::HardBreak => shown.push('\n'),
            Event::End(TagEnd::Paragraph | TagEnd::Heading(_) | TagEnd::Item | TagEnd::TableRow)
                if !shown.ends_with('\n') =>
            {
                shown.push('\n')
            }
            Event::End(TagEnd::TableCell) => shown.push(' '),
            Event::TaskListMarker(done) => shown.push_str(if done { "[x] " } else { "[ ] " }),
            _ => {}
        }
    }
    shown
}

/// A code block at a reply's top, which is copied on its own. One in a list or a quote is copied with its message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodeBlock {
    /// Where it is written in the reply, its fences included.
    pub written: Range<usize>,
    /// Without the line break that ends its last line.
    pub code: String,
}

/// The code blocks at a reply's top, in the order they read. A reply still being written reads as what it holds so
/// far.
pub fn code_blocks(markdown: &str) -> Vec<CodeBlock> {
    let (mut blocks, mut depth) = (Vec::new(), 0usize);
    let mut code: Option<String> = None;
    for (event, range) in Parser::new_ext(markdown, WRITTEN_AS).into_offset_iter() {
        match event {
            Event::Start(tag) => {
                if depth == 0 && matches!(tag, Tag::CodeBlock(_)) {
                    code = Some(String::new());
                }
                depth += 1;
            }
            Event::End(end) => {
                depth -= 1;
                if let (0, TagEnd::CodeBlock, Some(mut whole)) = (depth, end, code.take()) {
                    if whole.ends_with('\n') {
                        whole.pop();
                    }
                    blocks.push(CodeBlock { written: range, code: whole });
                }
            }
            Event::Text(text) => {
                if let (1, Some(code)) = (depth, &mut code) {
                    code.push_str(&text);
                }
            }
            _ => {}
        }
    }
    blocks
}
