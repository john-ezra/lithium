//! The agent's turns as the thread holds them, with the queue of messages they answer. [`TurnRecord`] is all of the
//! thread that the side running a turn can reach.

use super::log::{Log, Shown};
use super::{INTERRUPT_FIRST, INTERRUPTED, Record};
use crate::agent::{self, FromUser, TurnFailed, TurnOpener, TurnOutcome};
use crate::delegation;
use crate::subagents::Natives;
use lithium_protocol::{
    AcceptedAnswers, Action, Answer, At, Attachment, BackgroundCommand, ContextUsage, Goal, Item, ItemId, ItemKind,
    ItemState, Question, Reply, Selection, Settings, Task, ThreadEvent, ThreadId, WaitingMessage, since_cleared,
};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use tokio::sync::{mpsc, oneshot};

/// What the daemon knows of the agent's turns: the one it runs, the message handed to the agent, those withdrawn, and
/// where the provider's conversation stood as each ended.
#[derive(Default)]
pub(super) struct TurnState {
    /// Only a turn this daemon started.
    live: Option<LiveTurn>,
    /// Handed to the agent and yet to be taken up: the agent's already, through any turn set aside before the agent
    /// takes it. The file records the handing once, however many adapters the agent writes the message to.
    handed: Option<ItemId>,
    /// It and every message that waited before it are not given to the agent.
    withdrawn: Option<ItemId>,
    /// By the item that opened each turn, as [`crate::agent::Turn::mark`] marked its end.
    marks: HashMap<ItemId, String>,
}

/// What the record takes in, it hands over under the same lock, so the agent hears in the record's order, and hears
/// nothing the record refused.
struct LiveTurn {
    /// A scheduled prompt can restrict this turn without changing the user's next turn.
    limited: Option<Selection>,
    to_agent: mpsc::UnboundedSender<FromUser>,
    /// `None` once the user has interrupted.
    interrupt: Option<oneshot::Sender<()>>,
    /// Until the agent takes it up, when the turn opens in the conversation.
    pending: Option<ItemId>,
}

pub(super) type Begun = (ItemId, mpsc::UnboundedReceiver<FromUser>, oneshot::Receiver<()>, Option<Selection>);

pub(crate) fn limited(mut current: Selection, limit: &Selection) -> Selection {
    current.mode = current.mode.min(limit.mode);
    current.plan |= limit.plan;
    current
}

impl TurnState {
    pub(super) fn selection(&self, log: &Log) -> Option<Selection> {
        self.live.as_ref().and_then(|live| live.limited.clone()).or_else(|| log.thread().selection.clone())
    }

    /// From when a message is to be handed to the agent, before the agent takes it up, until the turn ends.
    pub(super) fn running(&self) -> bool {
        self.live.is_some()
    }

    pub(super) fn mark_of(&self, turn: ItemId) -> Option<&String> {
        self.marks.get(&turn)
    }

    fn pending(&self) -> Option<ItemId> {
        self.live.as_ref().and_then(|turn| turn.pending)
    }

    fn handed(&self) -> bool {
        self.live.as_ref().is_some_and(|turn| turn.pending.is_some() && turn.pending == self.handed)
    }

    fn interrupted(&self) -> bool {
        self.live.as_ref().is_some_and(|turn| turn.interrupt.is_none())
    }

    fn withdrew(&self, message: ItemId) -> bool {
        self.withdrawn.is_some_and(|last| message.0 <= last.0)
    }

    /// A turn the agent started opens in the conversation at once; a message's, once the agent takes the message up.
    fn begin(&mut self, log: &mut Log, opening: &TurnOpener) -> Option<Begun> {
        let (item, pending) = match opening {
            TurnOpener::Message(_) if log.closed() => return None,
            TurnOpener::Message(message) => (message.id, Some(message.id)),
            TurnOpener::Woke(text) => {
                let item = log.next_id();
                if !log.publish(ThreadEvent::Woke { item, text: text.clone(), at: None }) {
                    return None;
                }
                (item, None)
            }
        };
        let ((to_agent, from_user), (interrupt, interrupted)) = (mpsc::unbounded_channel(), oneshot::channel());
        // A launch or delegation sets the new thread's choice with its first message. An unattended
        // choice in an existing thread only limits its own message, even if modes changed in the queue.
        let (limited, chosen) = match opening {
            TurnOpener::Message(message) if message.unattended && !log.thread().turns.is_empty() => {
                let saved = log.thread().selection.as_ref();
                let choice =
                    saved.zip(message.selection.as_ref()).map(|(current, limit)| limited(current.clone(), limit));
                (choice.filter(|choice| Some(choice) != saved), None)
            }
            TurnOpener::Message(message) => (None, message.selection.clone()),
            TurnOpener::Woke(_) => (None, None),
        };
        self.live = Some(LiveTurn { to_agent, interrupt: Some(interrupt), pending, limited });
        Some((item, from_user, interrupted, chosen))
    }

