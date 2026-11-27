//! The interface every agent sits behind, the built-in test agent and each provider alike.

use crate::account::Account;
use crate::store::Store;
use crate::thread::Record;
use nullcode_protocol::{
    Answer, Attachment, Choosable, ItemId, ItemKind, Limit, Offer, Part, Question, Reply, Settings, ThreadEvent,
    ThreadId, WaitingMessage,
};
use std::any::Any;
use std::future::Future;
use std::io;
use std::panic::AssertUnwindSafe;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::task::Poll;
use tokio::sync::{mpsc, oneshot};

/// An agent that answers a thread's messages, and may start a turn by itself between them. The thread runs one turn
/// at a time and never asks which agent it holds.
pub trait Agent: Send + 'static {
    /// Takes the turn that `start` opened, reporting each item of it through `turn` as it happens. The turn completes
    /// when the returned future does, and any item still open then is completed with it. A turn that fails, or whose
    /// agent panics, in this call or in the future, ends with the reason shown in the conversation, and the agent is
    /// given the next turn as usual.
    ///
    /// A turn that answers the user's message opens in the conversation only once the agent takes the message up.
    /// An agent that gives the message to a program of its own says when it hands it over, with
    /// [`Turn::handing_over`], and when the program takes it up, with [`Turn::taken_up`]; until then the message
    /// shows as waiting. Reporting anything of the turn, asking the user, or ending the turn takes it up too.
    ///
    /// The agent may ask the user's permission with [`Turn::ask`], or ask the user questions with
    /// [`Turn::ask_questions`], and the user's answer or replies come from [`Turn::from_user`]. The user may interrupt
    /// the turn, which `from_user` also reports, and the agent should then stop soon. However the future ends after
    /// that, the turn ends as interrupted, keeping what it reported. A future that has not ended a few seconds later is
    /// dropped, and the agent must take the next turn as usual after that too.
    fn run_turn<'a>(&'a mut self, start: Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a>;

    /// Waits, between turns, until the agent starts a turn by itself, as it may when a background task of its own
    /// finishes, and returns why, in words for the user, which open that turn in the conversation. The thread then
    /// hands the turn to [`Self::run_turn`] as [`Start::Woke`]. The thread drops the future whenever a message is to
    /// be answered first, so dropping it must lose nothing. An agent that panics here is not asked again until it has
    /// taken a turn. By default an agent never starts a turn by itself.
    fn wake(&mut self) -> WakeFuture<'_> {
        Box::pin(std::future::pending())
    }

    /// What the user may choose for the agent to run on now, as its provider's program lists it, asked between turns
    /// because a client asked. An agent that starts a program to ask starts it through `between`, as
    /// [`Between::start_program`] says. By default an agent offers nothing.
    fn offer<'a>(&'a mut self, _between: &'a mut Between) -> OfferFuture<'a> {
        Box::pin(std::future::ready(Offer::Unavailable { reason: NOT_OFFERED.to_owned() }))
    }

    /// Has the [`Program`] the agent runs now take `choice` for the `part`, a choice its last [`Self::offer`] held,
    /// handed over between turns, and only while that program runs and holds nothing of the user's yet to answer. The
    /// program says what it runs on through its [`Program::said`], now or in a turn to come, and the choice waits
    /// until it does. A program that refuses the choice says so through `between`. A program that cannot take the
    /// choice as it runs, as Claude Code takes a mode that [skips permission checks](Self::skips_checks) only as it
    /// starts, is ended here instead, and so is one whose answer does not come: the next program then starts on the
    /// choice. By default an agent refuses every choice.
    fn choose<'a>(&'a mut self, _part: Part, _choice: &'a Choosable, between: &'a mut Between) -> ChooseFuture<'a> {
        between.refuse(NOT_OFFERED.to_owned());
        Box::pin(std::future::ready(()))
    }

    /// Which of its choices skip its provider's permission checks, as [`SkipsChecks`] says. By default none do.
    fn skips_checks(&self) -> SkipsChecks {
        |_, _| false
    }

    /// Whether the agent's provider tells of the user's usage limits on its account during turns, which the agent
    /// passes on with [`Turn::limits`]. By default it does not, and its threads say there is no source for them.
    fn hears_limits(&self) -> bool {
        false
    }

    /// Returns, once the agent has been dropped, when nothing it started for `thread` still runs, such as a
    /// provider's program and what that program started, ending what has yet to end, with whether all of it is known
    /// to have ended, rather than given up on, as a process that outlives being killed is. The thread waits for it as
    /// it is deleted, so that nothing of a conversation deleted goes on, or the deletion says it may. By default an
    /// agent starts nothing that outlives it.
    fn ended(&self, _thread: ThreadId) -> EndedFuture {
        Box::pin(std::future::ready(true))
    }
}

