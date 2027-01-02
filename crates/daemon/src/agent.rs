use crate::account::{Account, Subscription};
use crate::attachments::Attached;
use crate::store::{RecordFailure, Store};
use crate::subagents::Subagents;
use crate::thread::TurnRecord;
use crate::usage::Count;
use crate::workflows::{RecordedRun, RunLine, Values};
use lithium_protocol::{
    AcceptedAnswers, Answer, Attachment, BackgroundCommand, Command, CommandList, ContextUsage, Goal, Input, ItemId,
    ItemKind, Limit, ModelList, Question, Reply, Selection, Settings, ThreadEvent, ThreadId, Todo, WaitingMessage,
};
use std::any::Any;
use std::borrow::Cow;
use std::cell::Cell;
use std::future::Future;
use std::io;
use std::panic::AssertUnwindSafe;
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::Poll;
use tokio::sync::{mpsc, oneshot};

pub(crate) mod item;
pub(crate) mod reading;

/// The thread runs one turn at a time and never asks which agent it holds.
pub trait Agent: Send + 'static {
    /// The turn completes when the returned future does, and completes any item still open. A turn that fails or panics
    /// ends with the reason shown, and the agent is given the next turn as usual. An agent that gives the message to a
    /// program of its own calls [`Turn::handing_over`] and then [`Turn::taken_up`]; reporting anything, asking the
    /// user, or ending the turn also takes the message up. After an interrupt, which [`Turn::from_user`] reports, the
    /// turn ends as interrupted however the future ends, and a future not ended a few seconds later is dropped; the
    /// agent must take the next turn as usual after that too.
    fn run_turn<'a>(&'a mut self, start: TurnStart<'a>, turn: &'a mut Turn) -> TurnFuture<'a>;

    /// Dropped whenever a message is to be answered first, so dropping it must lose nothing. The reason returned, in
    /// words for the user, opens the turn, which [`Self::run_turn`] gets as [`TurnStart::Woke`]. An agent that panics
    /// here is not asked again until it has taken a turn.
    fn wake(&mut self) -> WakeFuture<'_> {
        Box::pin(std::future::pending())
    }

    /// Passed on during or after turns to [`Turn::account`], or outside any turn by its account's [`Asker`].
    fn hears_limits(&self) -> bool {
        false
    }

    /// Resolves, once the agent has been dropped, when nothing it started for `thread` still runs, ending what has yet
    /// to end; `false` when something was given up on, as a process that outlives being killed is. A deleted thread
    /// waits on it, so that nothing of its conversation goes on.
    fn ended(&self, _thread: ThreadId) -> EndedFuture {
        Box::pin(std::future::ready(true))
    }

    /// The thread goes on with another agent, and may come back to this one, which keeps what it holds of the
    /// conversation. One whose program runs nothing in the background lets the program go.
    fn rest(&mut self) {}

    /// The thread is to run on `chosen` from its next message, though the turn of the message that chose it ends with
    /// the agent never handed that message. `false` where the agent keeps a program that cannot come to run on it,
    /// when the thread stays on what that program runs on. An agent that tells its program what to run on with every
    /// message keeps none such.
    fn takes(&mut self, _chosen: &Selection) -> bool {
        true
    }

    fn rewinds(&self) -> bool {
        false
    }

    /// Asked only between turns, and only of an agent that [rewinds](Self::rewinds). The next turn follows on from the
    /// turn before the one `to` opened, or starts the conversation afresh; the conversation keeps its first `kept`
    /// turns, counted from where it last started afresh. On an error the conversation is as it was.
    fn rewind(&mut self, _to: ItemId, _kept: usize) -> RewindFuture<'_> {
        Box::pin(std::future::ready(Err(NotRewound::Cannot(CANNOT_REWIND.to_owned()))))
    }
}

pub(crate) const CANNOT_REWIND: &str =
    "This provider does not support reverting conversation history. Start a new thread instead.";

pub type TurnFuture<'a> = Pin<Box<dyn Future<Output = Result<(), TurnFailed>> + Send + 'a>>;

pub type WakeFuture<'a> = Pin<Box<dyn Future<Output = String> + Send + 'a>>;

pub type EndedFuture = Pin<Box<dyn Future<Output = bool> + Send>>;

pub type RewindFuture<'a> = Pin<Box<dyn Future<Output = Result<GoesOn, NotRewound>> + Send + 'a>>;

/// Which of its provider's conversations a rewound agent takes its next turn in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GoesOn {
    /// The one it last kept.
    InPlace,
    /// Another, which it keeps in turn.
    Afresh,
}

