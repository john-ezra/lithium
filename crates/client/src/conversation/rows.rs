//! A conversation as rows ready to draw, for an app that only draws: each a piece drawn on its own, a message, a step's
//! line, one block of a reply, in the order they read, and nothing of what a fold or a preference hides. [`Rows`] holds
//! what one view was last given and what its reader opened, and says how to bring the view up to the thread as it
//! stands: which rows went, which came, and which say something else. A row keeps its [`RowId`] for as long as it
//! shows, so that a view draws again only what changed, and its reader keeps their place.
//!
//! The rows are worked out whole from the thread each time and then compared with those held, so what a view that
//! watched every change shows is what one that opened the thread since does. A thread of thousands of items takes about
//! a millisecond, and a change of one word then reaches the view as the one block it is in.

use super::Visibility;
use super::folding::{Folding, Place};
use super::lines::{self, OpenRequests, StepLine, held};
use super::markdown::{self, Block};
use super::waiting;
use super::words::{self, one_line};
use super::{input, todos};
use crate::agents::{Locates, task_name};
use crate::comments;
use crate::daemons::OnItsWay;
use crate::data::{Attachment, Item, ItemId, ItemKind, ItemState, SendId, Task, Thread, TodoState};
use crate::machine::ThreadAt;
use crate::palette::Tone;
use crate::review::{self, RowSaid, question};
use crate::standing::{Mark, ThreadStanding};
use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub id: RowId,
    pub stands: Stands,
    pub shows: Shows,
}

/// What a row is of. Told apart by it from every other row of the conversation, and the same for as long as it shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RowId {
    /// The item itself, or a message that waits, whose item it becomes.
    Item {
        item: ItemId,
    },
    /// One of the blocks of a reply, or of an opened thought.
    Block {
        item: ItemId,
        at: u32,
    },
    /// What an opened step holds, under its line.
    Whole {
        item: ItemId,
    },
    /// What an item carries, under it.
    Carried {
        item: ItemId,
        at: u32,
    },
    /// The line of the run the item leads.
    Run {
        item: ItemId,
    },
    /// The line of the fold under the item.
    Fold {
        item: ItemId,
    },
    /// The line of a group of tasks, by the first of them.
    Group {
        task: u32,
    },
    Card {
        task: u32,
    },
    /// A message on its way, which comes back as an item once its daemon has it.
    Sent {
        sent: SendId,
    },
}

/// How a row stands to the one above it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stands {
    /// Apart, as one thing said after another.
    Apart,
    /// As a paragraph after the one before it.
    Next,
    /// Close, as one more of a list.
    Close,
    /// Under the line it opened from, as part of it.
    Under,
    /// Under a run's line, as its first step, or after another step, which a rail joins it to.
    Step { joined: bool },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Shows {
    /// A message of the user's or for the agent, in a block of its own. `word` says how one that waits its turn waits,
    /// and `waits` that it does, and so is drawn quiet.
    Message {
        sent_by: Option<String>,
        text: String,
        carried: Vec<String>,
        waits: bool,
        word: String,
    },
    /// Of a reply, or quiet, of a thought. Whether its code can be copied yet, as it can once the reply has ended.
    Block {
        block: Block,
        quiet: bool,
        copies: bool,
    },
    /// What an item carries, in words.
    Carried {
        said: String,
    },
    /// A step's line, a run's, a fold's or a group's. `under` is the opening of what the agent last thought. A tap opens
    /// or shuts it where `opens`, and does nothing elsewhere.
    Line {
        line: StepLine,
        under: Option<String>,
        opens: bool,
    },
    /// What a step was given and gave back, as it was written.
    Whole {
        given: Vec<input::Given>,
        gave: String,
        failed: bool,
    },
    /// The agent's list of its work, each thing of it with its mark's tone and its words'.
    Tasks {
        tasks: Vec<ListedTask>,
    },
    /// What the thread says of itself.
    Note {
        said: String,
        tells: Tells,
    },
    /// What the agent asked, or asks: its text, and how it stands.
    Asked {
        mark: String,
        text: String,
        after: String,
        asks: bool,
        held: Vec<String>,
    },
    Card {
        card: Card,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListedTask {
    pub state: TodoState,
    pub mark: Tone,
    pub words: Tone,
    pub text: String,
}

impl ListedTask {
    fn of(list: &Item) -> Vec<Self> {
        let listed = list.todos.iter().map(|todo| Self {
            state: todo.state,
            mark: todos::mark(todo.state).1,
            words: todos::tone(todo.state),
            text: one_line(&todo.text),
        });
        listed.collect()
    }
}

/// The steps of the workflow a thread runs, for an app with no column beside the conversation to list them in, where
/// their row in it scrolls away. They read as that row does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Steps {
    pub line: StepLine,
    pub tasks: Vec<ListedTask>,
}

impl Steps {
    pub fn of(thread: &Thread) -> Option<Self> {
        todos::steps(thread).map(|list| Self { line: StepLine::tasks(list, false), tasks: ListedTask::of(list) })
    }
}

/// What a note tells of, by which it is marked and how loud it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tells {
    /// What woke the agent, or that the conversation was compacted by hand.
    Quiet,
    /// Where the conversation was cut, compacted, handed on or begun afresh.
    Quieter,
    Warning,
    Failure,
}