    /// Whether the message the turn answers was taken up now.
    fn take_up(&mut self, log: &mut Log) -> bool {
        let Some(message) = self.live.as_mut().and_then(|turn| turn.pending.take()) else { return false };
        self.handed = self.handed.filter(|handed| *handed != message);
        log.publish(ThreadEvent::TurnStarted { message, at: None });
        true
    }

    fn hand_over(&mut self, log: &mut Log, selection: Option<&Selection>) -> Result<(), TurnFailed> {
        let Some(message) = self.pending() else { return Ok(()) };
        if !self.handed() {
            if self.interrupted() {
                return Err(TurnFailed(INTERRUPTED.to_owned()));
            }
            log.hand_over(message).map_err(|reason| agent::unsaved(&reason))?;
            self.handed = Some(message);
        }
        if let Some(selection) = selection
            && log.thread().selection.as_ref().is_some_and(|held| held != selection)
        {
            log.publish(ThreadEvent::Selected { selection: selection.clone() });
        }
        Ok(())
    }

    /// The message still waits, and is the agent's still if it was handed it.
    fn set_aside(&mut self, log: &mut Log) -> bool {
        let untouched = self.live.as_ref().is_some_and(|turn| turn.pending.is_some() && turn.interrupt.is_some());
        if untouched {
            self.finish_live(log);
            // The turn ends with no event of its own that would say its start is over.
            if log.thread().starting.is_some() {
                log.show(Shown::Starting(None));
            }
        }
        untouched
    }

    fn finish_live(&mut self, log: &mut Log) {
        let temporary = self.live.take().is_some_and(|turn| turn.limited.is_some());
        let held = &log.thread().settings;
        // A mode reported for a restricted turn must not override the user's next choice in the composer.
        if temporary && held.mode.is_some() {
            let settings = Settings { model: held.model.clone(), ..Settings::default() };
            log.publish(ThreadEvent::SettingsChanged { settings });
        }
    }

    fn end(&mut self, log: &mut Log) {
        self.finish_live(log);
        log.publish(ThreadEvent::TurnCompleted { at: None });
        self.wake(log);
    }

    /// Why the message the turn is about to give is not given, short of its folder.
    fn refusal(&self, setup_failed: impl FnOnce() -> Option<String>) -> Option<TurnOutcome> {
        let message = self.pending();
        if message.is_some_and(|message| self.withdrew(message)) {
            let why = "The task this thread works on was stopped, so this message was not sent to the agent.";
            return Some(TurnOutcome::Interrupted(why.to_owned()));
        }
        if self.interrupted() {
            return Some(TurnOutcome::Interrupted(INTERRUPTED.to_owned()));
        }
        message.and_then(|_| setup_failed()).map(|why| TurnOutcome::Failed(TurnFailed(why)))
    }

    /// The turns the thread keeps, of them those of the agent's conversation since it last started afresh, and the
    /// turns it has.
    pub(super) fn rewindable(&self, log: &Log, message: ItemId) -> Result<(usize, usize, usize), String> {
        if self.running() {
            return Err(INTERRUPT_FIRST.to_owned());
        }
        let thread = log.thread();
        if let Some(refused) = thread.refuses(Action::Rewind) {
            return Err(refused.to_owned());
        }
        let users = thread.rewind_points().any(|item| item.id == message);
        let kept = thread.turns.iter().position(|turn| *turn == message).filter(|_| users);
        let kept = kept.ok_or_else(|| "That message did not open a turn of this conversation.".to_owned())?;
        let conversed: HashSet<ItemId> = since_cleared(&thread.items).iter().map(|item| item.id).collect();
        let before = thread.turns.iter().filter(|turn| !conversed.contains(turn)).count();
        Ok((kept, kept - before, thread.turns.len()))
    }

