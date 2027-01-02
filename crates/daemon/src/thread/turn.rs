//! The agent's turns as the thread holds them, with the queue of messages they answer. [`TurnRecord`] is all of the
//! thread that the side running a turn can reach.

use super::log::{Log, Shown};
use super::{INTERRUPT_FIRST, INTERRUPTED, Record};
use crate::agent::{self, Conversation, FromUser, GoesOn, TurnFailed, TurnOpener, TurnOutcome};
use crate::delegation;
use crate::store::RecordFailure;
use crate::subagents::Natives;
use crate::usage::Count;
use crate::workflows::{RecordedRun, Resumed, RunLine, Values};
use lithium_protocol::{
    AcceptedAnswers, Action, Answer, At, Attachment, BackgroundCommand, ContextUsage, Goal, Item, ItemId, ItemKind,
    ItemState, Limits, PoolRecovery, Question, Reply, Selection, Settings, Task, ThreadEvent, ThreadId, Todo,
    WORKFLOW_AGENT, WaitingMessage, since_cleared,
};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::{Arc, Weak};
use tokio::sync::{mpsc, oneshot};

const RESUMED: &str = "Resumed from where the run failed";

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
    /// The run of a workflow that the daemon stopped in the middle of, or that the user resumed, until its turn goes on
    /// or ends.
    cut: Option<RecordedRun>,
    /// By the item that opened each turn, as [`crate::agent::Turn::mark`] marked its end.
    marks: HashMap<ItemId, String>,
}

/// What the record takes in, it hands over under the same lock, so the agent hears in the record's order, and hears
/// nothing the record refused.
struct LiveTurn {
    private: super::private_prompt::Pending,
    /// The provider shows its children's prompts here, even while other children continue working.
    native_prompts: Vec<(ItemId, String)>,
    to_agent: mpsc::UnboundedSender<FromUser>,
    /// `None` once the user has interrupted.
    interrupt: Option<oneshot::Sender<()>>,
    /// Until the agent takes it up, when the turn opens in the conversation.
    pending: Option<ItemId>,
    /// The daemon's own messages that [`TurnState::lapse`] found in the hands of the agent's program.
    lapsed: Vec<ItemId>,
    /// Messages a person sent into the turn that the agent is yet to be offered, in the order sent, each with whether
    /// its files are kept.
    put_off: VecDeque<(ItemId, bool)>,
}

/// What one of the daemon's own messages tells the agent of.
pub(super) enum WakeOf {
    /// The tasks that ended, which it delivers.
    Ended(Vec<u32>),
    /// A change on a watched pull request, in a line for the user.
    News(String),
    /// A question the child of this task asks.
    Question(u32),
}

pub(super) type Begun = (ItemId, mpsc::UnboundedReceiver<FromUser>, oneshot::Receiver<()>, Option<Selection>);

impl TurnState {
    pub(super) fn private(&mut self) -> Option<&mut super::private_prompt::Pending> {
        let turn = self.live.as_mut()?;
        (turn.interrupt.is_some() && turn.pending.is_none()).then_some(&mut turn.private)
    }

    /// From when a message is to be handed to the agent, before the agent takes it up, until the turn ends.
    pub(super) fn running(&self) -> bool {
        self.live.is_some()
    }

    pub(super) fn awaiting_input(&self, log: &Log, native: &str) -> bool {
        self.live.as_ref().is_some_and(|turn| {
            turn.native_prompts
                .iter()
                .any(|(item, asker)| asker == native && log.thread().asks().any(|request| request.id == *item))
        })
    }