/// A task the agent delegated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Card {
    pub name: String,
    /// What it is, how it stands and for how long it has run.
    pub standing: String,
    pub mark: Mark,
    pub mark_tone: Tone,
    pub runs_on: String,
    /// The opening of what it gave back, or how far along it is; empty where neither is known.
    pub detail: String,
    /// The thread it runs in, where that is known.
    pub opens: Option<ThreadAt>,
}

/// One step of bringing a view's rows up to date. They are taken in order, each where the ones before it left the rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Edit {
    /// From `at`, as many rows as `gone` go, and `rows` come in their place.
    Replace { at: u32, gone: u32, rows: Vec<Row> },
    /// The row at `at` says something else, and is the same row.
    Redraw { at: u32, row: Row },
}

/// What a conversation is drawn from beside its thread.
pub struct Around<'a> {
    pub locates: &'a dyn Locates,
    /// Whether the thread's daemon can be reached, by which a message about to start its turn is told from one that
    /// waits.
    pub reachable: bool,
    /// What was sent to the thread that its daemon has yet to show it took.
    pub on_their_way: &'a [OnItsWay],
    /// Milliseconds since the Unix epoch.
    pub now: u64,
}

#[derive(Default)]
pub struct Rows {
    folding: Folding,
    rows: Vec<Row>,
}

impl Rows {
    pub fn new(visibility: Visibility) -> Self {
        Self { folding: Folding::new(visibility), rows: Vec::new() }
    }

    /// Where the "Tool calls in chat" preference in force changed. [`Self::follow`] then says what that changes.
    pub fn set_visibility(&mut self, visibility: Visibility) {
        self.folding.set_visibility(visibility);
    }

    /// The reader opens or shuts what the row opens. [`Self::follow`] then says what that changes.
    pub fn toggle(&mut self, id: RowId) {
        match id {
            RowId::Item { item } => self.folding.toggle_step(item),
            RowId::Run { item } => self.folding.toggle_run(item),
            RowId::Fold { item } => self.folding.toggle_fold(item),
            RowId::Group { task } => self.folding.toggle_group(task),
            RowId::Block { .. }
            | RowId::Whole { .. }
            | RowId::Carried { .. }
            | RowId::Card { .. }
            | RowId::Sent { .. } => {}
        }
    }

