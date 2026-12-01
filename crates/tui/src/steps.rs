//! The agent's work in a thread, as T3 Code's timeline shows it by default. Its steps, its tool calls and its
//! thinking, gather into runs: steps with nothing else shown between them are one run, which the conversation shows as
//! one line that says what was done, or, while the agent is still at it, as one live line of what the agent does now.
//! A step alone shows as itself. Once a turn has ended, its work folds behind one line under the message that opened
//! it, so that the turn reads as that message, the line, and the agent's last reply; closed, a fold's work gathers
//! into no run. The line says how long the work it holds went on, from the times the daemon recorded. Everything here
//! is drawn from the thread and the folds the user opened alone, so a client that opens a thread late shows what one
//! that watched it shows.

use lithium_protocol::{Input, Item, ItemId, ItemKind, ItemState, Task, Thread};
use std::collections::{HashMap, HashSet};

/// What the conversation shows of the agent's work: the folds of the turns that ended, and the runs of the steps not
/// hidden behind a closed fold, each in order.
pub struct Layout {
    pub folds: Vec<Fold>,
    pub runs: Vec<Run>,
}

/// The layout of `thread`'s work, the folds `opened` by the message each shows under being open.
pub fn layout(thread: &Thread, opened: &HashSet<ItemId>) -> Layout {
    let folds = folds(thread);
    let closed = folds.iter().filter(|fold| !opened.contains(&fold.under));
    let hidden: HashSet<ItemId> = closed.flat_map(|fold| fold.hides.iter().copied()).collect();
    Layout { runs: runs(thread, &hidden), folds }
}

/// The work of an ended turn, or of the part of it after a message the user sent into it, which shows as one line
/// under the message that opened that part, and which, while the line is closed, hides all of the part but what T3
/// Code keeps in sight.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fold {
    /// The message the line shows under, by which the fold is known: the item that opened the turn, or the message
    /// sent into it that the part follows.
    pub under: ItemId,
    pub part: Part,
    /// How long, in milliseconds, the work went on, as T3 Code times a fold: from the message the line shows under to
    /// the latest end among the items the part holds, or of a turn's own work, among all its items, as the top line
    /// keeps the whole turn's time. Not known where any of those has no time, as one recorded before times were.
    pub took: Option<u64>,
    /// The items it hides while closed, in order.
    pub hides: Vec<ItemId>,
    /// The tasks whose cards it hides while closed.
    pub cards: Vec<u32>,
}

/// Which part of its turn a fold holds, and how the turn ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    /// The turn's own work, up to any message sent into it.
    Worked,
    /// The turn's own work, of a turn the user stopped.
    Stopped,
    /// The work after a message sent into the turn.
    Continued,
}

impl Fold {
    /// What the fold's line says, in T3 Code's words, which leave out how long where that is not known.
    pub fn label(&self) -> String {
        match (self.part, self.took.map(duration)) {
            (Part::Worked, Some(took)) => format!("Worked for {took}"),
            (Part::Worked, None) => "Worked".to_owned(),
            (Part::Stopped, Some(took)) => format!("You stopped after {took}"),
            (Part::Stopped, None) => "You stopped this response".to_owned(),
            (Part::Continued, Some(took)) => format!("Continued for {took}"),
            (Part::Continued, None) => "Continued".to_owned(),
        }
    }
}

/// `millis` in T3 Code's words for how long something took: milliseconds below a second, seconds to a tenth below ten,
/// whole seconds below a minute, and then minutes and seconds, with hours ahead of them from an hour, each rounded as
/// T3 Code rounds it, to the nearest, half up.
fn duration(millis: u64) -> String {
    if millis < 1_000 {
        return format!("{}ms", millis.max(1));
    }
    if millis < 10_000 {
        let tenths = (millis + 50) / 100;
        return match tenths % 10 {
            0 => format!("{}s", tenths / 10),
            tenth => format!("{}.{tenth}s", tenths / 10),
        };
    }
    let seconds = (millis + 500) / 1_000;
    let (hours, minutes, seconds) = (seconds / 3_600, seconds % 3_600 / 60, seconds % 60);
    match (hours, minutes, seconds) {
        (0, 0, seconds) => format!("{seconds}s"),
        (0, minutes, seconds) => format!("{minutes}m {seconds}s"),
        (hours, 0, 0) => format!("{hours}h"),
        (hours, 0, seconds) => format!("{hours}h {seconds}s"),
        (hours, minutes, seconds) => format!("{hours}h {minutes}m {seconds}s"),
    }
}