pub type TurnFuture<'a> = Pin<Box<dyn Future<Output = Result<(), TurnFailed>> + Send + 'a>>;

pub type WakeFuture<'a> = Pin<Box<dyn Future<Output = String> + Send + 'a>>;

pub type OfferFuture<'a> = Pin<Box<dyn Future<Output = Offer> + Send + 'a>>;

pub type ChooseFuture<'a> = Pin<Box<dyn Future<Output = ()> + Send + 'a>>;

/// Why an agent that offers nothing to choose offers nothing.
pub const NOT_OFFERED: &str = "Null Code cannot change the model or the permission mode of this agent yet.";

pub type EndedFuture = Pin<Box<dyn Future<Output = bool> + Send>>;

/// What opened a turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Start<'a> {
    /// The user's message, which the turn answers, exactly as typed.
    Message(&'a str),
    /// The agent itself, as [`Agent::wake`] said it would.
    Woke,
}

/// Makes an agent for a thread whose agent works in the given folder, an absolute path, handing it what an agent of
/// the thread last kept with [`Turn::keep`], if anything.
pub type Constructor = Box<dyn Fn(&Path, Option<String>) -> Box<dyn Agent> + Send + Sync>;

/// Why a turn ended in failure, in words for the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnFailed(pub String);

/// How a turn fails whose message is not given to the agent because the thread's file cannot be written, as `reason`
/// says: a message the file did not hear of being given would be given again by a daemon that comes back.
pub(crate) fn unsaved(reason: &str) -> TurnFailed {
    TurnFailed(format!(
        "This conversation cannot be saved, so the message was not sent to the agent: {reason}. Messages are answered \
         again once it can be saved."
    ))
}

/// Runs `agent`'s turn, and fails it if the agent panics, whether in the call that starts the turn or in the turn.
pub(crate) async fn run_turn(agent: &mut dyn Agent, start: Start<'_>, turn: &mut Turn) -> Result<(), TurnFailed> {
    let starting = move || {
        // Moved in, so that the future may borrow them for as long as they were lent.
        let (agent, turn) = (agent, turn);
        agent.run_turn(start, turn)
    };
    caught(starting).await.unwrap_or_else(|panic| Err(panicked(panic)))
}

/// Waits for `agent` to start a turn by itself, returning why, or `None` if the agent panicked.
pub(crate) async fn wake(agent: &mut dyn Agent) -> Option<String> {
    caught(move || agent.wake()).await.ok()
}

/// What `agent` offers, or why it offers nothing, as when it panicked.
pub(crate) async fn offer(agent: &mut dyn Agent, between: &mut Between) -> Offer {
    caught(move || agent.offer(between)).await.unwrap_or_else(|_| Offer::Unavailable { reason: FAILED.to_owned() })
}