    /// What brings a view that was given everything before up to `thread`.
    pub fn follow(&mut self, thread: &Thread, around: &Around) -> Vec<Edit> {
        self.folding.lay_out(thread);
        let now = Making::of(thread, &self.folding, around).rows();
        let edits = edits(&self.rows, &now);
        self.rows = now;
        edits
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// The thread is no longer shown, and nothing of it stays.
    pub fn clear(&mut self) -> Vec<Edit> {
        let gone = std::mem::take(&mut self.rows).len();
        match gone {
            0 => Vec::new(),
            gone => vec![Edit::Replace { at: 0, gone: count(gone), rows: Vec::new() }],
        }
    }
}

fn count(rows: usize) -> u32 {
    u32::try_from(rows).unwrap_or(u32::MAX)
}

/// What makes `now` of `was`. Rows keep their order as a thread grows, so those of both are paired in the order they
/// come; one that did move goes and comes again.
fn edits(was: &[Row], now: &[Row]) -> Vec<Edit> {
    let same = was.iter().zip(now).take_while(|(was, now)| was == now).count();
    let ends = was[same..].iter().rev().zip(now[same..].iter().rev()).take_while(|(was, now)| was == now).count();
    let (was, now) = (&was[same..was.len() - ends], &now[same..now.len() - ends]);
    let held: HashMap<RowId, usize> = was.iter().enumerate().map(|(at, row)| (row.id, at)).collect();
    let mut edits = Vec::new();
    // How far into each the pairing has come, and where that is among the rows as edited so far.
    let (mut from, mut begun, mut at) = (0, 0, same);
    let mut replace = |at: &mut usize, gone: usize, rows: &[Row]| {
        if gone > 0 || !rows.is_empty() {
            edits.push(Edit::Replace { at: count(*at), gone: count(gone), rows: rows.to_vec() });
            *at += rows.len();
        }
    };
    let mut redrawn = Vec::new();
    for (to, row) in now.iter().enumerate() {
        let Some(&pair) = held.get(&row.id).filter(|&&pair| pair >= from) else { continue };
        replace(&mut at, pair - from, &now[begun..to]);
        if was[pair] != *row {
            redrawn.push((at, row));
        }
        (from, begun, at) = (pair + 1, to + 1, at + 1);
    }
    replace(&mut at, was.len() - from, &now[begun..]);
    // Every replacement is made by then, so each is where the rows as they now stand have it.
    edits.extend(redrawn.into_iter().map(|(at, row)| Edit::Redraw { at: count(at), row: row.clone() }));
    edits
}

/// The rows of a thread as they are made.
struct Making<'a> {
    thread: &'a Thread,
    folding: &'a Folding,
    around: &'a Around<'a>,
    requests: OpenRequests<'a>,
    items: HashMap<ItemId, &'a Item>,
    rows: Vec<Row>,
}

impl<'a> Making<'a> {
    fn of(thread: &'a Thread, folding: &'a Folding, around: &'a Around<'a>) -> Self {
        let items = thread.items.iter().map(|item| (item.id, item)).collect();
        Self { thread, folding, around, requests: OpenRequests::of(thread), items, rows: Vec::new() }
    }

    fn rows(mut self) -> Vec<Row> {
        for (at, item) in self.thread.items.iter().enumerate() {
            if let Some(place) = self.folding.place(at) {
                self.item(item, place);
            }
        }
        self.waiting();
        self.on_their_way();
        self.rows
    }

    fn push(&mut self, id: RowId, stands: Stands, shows: Shows) {
        self.rows.push(Row { id, stands, shows });
    }

    /// The line of a run the item leads, the item, the line of the fold under it, and the cards of tasks delegated after
    /// it.
    fn item(&mut self, item: &Item, place: &Place) {
        let shown = !place.hidden && lines::shows(item, self.thread);
        let mut stands = Stands::Apart;
        if let Some((run, opened)) = &place.run {
            let steps: Vec<&Item> = run.steps.iter().filter_map(|step| self.items.get(step).copied()).collect();
            if let Some((line, under)) = lines::run(run, &steps, *opened) {
                self.push(RowId::Run { item: item.id }, Stands::Apart, Shows::Line { line, under, opens: true });
            }
            stands = Stands::Step { joined: false };
        } else if place.in_run {
            stands = Stands::Step { joined: true };
        }
        if shown {
            self.body(item, stands);
        }
        if let Some((fold, opened)) = &place.fold {
            let line = StepLine::fold(fold, *opened);
            self.push(RowId::Fold { item: item.id }, Stands::Apart, Shows::Line { line, under: None, opens: true });
        }
        for (tasks, opened) in &place.cards {
            self.cards(tasks, *opened);
        }
    }

