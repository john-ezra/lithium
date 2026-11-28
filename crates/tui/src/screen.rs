//! The screen: a thread, or a view that takes its place, as the list of the daemon's threads does, which ctrl+t
//! shows, what has changed in the thread's folder, which ctrl+o shows, the thread's terminal, which ctrl+] shows, and
//! the chooser of what the thread runs on, which ctrl+p shows.
//!
//! A thread shows as a bar, a row under it of what its agent runs on and its limits, its conversation, and a message
//! box. The screen decides which shows, and keeps what the connection follows: a thread opened once stays followed, so
//! going back to it shows it at once, as it stands, and each new connection the link brings after one drops is asked
//! again for every thread followed.

use crate::catch_up::same;
use crate::changes::{Asked, Changes};
use crate::chooser::{self, Chooser, Chose};
use crate::conversation::{Conversation, Key};
use crate::fit::{
    columns, cut_end, cut_start, fitted, folder_as_shown, one_line, shown_reason, wrapped, wrapped_within,
};
use crate::limits::{self, Form, Said};
use crate::link::{Disconnected, Reconnected};
use crate::list::{Chosen, List, branch_shown, state_word};
use crate::page;
use crate::terminal::{TerminalPage, Typed};
use crate::worktree::Choice;
use nullcode_protocol::{
    ClientMessage, DaemonMessage, NewWorktree, Reply, Selection, SendId, Thread, ThreadEvent, ThreadId,
};
use opentui::input::{KeyEvent, KeyEventKind};
use opentui::native::WrapMode;
use opentui::prelude::*;
use opentui::style::Span;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io;
use std::rc::Rc;
use std::time::Duration;

/// What the screen shows first.
pub enum Start {
    /// A thread the daemon has, which the connection follows.
    Thread(Box<Thread>),
    /// A thread to start on `agent`, or on the daemon's first agent, in `folder` once its first message is sent.
    New { agent: Option<String>, folder: String },
}

/// Fills `app` with the screen, showing `start`, and folders in `home`, the home directory, from a `~`, naming in its
/// bars the `machine` the daemon runs on, if it is another than this one, telling how old what it shows is by `now`, which says the time in seconds since the Unix epoch. The screen then follows the
/// [`DaemonMessage`]s, the [`Disconnected`], and the [`Reconnected`] the app receives, and hands to `send` each message
/// the user submits, each interrupt, each answer to a request, and each thread the user opens, starts, or deletes. It
/// follows the threads that come to it by [`DaemonMessage::Opened`], and the list that comes by
/// [`DaemonMessage::List`], and asks for neither but on a new connection, which it asks for both again. While the link
/// is down it sends nothing and keeps nothing to send later: what is typed stays in the box.
pub fn build(
    app: &App,
    start: Start,
    home: Option<String>,
    machine: Option<String>,
    now: impl Fn() -> u64 + 'static,
    send: impl FnMut(ClientMessage) -> bool + 'static,
) {
    let theme = app.theme();
    // Each is cut to fit, so that the bar is a row.
    let title = Text::new(app, "").fg(theme.highlight_fg).bold().wrap(WrapMode::None);
    let status = Text::new(app, "").fg(theme.highlight_fg).wrap(WrapMode::None);
    let bar = View::new(app)
        .row()
        .justify(Justify::SpaceBetween)
        .padding_x(1)
        .bg(theme.highlight_bg)
        .child(&title)
        .child(&status);
    // Quieter than the bar above it, but for a window near its limit. The model and the mode grow, so that the limits
    // stay at the row's end when nothing is before them.
    let settings = Text::new(app, "").fg(theme.muted).wrap(WrapMode::None).grow(1.0);
    let limits = Text::new(app, "").wrap(WrapMode::None);
    let session =
        View::new(app).row().justify(Justify::SpaceBetween).padding_x(1).child(&settings).child(&limits).visible(false);
    // Broken into the rows given it before it is shown.
    let refusal = Text::new(app, "").fg(theme.error).padding_x(1).wrap(WrapMode::None).visible(false);
    let message = Textarea::new(app)
        .bind("enter", EditorAction::Submit)
        .bind("shift+enter", EditorAction::Newline)
        .bind("alt+enter", EditorAction::Newline);
    let message_box = View::new(app)
        .border(BorderStyle::Rounded)
        .border_color(theme.border)
        .bottom_title_alignment(Alignment::Right)
        .padding_x(1)
        .child(&message);
    let others = Text::new(app, "").fg(theme.warning).padding_x(2).wrap(WrapMode::None).visible(false);
    let choice = Choice::new(app, &message);
    let body = View::new(app).column();
    let page = View::new(app)
        .column()
        .grow(1.0)
        .child(&bar)
        .child(&session)
        .child(&refusal)
        .child(&body)
        .child(&others)
        .child(&choice.view)
        .child(&message_box);
    let list = List::new(app, home.clone(), machine.clone());
    let changes = Changes::new(app);
    let terminal = TerminalPage::new(app);
    let chooser = Chooser::new(app);
    app.root().add(&page).add(&list.view).add(&changes.view).add(&terminal.view).add(&chooser.view);
    let mut following = HashSet::new();
    let shown = match start {
        Start::Thread(thread) => {
            following.insert(thread.id);
            Shown::Thread(Conversation::new(app, *thread, true))
        }
        Start::New { agent, folder } => Shown::New(New::typing(agent, folder)),
    };
    if let Shown::Thread(conversation) = &shown {
        body.add(&conversation.borrow().view);
    }
    let screen = Rc::new(RefCell::new(Screen {
        shown,
        over: None,
        followed: HashMap::new(),
        following,
        submitted: HashMap::new(),
        opening: VecDeque::new(),
        wanted: None,
        drafts: HashMap::new(),
        chosen: HashMap::new(),
        notes: Vec::new(),
        kept: Vec::new(),
        first_agent: None,
        choosing: Vec::new(),
        list,
        changes,
        terminal,
        chooser,
        home,
        machine,
        disconnected: None,
        theme,
        bar,
        title,
        status,
        session,
        settings,
        limits,
        session_said: RefCell::default(),
        session_room: Cell::new(false),
        now: Box::new(now),
        message_box,
        message: message.clone(),
        others,
        choice,
        body,
        page,
        refusal,
        send: Box::new(send),
    }));
    screen.borrow_mut().reveal(app);
    // What the session row says of the limits ages as time passes.
    app.set_interval(AGES_EVERY, {
        let screen = Rc::downgrade(&screen);
        move |cx| {
            if let Some(screen) = screen.upgrade() {
                screen.borrow().age(cx.app());
            }
        }
    });

    app.on_message({
        let screen = screen.clone();
        move |cx, message: &DaemonMessage| {
            let mut screen = screen.borrow_mut();
            let app = cx.app();
            // A message waiting is the one change of a thread's copy, besides a copy replacing it, that settles what
            // was handed to the daemon.
            if let DaemonMessage::Event { thread, event: ThreadEvent::MessageWaiting { send_id: Some(taken), .. } } =
                message
            {
                screen.settle(app, *thread, |send_id| send_id == *taken);
            }
            match message {
                DaemonMessage::Snapshot { thread } => screen.install(app, thread.clone()),
                DaemonMessage::Event { thread, event } if let Some(conversation) = screen.conversation_of(*thread) => {
                    conversation.borrow_mut().apply(app, event);
                    // Words sent as a reply leave the box only once the thread has taken them, so a reply refused
                    // loses nothing typed.
                    if let ThreadEvent::Replied { reply: Reply::Wrote(words), .. } = event
                        && screen.message.text() == *words
                    {
                        screen.empty_box();
                    }
                    screen.refresh(app);
                }
                DaemonMessage::Event { thread, event } => {
                    if let Some(followed) = screen.followed.get_mut(thread) {
                        followed.apply(event);
                    }
                }
                DaemonMessage::Opened { thread } => screen.opened(app, thread.clone()),
                DaemonMessage::Refused { reason } => {
                    if let Some(asked) = screen.opening.pop_front() {
                        screen.refused(app, asked, reason);
                    }
                }
                DaemonMessage::List { agents, choosing, threads } => {
                    screen.first_agent = agents.first().cloned();
                    screen.choosing.clone_from(choosing);
                    screen.list.replace(app, threads.clone());
                    screen.list_changed(app);
                }
                DaemonMessage::Listed { thread } => {
                    screen.list.update(thread.clone());
                    screen.list_changed(app);
                }
                DaemonMessage::Diff { request, diff, .. } => screen.answered(app, *request, Ok(diff)),
                DaemonMessage::NoDiff { request, reason, .. } => screen.answered(app, *request, Err(reason)),
                DaemonMessage::Unlisted { thread } => {
                    screen.list.remove(*thread);
                    screen.list_changed(app);
                }
                DaemonMessage::Deleted { thread, not_removed } => {
                    match screen.opening.pop_front() {
                        Some(Opening::Delete(asked)) if asked == *thread => {
                            screen.list.deleted(app, asked, not_removed.as_deref());
                        }
                        Some(Opening::Delete(asked)) => screen.list.not_deleted(asked),
                        _ => {}
                    }
                    screen.list_changed(app);
                }
                DaemonMessage::Worktree { thread, removable } => {
                    screen.list.offered(*thread, removable.clone());
                    screen.list_changed(app);
                }
                DaemonMessage::Gone { thread } => screen.gone(app, *thread),
                DaemonMessage::NotKept { thread, send_id, reason } => screen.not_kept(app, *thread, *send_id, reason),
                DaemonMessage::Terminal { thread, following, event } if screen.terminal.thread() == Some(*thread) => {
                    screen.terminal.take(app, *following, event);
                    screen.draw_over(app);
                }
                DaemonMessage::Terminal { .. } => {}
                DaemonMessage::Models { agent, models } => {
                    if screen.over == Some(Over::Chooser) && screen.shown_agent().as_ref() == Some(agent) {
                        screen.chooser.listed(app, models.clone());
                    }
                }
            }
        }
    });
    app.on_message({
        let screen = screen.clone();
        move |_, typed: &Typed| {
            let mut screen = screen.borrow_mut();
            // What is typed while the link is down, or once the terminal no longer shows or runs, goes nowhere.
            if screen.reachable() && screen.terminal.takes(typed) {
                (screen.send)(typed.into());
            }
        }
    });
    app.on_message({
        let screen = screen.clone();
        move |cx, disconnected: &Disconnected| screen.borrow_mut().disconnect(cx.app(), disconnected.clone())
    });
    app.on_message({
        let screen = screen.clone();
        move |cx, Reconnected: &Reconnected| screen.borrow_mut().reconnect(cx.app())
    });
    app.on_resize({
        let screen = screen.clone();
        move |cx, _, _| screen.borrow_mut().redraw(cx.app())
    });
    // Reached by every paste, after the widget with focus, if one has it; while the terminal opens, none has.
    app.on_paste({
        let screen = screen.clone();
        move |_, text| {
            let mut screen = screen.borrow_mut();
            if matches!(screen.over, Some(Over::Terminal)) {
                screen.terminal.paste(text);
            }
        }
    });
    app.on_key_capture({
        let screen = screen.clone();
        move |cx, key| {
            if screen.borrow_mut().key(cx.app(), key) {
                cx.stop_propagation();
            }
        }
    });
    message.on_change({
        let screen = screen.clone();
        move |cx, _| screen.borrow_mut().typed(cx.app())
    });
    message.on_submit({
        move |cx, text| {
            let mut screen = screen.borrow_mut();
            let screen = &mut *screen;
            // A message that cannot reach the daemon stays in the box rather than vanish.
            if text.trim().is_empty() || !screen.reachable() || screen.starting() {
                return;
            }
            let worktree = screen.choice.wanted();
            // What is sent and not taken, the connection having ended, is sent again on the next, as is what the
            // daemon has yet to show it took.
            let sent = match &mut screen.shown {
                Shown::New(New { agent, folder, stage, .. }) => Starting::new(worktree, text).map(|starting| {
                    if (screen.send)(starting.message(agent, folder)) {
                        screen.opening.push_back(Opening::Start);
                    }
                    *stage = Stage::Starting(starting);
                }),
                Shown::Thread(conversation) => {
                    let thread = conversation.borrow().thread().id;
                    screen.submit(thread)
                }
            };
            match sent {
                Ok(()) => {
                    screen.empty_box();
                    screen.notes.clear();
                }
                Err(error) => screen.note(format!("Not sent, as the system gave nothing to name it by: {error}.")),
            }
            screen.refresh(cx.app());
        }
    });
    message.focus();
}

/// The thread the screen shows.
enum Shown {
    /// A thread the daemon has, and its conversation.
    Thread(Rc<RefCell<Conversation>>),
    /// A thread yet to start.
    New(New),
}

/// A view that takes the place of the thread's page while it shows, which then has every key the app does not act on
/// itself, and which gives the page back as the thread was, with what was typed for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Over {
    /// The daemon's threads.
    List,
    /// What has changed in the folder of the thread shown.
    Changes,
    /// The terminal of the thread shown, which has ctrl+c too while its shell runs.
    Terminal,
    /// What the thread shown is to run on.
    Chooser,
}

impl Over {
    /// Whether it is about the thread shown, and so goes when the thread does.
    fn is_about_the_thread(self) -> bool {
        match self {
            Self::List => false,
            Self::Changes | Self::Terminal | Self::Chooser => true,
        }
    }
}

/// A thread yet to start, which its first message starts on `agent`, or on the daemon's first agent, in `folder`.
struct New {
    agent: Option<String>,
    folder: String,
    stage: Stage,
    /// What the user chose for it to run on, which goes with it, and which its first message carries.
    choice: Option<Box<Selection>>,
}

impl New {
    /// The thread yet to start on `agent` in `folder`, its first message being typed, with nothing chosen for it.
    fn typing(agent: Option<String>, folder: String) -> Self {
        Self { agent, folder, stage: Stage::Typing, choice: None }
    }
}

/// How far a new thread has come.
enum Stage {
    /// Its first message is being typed.
    Typing,
    /// The daemon is starting it, or is to be asked again once the link is back. The thread shows until the daemon
    /// answers.
    Starting(Starting),
}

/// A new thread's start, as it was sent, and its first message, which the thread is sent once started.
struct Starting {
    start: SendId,
    worktree: Option<NewWorktree>,
    first: String,
    first_id: SendId,
    /// Whether a connection that ended may have written the start whole, so that the daemon may have carried it out.
    reached: bool,
}

impl Starting {
    /// The start of a new thread, `worktree` as asked, whose first message is `first`, each named anew, or why the
    /// system gave nothing to name them by.
    fn new(worktree: Option<NewWorktree>, first: &str) -> io::Result<Self> {
        let (start, first_id) = (SendId::new()?, SendId::new()?);
        Ok(Self { start, worktree, first: first.to_owned(), first_id, reached: false })
    }

    /// The start, for the new thread on `agent` in `folder`, as it is sent each time.
    fn message(&self, agent: &Option<String>, folder: &str) -> ClientMessage {
        let (agent, folder, worktree) = (agent.clone(), folder.to_owned(), self.worktree.clone());
        ClientMessage::Start { agent, folder, worktree, send_id: self.start }
    }
}

/// What the user chose in the chooser for a thread to run on, and whether a message has carried it since.
struct Picked {
    selection: Selection,
    sent: bool,
}

/// A message handed to the link for a thread, named as it was sent, which the daemon has yet to show it took. Any
/// sending of it may still reach the daemon, so it keeps its name until then, wherever its text is.
struct Submitted {
    send_id: SendId,
    /// Read from a box, which gives back exactly what it gave, so that put back in one it is still this text.
    text: String,
    /// What it was sent to run on, as the choice in force then.
    selection: Option<Selection>,
    way: Way,
    /// Whether a connection that ended may have written it whole, so that the daemon may have taken it.
    reached: bool,
}

impl Submitted {
    /// The message named `send_id`, to run on `selection`, as just handed to the link, `handed` if the connection now
    /// up took it.
    fn sent(send_id: SendId, text: String, selection: Option<Selection>, handed: bool) -> Self {
        Self { send_id, text, selection, way: Way::handed(handed), reached: false }
    }

    /// The message, for the thread `thread`, as it is sent each time.
    fn message(&self, thread: ThreadId) -> ClientMessage {
        let (text, send_id, selection) = (self.text.clone(), self.send_id, self.selection.clone());
        ClientMessage::Send { thread, text, send_id, selection }
    }
}

/// Where a message the daemon has yet to show it took stands.
#[derive(Clone, PartialEq, Eq)]
enum Way {
    /// Handed to the connection now up, to write.
    Handed,
    /// To be sent again, by the same name, to the next connection that catches up with the thread without it.
    Unsent,
    /// Back in its thread's box, for the reason the page gives, and sent again, by the same name, only when the user
    /// sends it as it came back. It is that message for as long as the box holds it as it came back, at the top,
    /// among those back in the box in the order they were first sent.
    Back(Why),
    /// Back in the box once, and since changed, or sent with something else, as what the user typed, which is
    /// theirs: should the daemon show it took it after all, the page says so.
    Changed,
}

impl Way {
    /// Handed to the connection now up, if it took it, or else to be sent again.
    fn handed(taken: bool) -> Self {
        if taken { Self::Handed } else { Self::Unsent }
    }
}

/// Why a message is back in its box, which the page says once of all that the box holds as they came back for it.
#[derive(Clone, PartialEq, Eq)]
enum Why {
    /// The daemon could not keep it, for the reason given, as the page shows it.
    NotKept(String),
    /// The link knows it never sent it, and will not come back to send it again.
    NotSent,
    /// A connection that dropped may have written it before the daemon showed it took it, and the link will not come
    /// back to show whether it did, or to send it again.
    NeverKnown,
    /// A connection that dropped may have written it before the daemon showed it took it, to a thread caught up that
    /// does not hold it and that carries no name of its start to be known by for certain, as one kept before starts
    /// were named: nothing is sent to such a thread again by itself.
    MayArrive,
}

impl Why {
    /// What the page says of the `count` messages back in the box for this reason.
    fn said(&self, count: usize) -> String {
        let one = count == 1;
        match self {
            Self::NotKept(reason) if one => {
                format!("Not taken, as the daemon could not keep it: {reason}. It is in the box.")
            }
            Self::NotKept(reason) => {
                format!("Not taken, as the daemon could not keep them: {reason}. They are in the box.")
            }
            Self::NotSent if one => NOT_SENT.to_owned(),
            Self::NotSent => "Not sent, as the link to the daemon dropped: they are in the box.".to_owned(),
            Self::NeverKnown => format!(
                "The link to the daemon dropped before the daemon showed it took what is back in the box, and nullcode \
                 will not reconnect to see whether it did. {}",
                if one {
                    "It may have arrived, so look before sending it again."
                } else {
                    "They may have arrived, so look before sending them again."
                }
            ),
            Self::MayArrive if one => "The link to the daemon dropped before the daemon showed it took what is back \
                                       in the box, and the thread does not hold it. It may still arrive, so look \
                                       before sending it again."
                .to_owned(),
            Self::MayArrive => "The link to the daemon dropped before the daemon showed it took what is back in the \
                                box, and the thread does not hold them. They may still arrive, so look before sending \
                                them again."
                .to_owned(),
        }
    }
}

/// What was typed for a page that no longer holds it and was not sent, which the screen keeps until the user puts it
/// in a box, and `whose` page it was, in words for the user.
struct Kept {
    text: String,
    whose: String,
}

/// What was typed in the message box of a thread followed and not shown, and not sent, and what its page says of it.
#[derive(Default)]
struct Draft {
    text: String,
    notes: Vec<String>,
}

/// What the screen has asked the daemon to open, which it answers in the order asked.
enum Opening {
    /// A thread it has, chosen in the list.
    Thread(ThreadId),
    /// The new thread shown, which the daemon is starting.
    Start,
    /// A thread followed before the link dropped, opened again on the new connection to catch up with it.
    Again(ThreadId),
    /// A thread the user deleted, which the daemon answers by [`DaemonMessage::Deleted`].
    Delete(ThreadId),
}

/// Why the daemon will not answer what it was asked on a connection that ended.
const DROPPED: &str = "the link to the daemon dropped before it answered";

/// What the page says of a message back in its box that the link knows it never sent, once the link will not come
/// back to send it again.
const NOT_SENT: &str = "Not sent, as the link to the daemon dropped: it is in the box.";

/// Why the daemon no longer has a thread it deleted, as the page and what is kept of the thread say.
const DELETED: &str = "this conversation was deleted";

/// What the list says of a deletion the link never wrote to the daemon.
const DELETE_NOT_SENT: &str = "Not deleted, as the link to the daemon dropped before it was sent.";

/// What the list says of a deletion written to a connection that dropped before the daemon answered it, which the
/// daemon may have carried out. The list the next connection brings shows whether it did.
const DELETE_DROPPED: &str = "The link to the daemon dropped before it answered the deletion, which it may have carried \
                              out: once the link is back, the list shows whether the thread is still there.";

/// What the list says of a deletion the daemon never answered, once the link will not come back to show whether it
/// was carried out.
const DELETE_NEVER_KNOWN: &str = "The link to the daemon dropped before it answered the deletion, and nullcode will not \
                                  reconnect to see whether it was carried out.";

/// What the page says of a message that was back in its box, as it was, when the daemon showed it holds it after all,
/// from a sending before the one that came back: the box gives it up.
pub(crate) const DELIVERED_AFTER_ALL: &str =
    "Delivered after all, from an earlier sending, so it is no longer in the box.";

/// What the page says of a message that was back in its box, and has been changed or sent as something else since,
/// when the daemon showed it holds it after all: what the box holds is the user's.
pub(crate) const DELIVERED_AS_FIRST_SENT: &str = "A message back in the box was delivered after all, as first sent, \
                                                   from an earlier sending. What you typed is yours.";

/// What the page of a new thread says, once the link will not come back, of a start a connection that dropped wrote
/// whole before the daemon answered it, which the daemon may have carried out: it makes a thread as it starts it,
/// before its first message is sent, and the list of the next interface to reach it would show that thread.
const START_NEVER_KNOWN: &str = "The link to the daemon dropped after the start was sent and before the daemon \
                                 answered it, and nullcode will not reconnect to see whether the daemon made the \
                                 thread. If it did, the list shows it, with nothing in it, the next time nullcode is \
                                 started. Its first message is in the box.";

/// The thread shown, the others followed, the list, and the widgets that show them.
struct Screen {
    shown: Shown,
    /// What shows in the page's place, if anything does.
    over: Option<Over>,
    /// Every other thread the screen follows, as the daemon last told it.
    followed: HashMap<ThreadId, Thread>,
    /// The threads the connection follows, the shown thread or those in `followed`, which the daemon has opened on it.
    /// Nothing about a thread is sent until the connection follows it, as a daemon that came back on other state may
    /// have another conversation under the same number.
    following: HashSet<ThreadId>,
    /// The messages handed to the link for each thread that the daemon has yet to show it took, in the order sent,
    /// each settled by the thread's holding its name. It is the one place that knows of them until then.
    submitted: HashMap<ThreadId, Vec<Submitted>>,
    /// What the daemon has yet to answer, in the order asked.
    opening: VecDeque<Opening>,
    /// The thread chosen in the list that the user waits there to see, until it shows or the user leaves the list.
    wanted: Option<ThreadId>,
    /// What was typed in the message box of each thread followed and not shown, and not sent.
    drafts: HashMap<ThreadId, Draft>,
    /// What the user chose in the chooser for each thread to run on, which each message sent from the thread's page
    /// carries until the daemon takes one that carried it. A message sent with none runs on what the thread holds.
    chosen: HashMap<ThreadId, Selection>,
    /// What the page shown says, under the bar, of what is in its box, besides why each message back in it is: what
    /// was put in it, or why nothing was sent. They stay until a message is sent from it.
    notes: Vec<String>,
    /// What was typed for pages that no longer hold it, oldest first, which no page can drop: a thread's the daemon
    /// no longer has, or a new thread's left before it started. Every page says so until ctrl+r puts it in its box.
    kept: Vec<Kept>,
    /// The agent a thread whose start names none starts on, once the daemon has said.
    first_agent: Option<String>,
    /// The agents that take the user's choice of what they run on, as the daemon has said.
    choosing: Vec<String>,
    list: List,
    changes: Changes,
    terminal: TerminalPage,
    chooser: Chooser,
    /// The home directory, which folders show from as `~`.
    home: Option<String>,
    /// The other machine the daemon runs on, by the name this one knows it by, if it runs on one.
    machine: Option<String>,
    /// Why the link to the daemon is down, while it is.
    disconnected: Option<Disconnected>,
    theme: Theme,
    /// Along the top, where the thread stands.
    bar: View,
    title: Text,
    status: Text,
    /// Under the bar, the session row: what the thread's agent runs on, and the user's limits on the account it runs
    /// under, as the daemon last heard of them.
    session: View,
    settings: Text,
    limits: Text,
    /// What the session row was last given to say.
    session_said: RefCell<SessionSaid>,
    /// Whether the page, as last laid out, has room for the session row, whether it says anything or not.
    session_room: Cell<bool>,
    /// The time, in seconds since the Unix epoch.
    now: Box<dyn Fn() -> u64>,
    /// Whose lower border names the keys that work now, but for those that answer a request.
    message_box: View,
    message: Textarea,
    /// Above the message box, while other threads ask the user's permission: how many, and the key to see them.
    others: Text,
    /// Above the message box of a new thread, whether it is to start in a new worktree.
    choice: Choice,
    /// Where the conversation of a thread the daemon has shows.
    body: View,
    /// Everything that shows the thread, which the list takes the place of.
    page: View,
    /// Under the bar, what the page says of the daemon: why the link to it is down, or that it does not yet follow
    /// the thread shown; and the page's notes of what is in its box.
    refusal: Text,
    send: Box<dyn FnMut(ClientMessage) -> bool>,
}

/// The most lines of the message box's text that show at once.
const MESSAGE_LINES: u16 = 8;

/// What the message box says to type while it is empty.
const PLACEHOLDER: &str = "Message the agent";

/// The least of a folder the bar shows, cut from its start, rather than none of it.
const FOLDER_LEAST: usize = 12;

/// The least of the title the bar shows, cut, rather than none of it, and beside a folder, rather than no folder.
const TITLE_LEAST: usize = 2;

/// The thread's `title`, `folder`, `branch`, and `agent`, for a bar with `room` columns for them, as many as fit in
/// that order of importance: the agent gives way first; then the folder is cut at its start, so that its end stays,
/// down to the least of it, before the branch gives way, whole; then the folder is cut again; and on a bar too narrow
/// for the least of it, with the separator and some of the title beside it, the title is all there is, if there is
/// room for the least of it.
fn bar(app: &App, title: &str, folder: &str, branch: &str, agent: &str, room: usize) -> String {
    let whole = [title, folder, branch, agent].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>();
    let whole = whole.join(" · ");
    if columns(app, &whole) <= room {
        return whole;
    }
    let beside_branch = room.checked_sub(3 + columns(app, branch)).filter(|_| !branch.is_empty());
    if let Some(shown) = beside_branch.and_then(|room| with_folder(app, title, folder, room)) {
        return format!("{shown} · {branch}");
    }
    if let Some(shown) = with_folder(app, title, folder, room) {
        return shown;
    }
    let whole = columns(app, title) <= room;
    if whole || room >= TITLE_LEAST { cut_end(app, title, room) } else { String::new() }
}

