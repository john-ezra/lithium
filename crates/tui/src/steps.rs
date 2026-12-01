//! The agent's steps in a thread, its tool calls and its thinking, and the runs they gather into, as T3 Code's
//! timeline gathers its work log: steps with nothing else shown between them are one run, which the conversation
//! shows as one line that says what was done, or, while the agent is still at it, as one live line of what the agent
//! does now. A step alone shows as itself. Everything here is drawn from the thread alone, so a client that opens a
//! thread late gathers what one that watched it gathers.

use lithium_protocol::{Input, Item, ItemId, ItemKind, ItemState, Thread};
use std::collections::HashSet;

/// Neighbouring steps of a thread, in order, and whether the agent is still at them: they are the steps at the end
/// of the turn that runs, or one of them still runs in it though something shown since has ended the run, as T3 Code
/// keeps a group live while a call of it runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Run {
    pub steps: Vec<ItemId>,
    pub live: bool,
}

impl Run {
    /// The step that leads the run, by which its line is known.
    pub fn head(&self) -> ItemId {
        self.steps[0]
    }

    /// Whether the run shows as a line of its own rather than as its one step: it is live, or holds more than one.
    pub fn gathered(&self) -> bool {
        self.live || self.steps.len() > 1
    }
}

/// What an item is to the runs.
enum Place {
    /// A step, which joins the run before it.
    Step,
    /// Something shown that is not a step, which ends the run before it, as anything that asks the user or tells of
    /// a fault does in T3 Code.
    Ends,
    /// Something that shows nothing, which ends nothing.
    Nothing,
}

/// The runs of `thread`'s steps, in order. A tool call is a step, unless a request still open about it asks through
/// it; thinking is a step once it says anything, as T3 Code leaves empty reasoning out. A request that shows through
/// its call shows nothing of its own, nor does a reply with nothing in it yet; whatever else shows ends a run, as does
/// the card of a task delegated after it.
pub fn runs(thread: &Thread) -> Vec<Run> {
    let asked_about: HashSet<ItemId> = thread
        .items
        .iter()
        .filter(|item| item.state == ItemState::Open)
        .filter_map(|item| item.request.as_ref()?.call)
        .collect();
    let cards: HashSet<ItemId> = thread.tasks.iter().filter_map(|task| task.after).collect();
    let running = thread.running_turn.is_some();
    let mut calls = HashSet::new();
    let (mut runs, mut steps, mut open) = (Vec::new(), Vec::new(), false);
    let mut end = |steps: &mut Vec<ItemId>, open: &mut bool, last: bool| {
        if !steps.is_empty() {
            let live = running && (last || *open);
            runs.push(Run { steps: std::mem::take(steps), live });
        }
        *open = false;
    };
    for item in &thread.items {
        let says = !item.text.trim().is_empty();
        let place = match item.kind {
            ItemKind::ToolCall if asked_about.contains(&item.id) => Place::Ends,
            ItemKind::ToolCall => Place::Step,
            ItemKind::Thinking if says => Place::Step,
            ItemKind::Thinking => Place::Nothing,
            ItemKind::PermissionRequest
                if item.request.as_ref().and_then(|request| request.call).is_some_and(|call| calls.contains(&call)) =>
            {
                Place::Nothing
            }
            ItemKind::AssistantText if !says && item.attachments.is_empty() => Place::Nothing,
            _ => Place::Ends,
        };
        if item.kind == ItemKind::ToolCall {
            calls.insert(item.id);
        }
        match place {
            Place::Step => {
                steps.push(item.id);
                open |= item.state == ItemState::Open;
            }
            Place::Ends => end(&mut steps, &mut open, false),
            Place::Nothing => {}
        }
        if cards.contains(&item.id) {
            end(&mut steps, &mut open, false);
        }
    }
    end(&mut steps, &mut open, true);
    runs
}