/// In words for the user.
#[derive(Debug)]
pub enum NotRewound {
    Failed(String),
    /// Known without asking the provider, so asking again will not change it.
    Cannot(String),
}

pub type Lister = Arc<dyn Fn() -> ListFuture + Send + Sync>;

pub type ListFuture = Pin<Box<dyn Future<Output = ModelList> + Send>>;

/// Has the provider's program say who is signed in to it, where it can, and then its limits, where [`Who`] says to ask
/// for them. `None` where it is not to be asked, or says none: one not signed in, one signed in with an API key, which
/// no plan's limits apply to, or one that does not start or answer.
pub type Asker = Arc<dyn Fn(Who) -> AskFuture + Send + Sync>;

/// Told of the subscription signed in to, or `None` for any other answer. Never called where there is no answer.
pub type Who = Box<dyn FnOnce(Option<Subscription>) -> bool + Send>;

pub type AskFuture = Pin<Box<dyn Future<Output = Option<Vec<Limit>>> + Send>>;

pub type SignInCheck = Arc<dyn Fn() -> SignInFuture + Send + Sync>;

pub type SignInFuture = Pin<Box<dyn Future<Output = lithium_protocol::SignIn> + Send>>;

/// Only an address can be shown verbatim. In particular, a CLI's status line can also name keys and projects.
pub(crate) fn email(value: &str) -> Option<lithium_protocol::SignIn> {
    let value = value.trim();
    let (user, domain) = value.split_once('@')?;
    if user.is_empty()
        || domain.is_empty()
        || domain.contains('@')
        || value.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return None;
    }
    Some(lithium_protocol::SignIn::Email(value.to_owned()))
}

/// The folder is an absolute path.
pub type Commander = Arc<dyn Fn(&Path) -> CommandsFuture + Send + Sync>;

pub type CommandsFuture = Pin<Box<dyn Future<Output = CommandList> + Send>>;

pub(crate) fn compact() -> Command {
    let description = "Summarize the conversation and reduce context usage".to_owned();
    Command { name: "compact".to_owned(), description: Some(description), hint: None }
}

/// In words for the user, for the reasoning effort a provider names.
pub(crate) fn effort_label(effort: &str) -> &str {
    match effort {
        "none" => "None",
        "minimal" => "Minimal",
        "low" => "Low",
        "medium" => "Medium",
        "high" => "High",
        "xhigh" => "Extra High",
        "max" => "Max",
        "ultra" => "Ultra",
        other => other,
    }
}

/// The first line that is more than whitespace, trimmed.
pub(crate) fn first_line(text: &str) -> Option<&str> {
    text.lines().map(str::trim).find(|line| !line.is_empty())
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum CompactionOutcome {
    /// How many tokens the context held before and after, where the provider says.
    Done(Option<(f64, f64)>),
    Failed(Option<String>),
    Stopped,
}

impl CompactionOutcome {
    pub(crate) fn words(&self) -> String {
        match self {
            CompactionOutcome::Done(Some((before, after))) => {
                format!("Context compacted {} → {} tokens", tokens(*before), tokens(*after))
            }
            CompactionOutcome::Done(None) => "Context compacted".to_owned(),
            CompactionOutcome::Failed(Some(why)) => format!("Context compaction failed\n{why}"),
            CompactionOutcome::Failed(None) => "Context compaction failed".to_owned(),
            CompactionOutcome::Stopped => "Context compaction stopped".to_owned(),
        }
    }

    pub(crate) fn failed(&self) -> bool {
        !matches!(self, CompactionOutcome::Done(_))
    }
}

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TurnStart<'a> {
    /// Exactly as typed.
    Message(&'a str),
    Woke,
}

/// The folder is an absolute path.
pub type Constructor = Arc<dyn Fn(&Path, Conversation) -> Box<dyn Agent> + Send + Sync>;

/// The conversation a thread's agent takes up.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Conversation {
    New,
    /// What an agent of the thread last kept with [`Turn::keep`].
    Kept(String),
    /// A fork's, until its agent keeps something of its own.
    Forked(Fork),
}

impl Conversation {
    pub(crate) fn kept(kept: Option<String>) -> Self {
        kept.map_or(Self::New, Self::Kept)
    }
}