    /// Tells the agent of the tasks that ended since it was last told, as a message that waits. False where none did.
    pub(super) fn wake(&self, log: &mut Log) -> bool {
        let ended: Vec<&Task> =
            log.thread().tasks.iter().filter(|task| task.ended.is_some() && task.delivered.is_none()).collect();
        if ended.is_empty() {
            return false;
        }
        let (text, tasks) = (delegation::wake_text(&ended), ended.iter().map(|task| task.id).collect());
        let (item, held) = (log.next_id(), self.arrives_held(log));
        let woken = log.publish(ThreadEvent::WakeWaiting { item, text, tasks, news: None, held });
        if woken && !held {
            ahead_of_held(log, item);
        }
        unsettle(log);
        woken
    }

    pub(super) fn arrives_held(&self, log: &Log) -> bool {
        self.running() && log.thread().holds_queue()
    }

    pub(super) fn interrupt(&mut self, log: &mut Log, turn: Option<ItemId>, hold: bool) {
        // A subagent's child shows what its provider runs, which the user does not interrupt from here.
        if log.thread().delegated_from.as_ref().is_some_and(|from| from.native) {
            return;
        }
        let pending = self.pending();
        if turn.is_some_and(|turn| log.thread().running_turn != Some(turn) && pending != Some(turn)) {
            return;
        }
        if hold && self.live.as_ref().is_some_and(|running| running.interrupt.is_some()) {
            self.hold(log);
        }
        let Some(interrupt) = self.live.as_mut().and_then(|running| running.interrupt.take()) else {
            return;
        };
        let open = |item: &&Item| item.kind.asks_the_user() && item.state == ItemState::Open;
        let asking: Vec<ItemId> = log.thread().items.iter().filter(open).map(|item| item.id).collect();
        for item in asking {
            log.publish(ThreadEvent::ItemFailed { item, at: None });
        }
        // An agent whose turn is ending as this comes no longer listens, and its turn ends as it would have.
        let _ = interrupt.send(());
        self.tell_agent(FromUser::Interrupt);
    }