    fn body(&mut self, item: &Item, stands: Stands) {
        let id = RowId::Item { item: item.id };
        let note = |said: Option<String>, tells| Shows::Note { said: said.unwrap_or_default(), tells };
        let thread = self.thread;
        let opened = self.folding.opened(item.id);
        match item.kind {
            ItemKind::UserMessage if item.requests_compaction() => {
                self.push(id, stands, note(words::note(item, one_line), Tells::Quiet));
            }
            ItemKind::UserMessage if thread.is_wake(item.id) => {
                self.push(id, stands, note(words::wake(thread, item.id, one_line), Tells::Quiet));
            }
            ItemKind::UserMessage => {
                let shows = Shows::Message {
                    sent_by: words::sent_by(thread, item, one_line),
                    text: comments::shown(&item.text),
                    carried: carried(&item.attachments),
                    waits: false,
                    word: String::new(),
                };
                self.push(id, stands, shows);
            }
            ItemKind::AssistantText => {
                self.blocks(item, false, stands);
                self.carried(item);
            }
            ItemKind::Thinking => {
                self.line(id, stands, StepLine::thought(item, opened));
                if opened {
                    self.blocks(item, true, Stands::Under);
                }
            }
            ItemKind::ToolCall => match self.requests.about(item.id) {
                Some(request) => {
                    let asked = self.approval(request);
                    self.push(id, stands, asked);
                }
                None => {
                    self.line(id, stands, StepLine::call(item, opened));
                    if opened {
                        let lines::Whole { given, gave } = lines::whole(item, &thread.folder);
                        self.whole(item, Shows::Whole { given, gave, failed: item.state == ItemState::Failed });
                    }
                }
            },
            ItemKind::Todos => {
                self.line(id, stands, StepLine::tasks(item, opened));
                if opened {
                    self.whole(item, Shows::Tasks { tasks: ListedTask::of(item) });
                }
            }
            ItemKind::Setup => {
                let (line, under) = lines::setup(item, thread, opened);
                // One that runs shows all there is of it yet, whether it is opened or not.
                self.push(id, stands, Shows::Line { line, under: None, opens: item.state != ItemState::Open });
                if !under.is_empty() {
                    let failed = item.state == ItemState::Failed;
                    self.whole(item, Shows::Whole { given: Vec::new(), gave: under.join("\n"), failed });
                }
            }
            ItemKind::PermissionRequest => {
                let asked = self.approval(item);
                self.push(id, stands, asked);
            }
            ItemKind::Question => self.questions(item, stands),
            ItemKind::Notice => self.push(id, stands, note(Some(item.text.clone()), Tells::Warning)),
            ItemKind::Failure => self.push(id, stands, note(Some(words::failure(thread, item)), Tells::Failure)),
            ItemKind::Wake | ItemKind::Interruption | ItemKind::Compaction | ItemKind::Cleared | ItemKind::Switched => {
                let said = words::note(item, one_line).unwrap_or_else(|| item.text.clone());
                self.push(id, stands, note(Some(said), Tells::Quieter));
                self.carried(item);
            }
        }
    }

    fn line(&mut self, id: RowId, stands: Stands, line: StepLine) {
        self.push(id, stands, Shows::Line { line, under: None, opens: true });
    }

    fn whole(&mut self, item: &Item, shows: Shows) {
        self.push(RowId::Whole { item: item.id }, Stands::Under, shows);
    }

    fn blocks(&mut self, item: &Item, quiet: bool, first: Stands) {
        let copies = !quiet && item.state != ItemState::Open;
        for (at, block) in markdown::blocks(&item.text).into_iter().enumerate() {
            let stands = match at {
                0 => first,
                _ if block.close => Stands::Close,
                _ => Stands::Next,
            };
            self.push(RowId::Block { item: item.id, at: count(at) }, stands, Shows::Block { block, quiet, copies });
        }
    }

    fn carried(&mut self, item: &Item) {
        for (at, said) in carried(&item.attachments).into_iter().enumerate() {
            self.push(RowId::Carried { item: item.id, at: count(at) }, Stands::Next, Shows::Carried { said });
        }
    }

    /// Answered where it is asked; here, what it asks and how it ended, and once answered, what it held.
    fn approval(&self, request: &Item) -> Shows {
        let said = review::approval_row(request, self.requests.asks(request.id));
        let held = if request.state == ItemState::Open { Vec::new() } else { carried(&request.attachments) };
        asked(&said, &request.text, held)
    }

    /// Each question whole, with its reply under it.
    fn questions(&mut self, item: &Item, stands: Stands) {
        let Some(questions) = &item.questions else { return };
        let asks = self.requests.asks(item.id);
        for (at, question) in questions.asked.iter().enumerate() {
            let (said, reply) = review::question_row(item, at, asks);
            let reply = reply.map(|reply| question::reply_words(question, reply, one_line));
            let shows = asked(&said, &question.text, reply.into_iter().collect());
            match at {
                0 => self.push(RowId::Item { item: item.id }, stands, shows),
                _ => self.push(RowId::Block { item: item.id, at: count(at) }, Stands::Close, shows),
            }
        }
    }