    /// The turn that runs, once the agent has taken up its message and until an interrupt comes: only then does its
    /// program take a message in.
    fn taking(&self) -> Option<&LiveTurn> {
        self.live.as_ref().filter(|turn| turn.pending.is_none() && turn.interrupt.is_some())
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
        let (item, pending, chosen) = match opening {
            TurnOpener::Message(_) if log.closed() => return None,
            TurnOpener::Message(message) => {
                // A choice made for an agent the daemon no longer has is not one for the agent the thread stays on,
                // and that of a message the agent was handed in a turn set aside was taken then.
                let here = message.agent.as_ref().is_none_or(|agent| *agent == log.thread().agent);
                let taken = self.handed == Some(message.id);
                let chosen = message.selection.clone().filter(|_| here && !taken);
                (message.id, Some(message.id), chosen)
            }
            TurnOpener::Woke(text) => {
                let item = log.next_id();
                if !log.publish(ThreadEvent::Woke { item, text: text.clone(), at: None }) {
                    return None;
                }
                (item, None, None)
            }
            TurnOpener::GoesOn { .. } if log.closed() => return None,
            TurnOpener::GoesOn { turn, .. } => (*turn, None, None),
        };
        log.show_recovery(None);
        let ((to_agent, from_user), (interrupt, interrupted)) = (mpsc::unbounded_channel(), oneshot::channel());
        let (private, lapsed) = (Default::default(), Vec::new());
        self.live = Some(LiveTurn {
            to_agent,
            interrupt: Some(interrupt),
            pending,
            private,
            lapsed,
            native_prompts: Vec::new(),
            put_off: VecDeque::new(),
        });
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
            self.live = None;
            // The turn ends with no event of its own that would say its start is over.
            if log.thread().starting.is_some() {
                log.show(Shown::Starting(None));
            }
        }
        untouched
    }

    fn end(&mut self, log: &mut Log) {
        // A turn that ended before its run went on leaves the run to be resumed, and not to the next message.
        self.cut = None;
        // One the program never took in would be left to a turn of its own.
        for wake in self.live.take().map(|turn| turn.lapsed).unwrap_or_default() {
            if log.thread().waiting.iter().any(|waiting| waiting.id == wake) {
                log.publish(ThreadEvent::WaitingRemoved { item: wake });
            }
        }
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

    /// The turns the thread keeps, of them those of its agent's conversation since it last started afresh, and the turns
    /// it has.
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
        let turns: HashSet<ItemId> = thread.turns[..kept].iter().copied().collect();
        let cleared = thread.items.len() - since_cleared(&thread.items).len();
        let conversed = thread.items_by_agent().skip(cleared);
        let conversed = conversed.filter(|(item, agent)| *agent == thread.agent && turns.contains(&item.id)).count();
        Ok((kept, conversed, thread.turns.len()))
    }

    /// Tells the agent of the tasks that ended since it was last told, as a message that waits. False where none did.
    pub(super) fn wake(&self, log: &mut Log) -> bool {
        let ended: Vec<&Task> =
            log.thread().tasks.iter().filter(|task| task.ended.is_some() && task.delivered.is_none()).collect();
        if ended.is_empty() {
            return false;
        }
        let (text, tasks) = (delegation::wake_text(&ended), ended.iter().map(|task| task.id).collect());
        self.queue_wake(log, text, WakeOf::Ended(tasks)).is_some()
    }

    /// The daemon's own message, `text`, waits for a turn of its own, ahead of any message held unless it arrives
    /// held itself. `None` where the store has closed.
    ///
    /// Nor does a thread whose agent is a workflow: its script hears of its agents as it waits for them, and a message
    /// would start the workflow again.
    pub(super) fn queue_wake(&self, log: &mut Log, text: String, of: WakeOf) -> Option<ItemId> {
        if log.thread().agent == WORKFLOW_AGENT {
            return None;
        }
        let (item, held) = (log.next_id(), self.arrives_held(log));
        let (tasks, news, question) = match of {
            WakeOf::Ended(tasks) => (tasks, None, None),
            WakeOf::News(news) => (Vec::new(), Some(news), None),
            WakeOf::Question(task) => (Vec::new(), None, Some(task)),
        };
        let woken = log.publish(ThreadEvent::WakeWaiting { item, text, tasks, news, question, held });
        if woken && !held {
            ahead_of_held(log, item);
        }
        unsettle(log);
        woken.then_some(item)
    }

    /// Offers the agent `wake`, one of the daemon's own messages that waits, to take into the turn that runs, as
    /// [`FromUser::Notice`] says. Changes nothing now, and offers nothing held, which no agent is given.
    pub(super) fn offer(&self, log: &Log, wake: ItemId) {
        if let Some(running) = self.taking()
            && self.waits(log, wake).is_some_and(|waiting| !waiting.held)
        {
            let _ = running.to_agent.send(FromUser::Notice(wake));
        }
    }

    /// What `wake`, one of the daemon's own messages, tells of is over, so the agent is to spend no turn on it. One
    /// that waits leaves no trace. One the agent's program holds unread cannot be taken back from it: it joins the
    /// conversation if the program takes it in, and leaves as the turn ends otherwise. One the agent was handed to
    /// open a turn stays, being the agent's already.
    pub(super) fn lapse(&mut self, log: &mut Log, wake: ItemId) {
        if self.waits(log, wake).is_some() {
            log.publish(ThreadEvent::WaitingRemoved { item: wake });
        } else if log.thread().waiting.iter().any(|waiting| waiting.id == wake && waiting.steering)
            && let Some(running) = &mut self.live
        {
            running.lapsed.push(wake);
        }
    }

    /// As [`Self::lapse`], of every message that tells of a question the child of `task` asks, which closes with the
    /// task.
    pub(super) fn lapse_questions(&mut self, log: &mut Log, task: u32) {
        let asked = log.thread().question_wakes.iter().filter(|wake| wake.task == task).map(|wake| wake.item);
        for wake in asked.collect::<Vec<_>>() {
            self.lapse(log, wake);
        }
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
        let Some(running) = self.live.as_mut() else { return };
        let Some(interrupt) = running.interrupt.take() else { return };
        running.private.clear(log);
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
        self.hold_while(log, |_, _| true);
    }

    fn hold_while(&self, log: &mut Log, keep: impl Fn(&WaitingMessage, &str) -> bool) {
        let pending = self.pending();
        let holds = |waiting: &&WaitingMessage| {
            !waiting.held
                && Some(waiting.id) != pending
                && Some(waiting.id) != self.handed
                && !self.withdrew(waiting.id)
        };
        let thread = log.thread();
        let items: Vec<ItemId> = thread
            .waiting
            .iter()
            .filter(holds)
            .take_while(|waiting| keep(waiting, &thread.agent))
            .map(|waiting| waiting.id)
            .collect();
        if !items.is_empty() {
            log.publish(ThreadEvent::Held { items });
        }
    }

    /// Waits, and is not the agent's already: neither its program's, sent into a turn, nor handed to the agent before
    /// a turn that answers it takes it up, nor withdrawn.
    fn waits<'a>(&self, log: &'a Log, message: ItemId) -> Option<&'a WaitingMessage> {
        let given = self.pending() == Some(message) || self.handed == Some(message);
        let waiting = log.thread().waiting.iter().find(|waiting| waiting.id == message)?;
        (!waiting.steering && !given && !self.withdrew(message)).then_some(waiting)
    }

    /// As [`Self::waits`], of the user's alone, which are theirs to change, remove, or send into a turn.
    fn users_waiting<'a>(&self, log: &'a Log, message: ItemId) -> Option<&'a WaitingMessage> {
        self.waits(log, message).filter(|_| !log.thread().is_wake(message))
    }

    /// Whether the agent was handed the message. One its program holds unread already it is asked to read now, as
    /// [`FromUser::ReadNow`] says.
    pub(super) fn send_now(&self, log: &Log, message: ItemId, turn: ItemId) -> bool {
        let Some(running) = self.taking().filter(|_| log.thread().running_turn == Some(turn)) else { return false };
        if log.thread().waits_to_be_read(message) {
            let _ = running.to_agent.send(FromUser::ReadNow(message));
            return false;
        }
        self.offer_waiting(log, message)
    }

    /// Whether the agent of the turn that runs was offered the message, which waits.
    fn offer_waiting(&self, log: &Log, message: ItemId) -> bool {
        let (Some(running), Some(waiting)) = (self.taking(), self.users_waiting(log, message)) else { return false };
        log.thread().can_steer(waiting)
            && !super::is_command(&waiting.text)
            && running.to_agent.send(FromUser::Steer(message)).is_ok()
    }

    /// As [`Self::send_now`] of a message a person sent into `turn`, but in the order they sent such messages: one
    /// whose files are not `kept` is put off until [`Self::kept`] says they are, and so is each sent after it, so that
    /// the agent hears them as they were sent.
    pub(super) fn send_into(&mut self, log: &Log, message: ItemId, turn: ItemId, kept: bool) {
        let Some(live) = self.live.as_mut().filter(|_| log.thread().running_turn == Some(turn)) else { return };
        if kept && live.put_off.is_empty() {
            self.send_now(log, message, turn);
        } else {
            live.put_off.push_back((message, kept));
        }
    }

    /// The files of `message` are kept: the agent is offered each message put off, as far as the first whose files are
    /// not. One that no longer waits, as one the user has since sent now, is passed over.
    pub(super) fn kept(&mut self, log: &Log, message: ItemId) {
        let Some(live) = &mut self.live else { return };
        if let Some((_, kept)) = live.put_off.iter_mut().find(|(put_off, _)| *put_off == message) {
            *kept = true;
        }
        let ready = live.put_off.iter().take_while(|(_, kept)| *kept).count();
        let ready: Vec<ItemId> = live.put_off.drain(..ready).map(|(message, _)| message).collect();
        for message in ready {
            self.offer_waiting(log, message);
        }
    }

    /// As [`super::Thread::restart_with`] says.
    pub(super) fn restart_with(&mut self, log: &mut Log, message: ItemId) -> bool {
        let waits = self.users_waiting(log, message).is_some_and(|waiting| !waiting.held);
        if !(waits || log.thread().waits_to_be_read(message)) || !self.running() || self.interrupted() {
            return false;
        }
        // One the agent's program holds unread is left to a turn of its own as this turn ends, so it is passed too.
        let thread = log.thread();
        let stays = |id: &ItemId| thread.is_wake(*id) || self.pending() == Some(*id) || self.handed == Some(*id);
        let mut ahead = thread.waiting.iter().map(|waiting| waiting.id).take_while(|id| *id != message);
        if let Some(before) = ahead.find(|id| !stays(id)) {
            // Only once the file has the move whole, as any change to what waits.
            if log.publish_whole(ThreadEvent::WaitingMoved { item: message, before: Some(before) }).is_err() {
                return false;
            }
        }
        self.interrupt(log, None, false);
        true
    }

    /// The program may have reported a change of mode since the offer. Once the file has the change whole, the
    /// message is the agent's until the turn ends.
    fn steer(&self, log: &mut Log, message: ItemId) -> Option<WaitingMessage> {
        self.taking()?;
        let waiting = self.waits(log, message).filter(|waiting| log.thread().can_steer(waiting))?.clone();
        log.publish_whole(ThreadEvent::Steering { message }).ok()?;
        Some(waiting)
    }

    fn steered(log: &mut Log, message: ItemId) {
        if log.thread().waiting.iter().any(|waiting| waiting.id == message && waiting.steering) {
            log.publish(ThreadEvent::Steered { message, at: None });
        }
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

    /// The turn of a run cut short stays open, to go on, but for what its script waited on, which it asks for again.
    pub(super) fn carry_on(&mut self, log: &mut Log, run: RecordedRun) {
        self.cut = Some(run);
        let waited_on =
            |item: &&Item| item.state == ItemState::Open && !matches!(item.kind, ItemKind::Setup | ItemKind::Todos);
        let items: Vec<ItemId> = log.thread().items.iter().filter(waited_on).map(|item| item.id).collect();
        for item in items {
            log.publish(ThreadEvent::ItemFailed { item, at: None });
        }
    }

    /// Opens the turn of `run`, which failed and is resumed. It goes on as one cut short does, so a daemon that stops
    /// before it has comes back to the same. The line goes first: without the turn it changes nothing.
    pub(super) fn resume(&mut self, log: &mut Log, resumed: Resumed, run: RecordedRun) -> Result<(), RecordFailure> {
        log.record_run(RunLine::Resumed(resumed))?;
        log.publish_whole(ThreadEvent::Woke { item: log.upcoming_id(), text: RESUMED.to_owned(), at: None })?;
        log.next_id();
        self.cut = Some(run);
        Ok(())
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

/// A proxy can answer after the next turn starts, or even after the thread is deleted.
pub(crate) struct LimitStop {
    record: Weak<Record>,
    failure: ItemId,
    pub(crate) model: Option<String>,
}

impl LimitStop {
    /// Keep updating an estimate only while it still belongs to this failure and the pool is still exhausted.
    pub(crate) fn show(&self, connection: &str, at: Option<u64>) -> bool {
        let Some(record) = self.record.upgrade() else { return false };
        let mut state = record.peek();
        let thread = state.log.thread();
        if thread.limits.pool().is_none_or(|pool| pool.connection != connection)
            || thread.items.last().map(|item| item.id) != Some(self.failure)
        {
            return false;
        }
        state.log.show_recovery(at.map(|at| PoolRecovery { failure: self.failure, at }));
        at.is_some()
    }
}

impl TurnRecord {
    pub(crate) fn id(&self) -> ThreadId {
        self.0.peek().log.thread().id
    }

    /// The one the thread is on.
    pub(crate) fn agent(&self) -> String {
        self.0.peek().log.thread().agent.clone()
    }

    /// The agent every task the message tells the end of was delegated on; `None` where that is not one agent.
    pub(super) fn delegated_on(&self, message: ItemId) -> Option<String> {
        // Looked for first, as almost no message tells of any, and only `lock` reads a conversation set aside.
        self.0.peek().log.thread().woken_by(message).next()?;
        let state = self.0.lock();
        let thread = state.log.thread();
        let on = |after: Option<ItemId>| {
            let mut items = thread.items_by_agent();
            items.find(|(item, _)| after.is_none_or(|after| item.id == after)).map(|(_, agent)| agent)
        };
        let mut agents = thread.woken_by(message).map(|task| on(task.after));
        let first = agents.next()??;
        agents.all(|agent| agent == Some(first)).then(|| first.to_owned())
    }

    /// The thread goes on with `agent`, whose account has `limits`. False once the store has closed.
    pub(super) fn switch(&self, agent: &str, selection: Option<Selection>, rewinds: bool, limits: Limits) -> bool {
        let mut state = self.0.peek();
        let (item, agent) = (state.log.next_id(), agent.to_owned());
        let switched = state.log.publish(ThreadEvent::Switched { item, agent, selection, rewinds, at: None });
        if switched {
            // With the switch, so that no one ever sees the agent's conversation beside another agent's connection.
            state.log.show_limits(limits);
        }
        switched
    }

    /// What `agent` takes up as the thread first runs on it here.
    pub(super) fn conversation(&self, agent: &str) -> Conversation {
        let kept = self.0.peek().log.kept(agent).cloned();
        kept.map(Conversation::Kept).or_else(|| super::fork::conversation(&self.0, agent)).unwrap_or(Conversation::New)
    }

    /// What the agent the thread is on has yet to hear of it, in words for that agent.
    pub(super) fn handoff(&self) -> Option<String> {
        crate::handoff::owed(self.0.lock().log.thread())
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

    /// The turn of a run cut short, until it goes on.
    pub(super) fn goes_on(&self) -> Option<TurnOpener> {
        self.0.peek().turn.cut.as_ref()?;
        let state = self.0.lock();
        let thread = state.log.thread();
        let turn = thread.running_turn?;
        let task = thread.items.iter().find(|item| item.id == turn).map(|item| item.text.clone()).unwrap_or_default();
        Some(TurnOpener::GoesOn { turn, task })
    }

    pub(crate) fn take_cut_run(&self) -> Option<RecordedRun> {
        self.0.peek().turn.cut.take()
    }

    /// Until the message `waiting` is taken up.
    pub(crate) fn given_values(&self, waiting: ItemId) -> Option<Values> {
        let state = self.0.peek();
        let message = state.log.thread().waiting.iter().find(|message| message.id == waiting)?.send_id?;
        state.log.given(message)
    }

    pub(crate) fn record_run(&self, line: RunLine) -> Result<(), RecordFailure> {
        self.0.peek().log.record_run(line)
    }

    /// The list of its own work the agent has said in the turn that runs.
    pub(crate) fn open_todos(&self) -> Option<(ItemId, Vec<Todo>)> {
        let state = self.0.lock();
        let mut items = state.log.thread().items.iter().rev();
        let held = items.find(|item| item.kind == ItemKind::Todos && item.state == ItemState::Open)?;
        Some((held.id, held.todos.clone()))
    }

    pub(crate) fn withdrew(&self, message: ItemId) -> bool {
        self.0.peek().turn.withdrew(message)
    }

    pub(crate) fn set_aside(&self) -> bool {
        let state = &mut *self.0.peek();
        state.turn.set_aside(&mut state.log)
    }

    pub(crate) fn stopped_in(&self, opening: ItemId) {
        self.0.lock().log.stopped_in(opening);
    }

    pub(crate) fn end_turn(&self) {
        let state = &mut *self.0.lock();
        state.turn.end(&mut state.log);
    }

    pub(crate) fn limit_stop(&self, failure: ItemId) -> LimitStop {
        let state = self.0.peek();
        let thread = state.log.thread();
        let model = thread.settings.model.as_deref().or_else(|| thread.selection.as_ref()?.model.as_deref());
        let model = model.map(str::to_owned);
        LimitStop { record: Arc::downgrade(&self.0), failure, model }
    }

    pub(crate) fn ask(
        &self,
        native: Option<&str>,
        text: String,
        call: Option<ItemId>,
        input: Option<Attachment>,
        takes: AcceptedAnswers,
    ) -> ItemId {
        self.asked(native, |item| ThreadEvent::Asked { item, text, call, input, takes, at: None })
    }

    pub(crate) fn ask_questions(&self, native: Option<&str>, questions: Vec<Question>) -> ItemId {
        self.asked(native, |item| ThreadEvent::Questioned { item, questions, at: None })
    }

    fn asked(&self, native: Option<&str>, asked: impl FnOnce(ItemId) -> ThreadEvent) -> ItemId {
        let state = &mut *self.0.lock();
        let item = state.log.next_id();
        if let (Some(turn), Some(native)) = (&mut state.turn.live, native) {
            turn.native_prompts.push((item, native.to_owned()));
        }
        state.log.publish(asked(item));
        state.turn.fail_if_interrupted(&mut state.log, item);
        item
    }

    pub(crate) fn steer(&self, message: ItemId) -> Option<WaitingMessage> {
        let state = &mut *self.0.lock();
        state.turn.steer(&mut state.log, message)
    }

    pub(crate) fn steered(&self, message: ItemId) {
        TurnState::steered(&mut self.0.lock().log, message);
    }

    /// As [`super::Thread::restart_with`] says.
    pub(crate) fn restart_with(&self, message: ItemId) -> bool {
        let state = &mut *self.0.lock();
        state.turn.restart_with(&mut state.log, message)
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

    /// Followers are told of the text as [`Log::append`] says.
    pub(crate) fn append(&self, item: ItemId, text: &str) {
        let Some(due) = self.0.lock().log.append(item, text) else { return };
        let record = Arc::downgrade(&self.0);
        tokio::spawn(async move {
            tokio::time::sleep_until(due).await;
            if let Some(record) = record.upgrade() {
                record.peek().log.tell_text();
            }
        });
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

    /// Those of no tokens say nothing, and are not kept.
    pub(crate) fn used(&self, provider: &str, mut counts: Vec<Count>) {
        counts.retain(|count| count.tokens.total() > 0);
        if !counts.is_empty() {
            self.0.peek().log.used(provider, counts);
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

    /// Those of `agent`'s program, in place of those shown before.
    pub(crate) fn show_commands(&self, agent: &str, commands: Vec<BackgroundCommand>) {
        let state = &mut *self.0.peek();
        let idle = !state.turn.running() || state.log.thread().agent != agent;
        state.commands.show(&mut state.log, agent, commands, idle);
    }

    /// `agent`'s program has ended, and every command with it.
    pub(crate) fn end_commands(&self, agent: &str) {
        let state = &mut *self.0.peek();
        state.commands.end(&mut state.log, agent);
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

    pub(super) fn first_to_answer(&self, removed: bool) -> Option<WaitingMessage> {
        let state = &mut *self.0.peek();
        if state.branch.holds_messages() || state.setup.holds_messages() {
            return None;
        }
        if removed {
            // Keep the queue editable. Only a user's explicit switch can lead it now, even after Resume.
            state.turn.hold_while(&mut state.log, |waiting, here| {
                waiting.unattended || waiting.agent.as_deref().is_none_or(|agent| agent == here)
            });
        }
        let thread = state.log.thread();
        let mut next = thread.next_waiting()?.clone();
        if next.unattended {
            // A launch names its agent. Older daemons queued temporary limits on later scheduled prompts,
            // which follow the thread's settings and must not select a mode of their own.
            if next.agent.is_none() && !thread.turns.is_empty() {
                next.selection = None;
            } else if let (Some(chosen), Some(current)) = (&mut next.selection, &thread.selection) {
                // Another message may have gone first, even if since rewound. Keep the narrower permissions.
                chosen.mode = chosen.mode.min(current.mode);
                chosen.plan |= current.plan;
            }
        }
        Some(next)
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
    pub(super) fn rewound(&self, message: ItemId, goes_on: GoesOn) -> Option<At> {
        let mut state = self.0.lock();
        if !state.log.publish(ThreadEvent::Rewound { message }) {
            return None;
        }
        if goes_on == GoesOn::Afresh {
            state.log.begin_afresh();
        }
        Some(state.log.at())
    }
}