    fn answerable<'a>(&self, log: &'a Log, id: ItemId) -> Option<&'a Item> {
        let open = |item: &&Item| item.id == id && item.kind.asks_the_user() && item.state == ItemState::Open;
        log.thread().items.iter().rev().find(open).filter(|_| !self.interrupted())
    }

    pub(super) fn answer(&self, log: &mut Log, item: ItemId, answer: Answer) {
        let fits = self
            .answerable(log, item)
            .and_then(|item| item.request.as_ref())
            .is_some_and(|request| answer.fits(request));
        if fits && log.publish(ThreadEvent::Answered { item, answer: answer.clone(), at: None }) {
            self.tell_agent(FromUser::Answer { request: item, answer });
        }
    }

    pub(super) fn reply(&self, log: &mut Log, item: ItemId, first: u32, replies: Vec<Reply>) {
        let Some(questions) = self.answerable(log, item).and_then(|item| item.questions.as_ref()) else { return };
        if !questions.takes(first, &replies) {
            return;
        }
        let mut taken = questions.replies.clone();
        let asked = questions.asked.len();
        for reply in replies {
            if !log.publish(ThreadEvent::Replied { item, reply: reply.clone(), at: None }) {
                return;
            }
            taken.push(reply);
        }
        if taken.len() == asked {
            self.tell_agent(FromUser::Reply { questions: item, replies: taken });
        }
    }

    fn tell_agent(&self, action: FromUser) {
        if let Some(running) = &self.live {
            let _ = running.to_agent.send(action);
        }
    }

    fn fail_if_interrupted(&self, log: &mut Log, item: ItemId) {
        if self.interrupted() {
            log.publish(ThreadEvent::ItemFailed { item, at: None });
        }
    }

    pub(super) fn withdraw_waiting(&mut self, log: &Log) {
        if let Some(last) = log.thread().waiting.last() {
            self.withdrawn = Some(last.id);
        }
    }

    /// Not a message that is the agent's already, handed or being given by the running turn, nor one withdrawn, which
    /// is not to be given at all.
    pub(super) fn hold(&self, log: &mut Log) {
        let pending = self.pending();
        let holds = |waiting: &&WaitingMessage| {
            !waiting.held
                && Some(waiting.id) != pending
                && Some(waiting.id) != self.handed
                && !self.withdrew(waiting.id)
        };
        let items: Vec<ItemId> = log.thread().waiting.iter().filter(holds).map(|waiting| waiting.id).collect();
        if !items.is_empty() {
            log.publish(ThreadEvent::Held { items });
        }
    }

    /// Not the agent's already: neither handed to the agent, before a turn that answers it takes it up, nor withdrawn.
    fn users_waiting<'a>(&self, log: &'a Log, message: ItemId) -> Option<&'a WaitingMessage> {
        let given = self.pending() == Some(message) || self.handed == Some(message);
        let waits = log.thread().users_waiting(message) && !given && !self.withdrew(message);
        waits.then(|| log.thread().waiting.iter().find(|waiting| waiting.id == message)).flatten()
    }

    pub(super) fn send_now(&self, log: &Log, message: ItemId, turn: ItemId) {
        let Some(running) = &self.live else { return };
        let taken_up = running.pending.is_none() && log.thread().running_turn == Some(turn);
        let Some(waiting) = self.users_waiting(log, message) else { return };
        // Steering would run this prompt with the active turn's permissions.
        if waiting.unattended
            && let Some(limit) = &waiting.selection
        {
            let active = self.selection(log).unwrap_or_default();
            if delegation::within(limit, active.mode, active.plan).is_err() {
                return;
            }
        }
        if taken_up && running.interrupt.is_some() && !super::is_command(&waiting.text) {
            let _ = running.to_agent.send(FromUser::Steer(message));
        }
    }

    /// Once the file has the change whole, the message is the agent's, part of the turn, and never given again.
    fn steer(&self, log: &mut Log, message: ItemId) -> Option<WaitingMessage> {
        let running = self.live.as_ref()?;
        if running.pending.is_some() || running.interrupt.is_none() {
            return None;
        }
        let waiting = self.users_waiting(log, message)?.clone();
        log.publish_whole(ThreadEvent::Steered { message, at: None }).ok()?;
        Some(waiting)
    }

    /// Only once the file has the change whole, so that a daemon that comes back never gives the agent what the user
    /// changed.
    pub(super) fn change_waiting(&self, log: &mut Log, message: ItemId, change: ThreadEvent) -> Result<(), String> {
        if self.users_waiting(log, message).is_none() {
            return Err("the message is not queued".to_owned());
        }
        Ok(log.publish_whole(change)?)
    }

    pub(super) fn move_waiting(&self, log: &mut Log, message: ItemId, before: Option<ItemId>) -> Result<(), String> {
        if before.is_some_and(|before| before == message || self.users_waiting(log, before).is_none()) {
            return Err("the message it was to go before is not queued".to_owned());
        }
        let waiting = &log.thread().waiting;
        let next = waiting.iter().skip_while(|waiting| waiting.id != message).nth(1).map(|waiting| waiting.id);
        if next == before && self.users_waiting(log, message).is_some() {
            return Ok(());
        }
        self.change_waiting(log, message, ThreadEvent::WaitingMoved { item: message, before })
    }

    pub(super) fn delete(&mut self) {
        self.live = None;
    }
}

/// A move the file cannot take leaves it last, as it came.
pub(super) fn ahead_of_held(log: &mut Log, item: ItemId) {
    let first = log.thread().waiting.iter().find(|waiting| waiting.held).map(|waiting| waiting.id);
    if let Some(before) = first {
        log.publish(ThreadEvent::WaitingMoved { item, before: Some(before) });
    }
}

pub(super) fn release(log: &mut Log, which: impl Fn(&WaitingMessage) -> bool) -> bool {
    let released = |waiting: &&WaitingMessage| waiting.held && which(waiting);
    let items: Vec<ItemId> = log.thread().waiting.iter().filter(released).map(|waiting| waiting.id).collect();
    !items.is_empty() && log.publish(ThreadEvent::Released { items })
}

pub(super) fn unsettle(log: &mut Log) {
    if log.thread().place.settled.is_some() {
        log.publish(ThreadEvent::Unsettled);
    }
}