    fn cards(&mut self, tasks: &[u32], opened: bool) {
        let held: Vec<&Task> = tasks.iter().filter_map(|id| self.thread.task(*id)).collect();
        let grouped = held.len() > 1;
        if grouped {
            let line = StepLine::group(&held, opened, self.around.now);
            self.push(RowId::Group { task: tasks[0] }, Stands::Apart, Shows::Line { line, under: None, opens: true });
        }
        for task in held.into_iter().filter(|_| opened) {
            let stands = if grouped { Stands::Next } else { Stands::Apart };
            self.push(RowId::Card { task: task.id }, stands, Shows::Card { card: card(task, self.around) });
        }
    }

    /// The messages that wait their turn, at the foot, in the order they will go.
    fn waiting(&mut self) {
        for waits in waiting::shown(self.thread, self.around.reachable, None, one_line) {
            let shows = match waits.wake {
                true => Shows::Note { said: waits.said, tells: Tells::Quiet },
                false => Shows::Message {
                    sent_by: waits.sent_by,
                    text: waits.said,
                    carried: carried(&waits.message.attachments),
                    waits: true,
                    word: waits.word.to_owned(),
                },
            };
            self.push(RowId::Item { item: waits.message.id }, Stands::Apart, shows);
        }
    }

    /// After those that wait, which their daemon already has.
    fn on_their_way(&mut self) {
        let around = self.around;
        for sent in around.on_their_way.iter().filter(|sent| !sent.compacts) {
            let shows = Shows::Message {
                sent_by: None,
                text: sent.text.clone(),
                carried: sent.carried.clone(),
                waits: true,
                word: waiting::on_its_way(around.reachable).to_owned(),
            };
            self.push(RowId::Sent { sent: sent.send_id }, Stands::Apart, shows);
        }
    }
}

/// What is carried, a line each: what it holds where that is held here, and a picture as what it is, as an app that
/// shows none says it.
fn carried(attachments: &[Attachment]) -> Vec<String> {
    attachments.iter().map(|attachment| held(attachment).unwrap_or_else(|instead| instead)).collect()
}

fn asked(said: &RowSaid, text: &str, held: Vec<String>) -> Shows {
    // While it has yet to end, the mark is a question mark, which an app draws as its icon.
    let mark = if said.after.is_empty() { said.mark } else { "" };
    Shows::Asked { mark: mark.to_owned(), text: one_line(text), after: said.after.to_owned(), asks: said.asks, held }
}