/// Where a fork's conversation carries on from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fork {
    /// What the source's agent kept, and where its provider's conversation stood as the turn forked at ended, as that
    /// agent marked it with [`Turn::mark`]; no mark where the conversation ends there. `None` where that is not known,
    /// and the fork carries on from `history` instead.
    pub(crate) native: Option<(String, Option<String>)>,
    /// The conversation through that turn, from Lithium's own record, in words for an agent; given ahead of the fork's
    /// first message by an agent that does not carry the conversation on natively. `None` where nothing was forked.
    pub(crate) history: Option<String>,
    /// A side chat's, in words for an agent: what it is, and what the thread it is beside has done since that turn.
    /// Given ahead of its first message however the conversation is carried on.
    pub(crate) note: Option<String>,
}

impl Fork {
    /// What goes ahead of the fork's first message, by an agent that carries the conversation on natively or not.
    pub(crate) fn preface(&self, natively: bool) -> Option<String> {
        let history = self.history.as_deref().filter(|_| !natively);
        let parts: Vec<&str> = history.into_iter().chain(self.note.as_deref()).collect();
        (!parts.is_empty()).then(|| parts.join("\n\n"))
    }
}

/// In words for the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnFailed(pub String);

/// A message the file did not hear of being given would be given again by a daemon that comes back.
pub(crate) fn unsaved(reason: &str) -> TurnFailed {
    TurnFailed(format!(
        "This conversation cannot be saved, so the message was not sent to the agent: {reason}. Messages are answered \
         again once it can be saved."
    ))
}

pub(crate) async fn run_turn(agent: &mut dyn Agent, start: TurnStart<'_>, turn: &mut Turn) -> Result<(), TurnFailed> {
    let starting = move || {
        // Moved in, so that the future may borrow them for as long as they were lent.
        let (agent, turn) = (agent, turn);
        agent.run_turn(start, turn)
    };
    caught(starting).await.unwrap_or_else(|panic| Err(panicked(panic)))
}

/// `None` if the agent panicked.
pub(crate) async fn wake(agent: &mut dyn Agent) -> Option<String> {
    caught(move || agent.wake()).await.ok()
}

pub(crate) async fn rewind(agent: &mut dyn Agent, to: ItemId, kept: usize) -> Result<GoesOn, NotRewound> {
    caught(move || agent.rewind(to, kept)).await.unwrap_or_else(|panic| Err(NotRewound::Failed(panicked(panic).0)))
}

async fn caught<'a, T>(
    start: impl FnOnce() -> Pin<Box<dyn Future<Output = T> + Send + 'a>>,
) -> Result<T, Box<dyn Any + Send>> {
    let mut future = contained(start)?;
    // The future is dropped unpolled after a panic, and only the turn, which fails, sees what it left behind.
    std::future::poll_fn(|context| match contained(|| future.as_mut().poll(context)) {
        Ok(Poll::Ready(output)) => Poll::Ready(Ok(output)),
        Ok(Poll::Pending) => Poll::Pending,
        Err(panic) => Poll::Ready(Err(panic)),
    })
    .await
}

thread_local! {
    static IN_AN_AGENT: Cell<bool> = const { Cell::new(false) };
}

pub(crate) fn contained<T>(run: impl FnOnce() -> T) -> std::thread::Result<T> {
    let outer = IN_AN_AGENT.replace(true);
    let result = std::panic::catch_unwind(AssertUnwindSafe(run));
    IN_AN_AGENT.set(outer);
    result
}

/// Chained after the hook already set, which logs the panic. Only an agent's panic is contained, failing its turn. Any
/// other may have poisoned a lock that every later request needs, or ended a task the daemon cannot do without, and
/// the runtime would carry on regardless, so the process ends at once, as a kill would end it, and its service starts
/// it again.
pub fn end_on_panics_outside_agents() {
    let logging = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        logging(panic);
        if !IN_AN_AGENT.get() {
            // SAFETY: _exit ends the process without touching its memory. It is used rather than abort, whose core
            // dump would hold the conversations the daemon had in hand.
            unsafe { libc::_exit(101) }
        }
    }));
}

fn panicked(panic: Box<dyn Any + Send>) -> TurnFailed {
    let message = match (panic.downcast_ref::<&str>(), panic.downcast_ref::<String>()) {
        (Some(message), _) => message,
        (None, Some(message)) => message.as_str(),
        (None, None) => "it panicked",
    };
    TurnFailed(format!("The agent failed unexpectedly: {message}"))
}

