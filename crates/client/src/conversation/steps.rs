//! Drawn only from the thread and the folds the user opened, so a client that opens a thread late shows what one that
//! watched it shows.

use super::Visibility;
use crate::change::ThreadChange;
use crate::daemons::Since;
use crate::data::{Attachment, Input, Item, ItemId, ItemKind, ItemState, Task, Thread, ThreadId};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};

pub struct Layout {
    pub folds: Vec<Fold>,
    pub runs: Vec<Run>,
    pub delegations: Delegations,
    /// What `visibility` leaves out, open fold or closed.
    pub left_out: HashSet<ItemId>,
}

/// Cached [`Layout`] that skips full relayout on non-structural thread updates, such as streamed text appending to an
/// item that is already open and shown.
pub struct StepsLayout {
    thread: ThreadId,
    visibility: Visibility,
    running_turn: Option<ItemId>,
    item_count: usize,
    task_count: usize,
    opened: HashSet<ItemId>,
    shown_open: HashSet<ItemId>,
    open_tasks: HashSet<u32>,
    layout: Layout,
}

impl StepsLayout {
    pub fn new(thread: &Thread, opened: &HashSet<ItemId>, visibility: Visibility) -> Self {
        let mut cached = Self {
            thread: thread.id,
            visibility,
            running_turn: thread.running_turn,
            item_count: thread.items.len(),
            task_count: thread.tasks.len(),
            opened: opened.clone(),
            shown_open: HashSet::new(),
            open_tasks: HashSet::new(),
            layout: Layout {
                folds: Vec::new(),
                runs: Vec::new(),
                delegations: HashMap::new(),
                left_out: HashSet::new(),
            },
        };
        cached.rebuild(thread, opened, visibility);
        cached
    }

    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    pub fn into_layout(self) -> Layout {
        self.layout
    }

    /// Updates the cached layout from `since`. Returns `true` when the layout was recomputed, or `false` when the
    /// changes could not alter it.
    pub fn sync(&mut self, thread: &Thread, opened: &HashSet<ItemId>, visibility: Visibility, since: &Since) -> bool {
        let same_shape = self.thread == thread.id
            && self.visibility == visibility
            && self.running_turn == thread.running_turn
            && self.item_count == thread.items.len()
            && self.task_count == thread.tasks.len()
            && self.opened == *opened;
        if same_shape {
            match since {
                Since::Nothing => return false,
                Since::Hints(hints) if self.non_structural(thread, hints) => return false,
                Since::Hints(_) | Since::Afresh => {}
            }
        }
        self.rebuild(thread, opened, visibility);
        true
    }

    fn non_structural(&self, thread: &Thread, hints: &[ThreadChange]) -> bool {
        hints.iter().all(|hint| match *hint {
            ThreadChange::Setup => true,
            ThreadChange::Item(id) => {
                self.shown_open.contains(&id)
                    && thread.items.iter().rev().find(|item| item.id == id).is_some_and(is_stable_open_item)
            }
            ThreadChange::Task(id) => {
                self.open_tasks.contains(&id) && thread.task(id).is_some_and(|task| task.ended.is_none())
            }
            ThreadChange::Rewound(_) | ThreadChange::Other => false,
        })
    }

    fn rebuild(&mut self, thread: &Thread, opened: &HashSet<ItemId>, visibility: Visibility) {
        self.thread = thread.id;
        self.visibility = visibility;
        self.running_turn = thread.running_turn;
        self.item_count = thread.items.len();
        self.task_count = thread.tasks.len();
        self.opened.clone_from(opened);
        self.shown_open.clear();
        for item in &thread.items {
            if is_stable_open_item(item) {
                self.shown_open.insert(item.id);
            }
        }
        self.open_tasks.clear();
        for task in &thread.tasks {
            if task.ended.is_none() {
                self.open_tasks.insert(task.id);
            }
        }
        self.layout = layout(thread, opened, visibility);
    }
}

fn is_stable_open_item(item: &Item) -> bool {
    item.state == ItemState::Open
        && !matches!(item.kind, ItemKind::UserMessage | ItemKind::PermissionRequest | ItemKind::Question)
        && item.request.is_none()
        && item.questions.is_none()
        && shows(item)
}