/// Hands `choice` of the `part` to `agent`, refusing it if the agent panics.
pub(crate) async fn choose(agent: &mut dyn Agent, part: Part, choice: &Choosable, between: &mut Between) {
    let chose = {
        let lent = &mut *between;
        caught(move || agent.choose(part, choice, lent)).await
    };
    if chose.is_err() {
        between.refuse(FAILED.to_owned());
    }
}

/// Why nothing is offered, or a choice changed nothing, when the agent failed as it was asked.
const FAILED: &str = "The agent failed unexpectedly as it was asked.";

/// What the future `start` makes comes to, or the panic of the call that makes it or of the future.
async fn caught<'a, T>(
    start: impl FnOnce() -> Pin<Box<dyn Future<Output = T> + Send + 'a>>,
) -> Result<T, Box<dyn Any + Send>> {
    let mut future = std::panic::catch_unwind(AssertUnwindSafe(start))?;
    // The future is dropped unpolled after a panic, and only the turn, which fails, sees what it left behind.
    std::future::poll_fn(|context| match std::panic::catch_unwind(AssertUnwindSafe(|| future.as_mut().poll(context))) {
        Ok(Poll::Ready(output)) => Poll::Ready(Ok(output)),
        Ok(Poll::Pending) => Poll::Pending,
        Err(panic) => Poll::Ready(Err(panic)),
    })
    .await
}

/// The failure of a turn whose agent panicked with `panic`.
fn panicked(panic: Box<dyn Any + Send>) -> TurnFailed {
    let message = match (panic.downcast_ref::<&str>(), panic.downcast_ref::<String>()) {
        (Some(message), _) => message,
        (None, Some(message)) => message.as_str(),
        (None, None) => "it panicked",
    };
    TurnFailed(format!("The agent failed unexpectedly: {message}"))
}

/// Whether an agent's choice of the `part`, by its id, skips its provider's permission checks: the agent's own
/// knowledge of its provider's choices, by which alone the daemon decides it, and which its offer passes on to clients.
/// Nothing stored says it, so no file can say otherwise.
pub type SkipsChecks = fn(Part, &str) -> bool;

/// What a program of the agent's runs on, or is to: for each part, the choice, if Null Code knows which, and
/// otherwise its provider's own default.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunsOn {
    pub model: Option<Choosable>,
    pub mode: Option<Choosable>,
}

impl RunsOn {
    pub fn of(&self, part: Part) -> Option<&Choosable> {
        match part {
            Part::Model => self.model.as_ref(),
            Part::Mode => self.mode.as_ref(),
        }
    }

    pub(crate) fn set(&mut self, part: Part, choice: Option<Choosable>) {
        match part {
            Part::Model => self.model = choice,
            Part::Mode => self.mode = choice,
        }
    }

    /// Whether any of it skips the permission checks, as `skips` says.
    pub(crate) fn skips_checks(&self, skips: SkipsChecks) -> bool {
        [Part::Model, Part::Mode].into_iter().any(|part| self.of(part).is_some_and(|choice| skips(part, &choice.id)))
    }
}

/// A program the agent runs for a thread, such as a provider's, as the thread follows it from its start until it
/// ends, however it ends: dropped, the program has ended for the thread. What it was started on and what it last said
/// it runs on are its own, and go with it, so that what the thread says of what it runs on is always of the program
/// that will run its next turn, or else of what the next program will start on. The thread follows one program at a
/// time; one started takes the place of any before it.
pub struct Program {
    record: Arc<Record>,
    id: u64,
}

impl Program {
    /// Starts following a program for the thread of `record`, to start on what this returns with it, `defaults`
    /// standing for each part on which the thread has not yet run on a choice: what the user chose and the program
    /// has yet to say it took, or else what the thread last ran on.
    fn start(record: &Arc<Record>, defaults: RunsOn) -> (Self, RunsOn) {
        let (id, on) = record.start_program(defaults);
        (Self { record: Arc::clone(record), id }, on)
    }