fn card(task: &Task, around: &Around) -> Card {
    let model = task.selection.as_ref().and_then(|_| around.locates.model(task));
    let machine = around.locates.remote_name(task);
    let stands = ThreadStanding::of_task(task);
    Card {
        name: one_line(task_name(task)),
        standing: words::card_standing(task, around.now),
        mark: stands.icon(),
        mark_tone: stands.tone(),
        runs_on: words::runs_on(task, model, machine.as_deref(), one_line),
        detail: words::card_detail(task, one_line).join("\n"),
        opens: around.locates.of(task),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lithium_protocol::{AcceptedAnswers, Answer, Input, Question, TaskStatus, ThreadEvent, ThreadId};

    struct Nowhere;

    impl Locates for Nowhere {
        fn of(&self, _: &Task) -> Option<ThreadAt> {
            None
        }

        fn model(&self, _: &Task) -> Option<String> {
            None
        }

        fn remote_name(&self, _: &Task) -> Option<String> {
            None
        }
    }

    fn around(now: u64) -> Around<'static> {
        Around { locates: &Nowhere, reachable: true, on_their_way: &[], now }
    }

    /// As an app takes the edits, one after another.
    fn take(view: &mut Vec<Row>, edits: Vec<Edit>) {
        for edit in edits {
            match edit {
                Edit::Replace { at, gone, rows } => {
                    _ = view.splice(at as usize..(at + gone) as usize, rows);
                }
                Edit::Redraw { at, row } => {
                    assert_eq!(view[at as usize].id, row.id, "a row redrawn is the same row");
                    view[at as usize] = row;
                }
            }
        }
    }

    fn started(item: u64, kind: ItemKind, text: &str) -> ThreadEvent {
        ThreadEvent::ItemStarted { item: ItemId(item), kind, text: text.to_owned(), at: Some(item * 1000) }
    }

    fn ended(item: u64) -> ThreadEvent {
        ThreadEvent::ItemCompleted { item: ItemId(item), at: Some(item * 1000 + 500) }
    }

    fn message(item: u64, text: &str) -> ThreadEvent {
        ThreadEvent::MessageWaiting {
            item: ItemId(item),
            text: text.to_owned(),
            send_id: None,
            agent: None,
            selection: None,
            attachments: Vec::new(),
            held: false,
            unattended: false,
            scheduled_task: None,
        }
    }

    /// The quiet fault is a view that goes on showing what is no longer so, or shows a row twice or out of its place.
    #[test]
    fn a_view_that_took_every_change_shows_what_one_opened_since_does() {
        let mut thread = Thread::new(ThreadId(1), "test", "/srv/p");
        let (mut rows, mut view, mut opened) = (Rows::new(Visibility::ShowAll), Vec::new(), Vec::new());
        let command = |text: &str| Attachment::Inline { media_type: "text/plain".to_owned(), text: text.to_owned() };
        let task: Task = serde_json::from_value(serde_json::json!({
            "id": 1, "child": 9, "title": "Look into it", "agent": "test", "after": 11, "started": 11_000,
        }))
        .unwrap();
        enum Step {
            Hears(ThreadEvent),
            Opens(RowId),
        }
        use Step::{Hears, Opens};
        let steps = vec![
            Hears(message(1, "Find out why")),
            Hears(ThreadEvent::TurnStarted { message: ItemId(1), at: Some(1000) }),
            Hears(started(2, ItemKind::Thinking, "**Reading the code**\n\nThe copy is replaced whole.")),
            Hears(started(3, ItemKind::ToolCall, "Bash cargo test")),
            Hears(ThreadEvent::InputGiven {
                item: ItemId(3),
                input: Input::Command { command: command("cargo test") },
            }),
            Opens(RowId::Run { item: ItemId(2) }),
            Opens(RowId::Item { item: ItemId(3) }),
            Hears(ThreadEvent::AttachmentAdded { item: ItemId(3), attachment: command("ok") }),
            Hears(ThreadEvent::Asked {
                item: ItemId(4),
                text: "Run rm".to_owned(),
                call: Some(ItemId(3)),
                input: Some(command("rm -r target")),
                takes: AcceptedAnswers::default(),
                at: None,
            }),
            Hears(ThreadEvent::Answered { item: ItemId(4), answer: Answer::Allow, at: None }),
            Hears(ended(3)),
            Hears(started(5, ItemKind::AssistantText, "")),
            Hears(ThreadEvent::TextAppended { item: ItemId(5), text: "The cause:\n\n- one".to_owned() }),
            Hears(message(6, "And the other")),
            Hears(ThreadEvent::TextAppended { item: ItemId(5), text: "\n- two\n\n```rust\nlet x".to_owned() }),
            Hears(ThreadEvent::TextAppended { item: ItemId(5), text: " = 1;\n```\n\nDone.".to_owned() }),
            Hears(ended(5)),
            Hears(ThreadEvent::TurnCompleted { at: Some(9000) }),
            Hears(ThreadEvent::TurnStarted { message: ItemId(6), at: Some(10_000) }),
            Opens(RowId::Fold { item: ItemId(1) }),
            Hears(started(11, ItemKind::ToolCall, "Read rows.rs")),
            Hears(ended(11)),
            Hears(ThreadEvent::TaskStarted { task: Box::new(task) }),
            Hears(ThreadEvent::Questioned {
                item: ItemId(12),
                questions: vec![Question {
                    header: String::new(),
                    text: "Which?".to_owned(),
                    choices: Vec::new(),
                    several: false,
                }],
                at: None,
            }),
            Hears(ThreadEvent::TaskEnded {
                task: 1,
                status: TaskStatus::Completed,
                result: command("Found"),
                at: Some(18_000),
                unmade: false,
            }),
            Opens(RowId::Fold { item: ItemId(1) }),
            Hears(ThreadEvent::Rewound { message: ItemId(6) }),
        ];
        for (at, step) in steps.into_iter().enumerate() {
            match step {
                Hears(event) => thread.apply(&event),
                Opens(id) => {
                    rows.toggle(id);
                    opened.push(id);
                }
            }
            let now = 20_000 + at as u64 * 1000;
            take(&mut view, rows.follow(&thread, &around(now)));
            let mut since = Rows::new(Visibility::ShowAll);
            opened.iter().for_each(|id| since.toggle(*id));
            let mut fresh = Vec::new();
            take(&mut fresh, since.follow(&thread, &around(now)));
            assert_eq!(view, fresh, "after step {at}");
            assert!(!view.is_empty());
        }
    }
}