/// `title` and `folder` in `room` columns: whole if they fit, and else the folder takes up to half, whole if it fits
/// there and else cut at its start, and the title the rest, cut at its end; or nothing if that leaves too little of
/// the folder to tell it by, or no room beside it for the separator and the least of the title.
fn with_folder(app: &App, title: &str, folder: &str, room: usize) -> Option<String> {
    let whole = format!("{title} · {folder}");
    if columns(app, &whole) <= room {
        return Some(whole);
    }
    let length = columns(app, folder);
    let kept = length.min(room / 2);
    if kept < length.min(FOLDER_LEAST) || room < kept + 3 + TITLE_LEAST {
        return None;
    }
    let folder = cut_start(app, folder, kept);
    Some(format!("{} · {folder}", cut_end(app, title, room.saturating_sub(3 + columns(app, &folder)))))
}

/// The columns between what the session row says on its left and its right.
const SESSION_GAP: usize = 2;

/// What the session row says: the model and the mode on its left, and the limits on its right.
type SessionSaid = (String, Vec<Span<'static>>);

/// How often the session row says again how long ago the limits were heard, and how long until they reset.
const AGES_EVERY: Duration = Duration::from_secs(30);

/// The columns a model's name or a mode is cut to, so that the beginning of a long one, as a cloud provider's model
/// identifier is, shows where the row has room for it.
const SETTING_MOST: usize = 24;

/// What the session row says, in `room` columns: on its left the `model` and the `mode`, and on its right the limits,
/// as much as fits of what `said` says of them, in one order at every width, so that a narrower row never shows what a
/// wider one did not: first the limits `said` has give way before the model, down to the first of those it keeps;
/// then the model; then the mode; and then the rest of those kept, one by one.
fn session<'a>(app: &App, model: &str, mode: &str, said: &'a Said, room: usize) -> (String, Option<&'a Form>) {
    let both = [model, mode].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ");
    let lefts = [both.as_str(), mode, ""];
    let (kept, rest) = said.kept.split_first().map_or((None, &[][..]), |(kept, rest)| (Some(kept), rest));
    let candidates = said.fuller.iter().map(|form| (lefts[0], Some(form)));
    let candidates = candidates.chain(lefts.iter().map(|left| (*left, kept)));
    let mut candidates = candidates.chain(rest.iter().map(|form| ("", Some(form))));
    let fits = |(left, form): &(&str, Option<&Form>)| {
        let right = form.map_or(0, |form| form.columns(app));
        let gap = if left.is_empty() || right == 0 { 0 } else { SESSION_GAP };
        columns(app, left) + gap + right <= room
    };
    let (left, form) = candidates.find(fits).unwrap_or(("", None));
    (left.to_owned(), form)
}

/// Whether the session row would say anything in saying `said`.
fn says_anything((left, right): &SessionSaid) -> bool {
    !left.is_empty() || !right.is_empty()
}

/// The word for the link to the daemon while it is down, which the bar and the list show in place of where the thread
/// or the list stands.
fn down_word(disconnected: &Disconnected) -> &'static str {
    if disconnected.retrying { "reconnecting" } else { "disconnected" }
}

/// What the page says, under its bar, of the link to the daemon while it is down.
fn down_said(app: &App, Disconnected { reason, retrying, .. }: &Disconnected) -> String {
    let reason = shown_reason(app, reason);
    match retrying {
        true => format!(
            "No link to the daemon: {reason}. Reconnecting; until then nothing is sent, and what you type stays in the box."
        ),
        false => format!(
            "No link to the daemon, and nullcode will not reconnect: {reason}. Nothing is sent, and what you type \
             stays in the box."
        ),
    }
}

impl Screen {
    /// Acts on `key` before the message box sees it, and says whether it did: in the view that shows in the page's
    /// place, if one does, and else ctrl+t, which shows the list there, ctrl+o, which shows what changed in the
    /// thread's folder there, ctrl+], which shows the thread's terminal there, a new thread's worktree choice, and the
    /// conversation's keys.
    fn key(&mut self, app: &App, key: &KeyEvent) -> bool {
        if key.kind == KeyEventKind::Release {
            return false;
        }
        if let Some(over) = self.over {
            return match over {
                // The app's own keys, such as ctrl+c, still reach it.
                Over::List => self.list_key(app, key) && !key.matches("ctrl+c"),
                Over::Changes => self.changes_key(app, key) && !key.matches("ctrl+c"),
                Over::Terminal => self.terminal_key(app, key),
                Over::Chooser => self.chooser_key(app, key) && !key.matches("ctrl+c"),
            };
        }
        if key.matches("ctrl+t") {
            if !self.starting() {
                self.show_list(app);
            }
            return true;
        }
        if key.matches("ctrl+r") {
            self.take_kept(app);
            return true;
        }
        if key.matches("ctrl+o") {
            if let Some(thread) = self.shown_id().filter(|_| self.reachable()) {
                self.read_changes(app, thread);
                self.cover(app, Over::Changes);
            }
            return true;
        }
        if key.matches("ctrl+]") {
            self.show_terminal(app);
            return true;
        }
        if key.matches("ctrl+p") {
            self.show_chooser(app);
            return true;
        }
        let conversation = match &self.shown {
            Shown::Thread(conversation) => conversation,
            Shown::New(New { stage: Stage::Starting(_), .. }) => return false,
            Shown::New(_) if key.matches("ctrl+g") => {
                self.choice.toggle(&self.message);
                self.refresh(app);
                return true;
            }
            Shown::New(_) if self.choice.is_on() && key.matches("tab") => {
                self.choice.switch(&self.message);
                self.refresh(app);
                return true;
            }
            Shown::New(_) => return false,
        };
        let did = conversation.borrow_mut().key(app, key);
        self.refresh(app);
        match did {
            Key::Passed => false,
            Key::Taken => true,
            Key::Sends(message) => {
                (self.send)(message);
                true
            }
        }
    }

    /// Shows where the thread stands in the bar, and in the terminal's while it shows, or the link while it is down,
    /// what the page says of the daemon, the notice of other threads that ask, and under the message box the keys that
    /// work now but for those that answer a request, which the panel names, as many as fit; and shares the page's rows
    /// among them.
    fn refresh(&self, app: &App) {
        if let Shown::Thread(conversation) = &self.shown {
            conversation.borrow_mut().set_typed(app, self.message.text());
        }
        let width = usize::from(app.size().0);
        let (title, folder, branch, agent, state, running, enter_allows) = match &self.shown {
            Shown::Thread(conversation) => {
                let conversation = conversation.borrow();
                let thread = conversation.thread();
                let state = state_word(thread.state(), &self.theme).0;
                let (folder, agent) = (thread.folder.clone(), thread.agent.clone());
                let (title, branch) =
                    (thread.title().into_owned(), branch_shown(app, thread.head.as_ref(), thread.worktree));
                (title, folder, branch, agent, state, conversation.interrupts(), conversation.enter_allows())
            }
            Shown::New(New { agent, folder, stage, .. }) => {
                let state = if matches!(stage, Stage::Starting(_)) { "starting" } else { "idle" };
                let agent = agent.as_ref().or(self.first_agent.as_ref()).cloned().unwrap_or_default();
                (String::new(), folder.clone(), String::new(), agent, state, false, false)
            }
        };
        let terminal = matches!(&self.shown, Shown::Thread(conversation) if conversation.borrow().thread().terminal);
        let status = match &self.disconnected {
            Some(disconnected) => down_word(disconnected).to_owned(),
            None if terminal => format!("{state} · terminal open"),
            None => state.to_owned(),
        };
        let status = match &self.machine {
            Some(machine) => format!("on {} · {status}", one_line(app, machine)),
            None => status,
        };
        // The bar's margins.
        let status = cut_end(app, &status, width.saturating_sub(2));
        let (title, agent) = (one_line(app, &title), one_line(app, &agent));
        let title = if title.is_empty() { "new thread" } else { &title };
        let folder = one_line(app, &folder_as_shown(&folder, self.home.as_deref()));
        // The bar's margins, and a gap before the status.
        let room = width.saturating_sub(4 + columns(app, &status));
        let title = bar(app, title, &folder, &branch, &agent, room);
        // An empty title would still take a column of the bar, which the status may need.
        self.title.visible(!title.is_empty());
        self.title.set_text(title);
        self.status.set_text(status);
        let session = self.say_session(app, width);
        let about = self.about_daemon(app);
        let reachable = self.reachable();
        let choosing = matches!(&self.shown, Shown::New(New { stage, .. }) if !matches!(stage, Stage::Starting(_)));
        let (worktree, naming) = (choosing && self.choice.is_on(), choosing && self.choice.has_keyboard());
        // The views of a thread the daemon has, which it is asked for.
        let views = reachable && self.shown_id().is_some();
        let hints = [
            (reachable && running).then_some("esc interrupt"),
            Some("ctrl+t threads"),
            (!self.kept.is_empty()).then_some("ctrl+r kept"),
            // Enter allows the request ctrl+y was pressed for.
            (reachable && !enter_allows && !naming).then_some("enter send"),
            views.then_some("ctrl+o changes"),
            (reachable && !self.starting() && self.selection().is_some()).then_some("ctrl+p settings"),
            naming.then_some("tab message"),
            (worktree && !naming).then_some("tab branch"),
            choosing.then_some(if worktree { "ctrl+g no worktree" } else { "ctrl+g worktree" }),
            Some("ctrl+c quit"),
            views.then_some("ctrl+] terminal"),
            (!naming).then_some("shift+enter new line"),
        ];
        let hints: Vec<&str> = hints.into_iter().flatten().collect();
        // The border's two corners, and a stretch of it on each side of the title.
        self.message_box.bottom_title(fitted(app, &hints, width.saturating_sub(4)));
        let others = match self.disconnected {
            Some(_) => 0,
            None => self.list.asking_besides(self.shown_id()),
        };
        let says = match others {
            0 => Vec::new(),
            1 => vec!["another thread is asking · ctrl+t".to_owned(), "another thread is asking".to_owned()],
            others => {
                vec![format!("{others} other threads are asking · ctrl+t"), format!("{others} others are asking")]
            }
        };
        let said = says.into_iter().find(|said| columns(app, said) <= width.saturating_sub(4));
        let notice = said.is_some();
        self.others.set_text(said.unwrap_or_default());
        self.lay_out(app, about.as_deref(), notice, session);
        if self.over == Some(Over::Terminal) {
            self.draw_terminal(app);
        }
    }

    /// Has the session row say what the thread shown runs on and its limits, in a terminal `width` columns wide, and
    /// says whether it has anything to say.
    fn say_session(&self, app: &App, width: usize) -> bool {
        let said = self.session_says(app, width).unwrap_or_default();
        let says = says_anything(&said);
        let (left, right) = said.clone();
        self.settings.set_text(left);
        self.limits.visible(!right.is_empty()).set_text(right);
        *self.session_said.borrow_mut() = said;
        says
    }

    /// What the session row would say now of the thread shown, if a thread is, in a terminal `width` columns wide.
    fn session_says(&self, app: &App, width: usize) -> Option<SessionSaid> {
        let shown = |part: Option<&str>| part.map(|part| cut_end(app, &one_line(app, part), SETTING_MOST));
        // A thread whose agent takes the user's choice shows what a message sent now would run on, with the model the
        // program says it runs on where none is chosen.
        let chosen = |Selection { model, mode, plan }: Selection, reported: Option<&str>| {
            let mode = chooser::mode_name(mode);
            let mode = if plan { format!("{mode} · {}", chooser::PLAN) } else { mode.to_owned() };
            (shown(model.as_ref().map(|model| model.name.as_str()).or(reported)).unwrap_or_default(), mode)
        };
        let (model, mode, said) = match &self.shown {
            Shown::Thread(conversation) => {
                let conversation = conversation.borrow();
                let thread = conversation.thread();
                let (model, mode) = match self.selection() {
                    Some(selection) => chosen(selection, thread.settings.model.as_deref()),
                    None => {
                        let (model, mode) = (thread.settings.model.as_deref(), thread.settings.mode.as_deref());
                        (shown(model).unwrap_or_default(), shown(mode).unwrap_or_default())
                    }
                };
                (model, mode, limits::said(&thread.limits, (self.now)(), &self.theme))
            }
            Shown::New(_) => {
                let (model, mode) = chosen(self.selection()?, None);
                (model, mode, limits::Said { fuller: Vec::new(), kept: Vec::new() })
            }
        };
        // The row's margins.
        let (left, right) = session(app, &model, &mode, &said, width.saturating_sub(2));
        Some((left, right.map(|form| form.0.clone()).unwrap_or_default()))
    }

    /// Has the session row say again what it says of the limits, as time has aged it, if the page shows, has room for
    /// the row, and what the row would say has changed: the rest of the page is left as it is, unless the row comes to
    /// say something where it said nothing, or the other way round, which changes the rows the page shares out. While
    /// a view covers the page, the row is said again as the page shows again.
    fn age(&self, app: &App) {
        if self.over.is_some() || !self.session_room.get() {
            return;
        }
        let width = usize::from(app.size().0);
        let Some(said) = self.session_says(app, width) else { return };
        let before = self.session_said.borrow().clone();
        if said == before {
            return;
        }
        if says_anything(&said) == says_anything(&before) {
            self.say_session(app, width);
        } else {
            self.refresh(app);
        }
    }

    /// What the page says of the daemon, under the bar: why the link to it is down, and else that it does not yet
    /// follow the thread shown; and the page's notes of what is in its box.
    fn about_daemon(&self, app: &App) -> Option<String> {
        let link = match &self.disconnected {
            Some(disconnected) => Some(down_said(app, disconnected)),
            None if !self.reachable() => Some("Catching up with the daemon; nothing is sent until then.".to_owned()),
            None => None,
        };
        let kept = self.kept.first().map(|Kept { whose, .. }| {
            let more = match self.kept.len() - 1 {
                0 => String::new(),
                1 => " 1 more is kept after it.".to_owned(),
                more => format!(" {more} more are kept after it."),
            };
            format!("Kept: what you had typed for {whose}. ctrl+r puts it in the box.{more}")
        });
        let mut back: Vec<(&Why, usize)> = Vec::new();
        for submitted in self.shown_id().and_then(|id| self.submitted.get(&id)).into_iter().flatten() {
            let Way::Back(why) = &submitted.way else { continue };
            match back.iter_mut().find(|(said, _)| *said == why) {
                Some((_, count)) => *count += 1,
                None => back.push((why, 1)),
            }
        }
        let back = back.into_iter().map(|(why, count)| why.said(count));
        let about: Vec<String> = link.into_iter().chain(self.notes.iter().cloned()).chain(back).chain(kept).collect();
        (!about.is_empty()).then(|| about.join("\n"))
    }

    /// Whether the daemon can be asked about the thread shown: the link is up, and the connection follows the thread
    /// if the daemon has it.
    fn reachable(&self) -> bool {
        self.disconnected.is_none() && self.shown_id().is_none_or(|id| self.following.contains(&id))
    }

    /// Gives each part of the page the rows [`page::share`] decides it gets of what there is to show: the bar, the
    /// `session` row if it has anything to say, the thread's conversation and its request, the new thread's worktree choice, what is said `about` the daemon, the
    /// notice if there is to be one, and the message box. A part given none is not drawn.
    fn lay_out(&self, app: &App, about: Option<&str>, notice: bool, session: bool) {
        let (width, height) = app.size();
        // The refusal's margins.
        let room = usize::from(width).saturating_sub(2);
        let refusal = about.map(|about| (about, wrapped(app, about, room)));
        let conversation = match &self.shown {
            Shown::Thread(conversation) => Some(conversation),
            Shown::New(_) => None,
        };
        // The message box's border and the space on each side of what it holds.
        let inside = width.saturating_sub(4);
        // Cut to one line of the box, so that an empty box, which is measured by it, wants one.
        self.message.placeholder(cut_end(app, PLACEHOLDER, usize::from(inside)));
        let typed = self.message.view().measure(u32::from(inside), u32::from(MESSAGE_LINES));
        let rows = |count: usize| u16::try_from(count).unwrap_or(u16::MAX);
        let wants = page::Wants {
            session,
            request: conversation.and_then(|conversation| conversation.borrow().wants(app)),
            refusal: refusal.as_ref().map_or(0, |(_, lines)| rows(lines.len())),
            notice,
            choice: u16::from(conversation.is_none() && self.choice.is_on()),
            message: typed
                .map_or(1, |(typed, _)| u16::try_from(typed).unwrap_or(MESSAGE_LINES))
                .clamp(1, MESSAGE_LINES),
        };
        let given = page::share(height, wants);
        self.session_room.set(page::has_room_for_session(given));
        self.bar.height(given.bar).visible(given.bar > 0);
        self.session.height(given.session).visible(given.session > 0);
        let refusal = refusal.map(|(refusal, _)| wrapped_within(app, refusal, room, usize::from(given.refusal)));
        self.refusal.set_text(refusal.unwrap_or_default().join("\n")).height(given.refusal).visible(given.refusal > 0);
        self.body.height(given.conversation + given.gap + given.line + given.glance + given.keys);
        if let Some(conversation) = conversation {
            conversation.borrow_mut().fit(app, given);
        }
        self.others.height(given.notice).visible(given.notice > 0);
        self.choice.lay_out(app, given.choice);
        self.message.height(given.message);
        self.message_box.height(given.message + 2).visible(given.message > 0);
        // A widget hidden loses the keyboard, which the message box has whenever the page shows but while the branch
        // of a worktree is typed.
        let naming = self.choice.has_keyboard();
        if given.message > 0 && self.page.is_visible() && !self.message.is_focused() && !naming {
            self.message.focus();
        }
    }

    /// The thread shown, if it is one the daemon has.
    fn shown_id(&self) -> Option<ThreadId> {
        match &self.shown {
            Shown::Thread(conversation) => Some(conversation.borrow().thread().id),
            Shown::New(_) => None,
        }
    }

    /// The conversation of the thread `id`, if it is the thread shown.
    fn conversation_of(&self, id: ThreadId) -> Option<Rc<RefCell<Conversation>>> {
        match &self.shown {
            Shown::Thread(conversation) if conversation.borrow().thread().id == id => Some(conversation.clone()),
            _ => None,
        }
    }

    /// Whether the new thread shown has been sent its first message, and the daemon has yet to start it.
    fn starting(&self) -> bool {
        matches!(self.shown, Shown::New(New { stage: Stage::Starting(_), .. }))
    }

    /// Shows `thread`, which the daemon has, in place of the thread shown.
    fn show_thread(&mut self, app: &App, thread: Thread) {
        // A conversation of its own, so that a request of the thread before cannot pass for one of this thread's, nor
        // its answer keys act here before this thread's own moment.
        let reachable = self.following.contains(&thread.id);
        let conversation = Conversation::new(app, thread, reachable);
        self.show_page(app, Shown::Thread(conversation));
    }

    /// Shows `shown` in place of the thread shown, which stays followed with what was typed for it and what its page
    /// says of that, or which is forgotten if it had yet to start.
    fn show_page(&mut self, app: &App, shown: Shown) {
        let typed = Draft { text: self.message.text(), notes: std::mem::take(&mut self.notes) };
        self.body.clear();
        let draft = match &shown {
            Shown::Thread(conversation) => {
                self.body.add(&conversation.borrow().view);
                self.drafts.remove(&conversation.borrow().thread().id)
            }
            Shown::New(_) => {
                self.choice.reset();
                self.new_choice = None;
                None
            }
        };
        match self.replace_shown(app, shown) {
            Shown::Thread(left) => {
                let left = left.borrow().thread().clone();
                if !typed.text.is_empty() || !typed.notes.is_empty() {
                    self.drafts.insert(left.id, typed);
                }
                self.followed.insert(left.id, left);
            }
            // A new thread's page goes with nothing to keep it, so the screen keeps what was typed on it.
            Shown::New(New { agent, folder, .. }) if !typed.text.is_empty() => {
                let agent = agent.or(self.first_agent.clone());
                let whose =
                    format!("a new thread in {}, which was not started", self.place_of(app, &folder, agent.as_deref()));
                self.kept.push(Kept { text: typed.text, whose });
            }
            Shown::New(_) => {}
        }
        let Draft { text, notes } = draft.unwrap_or_default();
        let back = self.shown_id().and_then(|id| self.submitted.get(&id)).into_iter().flatten();
        let explained = !notes.is_empty() || back.into_iter().any(|submitted| matches!(submitted.way, Way::Back(_)));
        self.message.set_text(text);
        if explained {
            self.type_after_back();
        }
        self.notes = notes;
        self.reveal(app);
    }

    /// Shows the list in place of the thread, choosing the first thread that asks the user's permission, if another
    /// does, and else the thread shown.
    fn show_list(&mut self, app: &App) {
        self.cover(app, Over::List);
    }

    /// Shows `over` in the page's place, or in the place of the view that shows there.
    fn cover(&mut self, app: &App, over: Over) {
        if let Shown::Thread(conversation) = &self.shown {
            conversation.borrow_mut().set_showing(app, false);
        }
        if let Some(shown) = self.over.replace(over) {
            self.hide(shown);
        }
        self.page.visible(false);
        app.blur();
        match over {
            Over::List => self.list.show(app, self.shown_id(), self.disconnected.as_ref().map(down_word)),
            Over::Changes => {
                self.changes.view.visible(true);
                self.draw_over(app);
            }
            Over::Terminal => {
                self.terminal.view.visible(true);
                self.draw_over(app);
            }
            Over::Chooser => self.chooser.show(app, self.selection().unwrap_or_default()),
        }
    }

    /// Shows the chooser in the page's place, asking the daemon which models the agent offers, if the agent of the
    /// thread shown takes the user's choice of what it runs on, the thread is not starting, and the daemon can be
    /// asked.
    fn show_chooser(&mut self, app: &App) {
        let chooses = self.reachable() && !self.starting() && self.selection().is_some();
        if let Some(agent) = self.shown_agent().filter(|_| chooses) {
            (self.send)(ClientMessage::Models { agent });
            self.cover(app, Over::Chooser);
        }
    }

    /// The agent of the thread shown, once the daemon has said which a new thread starts on.
    fn shown_agent(&self) -> Option<String> {
        match &self.shown {
            Shown::Thread(conversation) => Some(conversation.borrow().thread().agent.clone()),
            Shown::New(New { agent, .. }) => agent.clone().or_else(|| self.first_agent.clone()),
        }
    }

    /// Acts on `key` while the chooser is shown, and says whether it did, as it does every key.
    fn chooser_key(&mut self, app: &App, key: &KeyEvent) -> bool {
        match self.chooser.key(app, key) {
            Some(Chose::Took(selection)) => {
                match &mut self.shown {
                    Shown::Thread(conversation) => {
                        let thread = conversation.borrow().thread().id;
                        self.chosen.insert(thread, selection);
                    }
                    Shown::New(new) => new.choice = Some(Box::new(selection)),
                }
                self.reveal(app);
            }
            Some(Chose::Back) => self.reveal(app),
            None => {}
        }
        true
    }

    /// What a message sent now from the page shown would run on, if the thread's agent takes the user's choice: what
    /// the user chose here, or else what the last message waiting was sent to run on, or else what the thread holds,
    /// as the daemon hands each its turn in order.
    fn selection(&self) -> Option<Selection> {
        match &self.shown {
            Shown::Thread(conversation) => {
                let conversation = conversation.borrow();
                let thread = conversation.thread();
                let waiting = thread.waiting.iter().rev().find_map(|waiting| waiting.selection.as_ref());
                let held = thread.selection.as_ref()?;
                Some(self.chosen.get(&thread.id).or(waiting).unwrap_or(held).clone())
            }
            Shown::New(New { agent, choice, .. }) => {
                let agent = agent.as_ref().or(self.first_agent.as_ref())?;
                self.choosing.contains(agent).then(|| choice.as_deref().cloned().unwrap_or_default())
            }
        }
    }

    /// Shows the chooser in the page's place, asking the daemon which models the agent offers, if the agent of the
    /// thread shown takes the user's choice of what it runs on, the thread is not starting, and the daemon can be
    /// asked.
    fn show_chooser(&mut self, app: &App) {
        let chooses = self.reachable() && !self.starting() && self.selection().is_some();
        if let Some(agent) = self.shown_agent().filter(|_| chooses) {
            (self.send)(ClientMessage::Models { agent });
            self.cover(app, Over::Chooser);
        }
    }

    /// The agent of the thread shown, once the daemon has said which a new thread starts on.
    fn shown_agent(&self) -> Option<String> {
        match &self.shown {
            Shown::Thread(conversation) => Some(conversation.borrow().thread().agent.clone()),
            Shown::New(New { agent, .. }) => agent.clone().or_else(|| self.first_agent.clone()),
        }
    }

    /// Acts on `key` while the chooser is shown, and says whether it did, as it does every key.
    fn chooser_key(&mut self, app: &App, key: &KeyEvent) -> bool {
        match self.chooser.key(app, key) {
            Some(Chose::Took(selection)) => {
                match self.shown_id() {
                    Some(thread) => drop(self.chosen.insert(thread, Picked { selection, sent: false })),
                    None => self.new_choice = Some(selection),
                }
                self.reveal(app);
            }
            Some(Chose::Back) => self.reveal(app),
            None => {}
        }
        true
    }

    /// What the thread shown is to run on, as the user chose it here, or else as the daemon holds it, if its agent
    /// takes the user's choice; and whether that is a choice no message has carried yet.
    fn choice(&self) -> Option<(Selection, bool)> {
        match &self.shown {
            Shown::Thread(conversation) => {
                let conversation = conversation.borrow();
                let thread = conversation.thread();
                let held = thread.selection.clone()?;
                Some(match self.chosen.get(&thread.id) {
                    Some(Picked { selection, sent }) => (selection.clone(), !sent),
                    None => (held, false),
                })
            }
            Shown::New(New { agent, .. }) => {
                let agent = agent.as_ref().or(self.first_agent.as_ref())?;
                let chosen = self.new_choice.clone();
                self.choosing.contains(agent).then(|| (chosen.clone().unwrap_or_default(), chosen.is_some()))
            }
        }
    }

    /// What the thread shown is to run on, if its agent takes the user's choice, as [`Self::choice`] says.
    fn selection(&self) -> Option<Selection> {
        self.choice().map(|(selection, _)| selection)
    }

    /// What a message sent now from the page of the thread `id` is to run on, if the user chose it here, which from
    /// then the message has carried.
    fn sent_choice(&mut self, id: ThreadId) -> Option<Selection> {
        let picked = self.chosen.get_mut(&id)?;
        picked.sent = true;
        Some(picked.selection.clone())
    }

    /// Shows the terminal of the thread shown in the page's place, or in the place of the view that shows there,
    /// asking the daemon for it, if the thread is one the daemon has and the daemon can be asked.
    fn show_terminal(&mut self, app: &App) {
        if let Some(thread) = self.shown_id().filter(|_| self.reachable()) {
            let open = self.terminal.open(app, thread);
            (self.send)(open);
            self.cover(app, Over::Terminal);
        }
    }