/// The record says which items are still open, so an item ended by the user, as a request is by an answer or an
/// interrupt, is ended once.
pub struct Turn {
    record: TurnRecord,
    store: Store,
    account: Account,
    from_user: mpsc::UnboundedReceiver<FromUser>,
    opening: ItemId,
    chose: Option<Selection>,
    /// Whether [`Self::handing_over`] has let the agent give the message, when the thread took what it chose.
    handed: bool,
    /// What the thread has said on other agents that this one has yet to hear, in words for it.
    handoff: Option<String>,
    attached: Vec<Attached>,
    set_aside: bool,
    /// The route that ran out of usage, if the provider gave no reset time.
    limited: Option<Arc<dyn crate::accounts::Through>>,
    /// The turn's [`ItemKind::Todos`] item, once the agent has said its list, with the list as it last said it.
    todos: Mutex<Option<(ItemId, Vec<Todo>)>>,
}

/// Kept with the provider's program; dropped, it tells that none runs.
pub(crate) struct Background {
    record: TurnRecord,
    agent: String,
}

impl Background {
    /// In place of those told before.
    pub(crate) fn tell(&self, commands: Vec<BackgroundCommand>) {
        self.record.show_commands(&self.agent, commands);
    }
}

impl Drop for Background {
    fn drop(&mut self) {
        self.record.end_commands(&self.agent);
    }
}

/// What the thread's agent used, which its provider may say after the turn, as of a subagent that outlives it.
pub(crate) struct Meter {
    record: TurnRecord,
    provider: &'static str,
}

