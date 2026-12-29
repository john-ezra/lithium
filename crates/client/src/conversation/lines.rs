//! What each line of a conversation says: a step of the agent's, a run of them, a fold, a group of tasks, and what a
//! step opens to; whether an item says anything at all; and which request shows in a call's place. An app that shapes
//! its own text draws these as they are.

use super::steps::{self, Fold, Run};
use super::words::{self, one_line, size_in_words};
use super::{input, todos};
use crate::comments;
use crate::data::{Attachment, Input, Item, ItemId, ItemKind, ItemState, Task, TaskStatus, Thread};
use crate::review;
use std::cell::OnceCell;
use std::collections::HashMap;

/// A line among the agent's steps.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StepLine {
    pub leads: Leads,
    /// Its first words: a tool's name, or what the line says where it names none. Empty where [`Self::on`] is all it
    /// says.
    pub said: String,
    /// What the step acted on, as it was written, or empty.
    pub on: String,
    /// What is said beside that, a step quieter, or empty.
    pub aside: String,
    /// A step brighter than a line at rest, as one that is open or at work is.
    pub bright: bool,
    /// Open to what is under it, which a mark after its words says; a line led by [`Leads::Unfolded`] says so by that.
    pub opened: bool,
    pub at_work: bool,
    pub failed: bool,
    /// Its words count what failed already, so that where it failed a mark says so without a word.
    pub counts_failed: bool,
}

/// What leads a line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Leads {
    /// It opens to more, and is shut.
    Folded,
    /// It opens to more, and is open.
    Unfolded,
    Thought,
    Command,
    Edit,
    Tool,
    /// The agent's list of its work.
    Tasks,
}

impl Leads {
    pub fn fold(opened: bool) -> Self {
        if opened { Self::Unfolded } else { Self::Folded }
    }

    /// A call, by what the thread holds of what it was given: a command, a change to files, or a tool.
    fn call(call: &Item) -> Self {
        match call.input {
            Some(Input::Command { .. }) => Self::Command,
            Some(Input::Edit { .. }) => Self::Edit,
            Some(Input::Tool { .. }) | None => Self::Tool,
        }
    }
}

impl StepLine {
    fn new(leads: Leads, said: &str, bright: bool) -> Self {
        Self {
            leads,
            said: one_line(said),
            on: String::new(),
            aside: String::new(),
            bright,
            opened: false,
            at_work: false,
            failed: false,
            counts_failed: false,
        }
    }

    pub fn thought(thought: &Item, opened: bool) -> Self {
        Self { opened, ..Self::new(Leads::Thought, &steps::opening(&thought.text), opened) }
    }

    /// The tool's name, which is the first word of the call's text, and what the tool was given. A command's line is all
    /// what it was given, whatever word leads it.
    pub fn call(call: &Item, opened: bool) -> Self {
        let text = call.text.trim();
        let (name, on) = match call.input {
            Some(Input::Command { .. }) => ("", text),
            _ => text.split_once(char::is_whitespace).unwrap_or((text, "")),
        };
        let at_work = call.state == ItemState::Open;
        Self {
            on: one_line(on),
            opened,
            at_work,
            failed: call.state == ItemState::Failed,
            ..Self::new(Leads::call(call), name, opened || at_work)
        }
    }

    /// How many are done and the one at hand.
    pub fn tasks(list: &Item, opened: bool) -> Self {
        let counted = format!("{} {}/{}", todos::HEADING, todos::done(&list.todos), list.todos.len());
        let aside = todos::current(&list.todos).map(|current| format!("· {}", one_line(&current.text)));
        Self { aside: aside.unwrap_or_default(), opened, ..Self::new(Leads::Tasks, &counted, opened) }
    }

    pub fn fold(fold: &Fold, opened: bool) -> Self {
        Self::new(Leads::fold(opened), &fold.label(), opened)
    }