    /// The program says it runs as `settings` say now, in the thread's words, and, where the agent knows it, which
    /// choice of each part said that is, in `on`. The thread holds each setting said in place of what it held, and,
    /// but for a choice that skips permission checks, runs on what the program runs on after it, too.
    pub fn said(&self, settings: Settings, on: RunsOn) {
        self.record.program_said(self.id, settings, on);
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        self.record.program_ended(self.id);
    }
}

/// The thread, between turns, as the agent is asked what it offers or handed a choice.
pub struct Between {
    record: Arc<Record>,
    refused: Option<String>,
}

impl Between {
    pub(crate) fn new(record: Arc<Record>) -> Self {
        Self { record, refused: None }
    }

    /// Starts following a program the agent is about to start, which is to start on what this returns, as
    /// [`Turn::start_program`] says.
    pub fn start_program(&mut self, defaults: RunsOn) -> (Program, RunsOn) {
        Program::start(&self.record, defaults)
    }

    /// The agent's program refused the choice handed over, for `reason`, in Null Code's words, as nothing the program
    /// says of why is passed on.
    pub fn refuse(&mut self, reason: String) {
        self.refused = Some(reason);
    }

    /// The thread the agent answers.
    pub fn thread(&self) -> ThreadId {
        self.record.id()
    }

    /// Why the agent's program refused the choice handed over, if it did.
    pub(crate) fn refused(self) -> Option<String> {
        self.refused
    }
}

/// A turn in progress. Each report reaches the thread's record and every client as it is made. The record says which
/// items are still open, so an item ended by the user, as a request is by an answer or an interrupt, is ended once.
pub struct Turn {
    record: Arc<Record>,
    store: Store,
    /// The account the agent runs under, whose limits every thread of the agent shows.
    account: Account,
    from_user: mpsc::UnboundedReceiver<FromUser>,
    /// The item that opened the turn.
    opening: ItemId,
    /// Whether the turn was set aside, as [`Self::woke_first`] says.
    set_aside: bool,
}

/// What the user did that the agent of a running turn must act on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FromUser {
    /// Stop the turn.
    Interrupt,
    /// The user answered the request [`Turn::ask`] made as the item `request`.
    Answer { request: ItemId, answer: Answer },
    /// The user replied to the questions [`Turn::ask_questions`] asked as the item `questions`, one reply each, in
    /// their order, each fitting its question.
    Reply { questions: ItemId, replies: Vec<Reply> },
}

/// What opens a turn in the thread's record.
pub(crate) enum Opening {
    /// The waiting message the turn answers, which joins the conversation.
    Message(WaitingMessage),
    /// The agent's reason for starting the turn by itself, in words for the user.
    Woke(String),
}

impl Opening {
    /// What the agent is told opened its turn.
    pub(crate) fn start(&self) -> Start<'_> {
        match self {
            Self::Message(message) => Start::Message(&message.text),
            Self::Woke(_) => Start::Woke,
        }
    }
}

/// How a turn ends.
pub(crate) enum Ending {
    Completed,
    Failed(TurnFailed),
    /// The user interrupted it, and why it ended, in words for the user.
    Interrupted(String),
}

/// An item the agent has started and not yet completed.
#[must_use = "an item stays open until it is completed"]
pub struct OpenItem(ItemId);

impl OpenItem {
    pub fn id(&self) -> ItemId {
        self.0
    }
}

impl Turn {
    /// Starts the turn `opening` opens, with what fires as the user interrupts it; or `None` if the thread's file can
    /// no longer be written, as once the store has closed: a turn the file never heard of would give the agent a
    /// message that is still waiting once the daemon comes back, and could not be told of then.
    pub(crate) fn begin(
        record: Arc<Record>,
        store: Store,
        account: Account,
        opening: &Opening,
    ) -> Option<(Self, oneshot::Receiver<()>)> {
        let (opening, from_user, interrupted) = record.begin_turn(opening)?;
        Some((Self { record, store, account, from_user, opening, set_aside: false }, interrupted))
    }

