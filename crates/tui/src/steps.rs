//! The agent's work in a thread, as T3 Code's timeline shows it by default. Its steps, its tool calls and its
//! thinking, gather into runs: steps with nothing else shown between them are one run, which the conversation shows as
//! one line that says what was done, or, while the agent is still at it, as one live line of what the agent does now.
//! A step alone shows as itself. Once a turn has ended, its work folds behind one line under the message that opened
//! it, so that the turn reads as that message, the line, and the agent's last reply; closed, a fold's work gathers
//! into no run. The line says how long the work it holds went on, from the times the daemon recorded. Everything here
//! is drawn from the thread and the folds the user opened alone, so a client that opens a thread late shows what one
//! that watched it shows.

use lithium_protocol::{Attachment, Input, Item, ItemId, ItemKind, ItemState, Task, Thread};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};

/// What the conversation shows of the agent's work: the folds of the turns that ended, the runs of the steps not
/// hidden behind a closed fold, each in order, and the calls its cards stand for.
pub struct Layout {
    pub folds: Vec<Fold>,
    pub runs: Vec<Run>,
    pub delegations: Delegations,
}

/// The layout of `thread`'s work, the folds `opened` by the message each shows under being open.
pub fn layout(thread: &Thread, opened: &HashSet<ItemId>) -> Layout {
    let delegations = delegations(thread);
    let folds = folds(thread, &delegations);
    let closed = folds.iter().filter(|fold| !opened.contains(&fold.under));
    let hidden: HashSet<ItemId> = closed.flat_map(|fold| fold.hides.iter().copied()).collect();
    Layout { runs: runs(thread, &hidden, &delegations), folds, delegations }
}

/// The calls that delegated a task through Lithium's own tools, which show only as the task's card, as T3 Code leaves
/// out a delegation's row once the child's card shows: each with the item the card shows after, the last before it
/// that is no such call, so that tasks delegated one call after another show together.
pub type Delegations = HashMap<ItemId, ItemId>;

/// The [`Delegations`] of `thread`: each `delegate_task` call whose result names a task of the thread, as T3 Code
/// leaves out a delegation's row only once its output's task id matches a child's card, and keeps a failed one.
pub fn delegations(thread: &Thread) -> Delegations {
    let mut delegations = HashMap::new();
    let mut before = None;
    for item in &thread.items {
        match before {
            Some(before) if delegated(item).is_some_and(|task| thread.task(task).is_some()) => {
                delegations.insert(item.id, before);
            }
            _ => before = Some(item.id),
        }
    }
    delegations
}

/// The task the tool call `item` delegated, if it is a call of the daemon's `delegate_task` that completed and the
/// answer the daemon gave it, kept whole, names one, as T3 Code reads a delegation's task id from its output.
fn delegated(item: &Item) -> Option<u32> {
    #[derive(Deserialize)]
    struct Answer {
        #[serde(rename = "taskId")]
        task: u32,
    }
    if item.kind != ItemKind::ToolCall || item.state != ItemState::Complete || !delegates(item) {
        return None;
    }
    let answer = |attachment: &Attachment| match attachment {
        Attachment::Inline { text, .. } => serde_json::from_str::<Answer>(text).ok().map(|answer| answer.task),
        _ => None,
    };
    item.attachments.iter().find_map(answer)
}

/// Whether the tool call `item` is of the daemon's `delegate_task`, of its tool server `lithium`, by the name its
/// provider gives the call, as T3 Code tells one: Claude's `mcp__lithium__delegate_task`, Codex's
/// `lithium/delegate_task`, and Antigravity's `Run mcp_lithium_delegate_task`, or its `MCP Tool delegate_task` through
/// `call_mcp_tool`, whose input names the server and the tool.
fn delegates(item: &Item) -> bool {
    #[derive(Deserialize)]
    struct Proxied {
        #[serde(rename = "ServerName")]
        server: String,
        #[serde(rename = "ToolName")]
        tool: String,
    }
    let proxied = || match &item.input {
        Some(Input::Tool { input: Attachment::Inline { text, .. } }) => serde_json::from_str::<Proxied>(text)
            .is_ok_and(|proxied| proxied.server == "lithium" && proxied.tool == "delegate_task"),
        _ => false,
    };
    let text = item.text.trim().trim_end_matches('?');
    match text.split_whitespace().next().unwrap_or_default() {
        "mcp__lithium__delegate_task" | "lithium/delegate_task" => true,
        _ => text == "Run mcp_lithium_delegate_task" || (text == "MCP Tool delegate_task" && proxied()),
    }
}