impl Meter {
    /// Added to what was counted before, so nothing may be counted twice.
    pub(crate) fn count(&self, counts: Vec<Count>) {
        self.record.used(self.provider, counts);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FromUser {
    Interrupt,
    Answer {
        request: ItemId,
        answer: Answer,
    },
    /// One reply each, in their order, each fitting its question.
    Reply {
        questions: ItemId,
        replies: Vec<Reply>,
    },
    /// An agent that can give the message to its program as part of the running turn takes it with [`Turn::steer`]; one
    /// that cannot passes over this, and the message waits for a turn of its own.
    Steer(ItemId),
    /// As [`Self::Steer`], of a message of the daemon's own, for which no work is worth cutting short: an agent takes
    /// it only where its program reads it between tool calls and leaves what runs alone. One whose program would end
    /// what it runs to read it passes over this.
    Notice(ItemId),
    /// The user wants a message read now that the agent's program holds unread, given with [`Turn::steer`] in this
    /// turn. An agent whose program can break off what it runs to take the message in, or move it to the background,
    /// asks that of it, and the turn goes on. Any other ends the turn with [`Turn::restart_with`].
    ReadNow(ItemId),
}

pub(crate) enum TurnOpener {
    Message(WaitingMessage),
    Woke(String),
    /// A turn the daemon stopped in the middle of, which was opened by `task`.
    GoesOn {
        turn: ItemId,
        task: String,
    },
}

impl TurnOpener {
    pub(crate) fn start(&self) -> TurnStart<'_> {
        match self {
            Self::Message(message) => TurnStart::Message(&message.text),
            Self::Woke(_) => TurnStart::Woke,
            Self::GoesOn { task, .. } => TurnStart::Message(task),
        }
    }
}

pub(crate) enum TurnOutcome {
    Completed,
    Failed(TurnFailed),
    /// The daemon stopped in it, which the thread keeps apart from the words that say so.
    Stopped(String),
    Interrupted(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ItemInput {
    /// A command line, whole.
    Command(String),
    Edit(Vec<String>),
    /// As the JSON text its provider gave.
    Tool(String),
}

#[must_use = "an item stays open until it is completed"]
pub struct OpenItem(ItemId);

impl OpenItem {
    pub fn id(&self) -> ItemId {
        self.0
    }
}

impl Turn {
    /// `None` once the thread's file can no longer be written: a turn the file never heard of would leave its message
    /// waiting when the daemon comes back, and could not be told of then.
    pub(crate) fn begin(
        record: TurnRecord,
        store: Store,
        account: Account,
        opening: &TurnOpener,
        handoff: Option<String>,
    ) -> Option<(Self, oneshot::Receiver<()>)> {
        let attached = match opening {
            TurnOpener::Message(message) => attached(&store, &message.attachments),
            TurnOpener::Woke(_) | TurnOpener::GoesOn { .. } => Vec::new(),
        };
        let goes_on = matches!(opening, TurnOpener::GoesOn { .. });
        let (opening, from_user, interrupted, chose) = record.begin(opening)?;
        let todos = if goes_on { record.open_todos() } else { None };
        let turn = Self {
            record,
            store,
            account,
            from_user,
            opening,
            chose,
            handed: false,
            handoff,
            attached,
            set_aside: false,
            limited: None,
            todos: Mutex::new(todos),
        };
        Some((turn, interrupted))
    }

    pub(crate) fn left_running(record: TurnRecord, store: Store, account: Account) -> Option<Self> {
        let opening = record.running_turn()?;
        let from_user = mpsc::unbounded_channel().1;
        Some(Self {
            record,
            store,
            account,
            from_user,
            opening,
            chose: None,
            handed: false,
            handoff: None,
            attached: Vec::new(),
            set_aside: false,
            limited: None,
            todos: Mutex::default(),
        })
    }

    /// The agent may give the message to its program only once this returns: a daemon that stops before the message is
    /// taken up then never gives it again. The error says why the message must not be given. From then on the thread
    /// runs on what the message was sent to run on.
    pub fn handing_over(&mut self) -> Result<(), TurnFailed> {
        self.record.hand_over(self.chose.as_ref())?;
        self.handed = true;
        Ok(())
    }

    /// As the turn ends with `agent` never handed its message, as when its program would not start or the message was
    /// answered here: the thread runs on what the message was sent to run on all the same, where [`Agent::takes`] lets
    /// it, since the message leaves the queue and the client that sent it holds its choice no longer. Not a message
    /// withdrawn, which is not given at all. Before [`Self::finish`], which takes the message up: a daemon that stops
    /// between the two finds a message nothing took up waiting still, with its choice.
    pub(crate) fn choose_unhanded(&mut self, agent: &mut dyn Agent) {
        if let Some(chose) = self.chose.as_ref().filter(|_| !self.handed)
            && !self.record.withdrew(self.opening)
            && agent.takes(chose)
        {
            self.record.select(chose.clone());
        }
    }

    /// What a workflow's run has on record, for a turn the daemon stopped in the middle of.
    pub(crate) fn take_cut_run(&mut self) -> Option<RecordedRun> {
        self.record.take_cut_run()
    }

    /// What another workflow gave with the message that opens the turn.
    pub(crate) fn given_values(&self) -> Option<Values> {
        self.record.given_values(self.opening)
    }

    /// Whole in the thread's file once this returns, or not at all.
    pub(crate) fn record_run(&self, line: RunLine) -> Result<(), RecordFailure> {
        self.record.record_run(line)
    }

    /// Does nothing for a turn already open.
    pub fn taken_up(&self) {
        self.record.take_up();
    }

    /// For a program that began a turn by itself after it was handed the message and before it took it up. Unless the
    /// turn was interrupted or the message taken up, the turn is set aside and this returns true: the thread asks
    /// [`Agent::wake`] for the program's turn, then gives the message to [`Agent::run_turn`] again, when the agent must
    /// not hand it over a second time. The agent's future should then end at once.
    pub(crate) fn woke_first(&mut self) -> bool {
        self.set_aside = self.record.set_aside();
        self.set_aside
    }

    pub(crate) fn is_set_aside(&self) -> bool {
        self.set_aside
    }

    /// An interrupt has already ended the open requests and questions, and no answer or reply comes after it.
    pub async fn from_user(&mut self) -> FromUser {
        match self.from_user.recv().await {
            Some(action) => action,
            None => std::future::pending().await,
        }
    }

    /// What [`Self::from_user`] would have returned from here on, for an agent that does several things at once in the
    /// turn and hears the user beside them.
    pub(crate) fn hears_user(&mut self) -> mpsc::UnboundedReceiver<FromUser> {
        std::mem::replace(&mut self.from_user, mpsc::unbounded_channel().1)
    }

    /// `text` is one line. The request stays open until the answer comes from [`Self::from_user`]; an agent that no
    /// longer needs the answer fails it, and one still open when the turn ends fails with it. A request asked after an
    /// interrupt ends at once, unanswered.
    pub async fn ask(
        &self,
        text: &str,
        call: Option<&OpenItem>,
        input: Option<&str>,
        takes: AcceptedAnswers,
    ) -> OpenItem {
        self.ask_for(None, text, call, input, takes).await
    }

    pub(crate) async fn ask_for(
        &self,
        native: Option<&str>,
        text: &str,
        call: Option<&OpenItem>,
        input: Option<&str>,
        takes: AcceptedAnswers,
    ) -> OpenItem {
        let input = match input {
            Some(input) => {
                Some(self.kept_or_why("text/plain", input.to_owned(), "the input this would run with").await)
            }
            None => None,
        };
        self.record.take_up();
        OpenItem(self.record.ask(native, text.to_owned(), call.map(OpenItem::id), input, takes))
    }

    /// They fail as a request from [`Self::ask`] does. Questions asked after an interrupt end at once, unanswered.
    pub fn ask_questions(&self, questions: Vec<Question>) -> OpenItem {
        self.ask_questions_for(None, questions)
    }

    pub(crate) fn ask_questions_for(&self, native: Option<&str>, questions: Vec<Question>) -> OpenItem {
        self.record.take_up();
        OpenItem(self.record.ask_questions(native, questions))
    }

    /// Returns the message as it stands, edits and all, once the thread's file records that the agent has it; only then
    /// may the agent give it to its program, and never again in this turn. `None`: the user removed it or interrupted
    /// the turn, the daemon took back one of its own, the settings no longer match, or the file cannot be written.
    ///
    /// Until the agent says with [`Self::steered`] that its program took the message in, it waits. A turn that ends
    /// before that leaves it to a turn of its own, so a program that could still take it in then must be let go.
    pub fn steer(&mut self, message: ItemId) -> Option<WaitingMessage> {
        if self.account.launch_state().removed() {
            return None;
        }
        self.record.steer(message)
    }

    /// The message joins the conversation here. Does nothing for one not given with [`Self::steer`] in this turn, or
    /// taken in already.
    pub fn steered(&mut self, message: ItemId) {
        self.record.steered(message);
    }

    /// Ends the turn as interrupted, which [`Self::from_user`] then reports, so that `message` is answered next. For
    /// an agent whose program cannot be made to read at once what [`Self::steer`] gave it.
    pub(crate) fn restart_with(&mut self, message: ItemId) {
        self.record.restart_with(message);
    }

    pub(crate) fn attached(&self, attachments: &[Attachment]) -> Vec<Attached> {
        attached(&self.store, attachments)
    }

    pub(crate) fn has_selection(&self) -> bool {
        self.chose.is_some()
    }

    pub(crate) fn selection(&self) -> Selection {
        self.chose.clone().or_else(|| self.record.selection()).unwrap_or_default()
    }

    /// As the provider reports, which is no choice of the user's.
    pub(crate) fn select(&mut self, selection: Selection) {
        self.record.select(selection);
    }

    /// What the agent gives its program ahead of the message: `preface`, a fork's [`Fork::preface`] until the thread has
    /// a conversation of its own with that program, then what the thread has said on other agents since the program last
    /// answered in it. The thread gives that again, where it still lacks it, with the next message.
    pub fn ahead(&self, preface: Option<&str>) -> Option<String> {
        let parts: Vec<&str> = preface.into_iter().chain(self.handoff.as_deref()).collect();
        (!parts.is_empty()).then(|| parts.join("\n\n"))
    }

    /// Inline history would turn a command into a prompt. A new session cannot compact history it hasn't received.
    pub(crate) fn prompt<'a>(&self, text: &'a str, preface: Option<&str>) -> Result<Cow<'a, str>, TurnFailed> {
        let Some(ahead) = self.ahead(preface) else { return Ok(Cow::Borrowed(text)) };
        if lithium_protocol::is_compact_command(text, self.attachments()) {
            return Err(TurnFailed(
                "Send a message first so this agent receives the conversation before compacting it.".to_owned(),
            ));
        }
        Ok(Cow::Owned(crate::handoff::with_history(&ahead, text)))
    }