    /// The turn a daemon that stopped left running in the thread, if there is one.
    pub(crate) fn left_running(record: Arc<Record>, store: Store, account: Account) -> Option<Self> {
        let opening = record.running_turn()?;
        Some(Self { record, store, account, from_user: mpsc::unbounded_channel().1, opening, set_aside: false })
    }

    /// Records that the agent is about to give the message the turn answers to a program of its own, which it may do
    /// only once this returns: a daemon that stops before the agent takes the message up then never gives it again,
    /// and says that it does not know whether the agent took it. The error says why the message must not be given,
    /// as when the thread's file cannot be written. For a turn that answers no message, or one already taken up, it
    /// records nothing.
    pub fn handing_over(&mut self) -> Result<(), TurnFailed> {
        self.record.hand_over().map_err(|reason| unsaved(&reason))
    }

    /// The agent has taken up the message the turn answers, as its program says: the turn opens in the conversation,
    /// and the message joins it. Does nothing for a turn already open.
    pub fn taken_up(&mut self) {
        self.record.take_up();
    }

    /// The agent's program began a turn by itself after it was handed the message and before it took the message up,
    /// as one that wakes between turns does. Unless the user has interrupted this turn, or the message has been
    /// taken up, the turn is set aside, and this returns true: nothing of it reaches the conversation, the message
    /// still waits, the thread asks [`Agent::wake`] for the turn the program began, and after that turn gives the
    /// message to [`Agent::run_turn`] again, when the agent must not hand it over a second time. The agent's future
    /// should then end at once. Otherwise this returns false, and the turn goes on as the message's.
    pub fn woke_first(&mut self) -> bool {
        self.set_aside = self.record.set_aside();
        self.set_aside
    }

    /// Whether the turn was set aside, as [`Self::woke_first`] says, so that it ends without a trace.
    pub(crate) fn is_set_aside(&self) -> bool {
        self.set_aside
    }

    /// The next thing the user does that the agent must act on: an interrupt of this turn, or an answer to one of
    /// its requests or the replies to its questions, which the thread holds already. An interrupt has already ended
    /// the requests and the questions that were open, and no answer or reply comes after it. It never comes for a
    /// turn no one can interrupt.
    pub async fn from_user(&mut self) -> FromUser {
        match self.from_user.recv().await {
            Some(action) => action,
            None => std::future::pending().await,
        }
    }

    /// Asks the user's permission to use a tool, in the one line `text`, about the tool call `call` if the agent has
    /// started it, and only to be allowed deliberately if `deliberate`, as [`ItemKind::PermissionRequest`] says,
    /// showing `input`, the input the tool would run with, as text, if the agent has it to show. The request is an
    /// item that stays open until the user's answer comes from [`Self::from_user`]; an agent that no longer needs the
    /// answer fails it, and a request still open when the turn ends fails with it. A request asked after the user
    /// interrupted the turn is never answered, and ends at once.
    pub async fn ask(
        &mut self,
        text: &str,
        call: Option<&OpenItem>,
        deliberate: bool,
        input: Option<&str>,
    ) -> OpenItem {
        let input = match input {
            Some(input) => Some(self.kept("text/plain", input.as_bytes().to_vec()).await.unwrap_or_else(|error| {
                let missing = format!("The daemon could not keep the input this would run with: {error}");
                Attachment::Inline { media_type: "text/plain".to_owned(), text: missing }
            })),
            None => None,
        };
        self.record.take_up();
        OpenItem(self.record.ask(text.to_owned(), call.map(OpenItem::id), deliberate, input))
    }

    /// Asks the user `questions` at once, as [`ItemKind::Question`] says. The questions are an item that stays open
    /// until the user's replies come from [`Self::from_user`], and fails as a request does: when the agent no longer
    /// needs the replies, or when the turn ends without them. Questions asked after the user interrupted the turn are
    /// never replied to, and end at once.
    pub fn ask_questions(&mut self, questions: Vec<Question>) -> OpenItem {
        self.record.take_up();
        OpenItem(self.record.ask_questions(questions))
    }