    /// Tasks delegated together, `now` in milliseconds since the Unix epoch.
    pub fn group(tasks: &[&Task], opened: bool, now: u64) -> Self {
        let active = tasks.iter().any(|task| task.ended.is_none());
        let failed = |task: &&Task| task.ended.as_ref().is_some_and(|ended| ended.status == TaskStatus::Failed);
        let ran = words::ran_together(tasks, now).map(words::elapsed);
        let heading = [Some(words::group_heading(tasks)), ran].into_iter().flatten().collect::<Vec<_>>().join(" · ");
        Self {
            aside: format!("· {}", words::group_standing(tasks)),
            failed: !active && tasks.iter().any(failed),
            counts_failed: true,
            ..Self::new(Leads::fold(opened), &heading, opened || active)
        }
    }
}

/// A run's line, and under it while it is live and shut the opening of what the agent last thought. A finished run says
/// what its steps did, and a live one shows the step at hand. `steps` are the run's own; none where it has none.
pub fn run(run: &Run, steps: &[&Item], opened: bool) -> Option<(StepLine, Option<String>)> {
    if !run.live {
        let last_call = steps.iter().rfind(|step| step.kind == ItemKind::ToolCall);
        let failed = last_call.is_some_and(|call| call.state == ItemState::Failed);
        return Some((StepLine { failed, ..StepLine::new(Leads::fold(opened), &steps::summary(steps), opened) }, None));
    }
    let now = steps::now(steps)?;
    let thought = steps::last_thought(steps).filter(|_| !opened).map(steps::preview);
    Some(match now.kind {
        ItemKind::Thinking => (StepLine::new(Leads::Thought, thought.as_deref().unwrap_or("Thought"), true), None),
        _ => (StepLine { bright: true, ..StepLine::call(now, false) }, thought),
    })
}

/// A setup's line and what shows under it: the last lines it printed while it runs, and why it failed where it did.
/// Opened once it has ended, it shows all it printed. A running one has nothing kept to show whole yet, so it shows what
/// it prints as it runs.
pub fn setup(item: &Item, thread: &Thread, opened: bool) -> (StepLine, Vec<String>) {
    let command = match &item.input {
        Some(Input::Command { command: Attachment::Inline { text, .. } }) => text.trim(),
        _ => "",
    };
    let whole = opened && item.state != ItemState::Open;
    let mut said = if command.is_empty() || whole { item.text.clone() } else { format!("{} · {command}", item.text) };
    let under = match item.state {
        _ if whole => item.attachments.iter().map(|attachment| held(attachment).unwrap_or_else(|e| e)).collect(),
        ItemState::Open => {
            said.push_str(" · running");
            thread.setup_printed.iter().filter(|printed| !printed.trim().is_empty()).cloned().collect()
        }
        ItemState::Failed => why_setup_failed(item),
        ItemState::Complete => Vec::new(),
    };
    let line = StepLine {
        opened: whole,
        at_work: item.state == ItemState::Open,
        failed: item.state == ItemState::Failed,
        ..StepLine::new(Leads::Command, &said, item.state != ItemState::Complete)
    };
    (line, under)
}

/// The end of what a failed setup printed. Where that was kept apart, the daemon gives its end with why it failed.
fn why_setup_failed(item: &Item) -> Vec<String> {
    // The last says why, in full.
    let why = item.attachments.len().saturating_sub(1);
    let ended = item.attachments.iter().enumerate().flat_map(|(at, attachment)| match attachment {
        Attachment::Inline { text, .. } => {
            let printed: Vec<&str> = text.lines().filter(|line| !line.trim().is_empty()).collect();
            let from = if at == why { 0 } else { printed.len().saturating_sub(SETUP_LINES) };
            printed[from..].iter().map(|line| (*line).to_owned()).collect()
        }
        Attachment::Stored { size, .. } => vec![format!("… {}", size_in_words(*size))],
        Attachment::File { .. } => Vec::new(),
    });
    ended.collect()
}

/// As many lines of what a failed setup printed as show before why it failed.
pub const SETUP_LINES: usize = 4;

