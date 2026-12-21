//! Drawn only from the thread and the folds the user opened, so a client that opens a thread late shows what one that
//! watched it shows.

use super::Visibility;
use crate::data::{Attachment, Input, Item, ItemId, ItemKind, ItemState, Task, Thread};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};

pub struct Layout {
    pub folds: Vec<Fold>,
    pub runs: Vec<Run>,
    pub delegations: Delegations,
    /// What `visibility` leaves out, open fold or closed.
    pub left_out: HashSet<ItemId>,
}

pub fn layout(thread: &Thread, opened: &HashSet<ItemId>, visibility: Visibility) -> Layout {
    let delegations = delegations(thread);
    let opens = thread.inherited_turns.iter().chain(&thread.turns).copied().collect();
    let left_out = left_out(thread, visibility, &opens);
    // Zen leaves nothing to fold.
    let folds = if visibility == Visibility::Zen { Vec::new() } else { folds(thread, &delegations, &left_out, &opens) };
    let closed = folds.iter().filter(|fold| !opened.contains(&fold.under));
    let hidden: HashSet<ItemId> = closed.flat_map(|fold| fold.hides.iter().copied()).collect();
    Layout { runs: runs(thread, &hidden, &left_out, &delegations), folds, delegations, left_out }
}

/// What `visibility` leaves out of the thread, as [`layout`] says, for what needs no more of the layout.
pub fn left_out_by(thread: &Thread, visibility: Visibility) -> HashSet<ItemId> {
    let opens = thread.inherited_turns.iter().chain(&thread.turns).copied().collect();
    left_out(thread, visibility, &opens)
}

/// The calls an open request asks about, which show whatever the mode so that the request does.
fn asked_about(thread: &Thread) -> HashSet<ItemId> {
    let open = thread.items.iter().filter(|item| item.state == ItemState::Open);
    open.filter_map(|item| item.request.as_ref()?.call).collect()
}

/// T3 Code's `timelineRowEntries`. Its kinds of tool call that a mode can hide are all [`ItemKind::ToolCall`] here.
fn left_out(thread: &Thread, visibility: Visibility, opens: &HashSet<ItemId>) -> HashSet<ItemId> {
    let asked_about = asked_about(thread);
    let answers = if visibility == Visibility::Zen { answers(thread, opens) } else { HashSet::new() };
    let shows = |at: usize, item: &Item| match (visibility, item.kind) {
        // The activity line covers a manual compaction until its outcome arrives. Only a turn that ended
        // without one needs a neutral entry in history.
        (_, ItemKind::UserMessage) if item.requests_compaction() => {
            let mut turn = thread.items[at + 1..].iter().take_while(|next| !opens.contains(&next.id));
            thread.running_turn != Some(item.id) && !turn.any(|next| next.kind == ItemKind::Compaction)
        }
        (Visibility::ShowAll, _) => true,
        (_, ItemKind::ToolCall) if asked_about.contains(&item.id) => true,
        (Visibility::HideSuccessful, ItemKind::ToolCall) => item.state != ItemState::Complete,
        (Visibility::HideAll, ItemKind::ToolCall) => false,
        (Visibility::HideSuccessful | Visibility::HideAll, _) => true,
        (Visibility::Zen, ItemKind::AssistantText) => answers.contains(&item.id),
        (Visibility::Zen, ItemKind::PermissionRequest) => item.state == ItemState::Open,
        (Visibility::Zen, ItemKind::Question) => {
            item.state == ItemState::Open
                || item.questions.as_ref().is_some_and(|questions| !questions.replies.is_empty())
        }
        (Visibility::Zen, ItemKind::ToolCall | ItemKind::Thinking | ItemKind::Todos) => false,
        (Visibility::Zen, _) => true,
    };
    thread.items.iter().enumerate().filter_map(|(at, item)| (!shows(at, item)).then_some(item.id)).collect()
}

/// The replies Zen shows: the last of each turn that has ended, and the first reply to a message sent into a turn
/// where the next thing the agent said was another reply, as T3 Code's `deriveInFlightSteerAnswerIds` keeps it.
fn answers(thread: &Thread, opens: &HashSet<ItemId>) -> HashSet<ItemId> {
    let mut answers = HashSet::new();
    let (mut last, mut running) = (None, false);
    let (mut awaited, mut candidate) = (false, None);
    for item in thread.items.iter().filter(|item| item.kind != ItemKind::Thinking && shows(item)) {
        let reply = item.kind == ItemKind::AssistantText;
        if opens.contains(&item.id) {
            answers.extend(last.take().filter(|_| !running));
            running = thread.running_turn == Some(item.id);
            awaited = false;
        } else if item.kind == ItemKind::UserMessage {
            awaited = true;
        }
        answers.extend(candidate.take().filter(|_| reply));
        if reply {
            last = Some(item.id);
            candidate = std::mem::take(&mut awaited).then_some(item.id);
        }
    }
    answers.extend(last.filter(|_| !running));
    answers
}

