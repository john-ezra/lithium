//! The interface every agent sits behind, the built-in test agent and each provider alike.

use crate::account::Account;
use crate::attachments::Attached;
use crate::store::Store;
use crate::subagents::Subagents;
use crate::thread::Record;
use lithium_protocol::{
    Answer, Attachment, BackgroundCommand, Command, CommandList, Context, Input, ItemId, ItemKind, Limit, ModelList,
    Question, Reply, Selection, Settings, Takes, ThreadEvent, ThreadId, WaitingMessage,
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

    /// Whether the agent's provider tells of the user's usage limits on its account, during turns, which the agent
    /// passes on with [`Turn::limits`], as asked after one, to the [`Turn::account`], or as asked outside any turn, by
    /// its account's [`Asker`]. By default it does not, and its threads say there is no source for them.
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

    /// Whether the agent's provider can take its conversation back to before one of its turns, as [`Self::rewind`]
    /// does. By default it cannot.
    fn rewinds(&self) -> bool {
        false
    }

    /// Takes the provider's conversation back to before the turn that the item `to` opened, between turns, so that the
    /// next turn follows on from the turn before that one, or starts the conversation afresh if there was none: the
    /// thread keeps its first `kept` turns. The error says why it could not, when the conversation is as it was. Only
    /// an agent that [rewinds](Self::rewinds) is asked.
    fn rewind(&mut self, _to: ItemId, _kept: usize) -> RewindFuture<'_> {
        Box::pin(std::future::ready(Err(NotRewound::Cannot(CANNOT_REWIND.to_owned()))))
    }
}

/// Why the conversation of an agent whose provider cannot take it back was not rewound, as T3 Code says it.
pub(crate) const CANNOT_REWIND: &str =
    "This provider does not support reverting conversation history. Start a new thread instead.";

pub type TurnFuture<'a> = Pin<Box<dyn Future<Output = Result<(), TurnFailed>> + Send + 'a>>;

pub type WakeFuture<'a> = Pin<Box<dyn Future<Output = String> + Send + 'a>>;

pub type EndedFuture = Pin<Box<dyn Future<Output = bool> + Send>>;

pub type RewindFuture<'a> = Pin<Box<dyn Future<Output = Result<(), NotRewound>> + Send + 'a>>;

/// Why an agent's provider's conversation was not taken back, in words for the user.
#[derive(Debug)]
pub enum NotRewound {
    /// The provider was asked and failed to.
    Failed(String),
    /// The agent knows without asking the provider that it cannot, so asking again will not change it.
    Cannot(String),
}

/// Lists the models an agent offers, asking its provider, for no thread.
pub type Lister = Arc<dyn Fn() -> ListFuture + Send + Sync>;

pub type ListFuture = Pin<Box<dyn Future<Output = ModelList> + Send>>;

/// Asks an account's provider for the user's usage limits on it, for no thread and outside any turn, as T3 Code asks:
/// each window its program says, or `None` where it says none, as a program that is not signed in, signs in with an
/// API key, which no plan's limits apply to, or does not start or answer says none.
pub type Asker = Arc<dyn Fn() -> AskFuture + Send + Sync>;

pub type AskFuture = Pin<Box<dyn Future<Output = Option<Vec<Limit>>> + Send>>;

/// Lists the commands and skills an agent offers a message in a folder, an absolute path, asking its provider there.
pub type Commander = Arc<dyn Fn(&Path) -> CommandsFuture + Send + Sync>;

pub type CommandsFuture = Pin<Box<dyn Future<Output = CommandList> + Send>>;

/// The provider's `/compact`, in T3 Code's own words for it, which it offers first for each provider that compacts.
pub(crate) fn compact() -> Command {
    let description = "Summarize the conversation and reduce context usage".to_owned();
    Command { name: "compact".to_owned(), description: Some(description), hint: None }
}

/// How a compaction of the conversation's context ended, which shows as T3 Code words it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Compacted {
    /// Done, with how many tokens the context held before and after, where the provider says.
    Done(Option<(f64, f64)>),
    /// Failed, with why, where the provider says.
    Failed(Option<String>),
    /// Stopped, as the user interrupted it.
    Stopped,
}

impl Compacted {
    pub(crate) fn words(&self) -> String {
        match self {
            Compacted::Done(Some((before, after))) => {
                format!("Context compacted {} → {} tokens", tokens(*before), tokens(*after))
            }
            Compacted::Done(None) => "Context compacted".to_owned(),
            Compacted::Failed(Some(why)) => format!("Context compaction failed\n{why}"),
            Compacted::Failed(None) => "Context compaction failed".to_owned(),
            Compacted::Stopped => "Context compaction stopped".to_owned(),
        }
    }