    /// The thread the turn is in.
    pub fn thread(&self) -> ThreadId {
        self.record.id()
    }

    /// The item that opened the turn: the user's message it answers, or the agent's reason for starting it.
    pub fn opening(&self) -> ItemId {
        self.opening
    }

    /// Starts an item that holds `text` so far.
    pub fn start_item(&mut self, kind: ItemKind, text: &str) -> OpenItem {
        self.record.take_up();
        let text = text.to_owned();
        OpenItem(self.record.start(|item| ThreadEvent::ItemStarted { item, kind, text }))
    }

    pub fn append(&mut self, item: &OpenItem, text: &str) {
        self.record.publish(ThreadEvent::TextAppended { item: item.0, text: text.to_owned() });
    }

    /// Hands `item` content whose media type is `media_type`, such as a tool's output or an image. The daemon keeps
    /// text of up to 8 KiB in the conversation whole; anything else it keeps once, in a file named by the content's
    /// hash, and the conversation refers to that file. The error says why the content could not be kept, and the
    /// item is then left without it.
    pub async fn attach(&mut self, item: &OpenItem, media_type: &str, content: Vec<u8>) -> io::Result<()> {
        let attachment = self.kept(media_type, content).await?;
        self.record.publish(ThreadEvent::AttachmentAdded { item: item.0, attachment });
        Ok(())
    }

    /// `content`, whose media type is `media_type`, as the daemon keeps it, which [`Self::attach`] describes.
    async fn kept(&self, media_type: &str, content: Vec<u8>) -> io::Result<Attachment> {
        let (store, thread, media_type) = (self.store.clone(), self.thread(), media_type.to_owned());
        tokio::task::spawn_blocking(move || store.keep(thread, &media_type, content)).await.map_err(io::Error::other)?
    }

    /// Keeps `kept` in the thread's record for the thread's agent, in place of whatever it kept before, such as the
    /// provider's identifier for the conversation. Clients never see it; when the daemon next loads the thread, it
    /// hands the last value kept to the agent's constructor.
    pub fn keep(&mut self, kept: &str) {
        self.record.keep(kept);
    }

    /// Starts following a program the agent is about to start, which is to start on what this returns: for each
    /// part, the choice the user made that the program before did not say it took, or else what the thread last ran
    /// on, or else what `defaults` hold. The thread runs on what the program starts on only once the program says it
    /// does, so a program that fails to start leaves the thread as it was. A choice that
    /// [skips permission checks](Agent::skips_checks) the program starts on lasts only as long as the program.
    pub fn start_program(&mut self, defaults: RunsOn) -> (Program, RunsOn) {
        Program::start(&self.record, defaults)
    }

    /// The agent's program says what the agent runs on now, in the thread's words: the thread keeps each setting it
    /// says in place of what it was said before, and the others as they were. It is what the program says is in force,
    /// never what the agent asked for. An agent that follows its programs as [`Program`]s says it through
    /// [`Program::said`] instead.
    pub fn settings(&mut self, settings: Settings) {
        self.record.settle(settings);
    }

    /// The agent's program says, unasked, how the user's usage limits on its account stand now, a window at a time in
    /// the thread's words: each window in place of what was heard of it before, and every thread of the agent shows
    /// them. The daemon keeps them only while it runs.
    pub fn limits(&mut self, limits: Vec<Limit>) {
        self.account.hear(limits);
    }

    pub fn complete(&mut self, OpenItem(item): OpenItem) {
        self.record.end(item, ThreadEvent::ItemCompleted { item });
    }

    /// Completes the item as one that ended in failure.
    pub fn fail(&mut self, OpenItem(item): OpenItem) {
        self.record.end(item, ThreadEvent::ItemFailed { item });
    }