/// The item the card of a task started after `after` shows after, of `delegations`.
pub fn card_after(delegations: &Delegations, after: Option<ItemId>) -> Option<ItemId> {
    after.map(|after| delegations.get(&after).copied().unwrap_or(after))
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
    /// How long, in milliseconds, the work went on: for the turn's own work, the whole turn, from its start to its end;
    /// for the work after a message sent into it, as T3 Code times that, from the message to the latest end among the
    /// items the part holds. Not known where any of those has no time, as one recorded before times were.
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
fn folds(thread: &Thread, delegations: &Delegations) -> Vec<Fold> {
    let opens: HashSet<ItemId> = thread.turns.iter().copied().collect();
    let latest = thread.turns.last().copied();
    let mut cards: HashMap<ItemId, Vec<&Task>> = HashMap::new();
    for task in &thread.tasks {
        if let Some(after) = card_after(delegations, task.after) {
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
            let end = thread.turn_ends.iter().find(|end| end.turn == opener.id);
            let took = opener.started.zip(end).map(|(start, end)| end.at.saturating_sub(start));
            folds.extend(turn_folds(opener.id, took, turn, latest == Some(opener.id), &cards, delegations));
        }
    }
    folds
}

/// The folds of the ended turn that `opener` opened, which `took` so long, whose items after it are `turn`, if it is
/// the `latest` turn, the cards shown after each item being `cards`, and the calls they stand for `delegations`, which
/// show nothing of their own. All of the agent's work but its last reply folds, bar what T3 Code keeps in sight: the
/// latest compaction, the cards after an item while any of them runs, a question answered, and anything that still
/// asks; and after the last reply, anything but work done without failing. A message the user sends into the turn once
/// it has done something parts it, the work after the message folding under a line of its own, which shows only where
/// it hides something; and no line shows where the turn hides nothing but compaction.
fn turn_folds(
    opener: ItemId,
    took: Option<u64>,
    turn: &[Item],
    latest: bool,
    cards: &HashMap<ItemId, Vec<&Task>>,
    delegations: &Delegations,
) -> Vec<Fold> {
    let has = |kind| turn.iter().any(|item: &Item| item.kind == kind);
    let stopped = has(ItemKind::Interruption);
    if has(ItemKind::Failure) || (stopped && latest) {
        return Vec::new();
    }
    let reply = turn.iter().rposition(|item| item.kind == ItemKind::AssistantText && shows(item));
    let compaction = turn.iter().rposition(|item| item.kind == ItemKind::Compaction);
    let before_reply = |at: usize| reply.is_none_or(|reply| at < reply);
    let hidden = |at: usize, item: &Item| match item.kind {
        _ if !is_work(item) || Some(at) == reply || delegations.contains_key(&item.id) => false,
        _ if item.kind.asks_the_user() && item.state == ItemState::Open => false,
        _ if item.questions.as_ref().is_some_and(|questions| !questions.replies.is_empty()) => false,
        ItemKind::Compaction => Some(at) != compaction,
        _ => before_reply(at) || item.state == ItemState::Complete,
    };
    let begun = |under, part, took| (Fold { under, part, took, hides: Vec::new(), cards: Vec::new() }, false);
    // The cards after an item show as one group, which folds once all of them have ended, as T3 Code keeps a run's
    // subagents that come one after another in sight while any of them runs.
    let fold_group = |after: ItemId, (fold, hides_work): &mut (Fold, bool)| {
        let group = cards.get(&after).map_or(&[][..], Vec::as_slice);
        if !group.is_empty() && group.iter().all(|task| task.ended.is_some()) {
            fold.cards.extend(group.iter().map(|task| task.id));
            *hides_work = true;
        }
    };
    // Each part, and whether it hides anything that shows but compaction.
    let mut parts = vec![begun(opener, if stopped { Part::Stopped } else { Part::Worked }, took)];
    fold_group(opener, &mut parts[0]);
    // Where each part starts among the turn's items, from which its time is told.
    let mut starts = vec![0];
    // Whether the last part holds any work yet, before which a message sent into the turn does not part it.
    let mut worked = cards.contains_key(&opener);
    for (at, item) in turn.iter().enumerate() {
        if item.kind == ItemKind::UserMessage {
            match parts.as_mut_slice() {
                _ if worked => {
                    parts.push(begun(item.id, Part::Continued, None));
                    starts.push(at);
                }
                // Messages sent into the turn one after another part it once, after the last of them.
                [_, .., (last, _)] => last.under = item.id,
                _ => {}
            }
        }
        let Some(part) = parts.last_mut() else { continue };
        if hidden(at, item) {
            part.0.hides.push(item.id);
            part.1 |= item.kind != ItemKind::Compaction && shows(item);
        }
        if before_reply(at) {
            fold_group(item.id, part);
        }
        worked = (worked && item.kind != ItemKind::UserMessage) || is_work(item) || cards.contains_key(&item.id);
    }
    if !parts.iter().any(|(_, hides_work)| *hides_work) {
        return Vec::new();
    }
    starts.push(turn.len());
    for (at, (fold, _)) in parts.iter_mut().enumerate().skip(1) {
        let held = &turn[starts[at]..starts[at + 1]];
        fold.took = held.iter().find(|item| item.id == fold.under).and_then(|from| continued(from, held));
    }
    let shown = parts.into_iter().enumerate().filter(|(at, (_, hides_work))| *at == 0 || *hides_work);
    shown.map(|(_, (fold, _))| fold).collect()
}

/// How long the work among `held`, after the message `from` sent into its turn, went on, in milliseconds: from when
/// `from` started to the latest end among them, the messages aside, as T3 Code counts no message among a fold's work,
/// if each of those is known.
fn continued(from: &Item, held: &[Item]) -> Option<u64> {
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
/// the cards shown after it, and anything `hidden` that would show, as T3 Code's work folded away parts the work on
/// either side of it. A call of `delegations` shows nothing of its own.
fn runs(thread: &Thread, hidden: &HashSet<ItemId>, delegations: &Delegations) -> Vec<Run> {
    let asked_about: HashSet<ItemId> = thread
        .items
        .iter()
        .filter(|item| item.state == ItemState::Open)
        .filter_map(|item| item.request.as_ref()?.call)
        .collect();
    let cards: HashSet<ItemId> = thread.tasks.iter().filter_map(|task| card_after(delegations, task.after)).collect();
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
            _ if !shows(item) || delegations.contains_key(&item.id) => Place::Nothing,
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