/// The folds of `thread`'s turns, in order, as T3 Code's `deriveTurnFolds` folds them. A turn folds once it has ended,
/// unless it failed, whose work stays listed so the failure reads in place, or the user stopped it and no newer turn
/// has started.
fn folds(thread: &Thread) -> Vec<Fold> {
    let opens: HashSet<ItemId> = thread.turns.iter().copied().collect();
    let latest = thread.turns.last().copied();
    let mut cards: HashMap<ItemId, Vec<&Task>> = HashMap::new();
    for task in &thread.tasks {
        if let Some(after) = task.after {
            cards.entry(after).or_default().push(task);
        }
    }
    let items = &thread.items;
    let opening = |from: usize| items[from..].iter().position(|item| opens.contains(&item.id)).map(|at| from + at);
    let mut folds = Vec::new();
    let mut next = opening(0);
    while let Some(at) = next {
        next = opening(at + 1);
        let (opener, turn) = (&items[at], &items[at + 1..next.unwrap_or(items.len())]);
        if Some(opener.id) != thread.running_turn {
            folds.extend(turn_folds(opener, turn, latest == Some(opener.id), &cards));
        }
    }
    folds
}

/// The folds of the ended turn that `opener` opened, whose items after it are `turn`, if it is the `latest` turn, the
/// tasks delegated after each item being `cards`. All of the agent's work but its last reply folds, bar what T3 Code
/// keeps in sight: the latest compaction, the card of a task still running, a question answered, and anything that
/// still asks; and after the last reply, anything but work done without failing. A message the user sends into the
/// turn once it has done something parts it, the work after the message folding under a line of its own, which shows
/// only where it hides something; and no line shows where the turn hides nothing but compaction.
fn turn_folds(opener: &Item, turn: &[Item], latest: bool, cards: &HashMap<ItemId, Vec<&Task>>) -> Vec<Fold> {
    let has = |kind| turn.iter().any(|item: &Item| item.kind == kind);
    let stopped = has(ItemKind::Interruption);
    if has(ItemKind::Failure) || (stopped && latest) {
        return Vec::new();
    }
    let reply = turn.iter().rposition(|item| item.kind == ItemKind::AssistantText && shows(item));
    let compaction = turn.iter().rposition(|item| item.kind == ItemKind::Compaction);
    let before_reply = |at: usize| reply.is_none_or(|reply| at < reply);
    let hidden = |at: usize, item: &Item| match item.kind {
        _ if !is_work(item) || Some(at) == reply => false,
        _ if item.kind.asks_the_user() && item.state == ItemState::Open => false,
        _ if item.questions.as_ref().is_some_and(|questions| !questions.replies.is_empty()) => false,
        ItemKind::Compaction => Some(at) != compaction,
        _ => before_reply(at) || item.state == ItemState::Complete,
    };
    let begun = |under, part| (Fold { under, part, took: None, hides: Vec::new(), cards: Vec::new() }, false);
    // Each part, and whether it hides anything that shows but compaction.
    let mut parts = vec![begun(opener.id, if stopped { Part::Stopped } else { Part::Worked })];
    // Where each part starts among the turn's items, from which its time is told.
    let mut starts = vec![0];
    // Whether the last part holds any work yet, before which a message sent into the turn does not part it.
    let mut worked = false;
    for (at, item) in turn.iter().enumerate() {
        if item.kind == ItemKind::UserMessage {
            match parts.as_mut_slice() {
                _ if worked => {
                    parts.push(begun(item.id, Part::Continued));
                    starts.push(at);
                }
                // Messages sent into the turn one after another part it once, after the last of them.
                [_, .., (last, _)] => last.under = item.id,
                _ => {}
            }
        }
        let Some((fold, hides_work)) = parts.last_mut() else { continue };
        if hidden(at, item) {
            fold.hides.push(item.id);
            *hides_work |= item.kind != ItemKind::Compaction && shows(item);
        }
        for task in cards.get(&item.id).into_iter().flatten() {
            if task.ended.is_some() && before_reply(at) {
                fold.cards.push(task.id);
                *hides_work = true;
            }
        }
        worked = (worked && item.kind != ItemKind::UserMessage) || is_work(item) || cards.contains_key(&item.id);
    }
    if !parts.iter().any(|(_, hides_work)| *hides_work) {
        return Vec::new();
    }
    starts.push(turn.len());
    for (at, (fold, _)) in parts.iter_mut().enumerate() {
        // The first part's line keeps the whole turn's time, the work after messages sent into it included, as T3
        // Code's top line does; each other, its own work's from the message it shows under.
        fold.took = match at {
            0 => took(opener, turn),
            _ => {
                let held = &turn[starts[at]..starts[at + 1]];
                held.iter().find(|item| item.id == fold.under).and_then(|from| took(from, held))
            }
        };
    }
    let shown = parts.into_iter().enumerate().filter(|(at, (_, hides_work))| *at == 0 || *hides_work);
    shown.map(|(_, (fold, _))| fold).collect()
}