    pub(crate) fn failed(&self) -> bool {
        !matches!(self, Compacted::Done(_))
    }
}

/// `count` tokens as T3 Code writes them: whole below a thousand, and else in thousands, millions, billions, or
/// trillions, to two figures below ten, one below a hundred, and none from there.
fn tokens(count: f64) -> String {
    if count.round().abs() < 1e3 {
        return format!("{}", count.round());
    }
    let figures = |value: f64| {
        let places = if value.abs() >= 100.0 {
            0
        } else if value.abs() >= 10.0 {
            1
        } else {
            2
        };
        let written = format!("{value:.places$}");
        match written.split_once('.') {
            Some((whole, fraction)) if fraction.bytes().all(|digit| digit == b'0') => whole.to_owned(),
            _ => written,
        }
    };
    let (mut scaled, mut unit) = (count / 1e3, 0);
    while unit < 3 && figures(scaled).parse::<f64>().is_ok_and(|shown| shown.abs() >= 1e3) {
        scaled /= 1e3;
        unit += 1;
    }
    format!("{}{}", figures(scaled), ["K", "M", "B", "T"][unit])
}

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
pub type Constructor = Arc<dyn Fn(&Path, Option<String>) -> Box<dyn Agent> + Send + Sync>;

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

/// Waits for `agent` to start a turn by itself, and returns why, or `None` if the agent panicked.
pub(crate) async fn wake(agent: &mut dyn Agent) -> Option<String> {
    caught(move || agent.wake()).await.ok()
}

/// Has `agent` take its provider's conversation back to before the turn the item `to` opened, as [`Agent::rewind`]
/// says, and says why not, as when the agent panics.
pub(crate) async fn rewind(agent: &mut dyn Agent, to: ItemId, kept: usize) -> Result<(), NotRewound> {
    caught(move || agent.rewind(to, kept)).await.unwrap_or_else(|panic| Err(NotRewound::Failed(panicked(panic).0)))
}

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
    /// What the message the turn answers was sent to run on, if it says.
    chose: Option<Selection>,
    /// The files the user attached to the message the turn answers.
    attached: Vec<Attached>,
    /// Whether the turn was set aside, as [`Self::woke_first`] says.
    set_aside: bool,
}

/// How an agent tells the daemon of the commands its provider's program runs for a thread in the background, which a
/// turn hands it and which it keeps with that program. Dropped, as with the program that runs them, it tells that none
/// runs.
pub struct Background {
    record: Arc<Record>,
}

impl Background {
    /// Tells that `commands` run now, in place of those told before.
    pub fn tell(&self, commands: Vec<BackgroundCommand>) {
        self.record.show_commands(commands);
    }
}