    /// Puts `shown` on the page in place of what was there, which it gives back. A view over the page that is about
    /// the thread goes, since the thread it is about is no longer the one shown, and the page shows in its place.
    fn replace_shown(&mut self, app: &App, shown: Shown) -> Shown {
        let was = std::mem::replace(&mut self.shown, shown);
        if self.over.is_some_and(Over::is_about_the_thread) {
            self.reveal(app);
        }
        was
    }

    /// Hides `over`, which no longer shows in the page's place. A terminal goes on in the daemon, which is told the
    /// interface no longer follows it.
    fn hide(&mut self, over: Over) {
        match over {
            Over::List => self.list.hide(),
            Over::Changes => {
                self.changes.view.visible(false);
            }
            Over::Terminal => {
                self.terminal.view.visible(false);
                if let Some(leave) = self.terminal.close().filter(|_| self.disconnected.is_none()) {
                    (self.send)(leave);
                }
            }
            Over::Chooser => self.chooser.hide(),
        }
    }

    /// Draws the view that shows in the page's place, if one does, as it stands.
    fn draw_over(&mut self, app: &App) {
        let down = self.disconnected.as_ref().map(down_word);
        match self.over {
            Some(Over::List) => self.list.draw(app, down),
            Some(Over::Changes) => self.changes.draw(app, down, self.reachable()),
            Some(Over::Terminal) => {
                // Only while the daemon can be told, so that a new room it was not told is asked for once it can be.
                if self.reachable()
                    && let Some(resize) = self.terminal.resized(app)
                {
                    (self.send)(resize);
                }
                self.draw_terminal(app);
            }
            Some(Over::Chooser) => self.chooser.draw(app),
            None => {}
        }
    }

    /// Draws the terminal page for the thread shown, whose bar says where the thread stands, as the page's does.
    fn draw_terminal(&self, app: &App) {
        if let Shown::Thread(conversation) = &self.shown {
            let conversation = conversation.borrow();
            let thread = conversation.thread();
            let folder = one_line(app, &folder_as_shown(&thread.folder, self.home.as_deref()));
            self.terminal.draw(app, &folder, thread.state(), self.disconnected.as_ref().map(down_word));
        }
    }

    /// Shows the page, in the place of the view that shows there if one does, with the conversation on it on screen.
    fn reveal(&mut self, app: &App) {
        self.wanted = None;
        if let Some(over) = self.over.take() {
            self.hide(over);
        }
        self.page.visible(true);
        if let Shown::Thread(conversation) = &self.shown {
            conversation.borrow_mut().set_showing(app, true);
        }
        self.message.focus();
        self.refresh(app);
    }

    /// Acts on `key` while the list is shown, and says whether it did, as it does every key.
    fn list_key(&mut self, app: &App, key: &KeyEvent) -> bool {
        let (folder, agent) = match &self.shown {
            Shown::Thread(conversation) => {
                let conversation = conversation.borrow();
                (conversation.thread().folder.clone(), Some(conversation.thread().agent.clone()))
            }
            Shown::New(new) => (new.folder.clone(), new.agent.clone()),
        };
        match self.list.key(app, key, (&folder, agent.as_deref())) {
            Some(Chosen::Open(id)) => self.open(app, id),
            Some(Chosen::New { agent, folder }) => {
                self.show_page(app, Shown::New(New::typing(agent, folder)));
            }
            Some(Chosen::Back) => self.reveal(app),
            Some(Chosen::Ask(id)) => {
                if !(self.send)(ClientMessage::Worktree { thread: id }) {
                    self.list.unasked();
                }
            }
            Some(Chosen::Delete { thread: id, remove_worktree }) => {
                if (self.send)(ClientMessage::Delete { thread: id, remove_worktree }) {
                    self.opening.push_back(Opening::Delete(id));
                    self.list.deleting(id, remove_worktree);
                } else {
                    self.list.tell("Not deleted, as the daemon could not be reached.".to_owned());
                }
            }
            None => {}
        }
        self.list_changed(app);
        true
    }

    /// Acts on `key` while what changed in the thread's folder shows, and says whether it did, as it does every key.
    fn changes_key(&mut self, app: &App, key: &KeyEvent) -> bool {
        match self.changes.key(app, key) {
            Some(Asked::Back) => self.reveal(app),
            Some(Asked::Threads) => self.show_list(app),
            Some(Asked::Terminal) => self.show_terminal(app),
            Some(Asked::Read) => {
                if let Some(thread) = self.shown_id().filter(|_| self.reachable()) {
                    self.read_changes(app, thread);
                }
                self.draw_over(app);
            }
            None => self.draw_over(app),
        }
        true
    }

    /// Asks the daemon what has changed in the folder of `thread`, which the changes then show being read, or why
    /// they cannot be.
    fn read_changes(&mut self, app: &App, thread: ThreadId) {
        let request = self.changes.reading(thread);
        if !(self.send)(ClientMessage::Diff { thread, request }) {
            self.changes.unanswered(app, DROPPED);
        }
    }

    /// Takes what the daemon `said` of what changed in a thread's folder for the request numbered `request`, which
    /// shows if it answers the latest.
    fn answered(&mut self, app: &App, request: u64, said: Result<&nullcode_protocol::Diff, &String>) {
        if self.changes.answered(app, request, said.map_err(String::as_str)) && self.over == Some(Over::Changes) {
            self.draw_over(app);
        }
    }

    /// Acts on `key` while the terminal is shown, and says whether it did: ctrl+] gives the page back, and every other
    /// key goes on to the terminal while it opens or its shell runs, and else to the app.
    fn terminal_key(&mut self, app: &App, key: &KeyEvent) -> bool {
        if key.matches("ctrl+]") {
            self.reveal(app);
            return true;
        }
        self.terminal.key(key)
    }

    /// Shows the thread `id`, at once if the screen follows it already, asking the daemon to look where its folder
    /// stands now, as opening it does, else once the daemon has opened it. A thread the connection does not follow
    /// yet is not asked about, as the daemon may no longer have it; opening it again looks for itself.
    fn open(&mut self, app: &App, id: ThreadId) {
        if self.shown_id() == Some(id) || self.followed.contains_key(&id) {
            if self.disconnected.is_none() && self.following.contains(&id) {
                (self.send)(ClientMessage::Look { thread: id });
            }
            return match self.followed.remove(&id) {
                Some(thread) => self.show_thread(app, thread),
                None => self.reveal(app),
            };
        }
        if self.opening.iter().any(|opening| matches!(opening, Opening::Thread(asked) if *asked == id)) {
            self.wanted = Some(id);
        } else if self.disconnected.is_none() && (self.send)(ClientMessage::Open { thread: id }) {
            self.wanted = Some(id);
            self.opening.push_back(Opening::Thread(id));
        } else {
            self.list.refuse(app, "the daemon cannot be reached");
        }
    }

    /// Follows `thread`, which the daemon opened as the screen asked, and shows it if the user waits for it in the
    /// list. A thread started is the new thread shown, which becomes it, with whatever has been typed since, and is
    /// sent its first message. A thread opened again that is the one the screen held, as [`same`] tells, takes its
    /// place; one that is not is another thread, so the one held is let go and the daemon's is followed as one never
    /// opened. What the daemon has yet to show it took is sent again, in order and by the same names, to a thread
    /// known by the start that made it, and else is back in its box, as nothing says for certain whose that thread is.
    fn opened(&mut self, app: &App, thread: Thread) {
        let id = thread.id;
        self.following.insert(id);
        match self.opening.pop_front() {
            Some(Opening::Start) => {
                // The choice was the new thread's, which is now started.
                self.choice.reset();
                let conversation = Conversation::new(app, thread, true);
                self.body.add(&conversation.borrow().view);
                let (Starting { first, first_id, .. }, choice) =
                    match self.replace_shown(app, Shown::Thread(conversation)) {
                        Shown::New(New { stage: Stage::Starting(starting), choice, .. }) => (starting, choice),
                        _ => unreachable!("a thread starts only from the new thread shown, which shows until it has"),
                    };
                self.reveal(app);
                // A choice made for the new thread is the thread's now, and its first message carries it.
                if let Some(selection) = choice {
                    self.chosen.insert(id, *selection);
                }
                let selection = self.chosen.get(&id).cloned();
                let (text, send_id) = (first.clone(), first_id);
                let handed =
                    (self.send)(ClientMessage::Send { thread: id, text, send_id, selection: selection.clone() });
                self.submitted.entry(id).or_default().push(Submitted::sent(first_id, first, selection, handed));
            }
            Some(Opening::Again(_)) if let Some(held) = self.held(id) => {
                let submitted: Vec<SendId> =
                    self.submitted.get(&id).into_iter().flatten().map(|sent| sent.send_id).collect();
                if !same(&held, &thread, &submitted) {
                    let folder = one_line(app, &folder_as_shown(&thread.folder, self.home.as_deref()));
                    self.let_go(
                        app,
                        id,
                        format!("what it holds as thread {} is another conversation, in {folder}", id.0),
                    );
                    self.followed.insert(id, thread);
                    return self.refresh(app);
                }
                let named = thread.started_by.is_some();
                self.install(app, thread);
                if let Some(conversation) = self.conversation_of(id) {
                    conversation.borrow_mut().set_reachable(app, true);
                }
                if let Some(follow) = self.terminal.follow_again(app, id) {
                    (self.send)(follow);
                }
                if named {
                    // Caught up, so what the thread does not hold it has yet to take, if ever: sent again, it is
                    // taken now, or, if the daemon is still to read it from a connection that ended, once, whichever
                    // comes first.
                    for untaken in self.submitted.get_mut(&id).into_iter().flatten() {
                        if untaken.way == Way::Unsent {
                            untaken.way = Way::handed((self.send)(untaken.message(id)));
                        }
                    }
                } else {
                    self.give_back(app, id, &Why::MayArrive);
                }
                self.redraw(app);
            }
            _ if self.wanted == Some(id) => self.show_thread(app, thread),
            _ => drop(self.followed.insert(id, thread)),
        }
    }

    /// Puts `thread`, as the daemon sends it whole, in place of the screen's copy of it, shown or followed, which is
    /// the one way a copy is replaced: what it holds settles what was handed to the daemon for it.
    fn install(&mut self, app: &App, thread: Thread) {
        let id = thread.id;
        if self.held(id).is_none() {
            return;
        }
        self.settle(app, id, |send_id| thread.holds(send_id));
        match self.conversation_of(id) {
            Some(conversation) => {
                conversation.borrow_mut().show(app, thread);
                self.refresh(app);
            }
            None => drop(self.followed.insert(id, thread)),
        }
    }

    /// What the screen holds of the thread `id`, shown or followed.
    fn held(&self, id: ThreadId) -> Option<Thread> {
        match self.conversation_of(id) {
            Some(conversation) => Some(conversation.borrow().thread().clone()),
            None => self.followed.get(&id).cloned(),
        }
    }

    /// Says why the daemon would not open or start what the screen `asked` for, where the user waits for it: on the
    /// new thread shown, with its first message back in the box above whatever has been typed since, or in the list.
    /// A thread followed before the link dropped that the daemon will not open again is one it no longer has.
    fn refused(&mut self, app: &App, asked: Opening, reason: &str) {
        match asked {
            Opening::Start => {
                self.start_refused(app, format!("Cannot start the thread: {}", shown_reason(app, reason)))
            }
            Opening::Thread(id) if self.wanted == Some(id) => {
                self.wanted = None;
                self.list.refuse(app, reason);
            }
            Opening::Thread(_) => {}
            Opening::Again(id) => self.let_go(app, id, shown_reason(app, reason)),
            Opening::Delete(id) => {
                self.list.not_deleted(id);
                self.list.tell(format!("Cannot delete it: {}", shown_reason(app, reason)));
            }
        }
        self.list_changed(app);
    }

    /// Gives back the message named `send_id` handed to the daemon for the thread `id`, which the daemon could not
    /// keep, for `reason`, and so did not take from that sending: it is back in its box, saying so, and still the
    /// message it was, as an earlier sending of it may yet reach the daemon.
    fn not_kept(&mut self, app: &App, id: ThreadId, send_id: SendId, reason: &str) {
        let why = Why::NotKept(shown_reason(app, reason));
        self.put_back(app, id, |submitted| (submitted.send_id == send_id).then(|| why.clone()));
    }

    /// Lets go of the thread `id`, which has been deleted, as of any thread the daemon no longer has, once the
    /// connection no longer follows it.
    fn gone(&mut self, app: &App, id: ThreadId) {
        self.following.remove(&id);
        self.let_go(app, id, DELETED.to_owned());
        self.list_changed(app);
    }

    /// Takes the new thread shown back to being typed, as the daemon has not started it, with its first message back in
    /// the box and `note` saying why.
    fn start_refused(&mut self, app: &App, note: String) {
        let Shown::New(New { stage, .. }) = &mut self.shown else {
            unreachable!("a thread starts only from the new thread shown, which shows until it has")
        };
        let Stage::Starting(Starting { first, .. }) = std::mem::replace(stage, Stage::Typing) else {
            unreachable!("a thread is started only once it has a first message")
        };
        self.put_in_box(vec![first]);
        self.note(note);
        self.refresh(app);
    }

    /// Puts what the daemon has yet to show it took for the thread `id`, and is to be sent again, back in its box, as
    /// the messages it is: saying `reached` of one a connection may have written whole to the daemon, and else that it
    /// was not sent.
    fn give_back(&mut self, app: &App, id: ThreadId, reached: &Why) {
        self.put_back(app, id, |submitted| {
            let why = if submitted.reached { reached } else { &Why::NotSent };
            (submitted.way == Way::Unsent).then(|| why.clone())
        });
    }

    /// Puts each message handed to the daemon for the thread `id` for which `why` gives a reason back in its box,
    /// among those back in it in the order first sent, above whatever else it holds, and refreshes the page.
    fn put_back(&mut self, app: &App, id: ThreadId, why: impl Fn(&Submitted) -> Option<Why>) {
        let rest = self.split_box(Some(id));
        let mut changed = false;
        for submitted in self.submitted.get_mut(&id).into_iter().flatten() {
            if let Some(why) = why(submitted) {
                submitted.way = Way::Back(why);
                changed = true;
            }
        }
        if changed {
            self.fill_box(Some(id), Vec::new(), &rest);
        }
        self.refresh(app);
    }

    /// Settles what was handed to the daemon for the thread `id` that the thread now shows it `holds`, which the daemon
    /// took from some sending of it: a message back in the box as it came back leaves it, and the page says it was
    /// delivered after all; one changed since leaves what the user typed as it is, and the page says so.
    fn settle(&mut self, app: &App, id: ThreadId, holds: impl Fn(SendId) -> bool) {
        if !self.submitted.get(&id).is_some_and(|submitted| submitted.iter().any(|sent| holds(sent.send_id))) {
            return;
        }
        let rest = self.split_box(Some(id));
        let (mut out_of_box, mut changed, mut carried) = (false, false, false);
        let chosen = self.chosen.get(&id);
        let submitted = self.submitted.entry(id).or_default();
        submitted.retain(|submitted| {
            let taken = holds(submitted.send_id);
            if taken {
                out_of_box |= matches!(submitted.way, Way::Back(_));
                changed |= submitted.way == Way::Changed;
                carried |= chosen.is_some() && submitted.selection.as_ref() == chosen;
            }
            !taken
        });
        // The daemon has what was chosen with a message it took, which from then is what the thread runs on.
        if carried {
            self.chosen.remove(&id);
        }
        if out_of_box {
            self.fill_box(Some(id), Vec::new(), &rest);
            self.tell(id, DELIVERED_AFTER_ALL);
        }
        if changed {
            self.tell(id, DELIVERED_AS_FIRST_SENT);
        }
        if out_of_box || changed {
            self.refresh(app);
        }
    }

    /// Sends what the box of the thread `id` holds: each message back in it as it came back, by its own name, as the
    /// message it is, in the order first sent, and what else it holds as a new message, after them, without the line
    /// breaks the box lays around it. Or why the system gave nothing to name a new message by, when nothing is sent.
    fn submit(&mut self, id: ThreadId) -> io::Result<()> {
        let rest = self.split_box(Some(id));
        let rest = rest.trim_matches('\n');
        let new = match rest.trim().is_empty() {
            true => None,
            false => Some((SendId::new()?, rest.to_owned())),
        };
        let selection = self.chosen.get(&id).cloned();
        let send = &mut self.send;
        let submitted = self.submitted.entry(id).or_default();
        for back in submitted.iter_mut().filter(|submitted| matches!(submitted.way, Way::Back(_))) {
            back.selection.clone_from(&selection);
            back.way = Way::handed(send(back.message(id)));
        }
        if let Some((send_id, text)) = new {
            let message = ClientMessage::Send { thread: id, text: text.clone(), send_id, selection: selection.clone() };
            submitted.push(Submitted::sent(send_id, text, selection, send(message)));
        }
        Ok(())
    }

    /// What the box of the thread `id`, or of the page shown if none, holds below the messages back in it as they came
    /// back; each message back in it that it no longer holds so is from then on what the user typed.
    fn split_box(&mut self, id: Option<ThreadId>) -> String {
        let text = self.box_text(id);
        let mut at = 0;
        for submitted in id.and_then(|id| self.submitted.get_mut(&id)).into_iter().flatten() {
            if !matches!(submitted.way, Way::Back(_)) {
                continue;
            }
            match whole_lines_at(&text[at..], &submitted.text) {
                Some(length) => at += length,
                None => submitted.way = Way::Changed,
            }
        }
        text[at..].to_owned()
    }

    /// Fills the box of the thread `id`, or of the page shown if none, with the messages back in it, in the order first
    /// sent, each on lines of its own and the last with a line after it, then `texts`, then `rest`, each on lines of
    /// its own, and puts its cursor after the messages back in it.
    fn fill_box(&mut self, id: Option<ThreadId>, texts: Vec<String>, rest: &str) {
        let back = id.and_then(|id| self.submitted.get(&id)).into_iter().flatten();
        let back = back.filter(|submitted| matches!(submitted.way, Way::Back(_)));
        let mut text: String = back.map(|back| format!("{}\n", back.text)).collect();
        text.push_str(&above(texts, rest));
        match id {
            Some(id) if self.shown_id() != Some(id) => self.drafts.entry(id).or_default().text = text,
            _ => {
                self.message.set_text(text);
                self.type_after_back();
            }
        }
    }

    /// Puts the cursor of the box shown at the start of what it holds below the messages back in it, where what is
    /// typed is new text.
    fn type_after_back(&mut self) {
        let text = self.message.text();
        let rest = self.split_box(self.shown_id());
        let row = text[..text.len() - rest.len()].matches('\n').count();
        // The box moves its cursor only by display cells, which tabs and wide characters make a count of their own;
        // its buffer moves it by line. Failing, the cursor stays at the end of the box, below them too.
        self.message.buffer().set_cursor(u32::try_from(row).unwrap_or(u32::MAX), 0).ok();
    }

    /// Empties the box shown, whose text has gone as something else: each message that was back in it is from then on
    /// what the user typed.
    fn empty_box(&mut self) {
        self.message.set_text("");
        self.split_box(self.shown_id());
    }

    /// Takes what the box shown holds as the user has made it: each message back in it that it no longer holds as it
    /// came back is from then on what the user typed.
    fn typed(&mut self, app: &App) {
        self.split_box(self.shown_id());
        self.refresh(app);
    }

    /// What the box of the thread `id`, or of the page shown if none, holds.
    fn box_text(&self, id: Option<ThreadId>) -> String {
        match id {
            Some(id) if self.shown_id() != Some(id) => self.drafts.get(&id).map(|draft| draft.text.clone()),
            _ => Some(self.message.text()),
        }
        .unwrap_or_default()
    }

    /// Has the page of the thread `id` say `note`, once: the page shown, if it is, and else the thread's when it
    /// shows.
    fn tell(&mut self, id: ThreadId, note: &str) {
        match self.shown_id() == Some(id) {
            true => self.note(note.to_owned()),
            false => {
                let notes = &mut self.drafts.entry(id).or_default().notes;
                if !notes.iter().any(|said| said == note) {
                    notes.push(note.to_owned());
                }
            }
        }
    }

    /// Puts `texts` in the message box shown, below the messages back in it and above what else it holds, and shows
    /// them, however much it holds.
    fn put_in_box(&mut self, texts: Vec<String>) {
        let id = self.shown_id();
        let rest = self.split_box(id);
        self.fill_box(id, texts, &rest);
    }

    /// Puts the first of what the screen keeps in the box shown, which then says whose it was.
    fn take_kept(&mut self, app: &App) {
        if self.kept.is_empty() {
            return;
        }
        let Kept { text, whose } = self.kept.remove(0);
        self.put_in_box(vec![text]);
        self.note(format!("In the box: what you had typed for {whose}."));
        self.refresh(app);
    }

    /// `folder`, as the user knows it, and `agent`, if known, as a thread's place is named.
    fn place_of(&self, app: &App, folder: &str, agent: Option<&str>) -> String {
        let folder = one_line(app, &folder_as_shown(folder, self.home.as_deref()));
        match agent {
            Some(agent) => format!("{folder}, on {}", one_line(app, agent)),
            None => folder,
        }
    }

    /// Has the page shown say `note`, once.
    fn note(&mut self, note: String) {
        if !self.notes.contains(&note) {
            self.notes.push(note);
        }
    }

    /// Lets go of what the screen held of the thread `id`, which the daemon no longer has, for `why`, in words for
    /// the user, and of everything held for it. What was typed for it, sent or not, that the daemon never showed it
    /// took is kept by the screen, saying whose it was, until the user puts it in a box. If it shows, its page becomes
    /// a new thread where it worked.
    fn let_go(&mut self, app: &App, id: ThreadId, why: String) {
        self.chosen.remove(&id);
        // What is back in the box, or was, is in what the box holds.
        let sent = self.submitted.remove(&id).into_iter().flatten();
        let mut texts: Vec<String> =
            sent.filter(|sent| matches!(sent.way, Way::Handed | Way::Unsent)).map(|sent| sent.text).collect();
        let thread = match self.conversation_of(id) {
            Some(conversation) => {
                let thread = conversation.borrow().thread().clone();
                texts.push(self.message.text());
                self.body.clear();
                let (agent, folder) = (Some(thread.agent.clone()), thread.folder.clone());
                self.replace_shown(app, Shown::New(New::typing(agent, folder)));
                self.empty_box();
                self.notes =
                    vec![format!("The daemon no longer has this thread: {why}. Enter starts a new thread here.")];
                thread
            }
            None => {
                texts.push(self.drafts.remove(&id).unwrap_or_default().text);
                let Some(thread) = self.followed.remove(&id) else { return };
                thread
            }
        };
        texts.retain(|text| !text.is_empty());
        if !texts.is_empty() {
            let whose = match one_line(app, &thread.title()) {
                title if title.is_empty() => {
                    let place = self.place_of(app, &thread.folder, Some(&thread.agent));
                    format!("the new thread in {place}, which the daemon no longer has ({why})")
                }
                title => {
                    let folder = one_line(app, &folder_as_shown(&thread.folder, self.home.as_deref()));
                    format!("the thread “{title}”, in {folder}, which the daemon no longer has ({why})")
                }
            };
            self.kept.push(Kept { text: above(texts, ""), whose });
        }
        self.refresh(app);
    }

    /// Takes it that the link to the daemon is down, as `disconnected` says. The connection that ended will answer
    /// nothing it was asked: an open the user waits for is refused, and a thread opened again is opened again on the
    /// next connection, which follows nothing until it is asked. What the daemon has yet to show it took, a start
    /// among it, waits to be sent again on that connection, or, if none is to come, goes back in the box it came
    /// from, saying whether it may have arrived.
    fn disconnect(&mut self, app: &App, mut disconnected: Disconnected) {
        let unsent = std::mem::take(&mut disconnected.unsent);
        let retrying = disconnected.retrying;
        self.disconnected = Some(disconnected);
        self.following.clear();
        self.list.unlist();
        let (mut start_unsent, mut deletes_unsent, mut sends_unsent) = (false, Vec::new(), Vec::new());
        for message in unsent {
            match message {
                ClientMessage::Send { send_id, .. } => sends_unsent.push(send_id),
                ClientMessage::Start { .. } => start_unsent = true,
                ClientMessage::Delete { thread, .. } => deletes_unsent.push(thread),
                _ => {}
            }
        }
        for submitted in self.submitted.values_mut().flatten().filter(|submitted| submitted.way == Way::Handed) {
            submitted.reached |= !sends_unsent.contains(&submitted.send_id);
            submitted.way = Way::Unsent;
        }
        let start_handed = self.opening.iter().any(|asked| matches!(asked, Opening::Start));
        if let Shown::New(New { stage: Stage::Starting(starting), .. }) = &mut self.shown {
            starting.reached |= start_handed && !start_unsent;
        }
        if !retrying {
            let mut unsettled: Vec<ThreadId> = self.submitted.keys().copied().collect();
            unsettled.sort_by_key(|thread| thread.0);
            for thread in unsettled {
                self.give_back(app, thread, &Why::NeverKnown);
            }
            if let Shown::New(New { stage: Stage::Starting(Starting { reached, .. }), .. }) = &self.shown {
                let note = if *reached { START_NEVER_KNOWN } else { NOT_SENT };
                self.start_refused(app, note.to_owned());
            }
        }
        let mut deletes_dropped = false;
        for asked in std::mem::take(&mut self.opening) {
            match asked {
                Opening::Start => {}
                Opening::Thread(_) => self.refused(app, asked, DROPPED),
                Opening::Again(_) => {}
                Opening::Delete(id) if deletes_unsent.contains(&id) => {
                    self.list.not_deleted(id);
                    self.list.tell(DELETE_NOT_SENT.to_owned());
                }
                // It awaits its answer until the link is back, when the list shows it, or says it will not be.
                Opening::Delete(_) => deletes_dropped = true,
            }
        }
        self.changes.unanswered(app, DROPPED);
        if retrying && deletes_dropped {
            self.list.tell(DELETE_DROPPED.to_owned());
        } else if !retrying && self.list.awaits_answers() {
            self.list.unanswered();
            self.list.tell(DELETE_NEVER_KNOWN.to_owned());
        }
        if let Shown::Thread(conversation) = &self.shown {
            conversation.borrow_mut().set_reachable(app, false);
        }
        self.terminal.disconnected();
        self.redraw(app);
    }

    /// Takes it that the link is back, on a new connection that follows nothing, and asks it for the list, and for
    /// every thread the screen follows, the one shown first, each to take the place of what the screen holds of it;
    /// and sends again the start of the new thread shown, if the daemon has yet to answer it. The terminal shown, if
    /// one is, is followed again only once the daemon has said its thread is the one shown.
    fn reconnect(&mut self, app: &App) {
        self.disconnected = None;
        // A deletion the connection that ended never answered waits for the list this one brings to show how it ended.
        (self.send)(ClientMessage::List);
        let mut others: Vec<ThreadId> = self.followed.keys().copied().collect();
        others.sort_by_key(|id| id.0);
        for id in self.shown_id().into_iter().chain(others) {
            self.opening.push_back(Opening::Again(id));
            (self.send)(ClientMessage::Open { thread: id });
        }
        if let Shown::New(New { agent, folder, stage: Stage::Starting(starting), .. }) = &self.shown
            && (self.send)(starting.message(agent, folder))
        {
            self.opening.push_back(Opening::Start);
        }
        self.redraw(app);
    }