/// How long the work among `held` went on, in milliseconds: from when `from` started to the latest end among them, the
/// messages sent into the turn aside, as T3 Code counts no message among a fold's work, if each of those is known.
fn took(from: &Item, held: &[Item]) -> Option<u64> {
    let work = held.iter().filter(|item| item.kind != ItemKind::UserMessage);
    let ends: Option<Vec<u64>> = work.map(|item| item.ended).collect();
    Some(ends?.into_iter().max()?.saturating_sub(from.started?))
}

/// Whether `item` is the agent's work, which a fold may hide: anything but a message, and what the turn's own words
/// say of it, which T3 Code never folds.
fn is_work(item: &Item) -> bool {
    !matches!(
        item.kind,
        ItemKind::UserMessage | ItemKind::Wake | ItemKind::Notice | ItemKind::Interruption | ItemKind::Failure
    )
}

/// Whether `item` shows anything of its own: a reply or thinking once it says something, a reply with an attachment,
/// and anything else.
fn shows(item: &Item) -> bool {
    match item.kind {
        ItemKind::AssistantText => !item.text.trim().is_empty() || !item.attachments.is_empty(),
        ItemKind::Thinking => !item.text.trim().is_empty(),
        _ => true,
    }
}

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
/// the card of a task delegated after it, and anything `hidden` that would show, as T3 Code's work folded away parts
/// the work on either side of it.
fn runs(thread: &Thread, hidden: &HashSet<ItemId>) -> Vec<Run> {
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
        let place = match item.kind {
            _ if !shows(item) => Place::Nothing,
            ItemKind::ToolCall | ItemKind::Thinking if hidden.contains(&item.id) => Place::Ends,
            ItemKind::ToolCall if asked_about.contains(&item.id) => Place::Ends,
            ItemKind::ToolCall | ItemKind::Thinking => Place::Step,
            ItemKind::PermissionRequest
                if item.request.as_ref().and_then(|request| request.call).is_some_and(|call| calls.contains(&call)) =>
            {
                Place::Nothing
            }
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

#[cfg(test)]
mod tests {
    use super::*;
    use lithium_protocol::{ThreadEvent, ThreadId};

    /// In a turn the user sent a message into, the turn's line counts from its message to the last end among all its
    /// work, and the line of the work after the message sent into it from that message to the last end among that
    /// work, whichever step ended last.
    #[test]
    fn a_fold_counts_from_the_message_it_shows_under_to_the_last_end_of_its_work() {
        let at = |seconds: u64| Some(1_764_547_200_000 + seconds * 1_000);
        let id = ItemId;
        let start =
            |item, kind, seconds| ThreadEvent::ItemStarted { item: id(item), kind, text: "x".into(), at: at(seconds) };
        let end = |item, seconds| ThreadEvent::ItemCompleted { item: id(item), at: at(seconds) };
        let waits = |item| ThreadEvent::MessageWaiting {
            item: id(item),
            text: "Go".into(),
            send_id: None,
            selection: None,
            attachments: Vec::new(),
            held: false,
            unattended: false,
        };
        let mut thread = Thread::new(ThreadId(1), "test", "/");
        let events = [
            waits(0),
            ThreadEvent::TurnStarted { message: id(0), at: at(0) },
            start(1, ItemKind::ToolCall, 1),
            start(2, ItemKind::ToolCall, 2),
            end(2, 3),
            end(1, 7),
            waits(3),
            ThreadEvent::Steered { message: id(3), at: at(8) },
            start(4, ItemKind::ToolCall, 9),
            end(4, 20),
            start(5, ItemKind::AssistantText, 21),
            end(5, 30),
            ThreadEvent::TurnCompleted { at: at(30) },
        ];
        for event in &events {
            thread.apply(event);
        }

        let took: Vec<_> = folds(&thread).iter().map(|fold| (fold.under, fold.took)).collect();
        assert_eq!(took, [(id(0), Some(30_000)), (id(3), Some(22_000))]);
    }
}