/// The thread as the side running a turn reaches it: the turn's own changes, the background commands of the agent's
/// program, and reads.
#[derive(Clone)]
pub(crate) struct TurnRecord(pub(super) Arc<Record>);

impl TurnRecord {
    pub(crate) fn id(&self) -> ThreadId {
        self.0.peek().log.thread().id
    }

    pub(crate) fn selection(&self) -> Option<Selection> {
        self.0.selection()
    }

    pub(crate) fn running_turn(&self) -> Option<ItemId> {
        self.0.peek().log.thread().running_turn
    }

    pub(crate) fn latest_item(&self) -> Option<ItemId> {
        self.0.latest_item()
    }

    pub(crate) fn runs_of(&self, native: &str) -> Vec<Task> {
        super::tasks::runs_of(&self.0.peek().log, native)
    }

    pub(crate) fn natives(&self) -> &Natives {
        &self.0.natives
    }

    pub(crate) fn begin(&self, opening: &TurnOpener) -> Option<Begun> {
        let state = &mut *self.0.lock();
        let begun = state.turn.begin(&mut state.log, opening)?;
        state.commands.turn_began(&mut state.log);
        Some(begun)
    }

    pub(crate) fn take_up(&self) {
        let state = &mut *self.0.lock();
        if state.turn.take_up(&mut state.log) {
            state.branch.tell_notice(&mut state.log);
        }
    }

    pub(crate) fn hand_over(&self, selection: Option<&Selection>) -> Result<(), TurnFailed> {
        let state = &mut *self.0.peek();
        state.turn.hand_over(&mut state.log, selection)
    }

    pub(crate) fn set_aside(&self) -> bool {
        let state = &mut *self.0.peek();
        state.turn.set_aside(&mut state.log)
    }

    pub(crate) fn end_turn(&self) {
        let state = &mut *self.0.lock();
        state.turn.end(&mut state.log);
    }

    pub(crate) fn ask(
        &self,
        text: String,
        call: Option<ItemId>,
        input: Option<Attachment>,
        takes: AcceptedAnswers,
    ) -> ItemId {
        self.asked(|item| ThreadEvent::Asked { item, text, call, input, takes, at: None })
    }

    pub(crate) fn ask_questions(&self, questions: Vec<Question>) -> ItemId {
        self.asked(|item| ThreadEvent::Questioned { item, questions, at: None })
    }

    fn asked(&self, asked: impl FnOnce(ItemId) -> ThreadEvent) -> ItemId {
        let state = &mut *self.0.lock();
        let item = state.log.next_id();
        state.log.publish(asked(item));
        state.turn.fail_if_interrupted(&mut state.log, item);
        item
    }

    pub(crate) fn steer(&self, message: ItemId) -> Option<WaitingMessage> {
        let state = &mut *self.0.lock();
        state.turn.steer(&mut state.log, message)
    }

    pub(crate) fn start(&self, starting: impl FnOnce(ItemId) -> ThreadEvent) -> ItemId {
        let mut state = self.0.lock();
        let item = state.log.next_id();
        state.log.publish(starting(item));
        item
    }

    /// Returns whether it was recorded, which it is unless the store has closed.
    pub(crate) fn publish(&self, event: ThreadEvent) -> bool {
        self.0.lock().log.publish(event)
    }

    pub(crate) fn end(&self, item: ItemId, event: ThreadEvent) {
        let mut state = self.0.lock();
        if state.log.thread().items.iter().rev().any(|open| open.id == item && open.state == ItemState::Open) {
            state.log.publish(event);
        }
    }

    pub(crate) fn end_open(&self, ending: impl Fn(ItemId, ItemKind) -> ThreadEvent) {
        let mut state = self.0.lock();
        let open: Vec<_> = state
            .log
            .thread()
            .items
            .iter()
            // A setup command runs beside the turns, and ends as it does.
            .filter(|item| item.state == ItemState::Open && item.kind != ItemKind::Setup)
            .map(|item| (item.id, item.kind))
            .collect();
        for (item, kind) in open {
            state.log.publish(ending(item, kind));
        }
    }