/// What a run's line says of `steps`, its steps, as T3 Code sums up a group of its work: how many of each kind of
/// call it holds, the two kinds that say most and then how many others, as "Ran 3 commands, read 5 files, and
/// performed 2 other actions"; or, where it holds only thinking, that it thought.
pub fn summary(steps: &[&Item]) -> String {
    let calls: Vec<&Item> = steps.iter().copied().filter(|step| step.kind == ItemKind::ToolCall).collect();
    if calls.is_empty() {
        return match steps.len() {
            1 => "Thought".to_owned(),
            count => format!("Thought (×{count})"),
        };
    }
    let mut kinds: Vec<(Action, Vec<&Item>)> = Vec::new();
    for call in &calls {
        let action = action(call);
        match kinds.iter_mut().find(|(kind, _)| *kind == action) {
            Some((_, of_kind)) => of_kind.push(call),
            None => kinds.push((action, vec![call])),
        }
    }
    let mut said: Vec<usize> = (0..kinds.len()).collect();
    said.sort_by_key(|&at| (kinds[at].0.weight(), at));
    said.truncate(2);
    said.sort_unstable();
    let mut clauses: Vec<String> = said.iter().map(|&at| kinds[at].0.clause(&kinds[at].1)).collect();
    let others = calls.len() - said.iter().map(|&at| kinds[at].1.len()).sum::<usize>();
    if others > 0 {
        clauses.push(format!("Performed {others} other action{}", plural(others)));
    }
    for clause in clauses.iter_mut().skip(1) {
        *clause = lowered(clause);
    }
    match clauses.as_slice() {
        [one] => one.clone(),
        [first, second] => format!("{first} and {second}"),
        [rest @ .., last] => format!("{}, and {last}", rest.join(", ")),
        [] => String::new(),
    }
}

/// The step a live run's line says the agent is on: the latest of `steps` still running, or else the latest.
pub fn now<'a>(steps: &[&'a Item]) -> Option<&'a Item> {
    steps.iter().rfind(|step| step.state == ItemState::Open).or(steps.last()).copied()
}

/// The latest thinking among `steps`, all of which say something.
pub fn last_thought<'a>(steps: &[&'a Item]) -> Option<&'a Item> {
    steps.iter().rfind(|step| step.kind == ItemKind::Thinking).copied()
}

/// The opening of `thought`, Markdown, on one line without Markdown's marks, as thinking's own line shows it; no
/// more of it than a line can show.
pub fn opening(thought: &str) -> String {
    plain(&shown_of(thought).lines().map(unmarked_line).collect::<Vec<_>>().join(" "))
}

/// The opening of `thought`, Markdown, as T3 Code's live line shows it: the heading in bold a thought opens with, or
/// else its first sentence, without Markdown's marks, on one line.
pub fn first_sentence(thought: &str) -> String {
    let opening = shown_of(thought);
    let first = opening.lines().next().unwrap_or_default().trim();
    if let Some(heading) = first.strip_prefix("**").and_then(|rest| rest.strip_suffix("**"))
        && !heading.is_empty()
        && !heading.contains('*')
    {
        return plain(heading);
    }
    let paragraph = opening.split("\n\n").next().unwrap_or_default();
    let plain = plain(&paragraph.lines().map(unmarked_line).collect::<Vec<_>>().join(" "));
    let mut chars = plain.char_indices().peekable();
    while let Some((at, char)) = chars.next() {
        let wide = matches!(char, '。' | '！' | '？');
        if !(wide || matches!(char, '.' | '?' | '!')) {
            continue;
        }
        let mut end = at + char.len_utf8();
        if let Some(&(closing, quote)) = chars.peek()
            && matches!(quote, '"' | '\'' | '”' | '’' | ')' | '）' | '」' | '』')
        {
            end = closing + quote.len_utf8();
            chars.next();
        }
        if wide || chars.peek().is_some_and(|(_, next)| next.is_whitespace()) {
            return plain[..end].to_owned();
        }
    }
    plain
}

/// As much of the opening of `thought` as a line could show, since thinking may run long and is read again as it
/// streams.
fn shown_of(thought: &str) -> &str {
    let thought = thought.trim_start();
    &thought[..thought.char_indices().nth(2000).map_or(thought.len(), |(at, _)| at)]
}