    /// In the order attached.
    pub fn attachments(&self) -> &[Attached] {
        &self.attached
    }

    /// Usable during this turn and after it.
    pub(crate) fn subagents(&self) -> Subagents {
        Subagents::of(self.record.clone())
    }

    /// Usable during this turn and after it.
    pub(crate) fn background(&self) -> Background {
        Background { record: self.record.clone(), agent: self.record.agent() }
    }

    /// Usable during this turn and after it. The thread may name its agent by an account of the provider's.
    pub(crate) fn meter(&self, provider: &'static str) -> Meter {
        Meter { record: self.record.clone(), provider }
    }

    pub(crate) fn thread(&self) -> ThreadId {
        self.record.id()
    }

    pub(crate) fn opening(&self) -> ItemId {
        self.opening
    }

    pub fn start_item(&self, kind: ItemKind, text: &str) -> OpenItem {
        self.record.take_up();
        let text = text.to_owned();
        OpenItem(self.record.start(|item| ThreadEvent::ItemStarted { item, kind, text, at: None }))
    }

    /// For an item that is whole as it starts.
    pub fn say(&self, kind: ItemKind, text: &str) {
        let item = self.start_item(kind, text);
        self.complete(item);
    }

    /// The agent's list of its own work, whole, as it now stands. The first the turn is told starts its
    /// [`ItemKind::Todos`] item, and each after that records only what changed.
    pub(crate) fn todos(&self, todos: Vec<Todo>) {
        self.record.take_up();
        let mut held = self.todos.lock().expect("the list is only ever replaced");
        let (item, was) = match held.take() {
            Some(said) => said,
            None => {
                let started =
                    |item| ThreadEvent::ItemStarted { item, kind: ItemKind::Todos, text: String::new(), at: None };
                (self.record.start(started), Vec::new())
            }
        };
        if let Some(changed) = ThreadEvent::todos_changed(item, &was, &todos) {
            self.record.publish(changed);
        }
        *held = Some((item, todos));
    }