    /// Redraws what shows the list: the list, if it is shown, and the thread's word of the others that ask.
    fn list_changed(&mut self, app: &App) {
        if self.over == Some(Over::List) {
            self.draw_over(app);
        }
        self.refresh(app);
    }

    /// Redraws the page and whatever shows in its place, as for a terminal of a new size.
    fn redraw(&mut self, app: &App) {
        self.draw_over(app);
        self.refresh(app);
    }
}

/// `texts`, each on lines of its own, above `typed`.
fn above(texts: Vec<String>, typed: &str) -> String {
    texts.into_iter().chain([typed.to_owned()]).filter(|text| !text.is_empty()).collect::<Vec<_>>().join("\n")
}

/// How much of `text`, from its start, `lines` takes, with the line ending after it, if `text` begins with `lines` as
/// lines of their own.
fn whole_lines_at(text: &str, lines: &str) -> Option<usize> {
    let after = text.strip_prefix(lines)?;
    match after.strip_prefix('\n') {
        Some(_) => Some(lines.len() + 1),
        None => after.is_empty().then_some(lines.len()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::ARM_AFTER;
    use crate::testing::*;
    use nullcode_protocol::{
        Answer, Bytes, Head, Heard, ItemId, ItemKind, Limit, Limits, Models, NewWorktree, Question, Reply, Setting,
        Settings, TerminalEvent, TerminalId, TerminalSize, ThreadEvent, ThreadState, Used, Window,
    };
    use opentui::testing::TestApp;
    use std::collections::HashMap;
    use std::num::NonZeroU32;
    use std::time::Duration;

    #[test]
    fn a_typed_message_goes_to_the_daemon_whole_and_the_box_empties() {
        let (app, sent) = screen();

        app.type_text("What is two plus two?");
        app.press("enter");

        assert_eq!(unnamed(&sent.borrow()), [message(THREAD, "What is two plus two?")]);
        assert!(!app.render().text().contains("What is two plus two?"));
    }

    /// The keys under the message box say only what fits: on a narrow terminal they drop from the least important
    /// end, interrupt kept longest, then send, the list of threads, quit, and new line, and they follow the
    /// terminal's size.
    #[test]
    fn the_keys_drop_from_the_least_important_end_until_they_fit_the_terminal() {
        let (app, _) = asked();
        let mut shown = Vec::new();
        for width in [121, 120, 98, 97, 80, 79, 66, 65, 49, 48, 36, 35, 19, 18] {
            app.resize(width, 30);
            shown.push(keys(&settled(&app)).to_owned());
        }

        let expected = [
            "esc interrupt · ctrl+t threads · enter send · ctrl+o changes · ctrl+c quit · ctrl+] terminal · shift+enter new line",
            "esc interrupt · ctrl+t threads · enter send · ctrl+o changes · ctrl+c quit · ctrl+] terminal",
            "esc interrupt · ctrl+t threads · enter send · ctrl+o changes · ctrl+c quit · ctrl+] terminal",
            "esc interrupt · ctrl+t threads · enter send · ctrl+o changes · ctrl+c quit",
            "esc interrupt · ctrl+t threads · enter send · ctrl+o changes · ctrl+c quit",
            "esc interrupt · ctrl+t threads · enter send · ctrl+o changes",
            "esc interrupt · ctrl+t threads · enter send · ctrl+o changes",
            "esc interrupt · ctrl+t threads · enter send",
            "esc interrupt · ctrl+t threads · enter send",
            "esc interrupt · ctrl+t threads",
            "esc interrupt · ctrl+t threads",
            "esc interrupt",
            "esc interrupt",
            "",
        ];
        assert_eq!(shown, expected);
    }

    #[test]
    fn the_bar_names_the_thread_by_its_opening_line_then_its_folder_from_home_then_its_agent() {
        let (app, _) = screen();

        let frame = app.render().text();

        let bar = frame.lines().next().unwrap();
        assert_eq!(bar.split_whitespace().collect::<Vec<_>>().join(" "), "Earlier question · ~/project · test idle");
    }

    /// What the bar names gives way, as the room for it narrows, in order of importance: the agent first, then the
    /// folder down to its end, and at last all but the title.
    #[test]
    fn the_bar_gives_way_to_fit_the_agent_first_then_the_folder_from_its_start_then_all_but_the_title() {
        let app = TestApp::new(80, 24);
        let (title, folder) = ("Fix the flaky test in the socket module", "~/projects/nullcode/crates/daemon");
        let shown: Vec<String> =
            [84, 83, 74, 40, 23].into_iter().map(|room| bar(&app, title, folder, "", "claude", room)).collect();

        let expected = [
            "Fix the flaky test in the socket module · ~/projects/nullcode/crates/daemon · claude",
            "Fix the flaky test in the socket module · ~/projects/nullcode/crates/daemon",
            "Fix the flaky test in the socket modu… · ~/projects/nullcode/crates/daemon",
            "Fix the flaky te… · …lcode/crates/daemon",
            "Fix the flaky test in…",
        ];
        assert_eq!(shown, expected);
        assert_eq!(
            bar(&app, "new thread", "~/project", "", "", 80),
            "new thread · ~/project",
            "an unnamed agent shows"
        );
        let short: Vec<String> =
            [40, 20, 17].into_iter().map(|room| bar(&app, title, "~/project", "", "claude", room)).collect();
        let expected = ["Fix the flaky test in the s… · ~/project", "Fix the… · ~/project", "Fix the flaky te…"];
        assert_eq!(short, expected, "a short folder stays whole while it takes no more than half");
    }

    /// Where the folder stands in Git shows after the folder, as the branch or, off every branch, the commit, marked
    /// when the folder is a worktree the daemon made. It gives way after the agent, whole or not at all, once the
    /// folder beside it is cut to the least of it, as the long folder of a worktree soon is.
    #[test]
    fn the_bar_names_the_branch_after_the_folder_and_it_gives_way_after_the_agent_and_the_folders_start() {
        let app = TestApp::new(80, 24);
        let (title, folder) = ("Fix the flaky test in the socket module", "~/projects/nullcode/crates/daemon");
        let shown: Vec<String> = [106, 105, 97, 60, 46, 45]
            .into_iter()
            .map(|room| bar(&app, title, folder, "worktree feat/login", "claude", room))
            .collect();

        let expected = [
            "Fix the flaky test in the socket module · ~/projects/nullcode/crates/daemon · worktree feat/login · claude",
            "Fix the flaky test in the socket module · ~/projects/nullcode/crates/daemon · worktree feat/login",
            "Fix the flaky test in the socket module · ~/projects/nullcode/crates/daemon · worktree feat/login",
            "Fix the flaky t… · …code/crates/daemon · worktree feat/login",
            "Fix the… · …ates/daemon · worktree feat/login",
            "Fix the flaky test… · …ullcode/crates/daemon",
        ];
        assert_eq!(shown, expected);
    }

    /// The bar follows where Git says the thread's folder stands, as the daemon tells it: a branch, a commit off every
    /// branch, a worktree the daemon made, and nothing at all for a folder in no repository.
    #[test]
    fn the_bar_follows_the_branch_git_says_the_folder_is_on() {
        let (app, _) = screen();
        let unknown = settled(&app);
        let mut heads = Vec::new();
        for head in [Some(Head::Branch("main".to_owned())), Some(Head::Detached("1a2b3c4".to_owned())), None] {
            app.proxy().send(event(ThreadEvent::HeadChanged { head })).unwrap();
            heads.push(rows(&settled(&app))[0].clone());
        }
        let made = Thread {
            head: Some(Head::Branch("nullcode-1".to_owned())),
            worktree: true,
            ..Thread::new(THREAD, "test", "/home/someone/.local/state/nullcode/worktrees/project/nullcode-1")
        };
        let (app, _) = showing(120, 10, made.clone());
        let in_worktree = rows(&settled(&app))[0].clone();
        let (app, _) = showing(120, 10, Thread { head: None, ..made });
        let worktree_gone = rows(&settled(&app))[0].clone();

        assert_eq!(rows(&unknown)[0], "Earlier question · ~/project · test idle", "{unknown}");
        let expected = [
            "Earlier question · ~/project · main · test idle",
            "Earlier question · ~/project · 1a2b3c4 · test idle",
            "Earlier question · ~/project · test idle",
        ];
        assert_eq!(heads, expected);
        assert_eq!(
            in_worktree,
            "new thread · ~/.local/state/nullcode/worktrees/project/nullcode-1 · worktree nullcode-1 · test idle"
        );
        assert_eq!(
            worktree_gone,
            "new thread · ~/.local/state/nullcode/worktrees/project/nullcode-1 · worktree · test idle"
        );
    }

    /// A branch's name comes from outside, so it shows in the bar as one line of its words, starting with a character
    /// of its own, and the bar, measured whole, fits the terminal at every width, whatever the name holds.
    #[test]
    fn a_branch_shows_in_the_bar_as_one_tidy_line_and_the_bar_fits_whatever_the_branch_holds() {
        let names = [
            ("feat/login\n", "worktree feat/login"),
            ("\u{0301}feat \x1b[31mlogin\x1b[0m", "worktree feat login"),
            ("\u{FE0F}修复/套接字", "worktree 修复/套接字"),
            ("\u{2764}\u{FE0F}", "worktree \u{2764}\u{FE0F}"),
            ("\x07", "worktree"),
        ];
        for (name, expected) in names {
            let thread = Thread {
                head: Some(Head::Branch(name.to_owned())),
                worktree: true,
                ..Thread::new(THREAD, "test", "/home/someone/project")
            };
            let (app, _) = showing(120, 10, thread);
            let bar = rows(&settled(&app))[0].clone();
            assert_eq!(bar, format!("new thread · ~/project · {expected} · test idle"), "{name:?}");
            for width in 1..90 {
                app.resize(width, 10);
                let frame = settled(&app);
                for line in frame.lines() {
                    assert!(columns(&app, line) <= usize::from(width), "{name:?} at {width}: {line:?}\n{frame}");
                }
            }
        }
    }

    /// What comes from outside, a folder's name and a title, shows in the bar as one printable line.
    #[test]
    fn the_bar_shows_a_folder_and_a_title_as_one_printable_line() {
        let mut thread = Thread::new(THREAD, "test", "/home/someone/pro\nject");
        thread.apply(&ThreadEvent::MessageWaiting {
            item: ItemId(0),
            text: "Fix \x1b[31mthe\x1b[0m\ttest".to_owned(),
            send_id: None,
            selection: None,
        });
        let (app, _) = showing(60, 10, thread);

        let frame = settled(&app);

        assert_eq!(rows(&frame)[0], "Fix the test · ~/pro ject · test working", "{frame}");
        assert!(!rows(&frame)[1].contains("ject"), "{frame}");
    }

    /// A folder stays in the bar only with its separator and at least two columns of the title beside it, and the
    /// title shows only in two columns or more, so the bar never shows a separator with no title before it or an
    /// ellipsis of nothing, and never runs into where the thread stands.
    #[test]
    fn the_bar_keeps_a_folder_only_with_some_of_the_title_and_never_runs_past_its_room() {
        let app = TestApp::new(80, 24);
        let title = "Fix the flaky test in the socket module";
        for folder in ["~", "/", "~/project", "~/projects/nullcode/crates/daemon"] {
            for room in 0..90 {
                let shown = bar(&app, title, folder, "worktree main", "claude", room);
                assert!(columns(&app, &shown) <= room, "{folder:?} in {room}: {shown:?}");
                assert_ne!(shown, "…", "{folder:?} in {room}: an ellipsis of nothing");
                if let Some((before, _)) = shown.split_once(" · ") {
                    assert!(columns(&app, before) >= 2, "{folder:?} in {room}: {shown:?}");
                }
            }
        }
        assert_eq!(bar(&app, title, "/", "main", "claude", 5), "Fix…");
        assert_eq!(bar(&app, title, "/", "main", "claude", 6), "F… · /");
    }

    /// However narrow the terminal, the bar is one row, and where the thread stands shows at its end, cut there if it
    /// must be, set off from whatever of the title shows.
    #[test]
    fn the_bar_is_one_row_and_its_state_is_never_run_into() {
        let mut thread = Thread::new(THREAD, "test", "/");
        thread.apply(&ThreadEvent::MessageWaiting {
            item: ItemId(0),
            text: "Fix the flaky test".to_owned(),
            send_id: None,
            selection: None,
        });
        for width in [6, 10, 30, 52, 80] {
            let (app, _) = showing(width, 10, thread.clone());
            app.proxy().send(dropped()).unwrap();
            let frame = settled(&app);

            let status = cut_end(&app, "reconnecting", usize::from(width) - 2);
            let bar = frame.lines().next().unwrap().trim_end();
            let before = bar.strip_suffix(status.as_str()).unwrap_or_else(|| panic!("{width}: {bar:?}\n{frame}"));
            assert!(before.ends_with(' '), "{width}: the state was run into: {bar:?}");
            assert!(!before.trim().starts_with('·'), "{width}: a separator with no title: {bar:?}");
            // The session row, if there is room for it, says only that the limits are not yet known.
            let mut under = frame.lines().skip(1).map(str::trim_start).skip_while(|row| row.starts_with("limits:"));
            let under = under.next().unwrap();
            assert!(under.starts_with("No"), "{width}: the bar took two rows\n{frame}");
        }
    }

    /// The message box grows a line for each line typed, up to its most, as each is begun, and shrinks back as one is
    /// taken away and once the message is sent.
    #[test]
    fn the_message_box_grows_with_what_is_typed_up_to_its_most_and_shrinks_once_it_is_sent() {
        let (app, _) = screen_of_height(24);
        let inside = |frame: &str| frame.lines().filter(|row| row.trim_start().starts_with('│')).count();
        app.type_text("Line 1");
        app.press("shift+enter");
        let begun = inside(&settled(&app));
        app.press("backspace");
        let taken = inside(&settled(&app));
        for line in 2..=10 {
            app.press("shift+enter");
            app.type_text(&format!("Line {line}"));
        }
        let typed = settled(&app);
        app.press("enter");
        let sent = settled(&app);

        assert_eq!((begun, taken), (2, 1), "the box did not follow a line begun and taken away");
        assert_eq!(inside(&typed), usize::from(MESSAGE_LINES), "{typed}");
        assert!(in_order(&typed, &["╭", "Line 3", "Line 10", "╰"]) && !typed.contains("Line 2"), "{typed}");
        assert_eq!(inside(&sent), 1, "{sent}");
        assert!(sent.contains("Earlier answer"), "{sent}");
    }

    /// What the empty message box says to type is one row, cut at its end where the box is too narrow for it, and
    /// whole again once the terminal is wide enough.
    #[test]
    fn the_message_boxs_placeholder_is_one_row_cut_with_an_ellipsis_where_it_is_too_long() {
        let (app, _) = showing(16, 10, earlier());
        let inside = |frame: &str| frame.lines().filter(|row| row.trim_start().starts_with('│')).count();

        let narrow = settled(&app);
        app.resize(80, 10);
        let wide = settled(&app);

        assert!(narrow.contains("│ Message the… │"), "{narrow}");
        assert_eq!(inside(&narrow), 1, "{narrow}");
        assert!(wide.contains("│ Message the agent "), "{wide}");
    }

    /// A terminal too short for the message box hides it, and once there is room again the box is back with the
    /// keyboard, so what is typed goes in it, and the conversation is back above it.
    #[test]
    fn the_message_box_has_the_keyboard_again_once_there_is_room_for_it() {
        let (app, sent) = screen();
        app.resize(80, 3);
        settled(&app);
        app.resize(80, 20);
        settled(&app);
        app.type_text("Still here");
        let frame = settled(&app);
        app.press("enter");

        assert!(frame.contains("│ Still here"), "{frame}");
        assert!(
            in_order(&frame, &["Earlier question", "Earlier answer", "╭"]),
            "the conversation is not back:\n{frame}"
        );
        assert_eq!(unnamed(&sent.borrow()), [message(THREAD, "Still here")]);
    }

    /// While the link is down the page says so under its bar, and why, and that it is reconnecting; nothing is sent,
    /// and what is typed stays in the box. The list says it is reconnecting too.
    #[test]
    fn while_the_link_is_down_the_page_says_why_and_that_it_reconnects_and_a_message_stays_in_the_box() {
        let (app, sent) = asked();
        app.proxy().send(dropped()).unwrap();

        app.type_text("Are you there?");
        for key in ["enter", "escape", "ctrl+y", "ctrl+n"] {
            app.press(key);
        }
        let frame = settled(&app);
        app.press("ctrl+t");
        let list = settled(&app);

        assert!(sent.borrow().is_empty(), "sent {:?} while the link was down", sent.borrow());
        assert!(rows(&frame)[0].ends_with("· test reconnecting"), "{frame}");
        let said = [
            "No link to the daemon: the daemon closed the connection. Reconnecting; until",
            "then nothing is sent, and what you type stays in the box.",
        ];
        assert_eq!(rows(&frame)[2..4], said, "{frame}");
        assert!(frame.contains("│ Are you there?"), "the message left the box:\n{frame}");
        assert_eq!(rows(&list)[0], "Threads reconnecting", "{list}");
    }

    /// A link that will not come back says so, and why.
    #[test]
    fn a_link_that_will_not_come_back_says_so_and_why() {
        let (app, _) = showing(60, 20, earlier());
        let reason = "the daemon speaks protocol 99, and this nullcode speaks 7".to_owned();
        app.proxy().send(Disconnected { reason, retrying: false, unsent: Vec::new() }).unwrap();

        let frame = settled(&app);

        assert!(rows(&frame)[0].ends_with("· test disconnected"), "{frame}");
        let said = [
            "No link to the daemon, and nullcode will not reconnect:",
            "the daemon speaks protocol 99, and this nullcode speaks 7.",
            "Nothing is sent, and what you type stays in the box.",
        ];
        assert_eq!(rows(&frame)[2..5], said, "{frame}");
    }

    /// `thread` changed by `events`.
    fn changed(mut thread: Thread, events: &[ThreadEvent]) -> Thread {
        for event in events {
            thread.apply(event);
        }
        thread
    }

    /// The thread [`earlier`] once another exchange has happened in it.
    fn earlier_and_meanwhile() -> Thread {
        changed(
            earlier(),
            &[
                ThreadEvent::MessageWaiting {
                    item: ItemId(2),
                    text: "Asked meanwhile".to_owned(),
                    send_id: None,
                    selection: None,
                },
                ThreadEvent::TurnStarted { message: ItemId(2) },
                ThreadEvent::ItemStarted {
                    item: ItemId(3),
                    kind: ItemKind::AssistantText,
                    text: "Answered meanwhile".to_owned(),
                },
                ThreadEvent::ItemCompleted { item: ItemId(3) },
                ThreadEvent::TurnCompleted,
            ],
        )
    }

    /// Once the link is back the screen asks the new connection for the list and for each thread it follows, the one
    /// shown first; each, opened again, takes the place of what the screen held of it, so that what happened
    /// meanwhile shows, once, and a turn that ended meanwhile shows as ended; and the thread not shown shows so at
    /// once when it is gone back to.
    #[test]
    fn once_the_link_is_back_each_thread_followed_is_opened_again_and_shows_what_happened_meanwhile_once() {
        let (app, sent) = listing(80, 30, threads());
        app.press("ctrl+t");
        app.press("enter");
        app.proxy().send(DaemonMessage::Opened { thread: notes(4) }).unwrap();
        settled(&app);
        app.press("ctrl+t");
        for key in ["down", "down", "enter"] {
            app.press(key);
        }
        app.proxy().send(dropped()).unwrap();
        settled(&app);
        let sent_down = unnamed(&sent.borrow());
        app.proxy().send(Reconnected).unwrap();
        settled(&app);
        let sent_back = sent.borrow()[sent_down.len()..].to_vec();
        let answered = [ThreadEvent::Answered { item: ItemId(2), answer: Answer::Allow }, ThreadEvent::TurnCompleted];
        for message in [
            DaemonMessage::List { agents: vec!["test".to_owned()], threads: threads(), choosing: Vec::new() },
            DaemonMessage::Opened { thread: earlier_and_meanwhile() },
            DaemonMessage::Opened { thread: changed(notes(4), &answered) },
        ] {
            app.proxy().send(message).unwrap();
        }
        let shown = settled(&app);
        app.press("ctrl+t");
        app.press("enter");
        let other = settled(&app);

        // Going back to the thread shown asks the daemon only to look where its folder stands.
        let look = ClientMessage::Look { thread: ThreadId(1) };
        assert_eq!(sent_down, [ClientMessage::Open { thread: ThreadId(4) }, look]);
        let open = |id| ClientMessage::Open { thread: ThreadId(id) };
        assert_eq!(sent_back, [ClientMessage::List, open(1), open(4)]);
        let then = &sent.borrow()[sent_down.len() + sent_back.len()..];
        assert_eq!(then, [ClientMessage::Look { thread: ThreadId(4) }], "going back to the other asked for it again");
        assert!(in_order(&shown, &["Earlier answer", "Asked meanwhile", "Answered meanwhile"]), "{shown}");
        assert_eq!(shown.matches("Earlier answer").count(), 1, "{shown}");
        assert_eq!(shown.matches("Asked meanwhile").count(), 1, "{shown}");
        assert!(!shown.contains("No link"), "{shown}");
        assert_eq!(rows(&other)[0], "Write the notes · ~/project · test idle", "{other}");
        assert!(!other.contains("ctrl+y"), "the request that ended meanwhile still asks:\n{other}");
    }

    /// The thread [`earlier`] once its next turn has put `questions` to the user, as the item 3, which `replies`
    /// have been given to, in order.
    fn questioning(questions: Vec<Question>, replies: &[Reply]) -> Thread {
        let mut events = vec![
            ThreadEvent::MessageWaiting {
                item: ItemId(2),
                text: "Pick a date library".to_owned(),
                send_id: None,
                selection: None,
            },
            ThreadEvent::TurnStarted { message: ItemId(2) },
            ThreadEvent::Questioned { item: ItemId(3), questions },
        ];
        events.extend(replies.iter().map(|reply| ThreadEvent::Replied { item: ItemId(3), reply: reply.clone() }));
        changed(earlier(), &events)
    }

    /// A reply handed to the link that the daemon never took, whether the link wrote it or not, is let go without
    /// words, as an answer to a request is: once caught up the question still asks, the words typed are still in the
    /// box, and the keys reply again after their moment.
    #[test]
    fn a_reply_lost_as_the_link_drops_leaves_the_question_asking_and_the_words_in_the_box() {
        for written in [true, false] {
            let (app, sent) = questioned(80, 30, vec![library()]);
            app.type_text("Neither");
            for key in ["shift+tab", "ctrl+y"] {
                app.press(key);
            }
            let reply = sent.borrow().last().cloned().unwrap();
            let mut down = dropped();
            if !written {
                down.unsent = vec![reply.clone()];
            }
            app.proxy().send(down).unwrap();
            app.proxy().send(Reconnected).unwrap();
            app.proxy().send(DaemonMessage::Opened { thread: questioning(vec![library()], &[]) }).unwrap();
            let caught_up = settled(&app);
            app.press("ctrl+y");
            let sent_at_once = unnamed(&sent.borrow());
            app.advance(ARM_AFTER);
            let armed = settled(&app);
            app.press("ctrl+y");

            assert!(caught_up.contains("┃ ? Which library?\n"), "{caught_up}");
            assert!(caught_up.contains("┃   In your own words · Neither"), "{caught_up}");
            assert!(armed.contains("┃ › In your own words · Neither"), "{armed}");
            assert!(caught_up.contains("│ Neither"), "the words typed left the box:\n{caught_up}");
            assert_eq!(rows(&caught_up)[2], "┃ Earlier question", "the page says something of the reply:\n{caught_up}");
            let open = ClientMessage::Open { thread: THREAD };
            assert_eq!(sent_at_once, [reply.clone(), ClientMessage::List, open.clone()], "written: {written}");
            assert_eq!(
                unnamed(&sent.borrow()),
                [reply.clone(), ClientMessage::List, open, reply],
                "written: {written}"
            );
        }
    }

    /// Questions replied to while the link was down continue the copy held, and once caught up the next question
    /// asks, its mark on its first row, whatever row was marked before, and its keys act after their moment.
    #[test]
    fn questions_replied_to_while_the_link_was_down_show_the_next_once_caught_up_with_a_fresh_mark() {
        let (app, sent) = questioned(80, 30, vec![features(), library()]);
        for key in ["tab", "ctrl+y"] {
            app.press(key);
        }
        app.proxy().send(dropped()).unwrap();
        app.proxy().send(Reconnected).unwrap();
        let meanwhile = questioning(vec![features(), library()], &[Reply::Chose(vec![0])]);
        app.proxy().send(DaemonMessage::Opened { thread: meanwhile }).unwrap();
        let caught_up = settled(&app);
        app.press("ctrl+y");
        let sent_at_once = sent.borrow().len();
        app.advance(ARM_AFTER);
        let armed = settled(&app);
        app.press("ctrl+y");

        assert!(!caught_up.contains("no longer has"), "the copy held was let go:\n{caught_up}");
        assert!(in_order(&caught_up, &["Answered: Which features?", "  Dark mode", "? 2 of 2 · Which library?"]));
        assert!(armed.contains("┃ › date-fns · Small and modular"), "{armed}");
        assert_eq!(sent_at_once, 2, "a key acted the moment the thread was caught up");
        let reply = ClientMessage::Reply { thread: THREAD, item: ItemId(3), question: 1, reply: Reply::Chose(vec![0]) };
        assert_eq!(sent.borrow().last(), Some(&reply));
    }

    /// Until the thread shown is caught up on the new connection, which then follows it, nothing is sent to it, and
    /// the page says why; the keys that answer a request act once it has shown again for a moment.
    #[test]
    fn until_the_thread_shown_is_caught_up_nothing_is_sent_to_it_and_its_keys_act_after_their_moment() {
        let (app, sent) = asked();
        let mut thread = earlier();
        let asking = [
            waiting(2, "Take notes"),
            event(ThreadEvent::TurnStarted { message: ItemId(2) }),
            started(3, ItemKind::ToolCall, WRITE),
            asks(4, WRITE, Some(ItemId(3)), false),
            attached(4, inline(INPUT)),
        ];
        for message in asking {
            if let DaemonMessage::Event { event, .. } = message {
                thread.apply(&event);
            }
        }
        app.proxy().send(dropped()).unwrap();
        app.proxy().send(Reconnected).unwrap();
        settled(&app);
        app.type_text("Too soon");
        for key in ["enter", "escape", "ctrl+y"] {
            app.press(key);
        }
        let catching_up = settled(&app);
        let sent_catching_up = unnamed(&sent.borrow());
        app.proxy().send(DaemonMessage::Opened { thread }).unwrap();
        settled(&app);
        app.press("ctrl+y");
        let sent_at_once = sent.borrow().len();
        app.advance(ARM_AFTER);
        app.press("ctrl+y");
        app.press("enter");

        assert_eq!(sent_catching_up, [ClientMessage::List, ClientMessage::Open { thread: THREAD }]);
        assert_eq!(rows(&catching_up)[2], "Catching up with the daemon; nothing is sent until then.", "{catching_up}");
        assert!(catching_up.contains("│ Too soon"), "{catching_up}");
        assert_eq!(sent_at_once, 2, "an answer key acted the moment the thread was caught up");
        let allow = ClientMessage::Answer { thread: THREAD, item: ItemId(4), answer: Answer::Allow };
        let send = message(THREAD, "Too soon");
        assert_eq!(unnamed(&sent.borrow())[2..], [allow, send]);
    }

    /// A thread the daemon holds, numbered `id`, in `folder`, whose one message, `text`, has been answered.
    fn asked_in(id: u64, folder: &str, text: &str) -> Thread {
        let thread = Thread::new(ThreadId(id), "test", folder);
        changed(
            thread,
            &[
                ThreadEvent::MessageWaiting { item: ItemId(0), text: text.to_owned(), send_id: None, selection: None },
                ThreadEvent::TurnStarted { message: ItemId(0) },
                ThreadEvent::ItemStarted { item: ItemId(1), kind: ItemKind::AssistantText, text: "Its answer".into() },
                ThreadEvent::ItemCompleted { item: ItemId(1) },
                ThreadEvent::TurnCompleted,
            ],
        )
    }

    /// What the page says under its bar, its rows joined as [`wrapped`] broke them: between words, or after a slash.
    fn under_bar(frame: &str) -> String {
        // A thread's session row, which for the threads here says no more than that their limits are not yet known.
        let session = |row: &&str| row.trim().starts_with("limits:");
        let rows: Vec<&str> =
            frame.lines().skip(1).skip_while(session).take_while(|row| !row.trim().is_empty()).collect();
        let rows: Vec<String> = rows
            .iter()
            .take_while(|row| !row.contains('┃') && !row.contains('╭'))
            .map(|row| row.trim().to_owned())
            .collect();
        rows.join(" ").replace("/ ", "/")
    }

    /// The screen once the link has dropped and come back, and the new connection has listed `threads`.
    fn back(app: &TestApp, threads: Vec<nullcode_protocol::ThreadSummary>) {
        app.proxy().send(dropped()).unwrap();
        app.proxy().send(Reconnected).unwrap();
        app.proxy()
            .send(DaemonMessage::List { agents: vec!["test".to_owned()], threads, choosing: Vec::new() })
            .unwrap();
    }

    /// A daemon back on the same socket with another store numbers its own threads as the last did. What it opens
    /// as the thread shown, but that does not go on from it, is another thread: the screen lets its copy go and says
    /// so, sends nothing to the other, and keeps what was typed, which ctrl+r puts in the box of the new thread its
    /// page becomes, where the one let go worked; the other shows, as a thread never opened, once chosen in the list.
    #[test]
    fn a_thread_the_daemon_opens_again_that_does_not_go_on_from_the_one_shown_is_another_and_takes_nothing() {
        let elsewhere = || asked_in(1, "/srv/other", "Another store's question");
        let listed = || vec![summary(1, "/srv/other", "Another store's question", ThreadState::Idle)];
        let (app, sent) = screen();
        app.type_text("Typed for the earlier thread");
        back(&app, listed());
        app.proxy().send(DaemonMessage::Opened { thread: elsewhere() }).unwrap();
        let let_go = settled(&app);
        app.press("ctrl+r");
        app.press("enter");
        let sent_then = unnamed(&sent.borrow());

        assert_eq!(rows(&let_go)[0], "new thread · ~/project · test idle", "{let_go}");
        let gone = "what it holds as thread 1 is another conversation, in /srv/other";
        let said = format!(
            "The daemon no longer has this thread: {gone}. Enter starts a new thread here. Kept: what you had typed \
             for the thread “Earlier question”, in ~/project, which the daemon no longer has ({gone}). ctrl+r puts it \
             in the box."
        );
        assert_eq!(under_bar(&let_go), said, "{let_go}");
        assert!(!let_go.contains("│ Typed for the earlier thread"), "{let_go}");
        assert!(!let_go.contains("Earlier answer") && !let_go.contains("Another store's"), "{let_go}");
        let open = ClientMessage::Open { thread: THREAD };
        assert_eq!(sent_then, [ClientMessage::List, open, start(Some("test"), PROJECT)]);

        let (app, sent) = screen();
        app.type_text("Typed for the earlier thread");
        back(&app, listed());
        app.proxy().send(DaemonMessage::Opened { thread: elsewhere() }).unwrap();
        settled(&app);
        app.press("ctrl+t");
        app.press("enter");
        let other = settled(&app);
        app.press("enter");

        assert_eq!(rows(&other)[0], "Another store's question · /srv/other · test idle", "{other}");
        assert!(other.contains("Its answer") && !other.contains("Earlier answer"), "{other}");
        assert!(!other.contains("│ Typed for"), "what was typed for the thread let go went to another:\n{other}");
        let (open, look) = (ClientMessage::Open { thread: THREAD }, ClientMessage::Look { thread: THREAD });
        assert_eq!(
            unnamed(&sent.borrow()),
            [ClientMessage::List, open, look],
            "choosing the other asks only where it stands"
        );
    }

    /// A thread the daemon says it does not have is forgotten: what was typed for it is kept, it is never asked for
    /// again by itself, and a thread the daemon later gives its number is that thread,
    /// asked for once on each new connection.
    #[test]
    fn a_thread_the_daemon_does_not_have_is_forgotten_and_its_number_is_free_for_a_thread_of_the_daemons() {
        let (app, sent) = screen();
        app.type_text("Typed for the earlier thread");
        back(&app, Vec::new());
        app.proxy().send(DaemonMessage::Refused { reason: "this daemon has no thread 1".to_owned() }).unwrap();
        let forgotten = settled(&app);
        app.proxy().send(listed(summary(1, PROJECT, "Made anew", ThreadState::Idle))).unwrap();
        app.press("ctrl+t");
        app.press("enter");
        let chosen = settled(&app);
        app.proxy().send(DaemonMessage::Opened { thread: asked_in(1, PROJECT, "Made anew") }).unwrap();
        let opened = settled(&app);
        let before = sent.borrow().len();
        back(&app, Vec::new());
        settled(&app);

        let said = "The daemon no longer has this thread: this daemon has no thread 1. Enter starts a new thread here.";
        assert!(under_bar(&forgotten).starts_with(said), "{forgotten}");
        assert!(under_bar(&forgotten).contains("Kept: what you had typed for the thread “Earlier question”"));
        assert!(!forgotten.contains("Earlier answer"), "{forgotten}");
        assert!(!chosen.contains("Earlier answer"), "the thread forgotten showed for the daemon's:\n{chosen}");
        assert_eq!(rows(&opened)[0], "Made anew · ~/project · test idle", "{opened}");
        let open = ClientMessage::Open { thread: THREAD };
        assert_eq!(unnamed(&sent.borrow())[..before], [ClientMessage::List, open.clone(), open.clone()]);
        assert_eq!(unnamed(&sent.borrow())[before..], [ClientMessage::List, open]);
    }

    /// The changes are about the thread shown, so whatever takes the thread away takes them too: on reconnecting,
    /// a daemon that no longer has the thread, or holds another conversation under its number, has the explanation
    /// show at once, in their place.
    #[test]
    fn the_changes_go_when_their_thread_goes() {
        let other = Thread::new(THREAD, "test", "/srv/other");
        for (answer, why) in [
            (
                DaemonMessage::Refused { reason: "this daemon has no thread 1".to_owned() },
                "this daemon has no thread 1",
            ),
            (DaemonMessage::Opened { thread: other }, "what it holds as thread 1 is another conversation"),
        ] {
            let (app, _) = screen();
            app.press("ctrl+o");
            let changes = settled(&app);
            back(&app, Vec::new());
            app.proxy().send(answer).unwrap();
            let gone = settled(&app);

            assert!(rows(&changes)[0].starts_with("Changes"), "{changes}");
            assert!(!rows(&gone)[0].starts_with("Changes"), "the changes stayed:\n{gone}");
            let said = format!("The daemon no longer has this thread: {why}");
            assert!(under_bar(&gone).starts_with(&said), "{gone}");
        }
    }

    /// A thread the daemon starts with the number of one it no longer has is followed once, as it is the only one.
    #[test]
    fn a_thread_started_with_the_number_of_one_forgotten_is_asked_for_once_on_the_next_connection() {
        let (app, sent) = screen();
        app.type_text("Typed for the earlier thread");
        back(&app, Vec::new());
        app.proxy().send(DaemonMessage::Refused { reason: "this daemon has no thread 1".to_owned() }).unwrap();
        settled(&app);
        app.press("ctrl+r");
        app.press("enter");
        app.proxy().send(DaemonMessage::Opened { thread: Thread::new(THREAD, "test", PROJECT) }).unwrap();
        settled(&app);
        let before = sent.borrow().len();
        back(&app, Vec::new());
        settled(&app);

        let first = message(THREAD, "Typed for the earlier thread");
        assert_eq!(unnamed(&sent.borrow())[before - 2..before], [start(Some("test"), PROJECT), first]);
        assert_eq!(unnamed(&sent.borrow())[before..], [ClientMessage::List, ClientMessage::Open { thread: THREAD }]);
    }

    /// What was typed for a thread followed and not shown that the daemon no longer has is kept, which the page shown
    /// says, naming whose it was, and goes in its box only by ctrl+r.
    #[test]
    fn what_was_typed_for_a_thread_not_shown_that_the_daemon_no_longer_has_is_kept_and_the_page_shown_says_so() {
        let (app, sent) = listing(80, 30, threads());
        app.press("ctrl+t");
        app.press("enter");
        app.proxy().send(DaemonMessage::Opened { thread: notes(4) }).unwrap();
        settled(&app);
        app.type_text("Typed for the notes");
        app.press("ctrl+t");
        for key in ["down", "down", "enter"] {
            app.press(key);
        }
        app.type_text("Typed here");
        back(&app, threads());
        app.proxy().send(DaemonMessage::Opened { thread: earlier() }).unwrap();
        app.proxy().send(DaemonMessage::Refused { reason: "this daemon has no thread 4".to_owned() }).unwrap();
        let frame = settled(&app);
        app.press("ctrl+r");
        let taken = settled(&app);

        assert_eq!(rows(&frame)[0], "Earlier question · ~/project · test idle", "{frame}");
        let said = "Kept: what you had typed for the thread “Write the notes”, in ~/project, which the daemon no longer \
                    has (this daemon has no thread 4). ctrl+r puts it in the box.";
        assert_eq!(under_bar(&frame), said, "{frame}");
        assert!(!frame.contains("│ Typed for the notes") && frame.contains("│ Typed here"), "{frame}");
        assert!(in_order(&taken, &["│ Typed for the notes", "│ Typed here"]), "{taken}");
        assert_eq!(sent.borrow().iter().filter(|sent| matches!(sent, ClientMessage::Send { .. })).count(), 0);
    }

    /// A message the user submits that the connection, already ended, does not take, and one the link tells back it
    /// never wrote whole, wait for the link to come back, and are sent then, each once, by the name it was first sent
    /// with; nothing is back in the box, and the page says nothing of them.
    #[test]
    fn a_message_the_link_did_not_send_is_sent_again_by_its_name_once_the_link_is_back() {
        let (app, sent) = screen();
        link_takes(false);
        app.type_text("Not taken");
        app.press("enter");
        link_takes(true);
        app.type_text("Typed after");
        app.proxy().send(dropped()).unwrap();
        let down = settled(&app);
        app.proxy().send(Reconnected).unwrap();
        app.proxy().send(DaemonMessage::Opened { thread: earlier() }).unwrap();
        let caught_up = settled(&app);

        assert!(!down.contains("Not taken") && down.contains("│ Typed after"), "{down}");
        assert_eq!(
            unnamed(&sent.borrow()),
            [ClientMessage::List, ClientMessage::Open { thread: THREAD }, message(THREAD, "Not taken")]
        );
        assert!(!caught_up.contains("Not taken") && !caught_up.contains("Not sent"), "{caught_up}");

        let (app, sent) = screen();
        app.type_text("Taken, not written");
        app.press("enter");
        let unsent = vec![sent.borrow()[0].clone()];
        app.proxy().send(Disconnected { unsent: unsent.clone(), ..dropped() }).unwrap();
        let told = settled(&app);
        app.proxy().send(Reconnected).unwrap();
        app.proxy().send(DaemonMessage::Opened { thread: earlier() }).unwrap();
        settled(&app);

        assert!(!told.contains("Taken, not written") && !told.contains("Not sent"), "{told}");
        assert_eq!(
            sent.borrow()[1..],
            [ClientMessage::List, ClientMessage::Open { thread: THREAD }, unsent[0].clone()]
        );
    }

    /// A message written to a connection that dropped before the daemon showed it took it is taken if the thread,
    /// once caught up, holds a message of its name, and else is sent again by that name, which the daemon takes once
    /// however many times it comes. A message of the same text that another client sent does not pass for it.
    #[test]
    fn a_message_the_daemon_had_not_shown_it_took_as_the_link_dropped_is_sent_again_unless_the_thread_holds_its_name() {
        let asked = |held: &dyn Fn(SendId) -> Option<SendId>| {
            let (app, sent) = screen();
            app.type_text("Asked as it dropped");
            app.press("enter");
            let ClientMessage::Send { send_id, .. } = sent.borrow()[0] else { panic!("{:?}", sent.borrow()) };
            app.proxy().send(dropped()).unwrap();
            app.proxy().send(Reconnected).unwrap();
            let waiting = ThreadEvent::MessageWaiting {
                item: ItemId(2),
                text: "Asked as it dropped".to_owned(),
                send_id: held(send_id),
                selection: None,
            };
            app.proxy().send(DaemonMessage::Opened { thread: changed(earlier(), &[waiting]) }).unwrap();
            let frame = settled(&app);
            let again = sent.borrow()[3..].to_vec();
            (frame, send_id, again)
        };
        let (taken, _, sent_again) = asked(&Some);
        let (anothers, send_id, sent_after_anothers) = asked(&|_| Some(SendId::new().unwrap()));
        let (unnamed_one, unnamed_id, sent_after_unnamed) = asked(&|_| None);

        assert_eq!(sent_again, [], "a message the thread holds was sent again");
        assert_eq!(taken.matches("Asked as it dropped").count(), 1, "{taken}");
        let again = |send_id| ClientMessage::Send {
            thread: THREAD,
            text: "Asked as it dropped".to_owned(),
            send_id,
            selection: None,
        };
        assert_eq!(sent_after_anothers, [again(send_id)], "another's message of the same text passed for it");
        assert_eq!(sent_after_unnamed, [again(unnamed_id)], "an unnamed message of the same text passed for it");
        for frame in [&taken, &anothers, &unnamed_one] {
            assert!(!frame.contains("│ Asked as it dropped"), "the message is back in the box:\n{frame}");
        }
    }

    /// A message the daemon could not keep, which it says it did not take, is back in the box at once, saying so, and
    /// waits on nothing more: it is not sent again once the link is back, nor given back a second time.
    #[test]
    fn a_message_the_daemon_could_not_keep_is_back_in_the_box_saying_so_and_is_not_sent_again() {
        let (app, sent) = screen();
        app.type_text("Not kept");
        app.press("enter");
        let ClientMessage::Send { send_id, .. } = sent.borrow()[0] else { panic!("{:?}", sent.borrow()) };
        let reason = "File too large (os error 27)".to_owned();
        app.proxy().send(DaemonMessage::NotKept { thread: THREAD, send_id, reason }).unwrap();
        let told = settled(&app);
        app.proxy().send(dropped()).unwrap();
        app.proxy().send(Reconnected).unwrap();
        app.proxy().send(DaemonMessage::Opened { thread: earlier() }).unwrap();
        let caught_up = settled(&app);
        app.proxy().send(Disconnected { retrying: false, ..dropped() }).unwrap();
        let ended = settled(&app);

        assert!(told.contains("│ Not kept"), "{told}");
        let said = "Not taken, as the daemon could not keep it: File too large (os error 27). It is in the box.";
        assert!(rows(&told).join(" ").contains(said), "{told}");
        assert_eq!(unnamed(&sent.borrow()[1..]), [ClientMessage::List, ClientMessage::Open { thread: THREAD }]);
        for frame in [&caught_up, &ended] {
            assert_eq!(frame.matches("Not kept").count(), 1, "{frame}");
            assert!(!frame.contains("may have arrived") && !frame.contains("It may"), "{frame}");
        }
    }

    /// A message back in the box that leaves it, deleted by hand or sent as the words of a reply, is no longer said to
    /// be there: should its first sending arrive after all, the page says what the box holds is the user's.
    #[test]
    fn a_message_back_in_the_box_that_leaves_it_is_no_longer_said_to_be_there() {
        let said = "Not taken, as the daemon could not keep it: File too large (os error 27). It is in the box.";
        for replied in [false, true] {
            let (app, sent) = questioned(80, 30, vec![library()]);
            app.type_text("Not kept");
            app.press("enter");
            let ClientMessage::Send { send_id, .. } = sent.borrow()[0] else { panic!("{:?}", sent.borrow()) };
            let reason = "File too large (os error 27)".to_owned();
            app.proxy().send(DaemonMessage::NotKept { thread: THREAD, send_id, reason }).unwrap();
            let back = settled(&app);
            if replied {
                for key in ["shift+tab", "ctrl+y"] {
                    app.press(key);
                }
                let Some(ClientMessage::Reply { reply, .. }) = sent.borrow().last().cloned() else {
                    panic!("{:?}", sent.borrow())
                };
                app.proxy().send(event(ThreadEvent::Replied { item: ItemId(3), reply })).unwrap();
            } else {
                for key in ["super+a", "backspace"] {
                    app.press(key);
                }
            }
            let gone = settled(&app);
            let waiting = ThreadEvent::MessageWaiting {
                item: ItemId(4),
                text: "Not kept".to_owned(),
                send_id: Some(send_id),
                selection: None,
            };
            app.proxy().send(event(waiting)).unwrap();
            let arrived = settled(&app);

            let at = format!("replied: {replied}");
            assert!(rows(&back).join(" ").contains(said), "{at}\n{back}");
            assert!(!gone.contains("│ Not kept"), "{at}\n{gone}");
            assert!(!rows(&gone).join(" ").contains("It is in the box"), "{at}\n{gone}");
            assert!(rows(&arrived).join(" ").contains(DELIVERED_AS_FIRST_SENT), "{at}\n{arrived}");
        }
    }

    /// Once a message is back in the box, what is typed is new text, after it, and Enter sends the message again by its
    /// own name and what was typed as a message of its own, whatever the message ends in: spaces, typed as a message,
    /// or a line break, typed as a new thread's first message.
    #[test]
    fn what_is_typed_once_a_message_is_back_in_the_box_is_new_text_after_it() {
        for first in [false, true] {
            let (app, sent, thread) = match first {
                false => {
                    let (app, sent) = screen();
                    app.type_text("Ends in spaces  ");
                    app.press("enter");
                    (app, sent, THREAD)
                }
                true => {
                    let (app, sent) = new_thread(Some("test"), PROJECT);
                    app.type_text("Ends in a line break");
                    app.press("shift+enter");
                    app.press("enter");
                    let ClientMessage::Start { send_id, .. } = sent.borrow()[0] else { panic!("{:?}", sent.borrow()) };
                    let thread = Thread { started_by: Some(send_id), ..Thread::new(ThreadId(7), "test", PROJECT) };
                    app.proxy().send(DaemonMessage::Opened { thread }).unwrap();
                    settled(&app);
                    (app, sent, ThreadId(7))
                }
            };
            let typed = sent.borrow().last().cloned().unwrap();
            let ClientMessage::Send { send_id, ref text, .. } = typed else { panic!("{:?}", sent.borrow()) };
            let ends = if first { "Ends in a line break\n" } else { "Ends in spaces  " };
            assert_eq!(text, ends);
            let reason = "File too large (os error 27)".to_owned();
            app.proxy().send(DaemonMessage::NotKept { thread, send_id, reason }).unwrap();
            settled(&app);
            let before = sent.borrow().len();
            app.type_text("New");
            let typed_after = settled(&app);
            app.press("enter");

            let at = format!("first: {first}");
            assert!(rows(&typed_after).join(" ").contains("It is in the box"), "{at}\n{typed_after}");
            assert!(in_order(&typed_after, &["│ Ends in", "│ New"]), "{at}\n{typed_after}");
            let again = sent.borrow()[before..].to_vec();
            assert!(
                again.first() == Some(&typed),
                "the message back in the box was not sent again as itself: {again:?}"
            );
            assert_eq!(unnamed(&again[1..]), [message(thread, "New")], "{at}");
        }
    }

    /// A message that comes back while what changed in the thread's folder shows in the page's place is back in the
    /// box the thread is given back with, as one that comes back while the page shows is: above what was typed, said
    /// to be there, the cursor after it, and sent again by its own name.
    #[test]
    fn a_message_back_while_the_changes_show_is_in_the_box_the_thread_is_given_back_with() {
        let (app, sent) = screen();
        app.type_text("Not kept");
        app.press("enter");
        let first = sent.borrow()[0].clone();
        let ClientMessage::Send { send_id, .. } = first else { panic!("{:?}", sent.borrow()) };
        app.type_text("Half typed");
        app.press("ctrl+o");
        let reason = "File too large (os error 27)".to_owned();
        app.proxy().send(DaemonMessage::NotKept { thread: THREAD, send_id, reason }).unwrap();
        let covered = settled(&app);
        app.press("ctrl+o");
        let given_back = settled(&app);
        let before = sent.borrow().len();
        app.type_text("New: ");
        app.press("enter");

        assert!(rows(&covered)[0].starts_with("Changes"), "{covered}");
        assert!(in_order(&given_back, &["│ Not kept", "│ Half typed"]), "{given_back}");
        assert!(rows(&given_back).join(" ").contains("It is in the box"), "{given_back}");
        let again = sent.borrow()[before..].to_vec();
        assert!(again.first() == Some(&first), "the message back in the box was not sent again as itself: {again:?}");
        assert_eq!(unnamed(&again[1..]), [message(THREAD, "New: Half typed")]);
    }

    /// A message that comes back while the thread's terminal shows in the page's place is back in the box the thread
    /// is given back with, as one that comes back while the page shows is; and the keys pressed meanwhile, as the
    /// terminal opens and once it has, go to the terminal and none to the box.
    #[test]
    fn a_message_back_while_the_terminal_shows_is_in_the_box_the_thread_is_given_back_with() {
        let (app, sent) = screen();
        app.type_text("Not kept");
        app.press("enter");
        let first = sent.borrow()[0].clone();
        let ClientMessage::Send { send_id, .. } = first else { panic!("{:?}", sent.borrow()) };
        app.type_text("Half typed");
        app.press("ctrl+]");
        app.type_text("ls");
        let reason = "File too large (os error 27)".to_owned();
        app.proxy().send(DaemonMessage::NotKept { thread: THREAD, send_id, reason }).unwrap();
        settled(&app);
        let screen = Bytes::from(&b"$ "[..]);
        let event =
            TerminalEvent::Screen { terminal: TerminalId(5), size: TerminalSize { cols: 80, rows: 19 }, screen };
        app.proxy().send(DaemonMessage::Terminal { thread: THREAD, following: 1, event }).unwrap();
        settled(&app);
        app.type_text("pwd");
        let covered = settled(&app);
        app.press("ctrl+]");
        let given_back = settled(&app);
        let before = sent.borrow().len();
        app.type_text("New: ");
        app.press("enter");

        assert!(rows(&covered)[0].starts_with("terminal"), "{covered}");
        let typed: Vec<u8> = (sent.borrow()[..before].iter())
            .filter_map(|message| match message {
                ClientMessage::TerminalInput { bytes, .. } => Some(bytes.0.clone()),
                _ => None,
            })
            .flatten()
            .collect();
        assert_eq!(typed, b"lspwd");
        assert!(in_order(&given_back, &["│ Not kept", "│ Half typed"]), "{given_back}");
        assert!(rows(&given_back).join(" ").contains("It is in the box"), "{given_back}");
        let again = sent.borrow()[before..].to_vec();
        assert!(again.first() == Some(&first), "the message back in the box was not sent again as itself: {again:?}");
        assert_eq!(unnamed(&again[1..]), [message(THREAD, "New: Half typed")]);
    }

    /// The box gives back exactly the text it gave, of every kind it holds, so that a message put back in it, whose
    /// text was read from a box, is known there as itself and goes on being the message it was. A carriage return set
    /// into it comes back as a line break, and is never in what a box gives.
    #[test]
    fn the_box_gives_back_exactly_the_text_it_gave() {
        let app = TestApp::new(40, 10);
        let message = Textarea::new(app.app());
        let exact = ["a\tb", "界 e\u{0301} 🙂", "trailing  ", "line\n", "\n\n", "", "a\x07b"];
        for text in exact {
            message.set_text(text);
            assert_eq!(message.text(), text);
        }
        for (set, held) in [("a\rb", "a\nb"), ("a\r\nb", "a\nb")] {
            message.set_text(set);
            assert_eq!(message.text(), held);
            message.set_text(held);
            assert_eq!(message.text(), held);
        }
    }

    /// What the page says of the messages back in the box for one reason is said of as many as the box holds as they
    /// came back: "it" of one, and "they" of more, whichever of them has left it since.
    #[test]
    fn what_the_page_says_of_messages_back_in_the_box_is_said_of_as_many_as_are_there() {
        let (app, sent) = screen();
        for text in ["First back", "Second back"] {
            app.type_text(text);
            app.press("enter");
        }
        let first_sent = sent.borrow().clone();
        for message in &first_sent {
            let ClientMessage::Send { send_id, .. } = message else { panic!("{first_sent:?}") };
            let reason = "File too large (os error 27)".to_owned();
            app.proxy().send(DaemonMessage::NotKept { thread: THREAD, send_id: *send_id, reason }).unwrap();
        }
        let both = settled(&app);
        app.press("backspace");
        app.type_text(" changed");
        let one = settled(&app);
        let (app, _) = screen();
        for text in ["First asked", "Second asked"] {
            app.type_text(text);
            app.press("enter");
        }
        app.proxy().send(Disconnected { retrying: false, ..dropped() }).unwrap();
        let never_known = settled(&app);

        let said = |frame: &str| rows(frame).join(" ");
        let them = "Not taken, as the daemon could not keep them: File too large (os error 27). They are in the box.";
        assert!(said(&both).contains(them) && !said(&both).contains("It is in"), "{both}");
        let it = "Not taken, as the daemon could not keep it: File too large (os error 27). It is in the box.";
        assert!(said(&one).contains(it) && !said(&one).contains("They are"), "{one}");
        let them = "The link to the daemon dropped before the daemon showed it took what is back in the box, and \
                    nullcode will not reconnect to see whether it did. They may have arrived, so look before sending \
                    them again.";
        assert!(in_order(&never_known, &["│ First asked", "│ Second asked"]), "{never_known}");
        assert!(said(&never_known).contains(them), "{never_known}");
    }

    /// Messages back in the box one after the other are there in the order they were first sent, above what was typed
    /// meanwhile, and each is still the message it was: Enter sends each again by its own name, in that order, and what
    /// was typed below them as a message of its own.
    #[test]
    fn messages_back_in_the_box_keep_their_order_and_their_names_and_enter_sends_each_as_itself() {
        let (app, sent) = screen();
        for text in ["First back", "Second back"] {
            app.type_text(text);
            app.press("enter");
        }
        app.type_text("Typed meanwhile");
        let first_sent = sent.borrow().clone();
        for message in &first_sent {
            let ClientMessage::Send { send_id, .. } = message else { panic!("{first_sent:?}") };
            let reason = "File too large (os error 27)".to_owned();
            app.proxy().send(DaemonMessage::NotKept { thread: THREAD, send_id: *send_id, reason }).unwrap();
        }
        let back = settled(&app);
        app.press("enter");
        let sent_again = settled(&app);

        assert!(in_order(&back, &["│ First back", "│ Second back", "│ Typed meanwhile"]), "{back}");
        let again = sent.borrow()[first_sent.len()..].to_vec();
        assert!(again[..2] == first_sent, "the messages back in the box were not sent again as themselves");
        assert_eq!(unnamed(&again[2..]), [message(THREAD, "Typed meanwhile")]);
        let ClientMessage::Send { send_id: typed, .. } = again[2] else { panic!("{again:?}") };
        assert!(
            first_sent.iter().all(|first| !matches!(first, ClientMessage::Send { send_id, .. } if *send_id == typed))
        );
        assert!(!sent_again.contains("│ First") && !sent_again.contains("could not keep it"), "{sent_again}");
    }

    /// A thread kept before starts were named carries no name of its start to be known by, so what the screen has
    /// yet to see it take is not sent to it again: once the link is back and the thread opened again, it is back in
    /// the box, in the order sent, saying it may have arrived where any of it may have.
    #[test]
    fn a_thread_kept_before_starts_were_named_is_sent_nothing_again_and_what_it_has_yet_to_take_is_back_in_the_box() {
        let kept_before = || Thread { started_by: None, ..earlier() };
        let (app, sent) = showing(80, 20, kept_before());
        app.type_text("Written as it dropped");
        app.press("enter");
        link_takes(false);
        app.type_text("Never written");
        app.press("enter");
        link_takes(true);
        app.proxy().send(dropped()).unwrap();
        app.proxy().send(Reconnected).unwrap();
        app.proxy().send(DaemonMessage::Opened { thread: kept_before() }).unwrap();
        let frame = settled(&app);

        let open = ClientMessage::Open { thread: THREAD };
        assert_eq!(unnamed(&sent.borrow()[1..]), [ClientMessage::List, open], "something was sent again");
        assert_eq!(rows(&frame)[0], "Earlier question · ~/project · test idle", "{frame}");
        assert!(in_order(&frame, &["│ Written as it dropped", "│ Never written"]), "{frame}");
        let said = "The link to the daemon dropped before the daemon showed it took what is back in the box, and the \
                    thread does not hold it. It may still arrive, so look before sending it again.";
        assert!(rows(&frame).join(" ").contains(said), "{frame}");
    }

    /// A new thread's first message, sent once the daemon had started it, that the daemon had not shown it took as
    /// the link dropped, is sent again by its name once the thread, caught up, shows it has yet to take it.
    #[test]
    fn a_new_threads_first_message_cut_off_by_a_drop_is_sent_again_once_the_thread_shows_it_never_came() {
        let (app, sent) = new_thread(Some("test"), PROJECT);
        app.type_text("Hello");
        app.press("enter");
        let ClientMessage::Start { send_id, .. } = sent.borrow()[0] else { panic!("{:?}", sent.borrow()) };
        let started = || Thread { started_by: Some(send_id), ..Thread::new(ThreadId(7), "test", PROJECT) };
        app.proxy().send(DaemonMessage::Opened { thread: started() }).unwrap();
        settled(&app);
        app.proxy().send(dropped()).unwrap();
        app.proxy().send(Reconnected).unwrap();
        app.proxy().send(DaemonMessage::Opened { thread: started() }).unwrap();
        let frame = settled(&app);

        let sent = sent.borrow();
        assert_eq!(unnamed(&sent[1..2]), [message(ThreadId(7), "Hello")]);
        assert_eq!(sent[2..], [ClientMessage::List, ClientMessage::Open { thread: ThreadId(7) }, sent[1].clone()]);
        assert!(!frame.contains("│ Hello"), "the first message is back in the box:\n{frame}");
    }

    /// The daemon's whole thread, as a client that fell behind is sent it, settles what was handed to the daemon as
    /// every other copy of a thread does: a message it holds by its name was taken, and is no longer waited on, so a
    /// link that then drops for good gives nothing back.
    #[test]
    fn a_snapshot_settles_what_was_handed_to_the_daemon_as_a_catch_up_does() {
        let (app, sent) = screen();
        app.type_text("Asked before falling behind");
        app.press("enter");
        let ClientMessage::Send { send_id, .. } = sent.borrow()[0] else { panic!("{:?}", sent.borrow()) };
        let answered = changed(
            earlier(),
            &[
                ThreadEvent::MessageWaiting {
                    item: ItemId(2),
                    text: "Asked before falling behind".to_owned(),
                    send_id: Some(send_id),
                    selection: None,
                },
                ThreadEvent::TurnStarted { message: ItemId(2) },
                ThreadEvent::ItemStarted { item: ItemId(3), kind: ItemKind::AssistantText, text: "Its answer".into() },
                ThreadEvent::ItemCompleted { item: ItemId(3) },
                ThreadEvent::TurnCompleted,
            ],
        );
        app.proxy().send(DaemonMessage::Snapshot { thread: answered }).unwrap();
        let caught_up = settled(&app);
        app.proxy().send(Disconnected { retrying: false, ..dropped() }).unwrap();
        let ended = settled(&app);

        assert_eq!(caught_up.matches("Asked before falling behind").count(), 1, "{caught_up}");
        assert!(caught_up.contains("Its answer"), "{caught_up}");
        assert!(!ended.contains("│ Asked before"), "a message the snapshot settled was given back:\n{ended}");
        assert!(!rows(&ended).join(" ").contains("It may have arrived"), "{ended}");
    }

    /// A link that will not come back can never show whether the daemon took what it was last handed, so that goes
    /// back in its box at once, saying so.
    #[test]
    fn a_link_refused_for_good_gives_back_what_the_daemon_had_not_shown_it_took() {
        let (app, _) = screen();
        app.type_text("Asked as it dropped");
        app.press("enter");
        app.proxy().send(dropped()).unwrap();
        let reason = "the daemon speaks protocol 99, and this nullcode speaks 7".to_owned();
        app.proxy().send(Disconnected { reason, retrying: false, unsent: Vec::new() }).unwrap();
        let frame = settled(&app);

        assert!(frame.contains("│ Asked as it dropped"), "{frame}");
        let said = "The link to the daemon dropped before the daemon showed it took what is back in the box, and \
                    nullcode will not reconnect to see whether it did. It may have arrived, so look before sending it \
                    again.";
        assert!(rows(&frame).join(" ").contains(said), "{frame}");
    }

    /// Messages the link never wrote whole are sent again in the order they were first sent, and, once the link will
    /// not come back, are back in the box in that order.
    #[test]
    fn messages_the_link_did_not_send_are_sent_again_or_come_back_in_the_order_they_were_sent() {
        let sent_twice = |gone_for_good: bool| {
            let (app, sent) = screen();
            for text in ["First sent", "Second sent"] {
                app.type_text(text);
                app.press("enter");
            }
            let unsent = sent.borrow().clone();
            app.proxy().send(Disconnected { unsent: unsent.clone(), ..dropped() }).unwrap();
            if gone_for_good {
                app.proxy().send(Disconnected { retrying: false, ..dropped() }).unwrap();
            } else {
                app.proxy().send(Reconnected).unwrap();
                app.proxy().send(DaemonMessage::Opened { thread: earlier() }).unwrap();
            }
            let frame = settled(&app);
            let again = sent.borrow()[unsent.len()..].to_vec();
            (frame, unsent, again)
        };
        let (_, unsent, again) = sent_twice(false);
        let (frame, _, _) = sent_twice(true);

        assert_eq!(again[2..], unsent);
        assert!(in_order(&frame, &["│ First sent", "│ Second sent"]), "{frame}");
        assert!(frame.contains("Not sent, as the link to the daemon dropped: they are in the box."), "{frame}");
    }

    /// What was typed for a thread the daemon no longer has is kept by the screen, whatever shows as it is let go and
    /// wherever the user goes next, until the user puts it in a box: the list, a thread chosen there, a new thread.
    #[test]
    fn what_was_typed_for_a_thread_let_go_behind_the_list_is_kept_wherever_the_user_goes_next() {
        let kept = "Kept: what you had typed for the thread “Earlier question”, in ~/project, which the daemon no \
                    longer has (this daemon has no thread 1). ctrl+r puts it in the box.";
        for next in ["enter", "n"] {
            let (app, _) = screen();
            app.type_text("Typed for the earlier thread");
            app.press("ctrl+t");
            back(&app, vec![summary(2, "/srv/site", "Deploy the site", ThreadState::Idle)]);
            app.proxy().send(DaemonMessage::Refused { reason: "this daemon has no thread 1".to_owned() }).unwrap();
            settled(&app);
            app.press(next);
            if next == "enter" {
                app.proxy()
                    .send(DaemonMessage::Opened { thread: asked_in(2, "/srv/site", "Deploy the site") })
                    .unwrap();
            }
            let elsewhere = settled(&app);
            app.press("ctrl+r");
            let taken = settled(&app);

            assert!(under_bar(&elsewhere).contains(kept), "{next}:\n{elsewhere}");
            assert!(keys(&elsewhere).contains("ctrl+r kept"), "{next}:\n{elsewhere}");
            assert!(taken.contains("│ Typed for the earlier thread"), "{next}:\n{taken}");
            assert!(!taken.contains("Kept:"), "{next}:\n{taken}");
            let said = "In the box: what you had typed for the thread “Earlier question”, in ~/project, which the \
                        daemon no longer has (this daemon has no thread 1).";
            assert!(under_bar(&taken).contains(said), "{next}:\n{taken}");
        }
    }

    /// Each text kept keeps its own word of whose it was, however many are kept, and keeps it in the box it is put in.
    #[test]
    fn each_text_kept_says_whose_it_was_for_as_long_as_it_is_kept_or_in_the_box() {
        let (app, _) = listing(80, 30, threads());
        app.press("ctrl+t");
        app.press("enter");
        app.proxy().send(DaemonMessage::Opened { thread: notes(4) }).unwrap();
        settled(&app);
        app.type_text("Typed for the notes");
        app.press("ctrl+t");
        for key in ["down", "down", "enter"] {
            app.press(key);
        }
        app.type_text("Typed for the earlier thread");
        back(&app, Vec::new());
        app.proxy().send(DaemonMessage::Refused { reason: "this daemon has no thread 1".to_owned() }).unwrap();
        app.proxy().send(DaemonMessage::Refused { reason: "this daemon has no thread 4".to_owned() }).unwrap();
        let both = settled(&app);
        app.press("ctrl+r");
        app.press("ctrl+r");
        let taken = settled(&app);

        let said = rows(&both).join(" ");
        assert!(said.contains("Kept: what you had typed for the thread “Earlier question”"), "{both}");
        assert!(said.contains("1 more is kept after it."), "{both}");
        let said = rows(&taken).join(" ");
        assert!(said.contains("In the box: what you had typed for the thread “Earlier question”"), "{taken}");
        assert!(said.contains("In the box: what you had typed for the thread “Write the notes”"), "{taken}");
        assert!(in_order(&taken, &["│ Typed for the notes", "│ Typed for the earlier thread"]), "{taken}");
    }

    /// What was typed on a new thread's page, which no thread keeps, is kept by the screen once the user goes
    /// elsewhere, and a thread that had no message yet is named by its folder and agent.
    #[test]
    fn what_was_typed_for_a_new_thread_left_or_one_with_no_message_yet_is_kept_and_named_by_what_it_has() {
        let (app, _) = new_thread(Some("test"), PROJECT);
        app.proxy()
            .send(DaemonMessage::List { agents: vec!["test".to_owned()], threads: threads(), choosing: Vec::new() })
            .unwrap();
        app.type_text("An idea for later");
        app.press("ctrl+t");
        app.press("enter");
        app.proxy().send(DaemonMessage::Opened { thread: notes(4) }).unwrap();
        let left = settled(&app);

        let said = "Kept: what you had typed for a new thread in ~/project, on test, which was not started. ctrl+r \
                    puts it in the box.";
        assert!(rows(&left).join(" ").contains(said), "{left}");

        let (app, _) = new_thread(Some("test"), PROJECT);
        app.type_text("Hello");
        app.press("enter");
        app.proxy().send(DaemonMessage::Opened { thread: Thread::new(ThreadId(7), "test", PROJECT) }).unwrap();
        settled(&app);
        back(&app, Vec::new());
        app.proxy().send(DaemonMessage::Refused { reason: "this daemon has no thread 7".to_owned() }).unwrap();
        let gone = settled(&app);

        let said = "Kept: what you had typed for the new thread in ~/project, on test, which the daemon no longer \
                    has (this daemon has no thread 7).";
        assert!(rows(&gone).join(" ").contains(said), "{gone}");
    }

    /// A new thread whose first message was sent and not yet shown taken holds nothing to tell it by, so a populated
    /// thread of its number, met after the drop, is another, and the message is kept, not put in its box.
    #[test]
    fn a_new_thread_met_after_a_drop_by_a_populated_thread_of_its_number_is_let_go() {
        let (app, sent) = new_thread(Some("test"), PROJECT);
        app.type_text("Hello");
        app.press("enter");
        app.proxy().send(DaemonMessage::Opened { thread: Thread::new(THREAD, "test", PROJECT) }).unwrap();
        settled(&app);
        back(&app, Vec::new());
        app.proxy().send(DaemonMessage::Opened { thread: asked_in(1, PROJECT, "Another state's question") }).unwrap();
        let frame = settled(&app);
        app.press("enter");

        assert_eq!(rows(&frame)[0], "new thread · ~/project · test idle", "{frame}");
        assert!(!frame.contains("Another state's"), "{frame}");
        assert!(rows(&frame).join(" ").contains("Kept: what you had typed for the new thread in ~/project"), "{frame}");
        let sends = sent.borrow().iter().filter(|sent| matches!(sent, ClientMessage::Send { .. })).count();
        assert_eq!(sends, 1, "{:?}", sent.borrow());
    }

    /// What comes back in a box that already holds more than its rows shows, rather than above them.
    #[test]
    fn what_comes_back_in_a_full_box_shows() {
        let (app, sent) = screen_of_height(30);
        app.type_text("Lost in the drop");
        app.press("enter");
        for line in 1..=10 {
            app.type_text(&format!("Line {line}"));
            app.press("shift+enter");
        }
        let unsent = sent.borrow().clone();
        app.proxy().send(Disconnected { unsent, retrying: false, ..dropped() }).unwrap();
        let frame = settled(&app);

        assert!(frame.contains("│ Lost in the drop"), "{frame}");
    }

    /// A reason that cleans to nothing still says something true where it would have been.
    #[test]
    fn a_reason_that_shows_as_nothing_says_so() {
        let (app, _) = screen();
        app.proxy().send(Disconnected { reason: "\x1b[0m\r".to_owned(), ..dropped() }).unwrap();
        let down = settled(&app);
        let (app, _) = listing(80, 24, threads());
        app.press("ctrl+t");
        app.press("down");
        app.press("enter");
        app.proxy().send(DaemonMessage::Refused { reason: "\x07".to_owned() }).unwrap();
        let list = settled(&app);

        assert!(rows(&down)[2].starts_with("No link to the daemon: the reason given shows as nothing."), "{down}");
        assert!(list.contains("Cannot open it: the reason given shows as nothing"), "{list}");
    }

    /// A reason holding a carriage return, an escape sequence, a combining mark, and a wide character shows cleaned
    /// and whole on a terminal of any width with room for it, the interface's own words after it included.
    #[test]
    fn a_reason_of_every_kind_of_character_shows_cleaned_and_whole_at_every_width() {
        let reason = "cut\roff \x1b]0;payload\x07by e\u{0301} 界";
        let shown = "off by e\u{0301} 界";
        for width in [3, 20, 60, 100] {
            let (app, _) = showing(width, 30, earlier());
            app.proxy().send(Disconnected { reason: reason.to_owned(), ..dropped() }).unwrap();
            let down = rows(&settled(&app)).join(" ");
            let (app, _) = new_thread(Some("test"), PROJECT);
            app.resize(width, 30);
            app.type_text("Hello");
            app.press("enter");
            app.proxy().send(DaemonMessage::Refused { reason: reason.to_owned() }).unwrap();
            let start = rows(&settled(&app)).join(" ");
            let (app, _) = listing(width, 30, threads());
            app.press("ctrl+t");
            app.press("down");
            app.press("enter");
            app.proxy().send(DaemonMessage::Refused { reason: reason.to_owned() }).unwrap();
            let list = rows(&settled(&app)).join(" ");

            for said in [&down, &start, &list] {
                assert!(!said.contains("payload") && !said.contains("cut"), "{width}: {said}");
            }
            if width >= 20 {
                assert!(down.contains(&format!("No link to the daemon: {shown}. Reconnecting;")), "{width}: {down}");
                assert!(down.contains("stays in the box."), "{width}: {down}");
                assert!(start.contains(&format!("Cannot start the thread: {shown}")), "{width}: {start}");
                assert!(list.contains(&format!("Cannot open it: {shown}")), "{width}: {list}");
            }
        }
    }

    /// A reason from the daemon or the system shows as everything else from outside does, its control characters
    /// and escape sequences read as a terminal would leave them, so that it never cuts off or runs into the
    /// interface's own words, and is measured as it shows.
    #[test]
    fn a_reason_from_outside_shows_cleaned_and_never_cuts_off_what_is_said_around_it() {
        let reason = "cut\roff\tby \x1b]0;payload\x07this";
        let (app, _) = screen();
        app.proxy().send(Disconnected { reason: reason.to_owned(), ..dropped() }).unwrap();
        let down = settled(&app);
        let (app, _) = listing(80, 24, threads());
        app.press("ctrl+t");
        app.press("down");
        app.press("enter");
        app.proxy().send(DaemonMessage::Refused { reason: reason.to_owned() }).unwrap();
        let list = settled(&app);

        let said = "No link to the daemon: off by this. Reconnecting; until then nothing is sent, and what you type \
                    stays in the box.";
        assert_eq!(rows(&down)[2..4].join(" "), said, "{down}");
        assert!(list.contains("Cannot open it: off by this"), "{list}");
    }

    /// What the daemon had yet to answer when the link dropped is answered on no connection: a new thread it was
    /// starting goes on starting, and its start is sent again, by the same name, once the link is back, which the
    /// daemon answers with the thread it started, if it did, and the thread is sent its first message.
    #[test]
    fn a_thread_starting_as_the_link_drops_is_started_by_the_same_start_sent_again_once_the_link_is_back() {
        let (app, sent) = new_thread(Some("test"), PROJECT);
        app.type_text("Hello");
        app.press("enter");
        app.proxy().send(dropped()).unwrap();
        let down = settled(&app);
        app.proxy().send(Reconnected).unwrap();
        app.proxy()
            .send(DaemonMessage::List { agents: vec!["test".to_owned()], threads: Vec::new(), choosing: Vec::new() })
            .unwrap();
        let back = settled(&app);
        app.proxy().send(DaemonMessage::Opened { thread: Thread::new(ThreadId(7), "test", PROJECT) }).unwrap();
        let hello =
            ThreadEvent::MessageWaiting { item: ItemId(0), text: "Hello".to_owned(), send_id: None, selection: None };
        app.proxy().send(DaemonMessage::Event { thread: ThreadId(7), event: hello }).unwrap();
        let started = settled(&app);

        for frame in [&down, &back] {
            assert!(rows(frame)[0].ends_with("starting") || rows(frame)[0].ends_with("reconnecting"), "{frame}");
            assert!(!frame.contains("│ Hello") && !frame.contains("Cannot start"), "{frame}");
        }
        assert_eq!(rows(&back)[0], "new thread · ~/project · test starting", "{back}");
        assert_eq!(rows(&started)[0], "Hello · ~/project · test working", "{started}");
        let sent = sent.borrow();
        assert_eq!(
            unnamed(&sent),
            [
                start(Some("test"), PROJECT),
                ClientMessage::List,
                start(Some("test"), PROJECT),
                message(ThreadId(7), "Hello")
            ]
        );
        assert_eq!(sent[0], sent[2], "the start was sent again by another name");
    }

    /// Once the link will not come back, a start the daemon never answered is back to being typed, its first message
    /// in the box: saying it was not sent if no connection ever wrote it whole, however many dropped, and that the
    /// daemon may have made the thread if one did.
    #[test]
    fn a_start_never_answered_as_the_link_drops_for_good_says_whether_it_was_ever_written() {
        let ended = |written: bool| {
            let (app, sent) = new_thread(Some("test"), PROJECT);
            app.type_text("Hello");
            app.press("enter");
            let unsent = if written { Vec::new() } else { sent.borrow().clone() };
            app.proxy().send(Disconnected { unsent, ..dropped() }).unwrap();
            app.proxy().send(Disconnected { retrying: false, ..dropped() }).unwrap();
            settled(&app)
        };
        let (unwritten, written) = (ended(false), ended(true));

        let (unwritten_said, written_said) = (rows(&unwritten).join(" "), rows(&written).join(" "));
        assert!(
            unwritten_said.contains("Not sent, as the link to the daemon dropped: it is in the box."),
            "{unwritten}"
        );
        assert!(!unwritten_said.contains("made the thread"), "{unwritten}");
        let said = "The link to the daemon dropped after the start was sent and before the daemon answered it, and \
                    nullcode will not reconnect to see whether the daemon made the thread. If it did, the list shows \
                    it, with nothing in it, the next time nullcode is started. Its first message is in the box.";
        assert!(written_said.contains(said), "{written}");
        assert!(!written_said.contains("(ctrl+t)") && !written_said.contains("Not sent"), "{written}");
        for frame in [&unwritten, &written] {
            assert_eq!(frame.matches("│ Hello").count(), 1, "{frame}");
            assert_eq!(rows(frame)[0], "new thread · ~/project · test disconnected", "{frame}");
        }
    }

    /// The thread `id` as the daemon opens it, as the thread 4 of [`threads`] is: its turn asks to write the notes, as
    /// the item 2, through its call, the item 1.
    fn notes(id: u64) -> Thread {
        let mut thread = Thread::new(ThreadId(id), "test", PROJECT);
        for event in [
            ThreadEvent::MessageWaiting {
                item: ItemId(0),
                text: "Write the notes".to_owned(),
                send_id: None,
                selection: None,
            },
            ThreadEvent::TurnStarted { message: ItemId(0) },
            ThreadEvent::ItemStarted { item: ItemId(1), kind: ItemKind::ToolCall, text: "Write notes.txt".to_owned() },
            ThreadEvent::Asked {
                item: ItemId(2),
                text: "Write notes.txt".to_owned(),
                call: Some(ItemId(1)),
                deliberate: false,
                input: None,
            },
        ] {
            thread.apply(&event);
        }
        thread
    }

    /// The row directly above the message box, trimmed.
    fn above_box(frame: &str) -> &str {
        let rows: Vec<&str> = frame.lines().collect();
        let top = rows.iter().rposition(|row| row.trim_start().starts_with('╭')).unwrap();
        rows[top - 1].trim()
    }

    /// Ctrl+t from a thread chooses, in the list, the first other thread that asks, and enter opens it once the
    /// daemon has. Its answer keys act only once its request has shown for a moment, as on any thread, though the
    /// thread shown before asked as it does, by a request of the same id, for long enough.
    #[test]
    fn ctrl_t_chooses_the_thread_that_asks_and_enter_opens_it_once_the_daemon_has() {
        let (app, sent) = showing(80, 24, notes(4));
        let mut threads = threads();
        threads.push(summary(5, PROJECT, "Write the notes", ThreadState::Asking));
        app.proxy()
            .send(DaemonMessage::List { agents: vec!["test".to_owned()], threads, choosing: Vec::new() })
            .unwrap();
        app.advance(ARM_AFTER);
        settled(&app);
        app.press("ctrl+t");
        app.press("enter");
        let asked = settled(&app);
        let sent_asking = unnamed(&sent.borrow());
        app.proxy().send(DaemonMessage::Opened { thread: notes(5) }).unwrap();
        let opened = settled(&app);
        app.press("ctrl+y");
        let sent_at_once = sent.borrow().len();
        app.advance(ARM_AFTER);
        app.press("ctrl+y");

        assert_eq!(sent_asking, [ClientMessage::Open { thread: ThreadId(5) }]);
        assert!(asked.starts_with(" Threads"), "the list went before the thread was opened:\n{asked}");
        assert_eq!(rows(&opened)[0], "Write the notes · ~/project · test asking", "{opened}");
        assert!(opened.contains("? Write notes.txt · asking"), "{opened}");
        assert_eq!(sent_at_once, 1, "an answer key acted the moment the thread showed");
        let allow = ClientMessage::Answer { thread: ThreadId(5), item: ItemId(2), answer: Answer::Allow };
        assert_eq!(unnamed(&sent.borrow())[1..], [allow]);
    }

    /// A request's answer keys act only once it has been on screen, unchanged, for a moment: time behind the list does
    /// not count, for a request that came or changed there.
    #[test]
    fn a_request_that_comes_while_the_list_shows_is_not_answered_until_it_has_shown_for_a_moment() {
        let (app, sent) = screen_of_height(30);
        for message in [waiting(2, "Take notes"), event(ThreadEvent::TurnStarted { message: ItemId(2) })] {
            app.proxy().send(message).unwrap();
        }
        settled(&app);
        app.press("ctrl+t");
        for message in [started(3, ItemKind::ToolCall, WRITE), asks(4, WRITE, Some(ItemId(3)), false)] {
            app.proxy().send(message).unwrap();
        }
        settled(&app);
        app.advance(ARM_AFTER);
        app.proxy().send(attached(4, inline(INPUT))).unwrap();
        app.advance(ARM_AFTER);
        app.press("escape");
        app.advance(Duration::from_millis(20));
        app.press("ctrl+y");
        let sent_early = unnamed(&sent.borrow());
        app.advance(ARM_AFTER);
        app.press("ctrl+y");

        assert_eq!(sent_early, [], "a request never seen was answered");
        let allow = ClientMessage::Answer { thread: THREAD, item: ItemId(4), answer: Answer::Allow };
        assert_eq!(unnamed(&sent.borrow())[..], [allow]);
    }

    /// Coming back to a request from the list, whichever way, starts its moment over, though it had shown long
    /// enough before.
    #[test]
    fn coming_back_to_a_request_from_the_list_starts_its_moment_over_whichever_way_it_comes_back() {
        for back in ["escape", "ctrl+t", "enter"] {
            let (app, sent) = asked();
            app.proxy().send(listed(summary(1, PROJECT, "Earlier question", ThreadState::Asking))).unwrap();
            settled(&app);
            // Choosing the thread asks the daemon to look where it stands, which answers nothing.
            let answers = || -> Vec<ClientMessage> {
                sent.borrow().iter().filter(|sent| matches!(sent, ClientMessage::Answer { .. })).cloned().collect()
            };
            app.press("ctrl+t");
            app.press(back);
            app.press("ctrl+y");
            let sent_early = answers();
            app.advance(ARM_AFTER);
            app.press("ctrl+y");

            assert_eq!(sent_early, [], "{back} back from the list left the keys acting");
            let allow = ClientMessage::Answer { thread: THREAD, item: ItemId(4), answer: Answer::Allow };
            assert_eq!(answers(), [allow], "{back}");
        }
    }

    /// A thread opened once stays followed: going back to it shows at once what happened while it was away, and
    /// what was typed for each thread waits in its own box. Choosing a thread asks the daemon only to look where its
    /// folder stands now, as opening one does, whether it was away or shown.
    #[test]
    fn going_back_to_a_thread_shows_at_once_what_happened_while_away_and_what_was_typed_for_it() {
        let (app, sent) = listing(80, 24, threads());
        app.type_text("Half a thought");
        app.press("ctrl+t");
        app.press("enter");
        app.proxy().send(DaemonMessage::Opened { thread: notes(4) }).unwrap();
        let opened = settled(&app);
        app.type_text("For the notes");
        for message in [
            waiting(2, "While away"),
            event(ThreadEvent::TurnStarted { message: ItemId(2) }),
            started(3, ItemKind::AssistantText, "Answered while away"),
        ] {
            app.proxy().send(message).unwrap();
        }
        let away = settled(&app);
        app.press("ctrl+t");
        for key in ["down", "down", "enter"] {
            app.press(key);
        }
        let back = settled(&app);
        app.press("ctrl+t");
        app.press("enter");
        let again = settled(&app);

        let look = |id| ClientMessage::Look { thread: ThreadId(id) };
        assert_eq!(unnamed(&sent.borrow()), [ClientMessage::Open { thread: ThreadId(4) }, look(1), look(4)]);
        assert!(!opened.contains("Half a thought"), "what was typed for one thread shows in another:\n{opened}");
        assert!(!away.contains("Answered while away"), "{away}");
        assert_eq!(rows(&back)[0], "Earlier question · ~/project · test working", "{back}");
        assert!(in_order(&back, &["Earlier answer", "While away", "Answered while away"]), "{back}");
        assert!(back.contains("│ Half a thought") && !back.contains("For the notes"), "{back}");
        assert_eq!(rows(&again)[0], "Write the notes · ~/project · test asking", "{again}");
        assert!(again.contains("│ For the notes") && !again.contains("Half a thought"), "{again}");
    }

    /// While another thread asks the user's permission, the thread shown says so above its message box, with the key
    /// that shows the list, however quiet it is itself; a request of its own is not another's.
    #[test]
    fn while_another_thread_asks_the_thread_shown_says_so_above_its_message_box() {
        let alone = vec![summary(1, PROJECT, "Earlier question", ThreadState::Asking)];
        let (app, _) = listing(80, 24, alone);
        let own = settled(&app);
        app.proxy().send(listed(summary(2, PROJECT, "Fix the flaky test", ThreadState::Asking))).unwrap();
        let one = settled(&app);
        app.proxy().send(listed(summary(3, "/srv/site", "Deploy the site", ThreadState::Asking))).unwrap();
        let two = settled(&app);
        app.resize(30, 24);
        let narrow = settled(&app);
        app.resize(80, 24);
        for id in [2, 3] {
            app.proxy().send(listed(summary(id, PROJECT, "Answered", ThreadState::Working))).unwrap();
        }
        let none = settled(&app);

        assert_eq!(above_box(&own), "", "{own}");
        assert_eq!(above_box(&one), "another thread is asking · ctrl+t", "{one}");
        assert_eq!(above_box(&two), "2 other threads are asking · ctrl+t", "{two}");
        assert_eq!(above_box(&narrow), "2 others are asking", "{narrow}");
        assert_eq!(above_box(&none), "", "{none}");
    }

    /// A screen that shows a new thread, yet to start, on `agent` in `folder`.
    fn new_thread(agent: Option<&str>, folder: &str) -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
        starting(80, 24, Start::New { agent: agent.map(str::to_owned), folder: folder.to_owned() })
    }

    fn start(agent: Option<&str>, folder: &str) -> ClientMessage {
        ClientMessage::Start {
            agent: agent.map(str::to_owned),
            folder: folder.to_owned(),
            worktree: None,
            send_id: unnamed_id(),
        }
    }

    fn start_in_worktree(branch: Option<&str>) -> ClientMessage {
        let worktree = Some(NewWorktree { branch: branch.map(str::to_owned) });
        ClientMessage::Start {
            agent: Some("test".to_owned()),
            folder: PROJECT.to_owned(),
            worktree,
            send_id: unnamed_id(),
        }
    }

    /// The row above the message box, which shows the worktree choice while it is made.
    fn choice(frame: &str) -> String {
        let rows = rows(frame);
        let above = rows.iter().position(|row| row.starts_with('╭')).unwrap_or_else(|| panic!("no box:\n{frame}"));
        rows[above - 1].clone()
    }

    /// A new thread shows before it starts, with its folder and agent, and starts with the first message sent to it,
    /// which the daemon is sent once it has started the thread. Until then another message stays in the box.
    #[test]
    fn a_new_thread_starts_with_its_first_message_which_the_daemon_is_sent_once_the_thread_has_started() {
        let (app, sent) = new_thread(Some("test"), PROJECT);
        let new = settled(&app);
        app.type_text("Hello");
        app.press("enter");
        let started_asked = settled(&app);
        app.type_text("And then");
        app.press("enter");
        app.press("ctrl+t");
        let held = settled(&app);
        let sent_starting = unnamed(&sent.borrow());
        app.proxy().send(DaemonMessage::Opened { thread: Thread::new(ThreadId(7), "test", PROJECT) }).unwrap();
        let hello =
            ThreadEvent::MessageWaiting { item: ItemId(0), text: "Hello".to_owned(), send_id: None, selection: None };
        app.proxy().send(DaemonMessage::Event { thread: ThreadId(7), event: hello }).unwrap();
        let started_thread = settled(&app);
        app.press("enter");

        assert_eq!(rows(&new)[0], "new thread · ~/project · test idle", "{new}");
        assert_eq!(sent_starting, [start(Some("test"), PROJECT)]);
        assert_eq!(rows(&started_asked)[0], "new thread · ~/project · test starting", "{started_asked}");
        assert!(!started_asked.contains("│ Hello"), "the first message stayed in the box:\n{started_asked}");
        assert_eq!(
            rows(&held)[0],
            "new thread · ~/project · test starting",
            "the page was left as it started:\n{held}"
        );
        assert_eq!(rows(&started_thread)[0], "Hello · ~/project · test working", "{started_thread}");
        let send = |text: &str| message(ThreadId(7), text);
        assert_eq!(unnamed(&sent.borrow())[1..], [send("Hello"), send("And then")]);
    }

    /// A new thread that names no agent starts on the daemon's first, which it shows once the daemon has said which
    /// that is, while the start still leaves the choice to the daemon.
    #[test]
    fn a_new_thread_that_names_no_agent_shows_the_daemons_first_once_the_daemon_has_named_it() {
        let (app, sent) = new_thread(None, PROJECT);
        let no_agent = settled(&app);
        let agents = vec!["claude".to_owned(), "test".to_owned()];
        app.proxy().send(DaemonMessage::List { agents, threads: threads(), choosing: Vec::new() }).unwrap();
        let named = settled(&app);
        app.type_text("Hello");
        app.press("enter");

        assert_eq!(rows(&no_agent)[0], "new thread · ~/project idle", "{no_agent}");
        assert_eq!(rows(&named)[0], "new thread · ~/project · claude idle", "{named}");
        assert_eq!(unnamed(&sent.borrow())[..], [start(None, PROJECT)]);
    }

    /// A new thread the daemon will not start says why, and its first message goes back in the box, above anything
    /// typed since, to send again. So does one whose link drops for good before the daemon answers.
    #[test]
    fn a_new_thread_the_daemon_will_not_start_says_why_and_keeps_its_first_message() {
        let (app, sent) = new_thread(Some("nope"), PROJECT);
        app.type_text("Hello");
        app.press("enter");
        app.type_text("And then");
        app.proxy().send(DaemonMessage::Refused { reason: "this daemon has no agent nope".to_owned() }).unwrap();
        let refused = settled(&app);
        app.press("enter");

        assert!(refused.contains("Cannot start the thread: this daemon has no agent nope"), "{refused}");
        assert!(in_order(&refused, &["│ Hello", "│ And then"]), "the first message is lost:\n{refused}");
        assert_eq!(rows(&refused)[0], "new thread · ~/project · nope idle", "{refused}");
        assert_eq!(unnamed(&sent.borrow()), [start(Some("nope"), PROJECT), start(Some("nope"), PROJECT)]);

        let (app, _) = new_thread(Some("test"), PROJECT);
        app.type_text("Hello");
        app.press("enter");
        app.proxy().send(Disconnected { retrying: false, ..dropped() }).unwrap();
        settled(&app);
        app.press("ctrl+t");
        let gone = settled(&app);
        app.press("escape");
        let back = settled(&app);
        assert!(gone.starts_with(" Threads"), "the list does not show once the start cannot be answered:\n{gone}");
        assert!(rows(&back).join(" ").contains("whether the daemon made the thread"), "{back}");
        assert!(back.contains("│ Hello"), "the first message is lost:\n{back}");
    }

    /// Ctrl+g chooses to start the new thread in a new worktree of its folder's repository, on a branch whose name the
    /// user types, tab or enter going on to the message, which starts the thread there. Until the daemon answers, which
    /// may wait on Git fetching what the worktree needs, the thread shows starting, in the worktree it asked for.
    #[test]
    fn ctrl_g_starts_the_new_thread_in_a_new_worktree_on_the_branch_typed() {
        let (app, sent) = new_thread(Some("test"), PROJECT);
        let folder_itself = settled(&app);
        app.press("ctrl+g");
        let chosen = settled(&app);
        app.type_text("feat/login");
        let named = settled(&app);
        app.press("enter");
        app.type_text("Hello");
        let typing = settled(&app);
        app.press("enter");
        let starting = settled(&app);

        assert_eq!(rows(&starting)[0], "new thread · ~/project · test starting", "{starting}");
        assert_eq!(choice(&starting), "in a new worktree on branch feat/login", "{starting}");
        assert!(!folder_itself.contains("worktree on"), "{folder_itself}");
        assert!(keys(&folder_itself).contains("ctrl+g worktree"), "{folder_itself}");
        assert_eq!(choice(&chosen), "in a new worktree on branch named by the daemon", "{chosen}");
        assert_eq!(keys(&chosen), "ctrl+t threads · tab message · ctrl+g no worktree · ctrl+c quit", "{chosen}");
        assert_eq!(choice(&named), "in a new worktree on branch feat/login", "{named}");
        assert!(typing.contains("│ Hello"), "the message was not typed in its box:\n{typing}");
        assert!(keys(&typing).starts_with("ctrl+t threads · enter send · tab branch · ctrl+g no worktree"), "{typing}");
        assert_eq!(unnamed(&sent.borrow()), [start_in_worktree(Some("feat/login"))]);
    }

    /// A branch left empty, or only spaces, is the daemon's to name, and ctrl+g again starts the thread in the folder
    /// itself, with the message box to type in.
    #[test]
    fn a_worktree_branch_left_empty_is_the_daemons_to_name_and_ctrl_g_again_takes_the_worktree_away() {
        let (app, sent) = new_thread(Some("test"), PROJECT);
        app.press("ctrl+g");
        app.type_text("  ");
        app.press("tab");
        app.type_text("Hello");
        app.press("enter");
        let (folder_itself, sent_without) = new_thread(Some("test"), PROJECT);
        folder_itself.press("ctrl+g");
        folder_itself.type_text("feat/login");
        folder_itself.press("ctrl+g");
        folder_itself.type_text("Hello");
        let typing = settled(&folder_itself);
        folder_itself.press("enter");

        assert_eq!(unnamed(&sent.borrow()), [start_in_worktree(None)]);
        assert!(!typing.contains("worktree on"), "{typing}");
        assert!(typing.contains("│ Hello"), "{typing}");
        assert_eq!(unnamed(&sent_without.borrow()), [start(Some("test"), PROJECT)]);
    }

    /// A start in a worktree the daemon refuses keeps its choice, to send again as it was or to change; a new thread
    /// chosen afterwards starts in its folder itself until ctrl+g says otherwise.
    #[test]
    fn a_start_in_a_worktree_the_daemon_refuses_keeps_its_choice_and_a_new_thread_starts_without_one() {
        let (app, sent) = new_thread(Some("test"), PROJECT);
        app.press("ctrl+g");
        app.type_text("main");
        app.press("tab");
        app.type_text("Hello");
        app.press("enter");
        let reason = "the repository has a branch named main already".to_owned();
        app.proxy().send(DaemonMessage::Refused { reason }).unwrap();
        let refused = settled(&app);
        app.press("ctrl+t");
        app.press("n");
        let new = settled(&app);

        assert_eq!(choice(&refused), "in a new worktree on branch main", "{refused}");
        assert!(
            refused.contains("Cannot start the thread: the repository has a branch named main already"),
            "{refused}"
        );
        assert!(refused.contains("│ Hello"), "{refused}");
        assert!(!new.contains("worktree on"), "{new}");
        assert!(keys(&new).contains("ctrl+g worktree"), "{new}");
        assert_eq!(unnamed(&sent.borrow()), [start_in_worktree(Some("main"))]);
    }

    /// A thread started in a worktree that the daemon no longer has once the link is back becomes a new thread where
    /// it worked, which, like any new thread, starts in its folder itself until ctrl+g says otherwise.
    #[test]
    fn a_thread_started_in_a_worktree_and_let_go_becomes_a_new_thread_without_the_worktree_choice() {
        let (app, sent) = new_thread(Some("test"), PROJECT);
        app.press("ctrl+g");
        app.type_text("feat/login");
        app.press("tab");
        app.type_text("Hello");
        app.press("enter");
        app.proxy().send(DaemonMessage::Opened { thread: Thread::new(THREAD, "test", PROJECT) }).unwrap();
        settled(&app);
        back(&app, Vec::new());
        app.proxy().send(DaemonMessage::Refused { reason: "this daemon has no thread 1".to_owned() }).unwrap();
        let let_go = settled(&app);
        app.type_text("Again");
        app.press("enter");

        assert!(!let_go.contains("worktree on"), "{let_go}");
        assert!(keys(&let_go).contains("ctrl+g worktree"), "{let_go}");
        assert_eq!(unnamed(&sent.borrow()).last(), Some(&start(Some("test"), PROJECT)));
    }

    /// A thread chosen in the list shows once the daemon has opened it only if the user still waits for it there: not
    /// if another has been chosen since, nor if the user has gone back and come again.
    #[test]
    fn a_thread_opened_shows_only_if_it_is_still_the_one_the_user_waits_for() {
        let (app, sent) = listing(80, 24, threads());
        app.press("ctrl+t");
        app.press("enter");
        for key in ["down", "enter"] {
            app.press(key);
        }
        app.proxy().send(DaemonMessage::Opened { thread: notes(4) }).unwrap();
        let first = settled(&app);
        let mut fixing = Thread::new(ThreadId(2), "test", PROJECT);
        fixing.apply(&ThreadEvent::MessageWaiting {
            item: ItemId(0),
            text: "Fix the flaky test".to_owned(),
            send_id: None,
            selection: None,
        });
        app.proxy().send(DaemonMessage::Opened { thread: fixing }).unwrap();
        let second = settled(&app);
        app.press("ctrl+t");
        app.press("down");
        app.press("down");
        app.press("down");
        app.press("enter");
        app.press("escape");
        app.press("ctrl+t");
        let mut deploying = Thread::new(ThreadId(3), "test", "/srv/site");
        deploying.apply(&ThreadEvent::MessageWaiting {
            item: ItemId(0),
            text: "Deploy the site".to_owned(),
            send_id: None,
            selection: None,
        });
        app.proxy().send(DaemonMessage::Opened { thread: deploying }).unwrap();
        let after_going_back = settled(&app);

        let open = |id| ClientMessage::Open { thread: ThreadId(id) };
        assert_eq!(unnamed(&sent.borrow()), [open(4), open(2), open(3)]);
        assert!(first.starts_with(" Threads"), "the thread chosen first showed:\n{first}");
        assert_eq!(rows(&second)[0], "Fix the flaky test · ~/project · test working", "{second}");
        assert!(after_going_back.starts_with(" Threads"), "{after_going_back}");
    }

    /// N in the list shows a new thread in the folder and on the agent of the thread chosen; escape goes back to the
    /// thread shown before; and keys typed in the list type nothing, but ctrl+c, which quits there too.
    #[test]
    fn n_in_the_list_shows_a_new_thread_where_the_thread_chosen_works_and_escape_goes_back() {
        let mut threads = threads();
        threads[2].agent = "claude".to_owned();
        let (app, sent) = listing(80, 24, threads);
        app.press("ctrl+t");
        app.type_text("x");
        app.press("escape");
        let back = settled(&app);
        app.press("ctrl+t");
        for key in ["down", "down", "down", "n"] {
            app.press(key);
        }
        let new = settled(&app);
        app.type_text("Deploy it");
        app.press("enter");
        app.press("ctrl+t");
        app.press("ctrl+c");

        assert_eq!(rows(&back)[0], "Earlier question · ~/project · test idle", "{back}");
        assert!(!back.contains("│ x"), "a key typed in the list reached the message box:\n{back}");
        assert_eq!(rows(&new)[0], "new thread · /srv/site · claude idle", "{new}");
        assert!(new.contains("│ Message the agent"), "the key that chose the new thread typed in its box:\n{new}");
        assert_eq!(unnamed(&sent.borrow()), [start(Some("claude"), "/srv/site")]);
        assert!(app.is_quitting(), "ctrl+c in the list did not quit");
    }

    /// Once the daemon is gone the list says so, and a thread not opened before cannot be, while one opened before
    /// still shows, as it last stood; and a thread the daemon will not open says why in the list.
    #[test]
    fn a_thread_that_cannot_be_opened_says_why_in_the_list_and_one_opened_before_still_shows() {
        let (app, sent) = listing(80, 24, threads());
        app.press("ctrl+t");
        app.press("enter");
        app.proxy().send(DaemonMessage::Refused { reason: "this daemon has no thread 4".to_owned() }).unwrap();
        let refused = settled(&app);
        app.press("down");
        let moved = settled(&app);
        app.proxy().send(dropped()).unwrap();
        settled(&app);
        app.press("enter");
        let gone = settled(&app);
        app.press("down");
        app.press("enter");
        let shown = settled(&app);

        assert!(rows(&refused).contains(&"Cannot open it: this daemon has no thread 4".to_owned()), "{refused}");
        assert!(!moved.contains("Cannot open it"), "{moved}");
        assert_eq!(rows(&gone)[0], "Threads reconnecting", "{gone}");
        assert!(rows(&gone).contains(&"Cannot open it: the daemon cannot be reached".to_owned()), "{gone}");
        assert_eq!(unnamed(&sent.borrow()), [ClientMessage::Open { thread: ThreadId(4) }]);
        assert!(rows(&shown)[0].starts_with("Earlier question · ~/project · test reconnecting"), "{shown}");
    }

    /// A title of wide characters is cut to the columns the terminal draws it in, so the bar keeps where the thread
    /// stands in view.
    #[test]
    fn a_title_of_wide_characters_is_cut_to_the_columns_it_takes_and_the_bar_keeps_the_state() {
        let mut thread = Thread::new(THREAD, "test", PROJECT);
        let text = "修复套接字模块里不稳定的测试然后再提交代码".to_owned();
        thread.apply(&ThreadEvent::MessageWaiting { item: ItemId(0), text, send_id: None, selection: None });
        let (app, _) = showing(40, 24, thread);

        let frame = settled(&app);

        assert_eq!(rows(&frame)[0], "修复套接字模块里… · ~/project working", "{frame}");
    }

    /// On a short terminal the request's line and the keys that answer it stay on screen whenever they act, and the
    /// notice of another thread that asks with them, as the Mac's terminal of 30 by 9 did not; the message box gives
    /// way to them, down to a line, which shows the line typed.
    #[test]
    fn on_a_short_terminal_the_notice_and_the_message_box_give_way_to_the_keys_that_answer() {
        let (app, sent) = asked();
        app.resize(30, 9);
        let alone = settled(&app);
        app.proxy().send(listed(summary(5, PROJECT, "Write the notes", ThreadState::Asking))).unwrap();
        let noticed = settled(&app);
        app.type_text("One");
        for line in ["Two", "Three"] {
            app.press("shift+enter");
            app.type_text(line);
        }
        let typed = settled(&app);
        app.press("ctrl+n");

        for frame in [&alone, &noticed, &typed] {
            let shown =
                ["┃ ? Write /home/someone/", "┃ project/notes.txt", "┃ ctrl+y allow", "┃ ctrl+n deny", "╭", "╰"];
            assert!(in_order(frame, &shown), "{frame}");
            assert_eq!(frame.lines().count(), 9, "{frame}");
        }
        for frame in [&noticed, &typed] {
            assert!(in_order(frame, &["ctrl+n deny", "another thread is asking", "╭", "╰"]), "{frame}");
        }
        assert!(in_order(&typed, &["╭", "Three", "╰"]), "the line typed is not in the box:\n{typed}");
        let deny = ClientMessage::Answer { thread: THREAD, item: ItemId(4), answer: Answer::Deny };
        assert_eq!(unnamed(&sent.borrow())[..], [deny]);
    }

    /// A turn the thread's agent starts by itself draws in the page as any turn does, its reason where a message
    /// would be, in the rows the page gives the conversation; and while another thread asks, as one woken in the
    /// background may, the page says so above its message box, beside the woken turn's own request too, on a
    /// terminal as tall as the page needs and on one too short for it.
    #[test]
    fn a_woken_turn_draws_in_its_page_and_the_notice_shows_while_a_thread_woken_elsewhere_asks() {
        let why = "Background command \"Wait\" completed";
        let notice = "another thread is asking · ctrl+t";
        for height in [24, 9] {
            let (app, _) = showing(40, height, earlier());
            let woken = [
                event(ThreadEvent::Woke { item: ItemId(2), text: why.to_owned() }),
                started(3, ItemKind::AssistantText, "It printed done."),
                event(ThreadEvent::ItemCompleted { item: ItemId(3) }),
            ];
            for message in woken {
                app.proxy().send(message).unwrap();
            }
            app.proxy().send(listed(summary(5, PROJECT, "Write the notes", ThreadState::Asking))).unwrap();
            let drawn = settled(&app);
            for message in [started(4, ItemKind::ToolCall, "Bash ls"), asks(6, "Bash ls", Some(ItemId(4)), false)] {
                app.proxy().send(message).unwrap();
            }
            settled(&app);
            app.advance(ARM_AFTER);
            let asking = settled(&app);

            for frame in [&drawn, &asking] {
                assert_eq!(frame.lines().count(), usize::from(height), "{frame}");
                assert_eq!(above_box(frame), notice, "{frame}");
            }
            if height == 24 {
                let reason = ["Background command", "completed", "It printed done."];
                assert!(in_order(&drawn, &reason), "the reason does not open the turn:\n{drawn}");
            }
            assert!(in_order(&asking, &["? Bash ls", "ctrl+y allow", "ctrl+n deny", notice, "╭"]), "{asking}");
        }
    }

    const LONG: &str = "Run cargo test --workspace --all-targets in /home/someone/project and write down the results";

    /// The screen of a thread whose running turn asks permission for the long command [`LONG`], to be allowed only
    /// deliberately if `deliberate`, as the item 4, on a terminal 30 by `height`, once the request has asked for a
    /// moment; another thread asks too if `notice`.
    fn asked_long(height: u16, deliberate: bool, notice: bool) -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
        let (app, sent) = showing(30, height, earlier());
        for message in [
            waiting(2, "Run the tests"),
            event(ThreadEvent::TurnStarted { message: ItemId(2) }),
            started(3, ItemKind::ToolCall, "Bash cargo test"),
            asks(4, LONG, Some(ItemId(3)), deliberate),
        ] {
            app.proxy().send(message).unwrap();
        }
        if notice {
            app.proxy().send(listed(summary(5, PROJECT, "Write the notes", ThreadState::Asking))).unwrap();
        }
        settled(&app);
        app.advance(ARM_AFTER);
        settled(&app);
        (app, sent)
    }

    /// Whether a row of the panel ends in an ellipsis, as the request's line does where it is cut.
    fn cut_in_panel(frame: &str) -> bool {
        frame.lines().any(|row| row.trim_start().starts_with('┃') && row.trim_end().ends_with('…'))
    }

    /// On a short terminal what is typed shows in the box, beside a long request's line, cut to the rows left, and
    /// the keys that answer it, whether another thread asks or not; the notice that one does shows once there is a
    /// row for it.
    #[test]
    fn on_a_short_terminal_what_is_typed_shows_beside_a_long_requests_line_and_its_keys() {
        for (height, notice) in [(9, false), (9, true), (10, true)] {
            let (app, _) = asked_long(height, true, notice);
            app.type_text("draft in progress");
            let frame = settled(&app);

            assert_eq!(frame.lines().count(), usize::from(height), "{frame}");
            let shown = ["? Run cargo", "ctrl+y then enter allow", "ctrl+n deny", "╭", "draft in progress", "╰"];
            assert!(in_order(&frame, &shown), "{frame}");
            assert!(cut_in_panel(&frame), "the request's line is not cut to its rows:\n{frame}");
            assert_eq!(frame.contains("another thread is asking"), height == 10, "{frame}");
        }
    }

    /// On a terminal too short for the keys that answer a request whole, they do nothing and nothing names them;
    /// the request's line is cut to the rows there are. Given their rows again, they act once they have shown for a
    /// moment.
    #[test]
    fn on_a_terminal_too_short_for_the_keys_they_do_nothing_and_nothing_names_them() {
        let (app, sent) = asked_long(6, false, false);
        let frame = settled(&app);
        app.press("ctrl+n");
        app.press("ctrl+y");
        let sent_short = unnamed(&sent.borrow());
        app.resize(30, 24);
        settled(&app);
        app.press("ctrl+n");
        let sent_at_once = unnamed(&sent.borrow());
        app.advance(ARM_AFTER);
        settled(&app);
        app.press("ctrl+n");

        assert_eq!(frame.lines().count(), 6, "{frame}");
        assert!(in_order(&frame, &["? Run cargo", "╭", "╰"]), "{frame}");
        assert!(cut_in_panel(&frame), "the request's line is not cut to its rows:\n{frame}");
        assert!(!frame.contains("ctrl+y") && !frame.contains("ctrl+n"), "keys named that cannot act:\n{frame}");
        assert_eq!(sent_short, [], "a key acted that the screen had no room for");
        assert_eq!(sent_at_once, [], "a key acted the moment it came on screen");
        let deny = ClientMessage::Answer { thread: THREAD, item: ItemId(4), answer: Answer::Deny };
        assert_eq!(unnamed(&sent.borrow())[..], [deny]);
    }

    /// A thread on Claude in a long folder on a branch, running on `settings` and with `limits`.
    fn in_session(settings: Settings, limits: Limits) -> Thread {
        let mut thread = Thread::new(THREAD, "claude", "/home/someone/Projects/Apps/NullCode");
        let text = "Fix the flaky test in the socket module".to_owned();
        thread.apply(&ThreadEvent::MessageWaiting { item: ItemId(0), text, send_id: None, selection: None });
        Thread { head: Some(Head::Branch("feat/session-information".to_owned())), settings, limits, ..thread }
    }

    fn claude_settings() -> Settings {
        Settings { model: Setting::new("claude-fable-5-2"), mode: Setting::new("accept edits") }
    }

    const WEEK: u32 = 7 * 24 * 60;

    /// A window `minutes` long, of the use of `models` alone if any, heard a minute before [`EPOCH`], resetting
    /// `resets` seconds after it.
    fn heard_of(minutes: u32, models: Option<Models>, used: Option<u8>, resets: Option<u64>) -> Heard {
        let window = Window { minutes: NonZeroU32::new(minutes).unwrap(), models };
        let used = used.map(|used| Used::try_from(used).unwrap());
        Heard { limit: Limit::new(window, used, resets.map(|resets| EPOCH + resets)).unwrap(), heard: EPOCH - 60 }
    }

    fn heard(minutes: u32, used: u8, resets: u64) -> Heard {
        heard_of(minutes, None, Some(used), Some(resets))
    }

    fn two_windows() -> Limits {
        Limits::Heard { windows: vec![heard(300, 12, 2 * 3600 + 900), heard(WEEK, 77, 5 * 86_400 + 3 * 3600)] }
    }

    /// The session row of `thread` at each of `widths`, or what shows under the bar where it gives way.
    fn session_rows(thread: &Thread, widths: &[u16]) -> Vec<String> {
        let shown = |width: u16| {
            let (app, _) = showing(width, 10, thread.clone());
            rows(&settled(&app))[1].clone()
        };
        widths.iter().map(|width| shown(*width)).collect()
    }

    /// The session row says under the bar what the thread runs on and how its limits stand, leaving the bar as it was;
    /// as the terminal narrows, the reset times give way first, then the windows but the most used, then the model,
    /// then the mode, so that the most used window is the last thing of the row to go.
    #[test]
    fn the_session_row_gives_way_by_reset_times_then_other_windows_then_the_model_then_the_mode() {
        let thread = in_session(claude_settings(), two_windows());

        let shown = session_rows(&thread, &[100, 80, 60, 40, 20, 8]);

        let (app, _) = showing(100, 10, thread.clone());
        let bar = "Fix the flaky test in the socket m… · ~/Projects/Apps/NullCode · feat/session-information working";
        assert_eq!(rows(&settled(&app))[0], bar);
        let expected = [
            "claude-fable-5-2 · accept edits 5h 12%, resets in 2h · 7d 77%, resets in 5d",
            "claude-fable-5-2 · accept edits 5h 12%, resets in 2h · 7d 77%, resets in 5d",
            "claude-fable-5-2 · accept edits 5h 12% · 7d 77%",
            "accept edits 7d 77%",
            "7d 77%",
            "7d 77%",
        ];
        assert_eq!(shown, expected);
        let narrowest = session_rows(&thread, &[7]).remove(0);
        assert!(narrowest.starts_with('┃'), "a row with no room for the least of it: {narrowest:?}");
    }

    /// Words that say nothing is known of the limits give way before what the thread runs on; a thread whose model
    /// and mode are not yet known shows only them, at the row's end; and a provider with no source for the limits
    /// says so.
    #[test]
    fn what_says_nothing_is_known_of_the_limits_gives_way_before_the_model_and_the_mode() {
        let unknown = in_session(claude_settings(), Limits::NotYetKnown);
        let no_source = in_session(claude_settings(), Limits::NoSource);
        let unsaid = in_session(Settings::default(), Limits::NotYetKnown);

        let expected = ["claude-fable-5-2 · accept edits limits: not yet known", "claude-fable-5-2 · accept edits"];
        assert_eq!(session_rows(&unknown, &[60, 50]), expected);
        let no_source_rows = ["claude-fable-5-2 · accept edits limits: no source", expected[1]];
        assert_eq!(session_rows(&no_source, &[60, 50]), no_source_rows);
        assert_eq!(session_rows(&unsaid, &[60, 23]), ["limits: not yet known", "limits: not yet known"]);
        let (app, _) = showing(60, 10, unsaid);
        let row = settled(&app).lines().nth(1).unwrap().to_owned();
        // The row's margin.
        assert!(row.ends_with("limits: not yet known") && row.chars().count() == 59, "not at the row's end: {row:?}");
    }

    /// A limit says how old it is once that matters, and when its window resets, as time passes; once a window has
    /// reset, what was heard of it no longer holds, and it says so.
    #[test]
    fn a_limit_says_how_old_it_is_once_that_matters_and_its_reset_draws_nearer_as_time_passes() {
        let limits = Limits::Heard { windows: vec![heard(300, 12, 2 * 3600 + 900)] };
        let (app, _) = showing(100, 10, in_session(claude_settings(), limits));
        let mut shown = Vec::new();
        for later in [0, 20 * 60, 2 * 3600 + 900] {
            set_now(EPOCH + later);
            app.advance(AGES_EVERY);
            shown.push(rows(&settled(&app))[1].clone());
        }
        set_now(EPOCH);

        let expected = [
            "claude-fable-5-2 · accept edits 5h 12%, resets in 2h",
            "claude-fable-5-2 · accept edits 5h 12%, resets in 115m (21m ago)",
            "claude-fable-5-2 · accept edits 5h has reset (2h ago)",
        ];
        assert_eq!(shown, expected);
    }

    /// How old the limits are outlasts the model and the mode on a narrow terminal, since a number shown without its
    /// age would seem to hold now, and gives way only before the most used window itself would.
    #[test]
    fn a_limits_age_gives_way_after_the_model_and_the_mode_and_before_the_window() {
        let thread = in_session(claude_settings(), Limits::Heard { windows: vec![heard(300, 12, 2 * 3600 + 900)] });
        set_now(EPOCH + 20 * 60);

        let shown = session_rows(&thread, &[60, 40, 20, 10]);
        set_now(EPOCH);

        let expected = [
            "claude-fable-5-2 · accept edits 5h 12% (21m ago)",
            "accept edits 5h 12% (21m ago)",
            "5h 12% (21m ago)",
            "5h 12%",
        ];
        assert_eq!(shown, expected);
    }

    /// The words of a session row, each as often as it shows, as the row's separators and commas aside.
    fn words(row: &str) -> HashMap<String, usize> {
        let mut words = HashMap::new();
        for word in row.split_whitespace().map(|word| word.trim_end_matches(',')).filter(|word| *word != "·") {
            *words.entry(word.to_owned()).or_insert(0) += 1;
        }
        words
    }

    /// A narrower row never shows anything a wider one did not, in any state of what is known, from a terminal wider
    /// than it needs to one column: each part of it gives way once, and never comes back; and a model's name or a
    /// mode too long for the row is cut, so its beginning shows where there is room for it.
    #[test]
    fn the_session_row_gives_way_in_one_order_and_nothing_it_gave_up_comes_back() {
        let long = Settings {
            model: Setting::new("us.anthropic.claude-opus-4-5-20251101-v1:0"),
            mode: Setting::new("on-request, workspace-write, network"),
        };
        let mode_only = Settings { model: None, mode: Setting::new("accept edits") };
        let three = || {
            let windows = vec![
                heard(300, 40, 2 * 3600),
                heard_of(WEEK, None, None, Some(5 * 86_400)),
                heard_of(WEEK, Some(Models::Opus), Some(80), Some(3 * 86_400)),
            ];
            Limits::Heard { windows }
        };
        let reset_only = Limits::Heard { windows: vec![heard_of(300, None, None, Some(3 * 3600))] };
        let passed = Limits::Heard { windows: vec![heard(300, 90, 0), heard(WEEK, 30, 4 * 86_400)] };
        let states = [
            (claude_settings(), two_windows(), 0),
            (claude_settings(), two_windows(), 20 * 60),
            (claude_settings(), three(), 0),
            (Settings::default(), three(), 0),
            (mode_only, reset_only.clone(), 0),
            (claude_settings(), passed, 60),
            (long.clone(), two_windows(), 0),
            (long.clone(), Limits::NotYetKnown, 0),
            (claude_settings(), Limits::NotYetKnown, 0),
            (claude_settings(), Limits::NoSource, 0),
            (Settings::default(), Limits::NoSource, 0),
            (Settings::default(), reset_only, 0),
        ];
        for (settings, limits, later) in states {
            // With nothing in the conversation, the row under the bar is blank once the session row gives way whole.
            let thread =
                Thread { settings: settings.clone(), limits: limits.clone(), ..Thread::new(THREAD, "claude", "/") };
            let (app, _) = showing(120, 10, thread);
            set_now(EPOCH + later);
            let mut wider: Option<(u16, String)> = None;
            for width in (1..=120).rev() {
                app.resize(width, 10);
                let row = settled(&app).lines().nth(1).unwrap_or_default().to_owned();
                if let Some((was, wider)) = &wider {
                    let (now, before) = (words(&row), words(wider));
                    let back: Vec<_> = now.iter().filter(|(word, count)| before.get(*word) < Some(count)).collect();
                    assert!(
                        back.is_empty(),
                        "{settings:?} {limits:?}: {back:?} came back at {width} columns: {row:?}, at {was}: {wider:?}"
                    );
                }
                wider = Some((width, row));
            }
            set_now(EPOCH);
        }

        let rows = session_rows(&in_session(Settings::default(), three()), &[25]);
        assert_eq!(rows, ["5h 40% · 7d Opus 80%"], "a window that says only when it resets held the uses back");
        let rows = session_rows(&in_session(long, two_windows()), &[100]);
        assert_eq!(
            rows,
            ["us.anthropic.claude-opu… · on-request, workspace-w… 5h 12%, resets in 2h · 7d 77%, resets in 5d"]
        );
    }

    /// The clock that ages what the session row says of the limits paints nothing while nothing it shows can change:
    /// on a page with no thread, under the list, and on a row whose words do not age, or have not aged; once they
    /// have, it says them again.
    #[test]
    fn the_clock_repaints_only_a_session_row_whose_words_have_aged() {
        let idle = |app: &TestApp, later: u64| {
            settled(app);
            set_now(EPOCH + later);
            let frames = app.idle(AGES_EVERY * 4).frames;
            set_now(EPOCH);
            frames
        };
        let new = starting(100, 10, Start::New { agent: None, folder: "/home/someone".to_owned() }).0;
        let (listed, _) = showing(100, 10, in_session(claude_settings(), two_windows()));
        listed.press("ctrl+t");
        let unaging = showing(100, 10, in_session(claude_settings(), Limits::NoSource)).0;
        let unaged = showing(100, 10, in_session(claude_settings(), two_windows())).0;
        let aging = showing(100, 10, in_session(claude_settings(), two_windows())).0;

        let painted = [idle(&new, 3600), idle(&listed, 3600), idle(&unaging, 3600), idle(&unaged, 0)];
        assert_eq!(
            painted,
            [0, 0, 0, 0],
            "the page with no thread, the list, a row that cannot age, and one not yet aged"
        );
        assert!(idle(&aging, 3600) > 0, "a row whose words aged was not painted");
        set_now(EPOCH + 3600);
        assert_eq!(
            rows(&settled(&aging))[1],
            "claude-fable-5-2 · accept edits 5h 12%, resets in 75m · 7d 77%, resets in 5d (61m ago)"
        );
        set_now(EPOCH);
    }

    /// A new thread's page, before its first message is sent, has no thread for the session row to speak of, so the
    /// row under the bar says nothing until the thread the message starts is opened.
    #[test]
    fn a_new_threads_page_says_nothing_under_the_bar_until_its_thread_is_opened() {
        let under_bar = |frame: &str| frame.lines().nth(1).unwrap_or_default().trim().to_owned();
        let (app, _) = new_thread(Some("test"), PROJECT);
        let new = settled(&app);
        app.type_text("Hello");
        app.press("enter");
        let sent = settled(&app);
        app.proxy().send(DaemonMessage::Opened { thread: Thread::new(THREAD, "test", PROJECT) }).unwrap();
        let opened = settled(&app);

        assert_eq!(under_bar(&new), "", "{new}");
        assert_eq!(under_bar(&sent), "", "{sent}");
        assert_eq!(under_bar(&opened), "limits: not yet known", "{opened}");
    }

    /// A row the page has no room for wakes nothing as its words age, though they come to say something where they
    /// said nothing; where it has room, the row then takes it.
    #[test]
    fn the_clock_wakes_nothing_for_a_session_row_the_page_has_no_room_for() {
        let resetting = || Limits::Heard { windows: vec![heard_of(WEEK, None, None, Some(5 * 86_400))] };
        let reset = |height: u16| {
            let (app, _) = showing(14, height, in_session(Settings::default(), resetting()));
            let before = settled(&app);
            set_now(EPOCH + 6 * 86_400);
            let refreshes = app.idle(AGES_EVERY * 2).frames;
            let after = settled(&app);
            set_now(EPOCH);
            (before, refreshes, after)
        };
        let (short, tall) = (reset(7), reset(10));

        assert!(!short.0.contains("7d") && !short.2.contains("7d"), "{}\n{}", short.0, short.2);
        assert_eq!(short.1, 0, "the clock woke a page with no room for the session row:\n{}", short.2);
        assert!(!tall.0.contains("7d") && rows(&tall.2)[1] == "7d has reset", "{}\n{}", tall.0, tall.2);
    }

    /// The clock wakes nothing while the thread's terminal, what changed in its folder, or the list covers the page,
    /// however the row's words age meanwhile; once the page shows again, the row says them as they stand.
    #[test]
    fn the_clock_wakes_nothing_while_a_view_covers_the_page() {
        let resetting = || Limits::Heard { windows: vec![heard_of(WEEK, None, None, Some(5 * 86_400))] };
        for cover in ["ctrl+]", "ctrl+o", "ctrl+t"] {
            let (app, _) = showing(40, 10, in_session(Settings::default(), resetting()));
            app.press(cover);
            let covered = settled(&app);
            set_now(EPOCH + 6 * 86_400);
            let refreshes = app.idle(AGES_EVERY * 2).frames;
            app.press(if cover == "ctrl+]" { "ctrl+]" } else { "esc" });
            let back = settled(&app);
            set_now(EPOCH);

            assert!(!covered.contains("7d"), "{covered}");
            assert_eq!(refreshes, 0, "the clock woke the page under {cover}:\n{covered}");
            assert!(rows(&back)[1].starts_with("7d has reset"), "{back}");
        }
    }

    /// The session row is the thread's, so the list covers it with the rest of the page; and on a terminal too short
    /// to leave the conversation three rows of its own beside it, it gives way whole.
    #[test]
    fn the_session_row_goes_with_the_page_and_gives_way_whole_on_a_short_terminal() {
        let (app, _) = showing(60, 8, in_session(claude_settings(), two_windows()));
        let kept = settled(&app);
        app.resize(60, 7);
        let short = settled(&app);
        app.resize(60, 10);
        app.press("ctrl+t");
        let list = settled(&app);

        assert_eq!(rows(&kept)[1], "claude-fable-5-2 · accept edits 5h 12% · 7d 77%", "{kept}");
        assert!(!short.contains("7d 77%") && short.contains("┃ Fix"), "{short}");
        assert!(list.starts_with(" Threads") && !list.contains("7d 77%"), "{list}");
    }

    /// The thread shown, deleted from this client or another, is let go as any thread the daemon no longer has: its
    /// page becomes a new thread where it worked and says why, and what was typed for it, and sent to it and not
    /// shown taken, is kept, which ctrl+r puts in the box.
    #[test]
    fn a_thread_deleted_while_it_shows_is_let_go_and_what_was_typed_for_it_is_kept() {
        let (app, sent) = listing(80, 24, threads());
        app.type_text("Sent and not shown");
        app.press("enter");
        app.type_text("Typed for it");
        app.proxy().send(DaemonMessage::Gone { thread: THREAD }).unwrap();
        app.proxy().send(DaemonMessage::Unlisted { thread: THREAD }).unwrap();
        let gone = settled(&app);
        app.press("ctrl+r");
        let taken = settled(&app);
        app.press("enter");

        assert_eq!(rows(&gone)[0], "new thread · ~/project · test idle", "{gone}");
        let said = "The daemon no longer has this thread: this conversation was deleted. Enter starts a new thread \
                    here. Kept: what you had typed for the thread “Earlier question”, in ~/project, which the daemon no \
                    longer has (this conversation was deleted). ctrl+r puts it in the box.";
        assert_eq!(under_bar(&gone), said, "{gone}");
        assert!(!gone.contains("Earlier answer"), "the deleted conversation still shows:\n{gone}");
        assert!(!gone.contains("│ Typed for it"), "{gone}");
        assert!(in_order(&taken, &["│ Sent and not shown", "│ Typed for it"]), "{taken}");
        let send = message(THREAD, "Sent and not shown");
        assert_eq!(unnamed(&sent.borrow()), [send, start(Some("test"), PROJECT)]);
    }

    /// A thread followed and not shown that is deleted is let go too: what was typed for it is kept, and going back
    /// to it asks the daemon for it, which no longer has it, rather than show the conversation the screen held.
    #[test]
    fn a_thread_followed_and_not_shown_that_is_deleted_is_let_go_and_its_draft_kept() {
        let (app, sent) = listing(80, 24, threads());
        app.type_text("Draft for the earlier thread");
        app.press("ctrl+t");
        app.press("enter");
        app.proxy().send(DaemonMessage::Opened { thread: notes(4) }).unwrap();
        settled(&app);
        app.proxy().send(DaemonMessage::Gone { thread: THREAD }).unwrap();
        let gone = settled(&app);
        app.press("ctrl+t");
        for _ in 0..2 {
            app.press("down");
        }
        app.press("enter");

        let said = "Kept: what you had typed for the thread “Earlier question”, in ~/project, which the daemon no \
                    longer has (this conversation was deleted). ctrl+r puts it in the box.";
        assert!(under_bar(&gone).contains(said), "{gone}");
        assert!(gone.contains("Write the notes"), "the thread shown changed:\n{gone}");
        let open = |id| ClientMessage::Open { thread: ThreadId(id) };
        assert_eq!(unnamed(&sent.borrow()), [open(4), open(1)]);
    }

    /// A deletion confirmed in the list is sent to the daemon, whose answer comes in the order asked, so an open asked
    /// after it is answered as the open it is.
    #[test]
    fn a_deletion_confirmed_is_sent_and_answered_in_the_order_asked() {
        let (app, sent) = listing(80, 24, threads());
        app.press("ctrl+t");
        app.press("d");
        app.advance(ARM_AFTER);
        app.press("ctrl+y");
        app.press("down");
        app.press("enter");
        app.proxy().send(DaemonMessage::Unlisted { thread: ThreadId(4) }).unwrap();
        app.proxy().send(DaemonMessage::Deleted { thread: ThreadId(4), not_removed: None }).unwrap();
        app.proxy().send(DaemonMessage::Refused { reason: "this daemon has no thread 2".to_owned() }).unwrap();
        let refused = settled(&app);

        let (delete, open) = (
            ClientMessage::Delete { thread: ThreadId(4), remove_worktree: false },
            ClientMessage::Open { thread: ThreadId(2) },
        );
        assert_eq!(unnamed(&sent.borrow()), [delete, open]);
        assert!(refused.contains("Cannot open it: this daemon has no thread 2"), "{refused}");
        assert!(!refused.contains("Write the notes"), "{refused}");
    }

    /// A deletion ends in words the user can act on however the link fails it: one the link would not take, or
    /// never wrote, was not carried out and is to be done again; one written that the daemon never answered may have
    /// been, which the list shows once the link is back, or, if it will not come back, is not known.
    #[test]
    fn a_deletion_the_link_fails_says_whether_it_may_have_been_carried_out() {
        let confirmed = || {
            let (app, sent) = listing(80, 24, threads());
            app.press("ctrl+t");
            app.press("d");
            app.advance(ARM_AFTER);
            (app, sent)
        };
        let delete = || ClientMessage::Delete { thread: ThreadId(4), remove_worktree: false };
        let mut said = Vec::new();
        let (app, _) = confirmed();
        link_takes(false);
        app.press("ctrl+y");
        link_takes(true);
        said.push(settled(&app));
        // As the link says it: first that it is bringing the link back, and only after, if it cannot, that it will
        // not.
        for disconnected in [
            vec![Disconnected { unsent: vec![delete()], ..dropped() }],
            vec![dropped()],
            vec![dropped(), dropped(), Disconnected { retrying: false, ..dropped() }],
        ] {
            let (app, _) = confirmed();
            app.press("ctrl+y");
            for disconnected in disconnected {
                app.proxy().send(disconnected).unwrap();
            }
            said.push(settled(&app));
        }

        let expected =
            ["Not deleted, as the daemon could not be reached.", DELETE_NOT_SENT, DELETE_DROPPED, DELETE_NEVER_KNOWN];
        for (frame, expected) in said.iter().zip(expected) {
            assert!(rows(frame).join(" ").contains(expected), "expected {expected:?}:\n{frame}");
        }
        assert!(!rows(&said[3]).join(" ").contains("once the link is back"), "{}", said[3]);
    }

    /// What the list says of a deletion the daemon never answered is true at each moment, whatever order the link's
    /// news comes in. The row waits as deleting, and the notice says the deletion may have been carried out, through
    /// every connection that closes before the daemon lists its threads, until a list answers it, by showing whether
    /// the thread is still there, or the link's final word says nothing will. No notice promises the link's return
    /// once it will not come.
    #[test]
    fn a_deletion_never_answered_waits_until_a_list_shows_it_or_the_link_gives_up() {
        let asked = || {
            let (app, _) = listing(80, 24, threads());
            app.press("ctrl+t");
            app.press("d");
            app.advance(ARM_AFTER);
            app.press("ctrl+y");
            app
        };
        let row = |frame: &str| rows(frame).into_iter().find(|row| row.contains("Write the notes")).unwrap_or_default();
        let said = |frame: &str| rows(frame).join(" ");
        let list = |without: Option<u64>| DaemonMessage::List {
            agents: vec!["test".to_owned()],
            threads: threads().into_iter().filter(|thread| Some(thread.id.0) != without).collect(),
            choosing: Vec::new(),
        };
        let given_up = || Disconnected { retrying: false, ..dropped() };

        // Connection 1 closes before it answers, connection 2 before it lists, and connection 3 is refused for good.
        let app = asked();
        let mut frames = Vec::new();
        app.proxy().send(dropped()).unwrap();
        frames.push(settled(&app));
        app.proxy().send(Reconnected).unwrap();
        frames.push(settled(&app));
        app.proxy().send(dropped()).unwrap();
        frames.push(settled(&app));
        app.proxy().send(given_up()).unwrap();
        let ended = settled(&app);
        let mut answered = Vec::new();
        for without in [Some(4), None] {
            let app = asked();
            app.proxy().send(dropped()).unwrap();
            app.proxy().send(Reconnected).unwrap();
            app.proxy().send(list(without)).unwrap();
            answered.push(settled(&app));
        }
        let app = asked();
        let unsent = Disconnected {
            unsent: vec![ClientMessage::Delete { thread: ThreadId(4), remove_worktree: false }],
            ..dropped()
        };
        app.proxy().send(unsent).unwrap();
        app.proxy().send(given_up()).unwrap();
        let unsent_ended = settled(&app);

        for (at, frame) in frames.iter().enumerate() {
            assert!(row(frame).contains("deleting"), "at {at}, the deletion stopped waiting:\n{frame}");
            assert!(said(frame).contains(DELETE_DROPPED), "at {at}:\n{frame}");
        }
        assert!(said(&ended).contains(DELETE_NEVER_KNOWN), "{ended}");
        assert!(!row(&ended).contains("deleting"), "{ended}");
        let gone = "dropped before it answered the deletion of “Write the notes”, which the daemon no longer lists.";
        assert!(said(&answered[0]).contains(gone) && row(&answered[0]).is_empty(), "{}", answered[0]);
        let there = "dropped before it answered the deletion of “Write the notes”, which the daemon still lists.";
        assert!(said(&answered[1]).contains(there), "{}", answered[1]);
        assert!(!row(&answered[1]).contains("deleting"), "{}", answered[1]);
        assert!(said(&unsent_ended).contains(DELETE_NOT_SENT), "{unsent_ended}");
        for frame in [&ended, &unsent_ended] {
            assert!(!said(frame).contains("once the link is back"), "a promise outlived the link:\n{frame}");
        }
    }

    /// After the link comes back, the list holds numbers from the connection that ended until the daemon lists its
    /// threads again, and a daemon back on other state may hold another conversation under one, so nothing is
    /// deleted by them: a deletion asked for then says why it waits, and once the daemon has listed its threads it
    /// deletes the thread it listed.
    #[test]
    fn nothing_is_deleted_by_a_number_from_before_the_link_came_back_until_the_daemon_lists_its_threads() {
        let (app, sent) = listing(80, 24, threads());
        app.press("ctrl+t");
        app.proxy().send(dropped()).unwrap();
        app.proxy().send(Reconnected).unwrap();
        settled(&app);
        app.press("d");
        let waiting = settled(&app);
        app.advance(ARM_AFTER);
        app.press("ctrl+y");
        let sent_before = unnamed(&sent.borrow());
        let elsewhere = vec![summary(4, "/srv/other", "Another store's thread", ThreadState::Idle)];
        app.proxy()
            .send(DaemonMessage::List { agents: vec!["test".to_owned()], threads: elsewhere, choosing: Vec::new() })
            .unwrap();
        settled(&app);
        app.press("d");
        let asked = settled(&app);
        app.advance(ARM_AFTER);
        app.press("ctrl+y");

        assert!(waiting.contains("Not deleted, as the daemon had yet to list its threads again."), "{waiting}");
        assert!(
            !sent_before.contains(&ClientMessage::Delete { thread: ThreadId(4), remove_worktree: false }),
            "{sent_before:?}"
        );
        assert!(asked.contains("Delete “Another store's thread”?"), "{asked}");
        assert_eq!(sent.borrow().last(), Some(&ClientMessage::Delete { thread: ThreadId(4), remove_worktree: false }));
    }
}