/// `text`, Markdown of one line, without its links' targets or its marks of emphasis and code, its words parted by
/// one space.
fn plain(text: &str) -> String {
    let text = linked_text(text).replace(['*', '`'], "").replace("~~", "");
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `line` without the mark that makes it a heading or an item of a list.
fn unmarked_line(line: &str) -> &str {
    let line = line.trim_start();
    let numbered = line.trim_start_matches(|char: char| char.is_ascii_digit());
    let rest = match () {
        () if line.starts_with('#') => line.trim_start_matches('#').strip_prefix(' '),
        () if numbered.len() < line.len() => numbered.strip_prefix(". "),
        () => line.strip_prefix("- ").or(line.strip_prefix("* ")).or(line.strip_prefix("+ ")),
    };
    rest.unwrap_or(line)
}

/// `text` with each Markdown link or image as the words it shows.
fn linked_text(text: &str) -> String {
    let mut shown = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('[') {
        let words_end = rest[open..].find("](").map(|at| open + at);
        let link_end = words_end.and_then(|end| rest[end..].find(')').map(|at| end + at));
        let (Some(words_end), Some(link_end)) = (words_end, link_end) else { break };
        shown.push_str(rest[..open].strip_suffix('!').unwrap_or(&rest[..open]));
        shown.push_str(&rest[open + 1..words_end]);
        rest = &rest[link_end + 1..];
    }
    shown.push_str(rest);
    shown
}

/// The kind of thing a tool call does, by which a run's line counts it, as T3 Code sorts the calls of its work log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Command,
    Edit,
    Read,
    CodeSearch,
    WebSearch,
    Other,
}

impl Action {
    /// How much a kind says of a run, the least first: what changes things before what looks at them, and what
    /// looks before the rest, as T3 Code ranks them.
    fn weight(self) -> u8 {
        match self {
            Action::Command | Action::Edit => 0,
            Action::Read | Action::CodeSearch | Action::WebSearch => 1,
            Action::Other => 2,
        }
    }

    /// What a run's line says of `calls`, all of this kind: edits by the files they change and reads by the files
    /// they read, each once, as T3 Code counts them, and the rest by how many there are.
    fn clause(self, calls: &[&Item]) -> String {
        let count = calls.len();
        match self {
            Action::Command => format!("Ran {count} command{}", plural(count)),
            Action::Edit => {
                let mut files: HashSet<&str> = HashSet::new();
                let mut unnamed = 0;
                for call in calls {
                    match &call.input {
                        Some(Input::Edit { paths }) if !paths.is_empty() => {
                            files.extend(paths.iter().map(String::as_str))
                        }
                        _ => unnamed += 1,
                    }
                }
                let changed = files.len() + unnamed;
                format!("Changed {changed} file{}", plural(changed))
            }
            Action::Read => {
                let read = calls.iter().map(|call| call.text.trim()).collect::<HashSet<_>>().len();
                format!("Read {read} file{}", plural(read))
            }
            Action::CodeSearch => format!("Searched code {count} time{}", plural(count)),
            Action::WebSearch => format!("Searched the web {count} time{}", plural(count)),
            Action::Other => format!("Used {count} tool{}", plural(count)),
        }
    }
}

/// What `call` does. Its input says whether it runs a command or edits files, whichever provider made it; a read or a
/// search is known only by the tool's name, which leads the call's line, as T3 Code knows them by the name.
fn action(call: &Item) -> Action {
    match call.input {
        Some(Input::Command { .. }) => return Action::Command,
        Some(Input::Edit { .. }) => return Action::Edit,
        Some(Input::Tool { .. }) | None => {}
    }
    let name = call.text.split_whitespace().next().unwrap_or_default();
    // A name of a server's tool, as `mcp__linear__list` or `linear/list`, says nothing of what it does.
    if name.contains("__") || name.contains(['.', '/']) {
        return Action::Other;
    }
    let name: String = name.chars().filter(|char| !matches!(char, '_' | '-')).collect();
    match name.to_lowercase().as_str() {
        "bash" | "shell" | "terminal" => Action::Command,
        "edit" | "multiedit" | "notebookedit" | "write" => Action::Edit,
        "read" | "readfile" | "view" => Action::Read,
        "grep" | "glob" | "rg" | "find" | "ls" => Action::CodeSearch,
        "websearch" | "search" => Action::WebSearch,
        _ => Action::Other,
    }
}

fn plural(count: usize) -> &'static str {
    if count == 1 { "" } else { "s" }
}

/// `clause` with its first letter small, as it reads after the first.
fn lowered(clause: &str) -> String {
    let mut chars = clause.chars();
    chars.next().map(|first| first.to_lowercase().chain(chars).collect()).unwrap_or_default()
}