impl Drop for Background {
    fn drop(&mut self) {
        self.record.show_commands(Vec::new());
    }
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
    /// The user sends the waiting message of this id into the turn, to steer it. An agent that can give it to its
    /// program as part of the running turn takes it with [`Turn::steer`]; one that cannot passes over this, and the
    /// message waits for a turn of its own.
    Steer(ItemId),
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

/// What a tool call was asked to do, as an agent gives it to [`Turn::give_input`], in the form T3 Code keeps for each
/// kind of call, which [`Input`] describes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Given {
    /// A command line, whole.
    Command(String),
    /// The paths of the files an edit changes.
    Edit(Vec<String>),
    /// Any other tool's input, as the JSON text its provider gave.
    Tool(String),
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
        let (chose, attached) = match opening {
            Opening::Message(message) => (message.selection.clone(), attached(&store, &message.attachments)),
            Opening::Woke(_) => (None, Vec::new()),
        };
        let (opening, from_user, interrupted) = record.begin_turn(opening)?;
        Some((Self { record, store, account, from_user, opening, chose, attached, set_aside: false }, interrupted))
    }

    /// The turn a daemon that stopped left running in the thread, if there is one.
    pub(crate) fn left_running(record: Arc<Record>, store: Store, account: Account) -> Option<Self> {
        let opening = record.running_turn()?;
        let from_user = mpsc::unbounded_channel().1;
        Some(Self { record, store, account, from_user, opening, chose: None, attached: Vec::new(), set_aside: false })
    }

    /// Records that the agent is about to give the message the turn answers to a program of its own, which it may do
    /// only once this returns: a daemon that stops before the agent takes the message up then never gives it again,
    /// and says that it does not know whether the agent took it. The error says why the message must not be given,
    /// as when the user has interrupted the turn or the thread's file cannot be written. For a turn that answers no
    /// message, or one already taken up, it records nothing. From then on the thread runs on what the message was
    /// sent to run on.
    pub fn handing_over(&mut self) -> Result<(), TurnFailed> {
        self.record.hand_over(self.chose.as_ref())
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
    /// started it, as [`ItemKind::PermissionRequest`] says, showing `input`, the input the tool would run with, as
    /// text, if the agent has it to show, taking the answers `takes` says besides allowing once and denying. The
    /// request is an item that stays open until the user's answer comes from [`Self::from_user`]; an agent that no
    /// longer needs the answer fails it, and a request still open when the turn ends fails with it. A request asked
    /// after the user interrupted the turn is never answered, and ends at once.
    pub async fn ask(&mut self, text: &str, call: Option<&OpenItem>, input: Option<&str>, takes: Takes) -> OpenItem {
        let input = match input {
            Some(input) => {
                Some(self.kept_or_why("text/plain", input.to_owned(), "the input this would run with").await)
            }
            None => None,
        };
        self.record.take_up();
        OpenItem(self.record.ask(text.to_owned(), call.map(OpenItem::id), input, takes))
    }

    /// Asks the user `questions` at once, as [`ItemKind::Question`] says. The questions are an item that stays open
    /// until the user's replies come from [`Self::from_user`], and fails as a request does: when the agent no longer
    /// needs the replies, or when the turn ends without them. Questions asked after the user interrupted the turn are
    /// never replied to, and end at once.
    pub fn ask_questions(&mut self, questions: Vec<Question>) -> OpenItem {
        self.record.take_up();
        OpenItem(self.record.ask_questions(questions))
    }

    /// Takes the waiting message `message`, which the user sends into this turn with [`FromUser::Steer`], and returns
    /// it as it stands, edits and all, once the thread's file records that the message joins the conversation here,
    /// as part of this turn. Only then may the agent give it to its program, and it never gives it again. `None` says
    /// the message is not to be given: the user has removed it or interrupted the turn, or the file cannot be written.
    pub fn steer(&mut self, message: ItemId) -> Option<WaitingMessage> {
        self.record.steer(message)
    }

    /// The files the user attached to a message, `attachments`, as the agent is handed them, as a message sent into
    /// the turn with [`Self::steer`] carries them.
    pub fn attached(&self, attachments: &[Attachment]) -> Vec<Attached> {
        attached(&self.store, attachments)
    }

    /// What the user chose for the agent to run on, for an agent that takes such a choice: what the message the turn
    /// answers was sent to run on, or else what the thread runs on.
    pub fn selection(&self) -> Selection {
        self.chose.clone().or_else(|| self.record.selection()).unwrap_or_default()
    }

    /// The thread runs on `selection` from now, as its provider reports, which is no choice of the user's: as a
    /// subagent's replies say the model it runs on.
    pub(crate) fn select(&mut self, selection: Selection) {
        self.record.select(selection);
    }

    /// The files the user attached to the message the turn answers, in the order attached, as the daemon keeps them:
    /// none for a turn the agent started by itself.
    pub fn attachments(&self) -> &[Attached] {
        &self.attached
    }

    /// How the agent tells the daemon of the subagents its provider runs for the thread, during this turn and after
    /// it, as [`Subagents`] says.
    pub fn subagents(&self) -> Subagents {
        Subagents::of(self.record.clone())
    }

    /// How the agent tells the daemon of the commands its provider runs for the thread in the background, during this
    /// turn and after it, as [`Background`] says.
    pub fn background(&self) -> Background {
        Background { record: self.record.clone() }
    }

    /// The thread the turn is in.
    pub fn thread(&self) -> ThreadId {
        self.record.id()
    }

    /// The item that opened the turn: the user's message it answers, or the agent's reason for starting it.
    pub fn opening(&self) -> ItemId {
        self.opening
    }

    /// Starts an item that holds `text` so far, as [`Self::recorded`] keeps it.
    pub fn start_item(&mut self, kind: ItemKind, text: &str) -> OpenItem {
        self.record.take_up();
        let text = self.recorded(kind, text);
        OpenItem(self.record.start(|item| ThreadEvent::ItemStarted { item, kind, text, at: None }))
    }

    /// `text`, of an item of `kind`, as the turn keeps it: for an item that tells the user how the turn went, which
    /// may carry what the agent's program or its provider said of a failure, without the values of the agent's
    /// account, as [`Account::hidden`] says.
    fn recorded(&self, kind: ItemKind, text: &str) -> String {
        match kind {
            ItemKind::Failure | ItemKind::Notice | ItemKind::Compaction => self.account.hidden(text),
            _ => text.to_owned(),
        }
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

    /// Says what the tool call `item` was asked to do, whole, in place of anything said of it before. Its command line
    /// or input is kept as [`Self::attach`] keeps content, or else, if it cannot be, the call says why in its place.
    pub async fn give_input(&mut self, item: &OpenItem, given: Given) {
        const WHAT: &str = "the input this call was given";
        let input = match given {
            Given::Command(command) => Input::Command { command: self.kept_or_why("text/plain", command, WHAT).await },
            Given::Edit(paths) => Input::Edit { paths },
            Given::Tool(input) => Input::Tool { input: self.kept_or_why("application/json", input, WHAT).await },
        };
        self.record.publish(ThreadEvent::InputGiven { item: item.0, input });
    }

    /// `text`, whose media type is `media_type`, as the daemon keeps it, or else, in its place, why the daemon could
    /// not keep `what` it is, which short text in the conversation cannot fail to be kept as.
    async fn kept_or_why(&self, media_type: &str, text: String, what: &str) -> Attachment {
        self.kept(media_type, text.into_bytes()).await.unwrap_or_else(|error| {
            let missing = format!("The daemon could not keep {what}: {error}");
            Attachment::Inline { media_type: "text/plain".to_owned(), text: missing }
        })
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

    /// The agent's program says what the agent runs on now, in the thread's words: the thread keeps each setting it
    /// says in place of what it was said before, and the others as they were. It is what the program says is in force,
    /// never what the agent asked for.
    pub fn settings(&mut self, settings: Settings) {
        self.record.settle(settings);
    }

    /// The agent's program says, unasked, how the user's usage limits on its account stand now, a window at a time in
    /// the thread's words: each window in place of what was heard of it before, and every thread of the agent shows
    /// them. The daemon keeps them only while it runs.
    pub fn limits(&mut self, limits: Vec<Limit>) {
        self.account.hear(limits);
    }

    /// The account the agent runs under, for an agent that asks its program for the limits on it after the turn, whose
    /// answer may come once the turn has ended.
    pub(crate) fn account(&self) -> &Account {
        &self.account
    }

    /// The agent's program says how full its model's context window is now, which every client of the thread is told
    /// and the daemon keeps only while it runs.
    pub fn context(&mut self, context: Context) {
        self.record.show_context(context);
    }

    /// The agent's program is starting the turn, as `starting` says in words for the user, as T3 Code's startup phase
    /// reads, or, with none, has answered in it, which every client of the thread is told and the daemon keeps only
    /// while the turn runs. It does not take up the message the turn answers.
    pub fn starting(&mut self, starting: Option<&str>) {
        self.record.show_starting(starting);
    }

    pub fn complete(&mut self, OpenItem(item): OpenItem) {
        self.record.end(item, ThreadEvent::ItemCompleted { item, at: None });
    }

    /// Completes the item as one that ended in failure.
    pub fn fail(&mut self, OpenItem(item): OpenItem) {
        self.record.end(item, ThreadEvent::ItemFailed { item, at: None });
    }

    /// Ends the turn as `ending` says. The items the agent left open are completed, and those of a turn that failed
    /// or was interrupted fail with it, since they never finished, as do requests and questions no one answered; an
    /// item of its own then says why the turn ended, as [`Self::recorded`] keeps it. A turn that completes releases
    /// the held messages no person wrote, as [`Record::release_unattended`] says.
    pub(crate) fn finish(self, ending: Ending) {
        self.record.take_up();
        let why = match ending {
            Ending::Completed => {
                self.record.release_unattended();
                None
            }
            Ending::Failed(TurnFailed(reason)) => Some((ItemKind::Failure, self.recorded(ItemKind::Failure, &reason))),
            Ending::Interrupted(reason) => Some((ItemKind::Interruption, reason)),
        };
        self.record.end_open(|item, kind| match why {
            None if !kind.asks_the_user() => ThreadEvent::ItemCompleted { item, at: None },
            _ => ThreadEvent::ItemFailed { item, at: None },
        });
        if let Some((kind, why)) = why {
            let item = self.record.start(|item| ThreadEvent::ItemStarted { item, kind, text: why, at: None });
            self.record.publish(ThreadEvent::ItemCompleted { item, at: None });
        }
        self.record.end_turn();
    }
}

/// What each of `attachments` that is a file the user attached is handed to the agent as, with `store` keeping it.
fn attached(store: &Store, attachments: &[Attachment]) -> Vec<Attached> {
    attachments.iter().filter_map(|attachment| Attached::of(store, attachment)).collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::store::Origin;
    use crate::store::tests::TestDirectory;
    use crate::thread::{Sent, Thread};
    use lithium_protocol::SendId;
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
                thread.send(Sent::typed((*message).to_owned())).unwrap();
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
        while !matches!(events.recv().await.unwrap(), ThreadEvent::TurnCompleted { .. }) {}
    }

    /// The thread's conversation, as the kind and text of each item.
    pub(crate) fn items(thread: &Thread) -> Vec<(ItemKind, String)> {
        thread.subscribe().unwrap().0.items.into_iter().map(|item| (item.kind, item.text)).collect()
    }
}