    /// Only a change is written, so each is written once however often the provider says the same.
    pub(crate) fn settle(&self, said: Settings) {
        let mut state = self.0.peek();
        let held = &state.log.thread().settings;
        let (mode, runtime_mode, plan) = match said.mode {
            Some(mode) => (Some(mode), said.runtime_mode, said.plan),
            None => (held.mode.clone(), held.runtime_mode, held.plan),
        };
        let settings = Settings { model: said.model.or_else(|| held.model.clone()), mode, runtime_mode, plan };
        if settings != *held {
            state.log.publish(ThreadEvent::SettingsChanged { settings });
        }
    }

    pub(crate) fn select(&self, selection: Selection) {
        self.0.select(selection);
    }

    pub(crate) fn goal(&self) -> Option<Goal> {
        self.0.peek().log.thread().goal.clone()
    }

    /// Only a change is written.
    pub(crate) fn set_goal(&self, goal: Option<Goal>) {
        let mut state = self.0.peek();
        if state.log.thread().goal != goal {
            state.log.publish(ThreadEvent::GoalChanged { goal });
        }
    }

    /// Not recorded in the thread's file: the provider says it again in the next turn.
    pub(crate) fn show_context(&self, context: ContextUsage) {
        let mut state = self.0.peek();
        if state.log.thread().context != Some(context) {
            state.log.show(Shown::Context(context));
        }
    }

    /// Not recorded in the thread's file, as a provider starts only while the daemon runs.
    pub(crate) fn show_starting(&self, starting: Option<&str>) {
        let mut state = self.0.peek();
        if state.log.thread().starting.as_deref() != starting {
            let starting = starting.map(str::to_owned);
            state.log.show(Shown::Starting(starting));
        }
    }

    /// For the agent alone: no client is sent it, and the thread does not hold it.
    pub(crate) fn keep(&self, kept: &str) {
        self.0.peek().log.keep(kept);
    }

    pub(crate) fn mark(&self, turn: ItemId, cursor: &str) {
        self.0.peek().turn.marks.insert(turn, cursor.to_owned());
    }

    /// Nobody reviews a message no person wrote, so it is not kept held.
    pub(crate) fn release_unattended(&self) {
        release(&mut self.0.peek().log, |waiting| waiting.unattended);
    }

    /// In place of those shown before.
    pub(crate) fn show_commands(&self, commands: Vec<BackgroundCommand>) {
        let state = &mut *self.0.peek();
        state.commands.show(&mut state.log, commands, !state.turn.running());
    }

    /// The provider's program has ended, and every command with it.
    pub(crate) fn end_commands(&self) {
        let state = &mut *self.0.peek();
        state.commands.end(&mut state.log);
    }

    /// A message the agent was handed already is its own, as before a turn the agent woke for, and is never refused.
    pub(super) fn refusal(&self, folder: &str) -> Option<TurnOutcome> {
        let refused = {
            let state = &mut *self.0.peek();
            if state.turn.handed() {
                return None;
            }
            state.turn.refusal(|| state.setup.take_failure())
        };
        if refused.is_some() {
            return refused;
        }
        (!Path::new(folder).is_dir()).then(|| {
            TurnOutcome::Failed(TurnFailed(format!(
                "The folder this thread works in, {folder}, is not there, so the message was not sent to the agent. \
                 Messages are answered again once it is back."
            )))
        })
    }

    pub(super) fn first_to_answer(&self) -> Option<WaitingMessage> {
        let state = self.0.peek();
        let held = state.branch.holds_messages() || state.setup.holds_messages();
        state.log.thread().next_waiting().filter(|_| !held).cloned()
    }

    /// Also the number of the folder's checkpoint once they had all ended.
    pub(super) fn turns(&self) -> usize {
        self.0.peek().log.thread().turns.len()
    }

    pub(super) fn rewindable(&self, message: ItemId) -> Result<(usize, usize, usize), String> {
        let state = self.0.lock();
        state.turn.rewindable(&state.log, message)
    }

    /// Where it took effect, unless the store has closed.
    pub(super) fn rewound(&self, message: ItemId) -> Option<At> {
        let mut state = self.0.lock();
        state.log.publish(ThreadEvent::Rewound { message }).then(|| state.log.at())
    }

    pub(super) fn reforked(&self) -> Option<Box<dyn agent::Agent>> {
        super::fork::reforked(&self.0)
    }
}