/// A visible action speaks for itself. In Zen even the streaming reply is hidden.
pub fn thinking(thread: &Thread, left_out: &HashSet<ItemId>) -> bool {
    let Some(opener) = thread.running_turn else { return false };
    let mut turn = thread.items.iter().rev().take_while(|item| item.id != opener);
    !turn.any(|item| {
        item.state == ItemState::Open
            && !left_out.contains(&item.id)
            && matches!(
                item.kind,
                ItemKind::AssistantText | ItemKind::ToolCall | ItemKind::Setup | ItemKind::Compaction
            )
            && shows(item)
    })
}

/// One line of what the agent last thought or said in the running turn, which Zen shows while the turn's answer is
/// still to come, as T3 Code's `liveAnswerPreview`.
pub fn live_answer(thread: &Thread) -> Option<String> {
    let opener = thread.running_turn?;
    let turn = thread.items.iter().rev().take_while(|item| item.id != opener);
    let said = turn.filter(|item| matches!(item.kind, ItemKind::AssistantText | ItemKind::Thinking));
    said.map(preview).find(|line| !line.is_empty())
}

/// Each delegating call, mapped to the item its task's card shows after: the last item before it that is no such call,
/// so that tasks delegated one after another show together.
pub type Delegations = HashMap<ItemId, ItemId>;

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

fn delegated(item: &Item) -> Option<u32> {
    #[derive(Deserialize)]
    struct Answer {
        #[serde(rename = "taskId")]
        task: u32,
    }
    if item.state != ItemState::Complete || item.daemon_tool() != Some("delegate_task") {
        return None;
    }
    let answer = |attachment: &Attachment| match attachment {
        Attachment::Inline { text, .. } => serde_json::from_str::<Answer>(text).ok().map(|answer| answer.task),
        _ => None,
    };
    item.attachments.iter().find_map(answer)
}

pub fn card_after(delegations: &Delegations, after: Option<ItemId>) -> Option<ItemId> {
    after.map(|after| delegations.get(&after).copied().unwrap_or(after))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fold {
    pub under: ItemId,
    pub part: Part,
    /// Milliseconds. None where any time it spans was not recorded.
    pub took: Option<u64>,
    pub hides: Vec<ItemId>,
    pub cards: Vec<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Worked,
    Stopped,
    Continued,
}

impl Fold {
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

/// A failed turn never folds, so the failure reads in place.
fn folds(thread: &Thread, delegations: &Delegations, left_out: &HashSet<ItemId>, opens: &HashSet<ItemId>) -> Vec<Fold> {
    let latest = thread.turns.last().or(thread.inherited_turns.last()).copied();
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
            let latest = latest == Some(opener.id);
            folds.extend(turn_folds(opener.id, took, turn, latest, &cards, delegations, left_out));
        }
    }
    folds
}

fn turn_folds(
    opener: ItemId,
    took: Option<u64>,
    turn: &[Item],
    latest: bool,
    cards: &HashMap<ItemId, Vec<&Task>>,
    delegations: &Delegations,
    left_out: &HashSet<ItemId>,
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
        // What the mode leaves out is no fold's to hide, so a turn with nothing else to fold has no fold.
        _ if left_out.contains(&item.id) => false,
        _ if item.kind.asks_the_user() && item.state == ItemState::Open => false,
        _ if item.questions.as_ref().is_some_and(|questions| !questions.replies.is_empty()) => false,
        // A setup that failed reads in place, as T3 Code warns of one beside the thread.
        ItemKind::Setup if item.state == ItemState::Failed => false,
        ItemKind::Compaction => Some(at) != compaction,
        _ => before_reply(at) || item.state == ItemState::Complete,
    };
    let begun = |under, part, took| (Fold { under, part, took, hides: Vec::new(), cards: Vec::new() }, false);
    let fold_group = |after: ItemId, (fold, hides_work): &mut (Fold, bool)| {
        let group = cards.get(&after).map_or(&[][..], Vec::as_slice);
        if !group.is_empty() && group.iter().all(|task| task.ended.is_some()) {
            fold.cards.extend(group.iter().map(|task| task.id));
            *hides_work = true;
        }
    };
    // Each part, with whether it hides anything shown but compaction.
    let mut parts = vec![begun(opener, if stopped { Part::Stopped } else { Part::Worked }, took)];
    fold_group(opener, &mut parts[0]);
    let mut starts = vec![0];
    // Whether the last part holds any work yet; until it does, a message sent into the turn does not part it.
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