/// The whole of a call: what it was given, a line each, and what it gave back.
#[derive(Debug, PartialEq, Eq)]
pub struct Whole {
    pub given: Vec<input::Given>,
    pub gave: String,
}

/// `folder` is the thread's, from which a file changed is named.
pub fn whole(call: &Item, folder: &str) -> Whole {
    let mut given = call.input.as_ref().map(|given| input::lines(given, folder, held)).unwrap_or_default();
    // With nothing held of what it was given, its line whole is all there is to say of that.
    if given.is_empty() {
        given.push(input::Given { muted: String::new(), rest: call.text.clone() });
    }
    let gave: Vec<String> = call.attachments.iter().map(|attachment| held(attachment).unwrap_or_else(|e| e)).collect();
    Whole { given, gave: if gave.is_empty() { "No output.".to_owned() } else { gave.join("\n") } }
}

/// What an attachment holds, where it is held here, and else what says what it is.
pub fn held(attachment: &Attachment) -> Result<String, String> {
    match attachment {
        Attachment::Inline { text, .. } => Ok(text.clone()),
        Attachment::Stored { media_type, size, preview, .. } => {
            let label = format!("{media_type} · {}", size_in_words(*size));
            Err(preview.as_ref().map_or_else(|| label.clone(), |preview| format!("{preview}\n… {label}")))
        }
        Attachment::File { name, media_type, size, .. } => {
            Err(format!("{} · {media_type} · {}", one_line(name), size_in_words(*size)))
        }
    }
}

/// Whether the item says anything: a reply only once it says something, a message, a thought or a list only once it
/// holds something, and an approval about a call never, since it shows in the call's place.
pub fn shows(item: &Item, thread: &Thread) -> bool {
    match item.kind {
        // Searched from the end, as a request comes soon after the call it is about.
        ItemKind::PermissionRequest => !item.request.as_ref().and_then(|request| request.call).is_some_and(|call| {
            thread.items.iter().rev().any(|item| item.id == call && item.kind == ItemKind::ToolCall)
        }),
        ItemKind::Todos => !item.todos.is_empty(),
        ItemKind::UserMessage if !thread.is_wake(item.id) && !item.requests_compaction() => {
            !comments::shown(&item.text).is_empty() || !item.attachments.is_empty()
        }
        _ => steps::shows(item),
    }
}

/// The oldest request still open about the call, which shows in the call's place. For a view that draws every item,
/// [`OpenRequests`] looks once for them all; this looks from the end, where a call still asked about almost always is.
pub fn open_request_about(thread: &Thread, call: ItemId) -> Option<&Item> {
    let after = thread.items.iter().rposition(|item| item.id == call)?;
    thread.items[after + 1..].iter().find(|item| {
        item.state == ItemState::Open && item.request.as_ref().is_some_and(|request| request.call == Some(call))
    })
}

/// The requests still open in a thread, looked for once however many items are drawn, and only if one drawn may show
/// one.
pub struct OpenRequests<'a> {
    pub thread: &'a Thread,
    open: OnceCell<HashMap<ItemId, &'a Item>>,
    asking: OnceCell<Option<ItemId>>,
}

impl<'a> OpenRequests<'a> {
    pub fn of(thread: &'a Thread) -> Self {
        Self { thread, open: OnceCell::new(), asking: OnceCell::new() }
    }

    /// As [`open_request_about`].
    pub fn about(&self, call: ItemId) -> Option<&'a Item> {
        let open = self.open.get_or_init(|| {
            let mut open = HashMap::new();
            for item in self.thread.items.iter().filter(|item| item.state == ItemState::Open) {
                if let Some(call) = item.request.as_ref().and_then(|request| request.call) {
                    open.entry(call).or_insert(item);
                }
            }
            open
        });
        open.get(&call).copied()
    }

    /// Whether this is the request the thread asks now.
    pub fn asks(&self, request: ItemId) -> bool {
        *self.asking.get_or_init(|| review::asking(self.thread).map(|request| request.id)) == Some(request)
    }
}