pub fn layout(thread: &Thread, opened: &HashSet<ItemId>, visibility: Visibility) -> Layout {
    let delegations = delegations(thread);
    let mut opens = HashSet::with_capacity(thread.inherited_turns.len() + thread.turns.len());
    opens.extend(thread.inherited_turns.iter().copied());
    opens.extend(thread.turns.iter().copied());
    let (asked_about, has_permissions) = scan_requests(thread);
    let left_out = left_out(thread, visibility, &opens, &asked_about);
    // Zen leaves nothing to fold.
    let folds = if visibility == Visibility::Zen { Vec::new() } else { folds(thread, &delegations, &left_out, &opens) };
    let closed = folds.iter().filter(|fold| !opened.contains(&fold.under));
    let hidden: HashSet<ItemId> = closed.flat_map(|fold| fold.hides.iter().copied()).collect();
    Layout {
        runs: runs(thread, &hidden, &left_out, &delegations, &asked_about, has_permissions),
        folds,
        delegations,
        left_out,
    }
}

/// What `visibility` leaves out of the thread, as [`layout`] says, for what needs no more of the layout.
pub fn left_out_by(thread: &Thread, visibility: Visibility) -> HashSet<ItemId> {
    let mut opens = HashSet::with_capacity(thread.inherited_turns.len() + thread.turns.len());
    opens.extend(thread.inherited_turns.iter().copied());
    opens.extend(thread.turns.iter().copied());
    let (asked_about, _) = scan_requests(thread);
    left_out(thread, visibility, &opens, &asked_about)
}

/// The calls an open request asks about, which show whatever the mode so that the request does, and whether the thread
/// holds any permission request at all.
fn scan_requests(thread: &Thread) -> (HashSet<ItemId>, bool) {
    let mut asked = HashSet::new();
    let mut has_permissions = false;
    for item in &thread.items {
        if item.kind == ItemKind::PermissionRequest {
            has_permissions = true;
        }
        if item.state == ItemState::Open
            && let Some(call) = item.request.as_ref().and_then(|request| request.call)
        {
            asked.insert(call);
        }
    }
    (asked, has_permissions)
}