    /// Ends the turn as `ending` says. The items the agent left open are completed, and those of a turn that failed
    /// or was interrupted fail with it, since they never finished, as do requests and questions no one answered; an
    /// item of its own then says why the turn ended.
    pub(crate) fn finish(self, ending: Ending) {
        self.record.take_up();
        let why = match ending {
            Ending::Completed => None,
            Ending::Failed(TurnFailed(reason)) => Some((ItemKind::Failure, reason)),
            Ending::Interrupted(reason) => Some((ItemKind::Interruption, reason)),
        };
        self.record.end_open(|item, kind| match why {
            None if !kind.asks_the_user() => ThreadEvent::ItemCompleted { item },
            _ => ThreadEvent::ItemFailed { item },
        });
        if let Some((kind, why)) = why {
            let item = self.record.start(|item| ThreadEvent::ItemStarted { item, kind, text: why });
            self.record.publish(ThreadEvent::ItemCompleted { item });
        }
        self.record.end_turn();
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::store::Origin;
    use crate::store::tests::TestDirectory;
    use crate::thread::Thread;
    use nullcode_protocol::SendId;
    use tokio::sync::broadcast;
    use tokio::time::{Duration, Instant};

    /// The conversation of a new thread whose agent is `agent`, working in `/`, once it has answered the message
    /// "First", as the kind and text of each item, and how long the turn took; or `None` if it took longer than
    /// `within`.
    pub(crate) async fn answered_within(
        agent: Box<dyn Agent>,
        within: Duration,
    ) -> Option<(Vec<(ItemKind, String)>, Duration)> {
        conversed(agent, &[&["First"]], within).await
    }

    /// The conversation of a new thread whose agent is `agent`, working in `/`, that is sent each of `batches` in
    /// turn, every message of a batch at once, once each turn of the batch before has ended, as the kind and text of
    /// each item, and how long it took from the first message; or `None` if a turn took longer than `within`.
    pub(crate) async fn conversed(
        agent: Box<dyn Agent>,
        batches: &[&[&str]],
        within: Duration,
    ) -> Option<(Vec<(ItemKind, String)>, Duration)> {
        let Started { _directory, thread, mut events, .. } = started(agent);
        let sent = Instant::now();
        for batch in batches {
            for message in *batch {
                thread.send((*message).to_owned(), SendId::new().unwrap()).unwrap();
            }
            for _ in *batch {
                tokio::time::timeout(within, ended(&mut events)).await.ok()?;
            }
        }
        Some((items(&thread), sent.elapsed()))
    }

    /// A thread started for a test, in a store of its own, which lasts as long as its directory.
    pub(crate) struct Started {
        pub(crate) _directory: TestDirectory,
        pub(crate) store: Store,
        pub(crate) thread: Thread,
        /// Every event of the thread from its start.
        pub(crate) events: broadcast::Receiver<ThreadEvent>,
    }

    /// A new thread whose agent is `agent`, working in `/`.
    pub(crate) fn started(agent: Box<dyn Agent>) -> Started {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let account = Account::new(agent.hears_limits());
        let stored = store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap();
        let thread = Thread::start(stored, store.clone(), agent, broadcast::channel(1).0, account);
        let (_, events) = thread.subscribe().unwrap();
        Started { _directory: directory, store, thread, events }
    }

    /// Returns once a turn of the thread whose events are `events` has ended.
    pub(crate) async fn ended(events: &mut broadcast::Receiver<ThreadEvent>) {
        while events.recv().await.unwrap() != ThreadEvent::TurnCompleted {}
    }

    /// The thread's conversation, as the kind and text of each item.
    pub(crate) fn items(thread: &Thread) -> Vec<(ItemKind, String)> {
        thread.subscribe().unwrap().0.items.into_iter().map(|item| (item.kind, item.text)).collect()
    }
}