    pub fn append(&self, item: &OpenItem, text: &str) {
        self.record.append(item.0, text);
    }

    /// On an error the item is left without it.
    pub async fn attach(&self, item: &OpenItem, media_type: &str, content: Vec<u8>) -> io::Result<()> {
        let attachment = self.kept(media_type, content).await?;
        self.record.publish(ThreadEvent::AttachmentAdded { item: item.0, attachment });
        Ok(())
    }

    /// Whole, in place of anything said of it before. If it cannot be kept, the call says why in its place.
    pub(crate) async fn give_input(&self, item: &OpenItem, given: ItemInput) {
        const WHAT: &str = "the input this call was given";
        let input = match given {
            ItemInput::Command(command) => {
                Input::Command { command: self.kept_or_why("text/plain", command, WHAT).await }
            }
            ItemInput::Edit(paths) => Input::Edit { paths },
            ItemInput::Tool(input) => Input::Tool { input: self.kept_or_why("application/json", input, WHAT).await },
        };
        self.record.publish(ThreadEvent::InputGiven { item: item.0, input });
    }

    /// The reason is short text in the conversation, which cannot fail to be kept.
    async fn kept_or_why(&self, media_type: &str, text: String, what: &str) -> Attachment {
        self.kept(media_type, text.into_bytes()).await.unwrap_or_else(|error| {
            let missing = format!("The daemon could not keep {what}: {error}");
            Attachment::Inline { media_type: "text/plain".to_owned(), text: missing }
        })
    }

    async fn kept(&self, media_type: &str, content: Vec<u8>) -> io::Result<Attachment> {
        let (store, thread, media_type) = (self.store.clone(), self.thread(), media_type.to_owned());
        tokio::task::spawn_blocking(move || store.keep(thread, &media_type, content)).await.map_err(io::Error::other)?
    }

    /// Clients never see it; when the daemon next loads the thread, it hands the last value kept to the agent's
    /// constructor.
    pub fn keep(&mut self, kept: &str) {
        self.record.keep(kept);
    }

    /// Where the provider's conversation stands at the end of this turn, in the terms an agent of the same provider
    /// forks it from, should the turn end there; each mark replaces the last. The daemon keeps it only while it runs.
    pub(crate) fn mark(&mut self, cursor: &str) {
        self.record.mark(self.opening, cursor);
    }

    /// Each setting said replaces the one before, and the others stay. It is what the program says is in force, never
    /// what the agent asked for.
    pub fn settings(&mut self, settings: Settings) {
        self.record.settle(settings);
    }

    /// Only the provider's terminal error, never streamed text or a request it will retry. Either program can
    /// put the limit or its reset in the error's words alone.
    pub(crate) fn provider_failure(&mut self, reason: &str, limited: bool) {
        let Some(route) = self.account.route() else { return };
        let reason = reason.to_ascii_lowercase().replace(['_', '-'], " ");
        let says_limit = [
            "usage limit",
            "hit your limit",
            "rate limit exceeded",
            "rate limit reached",
            "rate limit error",
            "429 too many requests",
            "api error: 429",
        ];
        if !limited && !says_limit.iter().any(|word| reason.contains(word)) {
            return;
        }
        let timed = ["reset", "try again", "retry after", "retry at", "retry in"].iter().any(|word| {
            reason.split_once(word).is_some_and(|(_, after)| {
                after.split(['.', '\n']).next().is_some_and(|time| time.contains(|c: char| c.is_ascii_digit()))
            })
        });
        if !timed {
            self.limited = Some(route);
        }
    }

    /// For an agent that asks its program for the limits after the turn, whose answer may come once the turn has ended.
    pub(crate) fn account(&self) -> &Account {
        &self.account
    }

    /// As the thread shows it, which is what an agent last said of it, kept through restarts.
    pub(crate) fn goal(&self) -> Option<Goal> {
        self.record.goal()
    }