fn continued(from: &Item, held: &[Item]) -> Option<u64> {
    let work = held.iter().filter(|item| item.kind != ItemKind::UserMessage);
    let ends: Option<Vec<u64>> = work.map(|item| item.ended).collect();
    Some(ends?.into_iter().max()?.saturating_sub(from.started?))
}

fn is_work(item: &Item) -> bool {
    !matches!(
        item.kind,
        ItemKind::UserMessage
            | ItemKind::Wake
            | ItemKind::Notice
            | ItemKind::Interruption
            | ItemKind::Failure
            | ItemKind::Cleared
            | ItemKind::Switched
    )
}

/// Whether the item says anything yet: a reply or a thought only once it holds more than white space.
pub fn shows(item: &Item) -> bool {
    match item.kind {
        ItemKind::AssistantText => !item.text.trim().is_empty() || !item.attachments.is_empty(),
        ItemKind::Thinking => !item.text.trim().is_empty(),
        _ => true,
    }
}

/// `live` while the steps end the running turn, or while one of them still runs though something shown since ended the
/// run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Run {
    pub steps: Vec<ItemId>,
    pub live: bool,
}

impl Run {
    pub fn head(&self) -> ItemId {
        self.steps[0]
    }

    pub fn gathered(&self) -> bool {
        self.live || self.steps.len() > 1
    }
}

enum Place {
    Step,
    Ends,
    Nothing,
}

fn runs(thread: &Thread, hidden: &HashSet<ItemId>, left_out: &HashSet<ItemId>, delegations: &Delegations) -> Vec<Run> {
    let asked_about = asked_about(thread);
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
            _ if !shows(item) || delegations.contains_key(&item.id) || left_out.contains(&item.id) => Place::Nothing,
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

pub fn now<'a>(steps: &[&'a Item]) -> Option<&'a Item> {
    steps.iter().rfind(|step| step.state == ItemState::Open).or(steps.last()).copied()
}

pub fn last_thought<'a>(steps: &[&'a Item]) -> Option<&'a Item> {
    steps.iter().rfind(|step| step.kind == ItemKind::Thinking).copied()
}

pub fn opening(thought: &str) -> String {
    plain(&shown_of(thought).lines().map(unmarked_line).collect::<Vec<_>>().join(" "))
}

pub fn preview(item: &Item) -> String {
    // Codex streams several summaries into one item, separated by blank lines.
    let text = if item.kind == ItemKind::Thinking {
        item.text.trim_end().rsplit("\n\n").next().unwrap_or_default()
    } else {
        &item.text
    };
    let opening = shown_of(text);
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

/// Bounded because thinking may run long and is read again as it streams.
fn shown_of(thought: &str) -> &str {
    let thought = thought.trim_start();
    &thought[..thought.char_indices().nth(2000).map_or(thought.len(), |(at, _)| at)]
}

fn plain(text: &str) -> String {
    let text = linked_text(text).replace(['*', '`'], "").replace("~~", "");
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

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
    fn weight(self) -> u8 {
        match self {
            Action::Command | Action::Edit => 0,
            Action::Read | Action::CodeSearch | Action::WebSearch => 1,
            Action::Other => 2,
        }
    }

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

/// A read or a search is known only by the tool's name, the first word of the call's text.
fn action(call: &Item) -> Action {
    match call.input {
        Some(Input::Command { .. }) => return Action::Command,
        Some(Input::Edit { .. }) => return Action::Edit,
        Some(Input::Tool { .. }) | None => {}
    }
    let name = call.text.split_whitespace().next().unwrap_or_default();
    // A server's tool name, as `mcp__linear__list` or `linear/list`, says nothing of what it does.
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

fn lowered(clause: &str) -> String {
    let mut chars = clause.chars();
    chars.next().map(|first| first.to_lowercase().chain(chars).collect()).unwrap_or_default()
}