fn left_out(
    thread: &Thread,
    visibility: Visibility,
    opens: &HashSet<ItemId>,
    asked_about: &HashSet<ItemId>,
) -> HashSet<ItemId> {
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
/// where the next thing the agent said was another reply.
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

/// As [`thinking`], computed from the running turn alone without building `left_out` over the whole thread.
pub fn thinking_for(thread: &Thread, visibility: Visibility) -> bool {
    let Some(opener) = thread.running_turn else { return false };
    let last_turn = thread.turns.last().or(thread.inherited_turns.last()).copied();
    let Some(opener_at) =
        (last_turn == Some(opener)).then(|| thread.items.iter().rposition(|item| item.id == opener)).flatten()
    else {
        return thinking(thread, &left_out_by(thread, visibility));
    };
    let turn = &thread.items[opener_at + 1..];
    match visibility {
        Visibility::ShowAll | Visibility::HideSuccessful => !turn.iter().rev().any(|item| {
            item.state == ItemState::Open
                && matches!(
                    item.kind,
                    ItemKind::AssistantText | ItemKind::ToolCall | ItemKind::Setup | ItemKind::Compaction
                )
                && shows(item)
        }),
        Visibility::HideAll => {
            let mut asked: Vec<ItemId> = Vec::new();
            for item in turn {
                if item.state == ItemState::Open
                    && let Some(call) = item.request.as_ref().and_then(|request| request.call)
                {
                    asked.push(call);
                }
            }
            !turn.iter().rev().any(|item| {
                item.state == ItemState::Open
                    && match item.kind {
                        ItemKind::AssistantText | ItemKind::Setup | ItemKind::Compaction => shows(item),
                        ItemKind::ToolCall => asked.contains(&item.id),
                        _ => false,
                    }
            })
        }
        Visibility::Zen => {
            let mut asked: Vec<ItemId> = Vec::new();
            let mut awaited = false;
            let mut candidate_open = false;
            for item in turn {
                if item.state == ItemState::Open {
                    if matches!(item.kind, ItemKind::Setup | ItemKind::Compaction) {
                        return false;
                    }
                    if let Some(call) = item.request.as_ref().and_then(|request| request.call) {
                        asked.push(call);
                    }
                }
                if item.kind == ItemKind::Thinking || !shows(item) {
                    continue;
                }
                let reply = item.kind == ItemKind::AssistantText;
                if item.kind == ItemKind::UserMessage {
                    awaited = true;
                }
                if reply && candidate_open {
                    return false;
                }
                candidate_open = false;
                if reply {
                    candidate_open = std::mem::take(&mut awaited) && item.state == ItemState::Open;
                }
            }
            !(!asked.is_empty()
                && turn.iter().any(|item| {
                    item.state == ItemState::Open && item.kind == ItemKind::ToolCall && asked.contains(&item.id)
                }))
        }
    }
}

/// One line of what the agent last thought or said in the running turn, which Zen shows while the turn's answer is
/// still to come.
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
    if thread.tasks.is_empty() {
        return delegations;
    }
    let tasks: HashSet<u32> = thread.tasks.iter().map(|task| task.id).collect();
    let mut before = None;
    for item in &thread.items {
        match before {
            Some(before) if delegated(item).is_some_and(|task| tasks.contains(&task)) => {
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
        Attachment::Inline { text, .. } if text.contains("taskId") => {
            serde_json::from_str::<Answer>(text).ok().map(|answer| answer.task)
        }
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
    let mut turn_ends: HashMap<ItemId, u64> = HashMap::with_capacity(thread.turn_ends.len());
    for end in &thread.turn_ends {
        turn_ends.entry(end.turn).or_insert(end.at);
    }
    let items = &thread.items;
    let opening = |from: usize| items[from..].iter().position(|item| opens.contains(&item.id)).map(|at| from + at);
    let mut folds = Vec::new();
    let mut next = opening(0);
    while let Some(at) = next {
        next = opening(at + 1);
        let (opener, turn) = (&items[at], &items[at + 1..next.unwrap_or(items.len())]);
        if Some(opener.id) != thread.running_turn {
            let end = turn_ends.get(&opener.id).copied();
            let took = opener.started.zip(end).map(|(start, end)| end.saturating_sub(start));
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
    let (mut stopped, mut reply, mut compaction) = (false, None, None);
    for (at, item) in turn.iter().enumerate() {
        match item.kind {
            ItemKind::Failure => return Vec::new(),
            ItemKind::Interruption => stopped = true,
            ItemKind::AssistantText if shows(item) => reply = Some(at),
            ItemKind::Compaction => compaction = Some(at),
            _ => {}
        }
    }
    if stopped && latest {
        return Vec::new();
    }
    let before_reply = |at: usize| reply.is_none_or(|reply| at < reply);
    let hidden = |at: usize, item: &Item| match item.kind {
        _ if !is_work(item) || Some(at) == reply || delegations.contains_key(&item.id) => false,
        // What the mode leaves out is no fold's to hide, so a turn with nothing else to fold has no fold.
        _ if left_out.contains(&item.id) => false,
        _ if item.kind.asks_the_user() && item.state == ItemState::Open => false,
        _ if item.questions.as_ref().is_some_and(|questions| !questions.replies.is_empty()) => false,
        // A setup that failed reads in place.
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

fn runs(
    thread: &Thread,
    hidden: &HashSet<ItemId>,
    left_out: &HashSet<ItemId>,
    delegations: &Delegations,
    asked_about: &HashSet<ItemId>,
    has_permissions: bool,
) -> Vec<Run> {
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
        if has_permissions && item.kind == ItemKind::ToolCall {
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

#[cfg(test)]
mod tests {
    use super::*;
    use lithium_protocol::{ThreadEvent, ThreadId};

    const ALL_VISIBILITIES: [Visibility; 4] =
        [Visibility::ShowAll, Visibility::HideSuccessful, Visibility::HideAll, Visibility::Zen];

    fn start_turn(thread: &mut Thread, id: u64) {
        let item = ItemId(id);
        thread.apply(&ThreadEvent::MessageWaiting {
            item,
            text: format!("msg {id}"),
            send_id: None,
            agent: None,
            selection: None,
            attachments: Vec::new(),
            held: false,
            unattended: false,
            scheduled_task: None,
        });
        thread.apply(&ThreadEvent::TurnStarted { message: item, at: Some(id * 1000) });
    }

    fn assert_thinking_parity(thread: &Thread) {
        for visibility in ALL_VISIBILITIES {
            let expected = thinking(thread, &left_out_by(thread, visibility));
            assert_eq!(thinking_for(thread, visibility), expected, "visibility={visibility:?}");
        }
    }

    fn assert_layout_eq(actual: &Layout, expected: &Layout) {
        assert_eq!(actual.folds, expected.folds);
        assert_eq!(actual.runs, expected.runs);
        assert_eq!(actual.delegations, expected.delegations);
        assert_eq!(actual.left_out, expected.left_out);
    }

    #[test]
    fn thinking_for_matches_left_out_across_visibilities_and_steered_replies() {
        let mut thread = Thread::new(ThreadId(1), "codex", "/work");
        assert_thinking_parity(&thread);

        start_turn(&mut thread, 1);
        assert_thinking_parity(&thread);

        // Open tool call without permission request is hidden in HideAll and Zen.
        thread.apply(&ThreadEvent::ItemStarted {
            item: ItemId(2),
            kind: ItemKind::ToolCall,
            text: "Read".into(),
            at: None,
        });
        assert_thinking_parity(&thread);

        // An open permission request makes that tool call visible in every mode.
        thread.apply(&ThreadEvent::Asked {
            item: ItemId(3),
            text: "Allow?".into(),
            call: Some(ItemId(2)),
            input: None,
            takes: Default::default(),
            at: None,
        });
        assert_thinking_parity(&thread);

        thread.apply(&ThreadEvent::ItemCompleted { item: ItemId(2), at: None });
        thread.apply(&ThreadEvent::ItemCompleted { item: ItemId(3), at: None });
        assert_thinking_parity(&thread);

        // Steered user message followed by an open reply, then another reply promotes the first into Zen answers.
        thread.apply(&ThreadEvent::MessageWaiting {
            item: ItemId(4),
            text: "steer".into(),
            send_id: None,
            agent: None,
            selection: None,
            attachments: Vec::new(),
            held: false,
            unattended: false,
            scheduled_task: None,
        });
        thread.apply(&ThreadEvent::Steered { message: ItemId(4), at: None });
        thread.apply(&ThreadEvent::ItemStarted {
            item: ItemId(5),
            kind: ItemKind::AssistantText,
            text: "first".into(),
            at: None,
        });
        assert_thinking_parity(&thread);

        thread.apply(&ThreadEvent::ItemStarted {
            item: ItemId(6),
            kind: ItemKind::AssistantText,
            text: "second".into(),
            at: None,
        });
        assert_thinking_parity(&thread);
    }

    #[test]
    fn steps_layout_sync_skips_streamed_text_and_rebuilds_on_structural_changes() {
        let mut thread = Thread::new(ThreadId(1), "codex", "/work");
        start_turn(&mut thread, 1);
        let reply = ItemId(2);
        thread.apply(&ThreadEvent::ItemStarted {
            item: reply,
            kind: ItemKind::AssistantText,
            text: String::new(),
            at: None,
        });
        let opened = HashSet::new();
        let mut cached = StepsLayout::new(&thread, &opened, Visibility::ShowAll);

        // Transitioning from empty (not shown) to non-empty must rebuild.
        thread.apply(&ThreadEvent::TextAppended { item: reply, text: "Hello".into() });
        assert!(cached.sync(&thread, &opened, Visibility::ShowAll, &Since::Hints(vec![ThreadChange::Item(reply)])));
        assert_layout_eq(cached.layout(), &layout(&thread, &opened, Visibility::ShowAll));

        // Further streaming tokens on an already-shown open item must skip relayout.
        thread.apply(&ThreadEvent::TextAppended { item: reply, text: " world".into() });
        assert!(!cached.sync(&thread, &opened, Visibility::ShowAll, &Since::Hints(vec![ThreadChange::Item(reply)])));
        assert_layout_eq(cached.layout(), &layout(&thread, &opened, Visibility::ShowAll));

        // Completing the item or changing visibility must rebuild.
        thread.apply(&ThreadEvent::ItemCompleted { item: reply, at: None });
        assert!(cached.sync(&thread, &opened, Visibility::ShowAll, &Since::Hints(vec![ThreadChange::Item(reply)])));
        assert_layout_eq(cached.layout(), &layout(&thread, &opened, Visibility::ShowAll));

        assert!(cached.sync(&thread, &opened, Visibility::Zen, &Since::Nothing));
        assert_layout_eq(cached.layout(), &layout(&thread, &opened, Visibility::Zen));

        // Rewinding must rebuild.
        thread.apply(&ThreadEvent::Rewound { message: ItemId(1) });
        assert!(cached.sync(&thread, &opened, Visibility::Zen, &Since::Hints(vec![ThreadChange::Rewound(ItemId(1))])));
        assert_layout_eq(cached.layout(), &layout(&thread, &opened, Visibility::Zen));
    }
}