    /// In place of the goal said before. It is what the program says it holds, or for a program that holds none while
    /// the goal is paused, the goal the agent holds for it.
    pub(crate) fn set_goal(&mut self, goal: Option<Goal>) {
        self.record.set_goal(goal);
    }

    /// Kept only while the daemon runs.
    pub(crate) fn context(&mut self, context: ContextUsage) {
        self.record.show_context(context);
    }

    /// `None` once the program has answered. Kept only while the turn runs. Does not take up the message the turn
    /// answers.
    pub(crate) fn starting(&mut self, starting: Option<&str>) {
        self.record.show_starting(starting);
    }

    pub fn complete(&self, OpenItem(item): OpenItem) {
        self.record.end(item, ThreadEvent::ItemCompleted { item, at: None });
    }

    pub(crate) fn fail(&self, OpenItem(item): OpenItem) {
        self.record.end(item, ThreadEvent::ItemFailed { item, at: None });
    }

    /// Items left open fail with a turn that failed or was interrupted, since they never finished.
    pub(crate) fn finish(self, ending: TurnOutcome) {
        self.record.take_up();
        let why = match ending {
            TurnOutcome::Completed => {
                self.record.release_unattended();
                None
            }
            TurnOutcome::Failed(TurnFailed(reason)) => Some((ItemKind::Failure, reason)),
            TurnOutcome::Stopped(reason) => {
                self.record.stopped_in(self.opening);
                Some((ItemKind::Failure, reason))
            }
            TurnOutcome::Interrupted(reason) => Some((ItemKind::Interruption, reason)),
        };
        self.record.end_open(|item, kind| match why {
            None if !kind.asks_the_user() => ThreadEvent::ItemCompleted { item, at: None },
            _ => ThreadEvent::ItemFailed { item, at: None },
        });
        if let Some((kind, why)) = why {
            let item = self.record.start(|item| ThreadEvent::ItemStarted { item, kind, text: why, at: None });
            self.record.publish(ThreadEvent::ItemCompleted { item, at: None });
            if kind == ItemKind::Failure
                && let Some(route) = self.limited
            {
                route.limited(self.record.limit_stop(item));
            }
        }
        self.record.end_turn();
    }
}

fn attached(store: &Store, attachments: &[Attachment]) -> Vec<Attached> {
    attachments.iter().filter_map(|attachment| Attached::of(store, attachment)).collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::store::Origin;
    use crate::store::tests::TestDirectory;
    use crate::thread::{Changes, SentMessage, Thread};
    use lithium_protocol::SendId;
    use tokio::time::{Duration, Instant};

    pub(crate) async fn answered_within(
        agent: Box<dyn Agent>,
        within: Duration,
    ) -> Option<(Vec<(ItemKind, String)>, Duration)> {
        conversed(agent, &[&["First"]], within).await
    }

    pub(crate) async fn conversed(
        agent: Box<dyn Agent>,
        batches: &[&[&str]],
        within: Duration,
    ) -> Option<(Vec<(ItemKind, String)>, Duration)> {
        let TestThread { _directory, thread, mut events, .. } = started(agent);
        let sent = Instant::now();
        for batch in batches {
            for message in *batch {
                thread.send(SentMessage::typed((*message).to_owned())).unwrap();
            }
            for _ in *batch {
                tokio::time::timeout(within, ended(&mut events)).await.ok()?;
            }
        }
        Some((items(&thread), sent.elapsed()))
    }

    /// The store lasts as long as its directory.
    pub(crate) struct TestThread {
        pub(crate) _directory: TestDirectory,
        pub(crate) thread: Thread,
        pub(crate) events: Changes,
    }

    pub(crate) fn started(agent: Box<dyn Agent>) -> TestThread {
        let directory = TestDirectory::new();
        let store = Store::open(&directory.0).unwrap();
        let account = Account::new(agent.hears_limits());
        let stored = store.create("test", "/", &Origin::default(), SendId::new().unwrap()).unwrap();
        let thread = Thread::start(stored, store, agent, crate::thread::ListSender::new(1), account);
        let (_, events) = thread.subscribe().unwrap();
        TestThread { _directory: directory, thread, events }
    }

    pub(crate) async fn ended(events: &mut Changes) {
        while !matches!(events.recv().await.unwrap(), ThreadEvent::TurnCompleted { .. }) {}
    }

    pub(crate) fn items(thread: &Thread) -> Vec<(ItemKind, String)> {
        thread.subscribe().unwrap().0.items.into_iter().map(|item| (item.kind, item.text.clone())).collect()
    }
}
