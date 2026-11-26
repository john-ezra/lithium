//! The screen: a thread, or the list of the daemon's threads, which ctrl+t shows in its place.
//!
//! A thread shows as a bar, its conversation, and a message box. The screen decides which shows, and keeps what the
//! connection follows: a thread opened once stays followed, so going back to it shows it at once, as it stands.

use crate::conversation::{Conversation, Key};
use crate::fit::{columns, cut_end, cut_start, fitted, folder_as_shown, one_line, printable, wrapped, wrapped_within};
use crate::link::Disconnected;
use crate::list::{Chosen, List, branch_shown, state_word};
use crate::page;
use crate::worktree::Choice;
use nullcode_protocol::{ClientMessage, DaemonMessage, Thread, ThreadId};
use opentui::input::{KeyEvent, KeyEventKind};
use opentui::native::WrapMode;
use opentui::prelude::*;
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

/// What the screen shows first.
pub enum Start {
    /// A thread the daemon has, which the connection follows.
    Thread(Thread),
    /// A thread to start on `agent`, or on the daemon's first agent, in `folder` once its first message is sent.
    New { agent: Option<String>, folder: String },
}

/// Fills `app` with the screen, showing `start`, and folders in `home`, the home directory, from a `~`. The screen then
/// follows the [`DaemonMessage`]s and the [`Disconnected`] the app receives, and hands to `send` each message the user
/// submits, each interrupt, each answer to a request, each thread the user opens, and each thread the user starts. It
/// follows the threads that come to it by [`DaemonMessage::Opened`], and the list that comes by
/// [`DaemonMessage::List`], and asks for neither.
pub fn build(app: &App, start: Start, home: Option<String>, send: impl FnMut(ClientMessage) + 'static) {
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
        .child(&refusal)
        .child(&body)
        .child(&others)
        .child(&choice.view)
        .child(&message_box);
    let list = List::new(app, home.clone());
    app.root().add(&page).add(&list.view);
    let shown = match start {
        Start::Thread(thread) => Shown::Thread(Conversation::new(app, thread, true)),
        Start::New { agent, folder } => Shown::New(New { agent, folder, stage: Stage::Typing }),
    };
    if let Shown::Thread(conversation) = &shown {
        body.add(&conversation.borrow().view);
    }
    let screen = Rc::new(RefCell::new(Screen {
        shown,
        followed: HashMap::new(),
        opening: VecDeque::new(),
        wanted: None,
        drafts: HashMap::new(),
        first_agent: None,
        list,
        home,
        disconnected: None,
        theme,
        bar,
        title,
        status,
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

    app.on_message({
        let screen = screen.clone();
        move |cx, message: &DaemonMessage| {
            let mut screen = screen.borrow_mut();
            let app = cx.app();
            match message {
                DaemonMessage::Snapshot { thread } if let Some(conversation) = screen.conversation_of(thread.id) => {
                    conversation.borrow_mut().show(app, thread.clone());
                    screen.refresh(app);
                }
                DaemonMessage::Snapshot { thread } => {
                    if let Some(followed) = screen.followed.get_mut(&thread.id) {
                        *followed = thread.clone();
                    }
                }
                DaemonMessage::Event { thread, event } if let Some(conversation) = screen.conversation_of(*thread) => {
                    conversation.borrow_mut().apply(app, event);
                    screen.refresh(app);
                }
                DaemonMessage::Event { thread, event } => {
                    if let Some(followed) = screen.followed.get_mut(thread) {
                        followed.apply(event);
                    }
                }
                DaemonMessage::Opened { thread } => screen.opened(app, thread.clone()),
                DaemonMessage::Refused { reason } => screen.refused(app, reason),
                DaemonMessage::List { agents, threads } => {
                    screen.first_agent = agents.first().cloned();
                    screen.list.replace(threads.clone());
                    screen.list_changed(app);
                }
                DaemonMessage::Listed { thread } => {
                    screen.list.update(thread.clone());
                    screen.list_changed(app);
                }
            }
        }
    });
    app.on_message({
        let screen = screen.clone();
        move |cx, Disconnected(reason): &Disconnected| {
            let mut screen = screen.borrow_mut();
            screen.disconnected = Some(reason.clone());
            while !screen.opening.is_empty() {
                screen.refused(cx.app(), "the daemon cannot be reached");
            }
            if let Shown::Thread(conversation) = &screen.shown {
                conversation.borrow_mut().lose_daemon(cx.app());
            }
            screen.list_changed(cx.app());
        }
    });
    app.on_resize({
        let screen = screen.clone();
        move |cx, _, _| screen.borrow_mut().list_changed(cx.app())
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
        move |cx, _| screen.borrow().refresh(cx.app())
    });
    message.on_submit({
        let message = message.clone();
        move |cx, text| {
            let mut screen = screen.borrow_mut();
            let screen = &mut *screen;
            // A message that cannot reach the daemon stays in the box rather than vanish.
            if text.trim().is_empty() || screen.disconnected.is_some() {
                return;
            }
            let worktree = screen.choice.wanted();
            match &mut screen.shown {
                Shown::New(New { stage: Stage::Starting(_), .. }) => return,
                Shown::New(New { agent, folder, stage }) => {
                    let start = ClientMessage::Start { agent: agent.clone(), folder: folder.clone(), worktree };
                    *stage = Stage::Starting(text.to_owned());
                    screen.opening.push_back(Opening::Start);
                    (screen.send)(start);
                }
                Shown::Thread(conversation) => {
                    let thread = conversation.borrow().thread().id;
                    (screen.send)(ClientMessage::Send { thread, text: text.to_owned() });
                }
            }
            message.set_text("");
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

/// A thread yet to start, which its first message starts on `agent`, or on the daemon's first agent, in `folder`.
struct New {
    agent: Option<String>,
    folder: String,
    stage: Stage,
}

/// How far a new thread has come.
enum Stage {
    /// Its first message is being typed.
    Typing,
    /// The daemon is starting it, which once started is sent this, its first message. The thread shows until the
    /// daemon answers.
    Starting(String),
    /// The daemon would not start it, for this reason.
    Refused(String),
}

/// What the screen has asked the daemon to open, which it answers in the order asked.
enum Opening {
    /// A thread it has, chosen in the list.
    Thread(ThreadId),
    /// The new thread shown, which the daemon is starting.
    Start,
}

/// The thread shown, the others followed, the list, and the widgets that show them.
struct Screen {
    shown: Shown,
    /// Every other thread the connection follows, as the daemon last told it.
    followed: HashMap<ThreadId, Thread>,
    /// What the daemon has yet to answer, in the order asked.
    opening: VecDeque<Opening>,
    /// The thread chosen in the list that the user waits there to see, until it shows or the user leaves the list.
    wanted: Option<ThreadId>,
    /// What was typed in the message box of each thread followed and not shown, and not sent.
    drafts: HashMap<ThreadId, String>,
    /// The agent a thread whose start names none starts on, once the daemon has said.
    first_agent: Option<String>,
    list: List,
    /// The home directory, which folders show from as `~`.
    home: Option<String>,
    /// Why the daemon is gone, once it is.
    disconnected: Option<String>,
    theme: Theme,
    /// Along the top, where the thread stands.
    bar: View,
    title: Text,
    status: Text,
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
    /// Why the daemon would not start the new thread shown.
    refusal: Text,
    send: Box<dyn FnMut(ClientMessage)>,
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

impl Screen {
    /// Acts on `key` before the message box sees it, and says whether it did: in the list while it shows, and else
    /// ctrl+t, which shows it, a new thread's worktree choice, and the conversation's keys.
    fn key(&mut self, app: &App, key: &KeyEvent) -> bool {
        if key.kind == KeyEventKind::Release {
            return false;
        }
        if self.list.view.is_visible() {
            return self.list_key(app, key);
        }
        if key.matches("ctrl+t") {
            if !self.starting() {
                self.show_list(app);
            }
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

    /// Shows where the thread stands in the bar, why it would not start if it would not, the notice of other threads
    /// that ask, and under the message box the keys that work now but for those that answer a request, which the panel
    /// names, as many as fit; and shares the page's rows among them.
    fn refresh(&self, app: &App) {
        let width = usize::from(app.size().0);
        let (title, folder, branch, agent, state, running, enter_allows) = match &self.shown {
            Shown::Thread(conversation) => {
                let conversation = conversation.borrow();
                let thread = conversation.thread();
                let state = state_word(thread.state(), &self.theme).0;
                let (folder, agent) = (thread.folder.clone(), thread.agent.clone());
                let (title, branch) =
                    (thread.title().into_owned(), branch_shown(app, thread.head.as_ref(), thread.worktree));
                (title, folder, branch, agent, state, thread.running_turn.is_some(), conversation.enter_allows())
            }
            Shown::New(New { agent, folder, stage }) => {
                let state = if matches!(stage, Stage::Starting(_)) { "starting" } else { "idle" };
                let agent = agent.as_ref().or(self.first_agent.as_ref()).cloned().unwrap_or_default();
                (String::new(), folder.clone(), String::new(), agent, state, false, false)
            }
        };
        let status = match &self.disconnected {
            Some(reason) => format!("disconnected: {reason}"),
            None => state.to_owned(),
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
        let refusal = match &self.shown {
            Shown::New(New { stage: Stage::Refused(reason), .. }) => {
                Some(format!("Cannot start the thread: {}", printable(reason)))
            }
            _ => None,
        };
        let reachable = self.disconnected.is_none();
        let choosing = matches!(&self.shown, Shown::New(New { stage, .. }) if !matches!(stage, Stage::Starting(_)));
        let (worktree, naming) = (choosing && self.choice.is_on(), choosing && self.choice.has_keyboard());
        let hints = [
            (reachable && running).then_some("esc interrupt"),
            Some("ctrl+t threads"),
            // Enter allows the request ctrl+y was pressed for.
            (reachable && !enter_allows && !naming).then_some("enter send"),
            naming.then_some("tab message"),
            (worktree && !naming).then_some("tab branch"),
            choosing.then_some(if worktree { "ctrl+g no worktree" } else { "ctrl+g worktree" }),
            Some("ctrl+c quit"),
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
        self.lay_out(app, refusal.as_deref(), notice);
    }

    /// Gives each part of the page the rows [`page::share`] decides it gets of what there is to show: the bar, the
    /// thread's conversation and its request, the new thread's worktree choice, the `refusal` to start it, the notice
    /// if there is to be one, and the message box. A part given none is not drawn.
    fn lay_out(&self, app: &App, refusal: Option<&str>, notice: bool) {
        let (width, height) = app.size();
        // The refusal's margins.
        let room = usize::from(width).saturating_sub(2);
        let refusal = refusal.map(|refusal| (refusal, wrapped(app, refusal, room)));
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
            request: conversation.and_then(|conversation| conversation.borrow().wants(app)),
            refusal: refusal.as_ref().map_or(0, |(_, lines)| rows(lines.len())),
            notice,
            choice: u16::from(conversation.is_none() && self.choice.is_on()),
            message: typed
                .map_or(1, |(typed, _)| u16::try_from(typed).unwrap_or(MESSAGE_LINES))
                .clamp(1, MESSAGE_LINES),
        };
        let given = page::share(height, wants);
        self.bar.height(given.bar).visible(given.bar > 0);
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
        let conversation = Conversation::new(app, thread, self.disconnected.is_none());
        self.show_page(app, Shown::Thread(conversation));
    }

    /// Shows `shown` in place of the thread shown, which stays followed with what was typed for it, or which is
    /// forgotten if it had yet to start.
    fn show_page(&mut self, app: &App, shown: Shown) {
        let typed = self.message.text();
        self.body.clear();
        let draft = match &shown {
            Shown::Thread(conversation) => {
                self.body.add(&conversation.borrow().view);
                self.drafts.remove(&conversation.borrow().thread().id)
            }
            Shown::New(_) => {
                self.choice.reset();
                None
            }
        };
        if let Shown::Thread(left) = std::mem::replace(&mut self.shown, shown) {
            let left = left.borrow().thread().clone();
            if !typed.is_empty() {
                self.drafts.insert(left.id, typed);
            }
            self.followed.insert(left.id, left);
        }
        self.message.set_text(draft.unwrap_or_default());
        self.reveal(app);
    }

    /// Shows the list in place of the thread, choosing the first thread that asks the user's permission, if another
    /// does, and else the thread shown.
    fn show_list(&mut self, app: &App) {
        if let Shown::Thread(conversation) = &self.shown {
            conversation.borrow_mut().set_showing(app, false);
        }
        self.list.choose_for(self.shown_id());
        self.page.visible(false);
        self.list.view.visible(true);
        app.blur();
        self.list.draw(app, self.disconnected.is_some());
    }

    /// Shows the page, in the list's place if the list shows, with the conversation on it on screen.
    fn reveal(&mut self, app: &App) {
        self.wanted = None;
        self.list.view.visible(false);
        self.page.visible(true);
        if let Shown::Thread(conversation) = &self.shown {
            conversation.borrow_mut().set_showing(app, true);
        }
        self.message.focus();
        self.refresh(app);
    }

    /// Acts on `key` while the list is shown, and says whether it did. The list takes every key but those the app
    /// acts on itself, such as ctrl+c.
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
                self.show_page(app, Shown::New(New { agent, folder, stage: Stage::Typing }));
            }
            Some(Chosen::Back) => self.reveal(app),
            None => {}
        }
        self.list_changed(app);
        !key.matches("ctrl+c")
    }

    /// Shows the thread `id`, at once if the screen follows it already, asking the daemon to look where its folder
    /// stands now, as opening it does, else once the daemon has opened it.
    fn open(&mut self, app: &App, id: ThreadId) {
        if self.shown_id() == Some(id) || self.followed.contains_key(&id) {
            if self.disconnected.is_none() {
                (self.send)(ClientMessage::Look { thread: id });
            }
            return match self.followed.remove(&id) {
                Some(thread) => self.show_thread(app, thread),
                None => self.reveal(app),
            };
        }
        if self.disconnected.is_some() {
            return self.list.refuse("the daemon cannot be reached");
        }
        self.wanted = Some(id);
        if !self.opening.iter().any(|opening| matches!(opening, Opening::Thread(asked) if *asked == id)) {
            self.opening.push_back(Opening::Thread(id));
            (self.send)(ClientMessage::Open { thread: id });
        }
    }

    /// Follows `thread`, which the daemon opened as the screen asked, and shows it if the user waits for it in the
    /// list. A thread started is the new thread shown, which becomes it, with whatever has been typed since, and is
    /// sent its first message.
    fn opened(&mut self, app: &App, thread: Thread) {
        let id = thread.id;
        match self.opening.pop_front() {
            Some(Opening::Start) => {
                let conversation = Conversation::new(app, thread, true);
                self.body.add(&conversation.borrow().view);
                let first = match std::mem::replace(&mut self.shown, Shown::Thread(conversation)) {
                    Shown::New(New { stage: Stage::Starting(first), .. }) => first,
                    _ => unreachable!("a thread starts only from the new thread shown, which shows until it has"),
                };
                self.reveal(app);
                (self.send)(ClientMessage::Send { thread: id, text: first });
            }
            _ if self.wanted == Some(id) => self.show_thread(app, thread),
            _ => drop(self.followed.insert(id, thread)),
        }
    }

    /// Says why the daemon would not open or start what the screen asked for, where the user waits for it: on the
    /// new thread shown, with its first message back in the box above whatever has been typed since, or in the list.
    fn refused(&mut self, app: &App, reason: &str) {
        match self.opening.pop_front() {
            Some(Opening::Start) => {
                let Shown::New(New { stage, .. }) = &mut self.shown else {
                    unreachable!("a thread starts only from the new thread shown, which shows until it has")
                };
                let Stage::Starting(first) = std::mem::replace(stage, Stage::Refused(reason.to_owned())) else {
                    unreachable!("a thread is started only once it has a first message")
                };
                let typed = self.message.text();
                self.message.set_text(if typed.is_empty() { first } else { format!("{first}\n{typed}") });
            }
            Some(Opening::Thread(id)) if self.wanted == Some(id) => {
                self.wanted = None;
                self.list.refuse(reason);
            }
            Some(Opening::Thread(_)) | None => {}
        }
        self.list_changed(app);
    }

    /// Redraws what shows the list: the list, if it is shown, and the thread's word of the others that ask.
    fn list_changed(&mut self, app: &App) {
        if self.list.view.is_visible() {
            self.list.draw(app, self.disconnected.is_some());
        }
        self.refresh(app);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::ARM_AFTER;
    use crate::testing::*;
    use nullcode_protocol::{Answer, Head, ItemId, ItemKind, NewWorktree, ThreadEvent, ThreadState};
    use opentui::testing::TestApp;
    use std::time::Duration;

    #[test]
    fn a_typed_message_goes_to_the_daemon_whole_and_the_box_empties() {
        let (app, sent) = screen();

        app.type_text("What is two plus two?");
        app.press("enter");

        assert_eq!(*sent.borrow(), [ClientMessage::Send { thread: THREAD, text: "What is two plus two?".to_owned() }]);
        assert!(!app.render().text().contains("What is two plus two?"));
    }

    /// The keys under the message box say only what fits: on a narrow terminal they drop from the least important
    /// end, interrupt kept longest, then send, the list of threads, quit, and new line, and they follow the
    /// terminal's size.
    #[test]
    fn the_keys_drop_from_the_least_important_end_until_they_fit_the_terminal() {
        let (app, _) = asked();
        let mut shown = Vec::new();
        for width in [86, 85, 63, 62, 49, 48, 36, 35, 19, 18] {
            app.resize(width, 30);
            shown.push(keys(&settled(&app)).to_owned());
        }

        let expected = [
            "esc interrupt · ctrl+t threads · enter send · ctrl+c quit · shift+enter new line",
            "esc interrupt · ctrl+t threads · enter send · ctrl+c quit",
            "esc interrupt · ctrl+t threads · enter send · ctrl+c quit",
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
        thread.apply(&ThreadEvent::MessageWaiting { item: ItemId(0), text: "Fix \x1b[31mthe\x1b[0m\ttest".to_owned() });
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
        thread.apply(&ThreadEvent::MessageWaiting { item: ItemId(0), text: "Fix the flaky test".to_owned() });
        for width in [6, 10, 30, 52, 80] {
            let (app, _) = showing(width, 10, thread.clone());
            app.proxy().send(Disconnected("the daemon closed the connection".to_owned())).unwrap();
            let frame = settled(&app);

            let status = cut_end(&app, "disconnected: the daemon closed the connection", usize::from(width) - 2);
            let bar = frame.lines().next().unwrap().trim_end();
            let before = bar.strip_suffix(status.as_str()).unwrap_or_else(|| panic!("{width}: {bar:?}\n{frame}"));
            assert!(before.ends_with(' '), "{width}: the state was run into: {bar:?}");
            assert!(!before.trim().starts_with('·'), "{width}: a separator with no title: {bar:?}");
            assert!(!frame.lines().nth(1).unwrap().contains("con"), "{width}: the bar took two rows\n{frame}");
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
        assert_eq!(*sent.borrow(), [ClientMessage::Send { thread: THREAD, text: "Still here".to_owned() }]);
    }

    #[test]
    fn a_message_typed_after_the_daemon_is_gone_stays_in_the_box() {
        let (app, sent) = screen();
        app.proxy().send(Disconnected("the daemon closed the connection".to_owned())).unwrap();

        app.type_text("Are you there?");
        app.press("enter");

        assert!(sent.borrow().is_empty());
        let frame = app.render().text();
        assert!(frame.contains("Are you there?"), "the message left the box:\n{frame}");
        assert!(frame.contains("disconnected"), "the screen does not say the daemon is gone:\n{frame}");
    }

    /// The thread `id` as the daemon opens it, as the thread 4 of [`threads`] is: its turn asks to write the notes, as
    /// the item 2, through its call, the item 1.
    fn notes(id: u64) -> Thread {
        let mut thread = Thread::new(ThreadId(id), "test", PROJECT);
        for event in [
            ThreadEvent::MessageWaiting { item: ItemId(0), text: "Write the notes".to_owned() },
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
        app.proxy().send(DaemonMessage::List { agents: vec!["test".to_owned()], threads }).unwrap();
        app.advance(ARM_AFTER);
        settled(&app);
        app.press("ctrl+t");
        app.press("enter");
        let asked = settled(&app);
        let sent_asking = sent.borrow().clone();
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
        assert_eq!(sent.borrow()[1..], [allow]);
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
        let sent_early = sent.borrow().clone();
        app.advance(ARM_AFTER);
        app.press("ctrl+y");

        assert_eq!(sent_early, [], "a request never seen was answered");
        let allow = ClientMessage::Answer { thread: THREAD, item: ItemId(4), answer: Answer::Allow };
        assert_eq!(sent.borrow()[..], [allow]);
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
        assert_eq!(*sent.borrow(), [ClientMessage::Open { thread: ThreadId(4) }, look(1), look(4)]);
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
        ClientMessage::Start { agent: agent.map(str::to_owned), folder: folder.to_owned(), worktree: None }
    }

    fn start_in_worktree(branch: Option<&str>) -> ClientMessage {
        let worktree = Some(NewWorktree { branch: branch.map(str::to_owned) });
        ClientMessage::Start { agent: Some("test".to_owned()), folder: PROJECT.to_owned(), worktree }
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
        let sent_starting = sent.borrow().clone();
        app.proxy().send(DaemonMessage::Opened { thread: Thread::new(ThreadId(7), "test", PROJECT) }).unwrap();
        let hello = ThreadEvent::MessageWaiting { item: ItemId(0), text: "Hello".to_owned() };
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
        let send = |text: &str| ClientMessage::Send { thread: ThreadId(7), text: text.to_owned() };
        assert_eq!(sent.borrow()[1..], [send("Hello"), send("And then")]);
    }

    /// A new thread that names no agent starts on the daemon's first, which it shows once the daemon has said which
    /// that is, while the start still leaves the choice to the daemon.
    #[test]
    fn a_new_thread_that_names_no_agent_shows_the_daemons_first_once_the_daemon_has_named_it() {
        let (app, sent) = new_thread(None, PROJECT);
        let unnamed = settled(&app);
        let agents = vec!["claude".to_owned(), "test".to_owned()];
        app.proxy().send(DaemonMessage::List { agents, threads: threads() }).unwrap();
        let named = settled(&app);
        app.type_text("Hello");
        app.press("enter");

        assert_eq!(rows(&unnamed)[0], "new thread · ~/project idle", "{unnamed}");
        assert_eq!(rows(&named)[0], "new thread · ~/project · claude idle", "{named}");
        assert_eq!(sent.borrow()[..], [start(None, PROJECT)]);
    }

    /// A new thread the daemon will not start says why, and its first message goes back in the box, above anything
    /// typed since, to send again. So does one the daemon is gone before it starts.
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
        assert_eq!(*sent.borrow(), [start(Some("nope"), PROJECT), start(Some("nope"), PROJECT)]);

        let (app, _) = new_thread(Some("test"), PROJECT);
        app.type_text("Hello");
        app.press("enter");
        app.proxy().send(Disconnected("the daemon closed the connection".to_owned())).unwrap();
        settled(&app);
        app.press("ctrl+t");
        let gone = settled(&app);
        app.press("escape");
        let back = settled(&app);
        assert!(gone.starts_with(" Threads"), "the list does not show once the start cannot be answered:\n{gone}");
        assert!(back.contains("Cannot start the thread: the daemon cannot be reached"), "{back}");
        assert!(back.contains("│ Hello"), "the first message is lost:\n{back}");
    }

    /// Ctrl+g chooses to start the new thread in a new worktree of its folder's repository, on a branch whose name the
    /// user types, tab or enter going on to the message, which starts the thread there.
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

        assert!(!folder_itself.contains("worktree on"), "{folder_itself}");
        assert!(keys(&folder_itself).contains("ctrl+g worktree"), "{folder_itself}");
        assert_eq!(choice(&chosen), "in a new worktree on branch named by the daemon", "{chosen}");
        assert_eq!(keys(&chosen), "ctrl+t threads · tab message · ctrl+g no worktree · ctrl+c quit", "{chosen}");
        assert_eq!(choice(&named), "in a new worktree on branch feat/login", "{named}");
        assert!(typing.contains("│ Hello"), "the message was not typed in its box:\n{typing}");
        assert!(keys(&typing).starts_with("ctrl+t threads · enter send · tab branch · ctrl+g no worktree"), "{typing}");
        assert_eq!(*sent.borrow(), [start_in_worktree(Some("feat/login"))]);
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

        assert_eq!(*sent.borrow(), [start_in_worktree(None)]);
        assert!(!typing.contains("worktree on"), "{typing}");
        assert!(typing.contains("│ Hello"), "{typing}");
        assert_eq!(*sent_without.borrow(), [start(Some("test"), PROJECT)]);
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
        assert_eq!(*sent.borrow(), [start_in_worktree(Some("main"))]);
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
        fixing.apply(&ThreadEvent::MessageWaiting { item: ItemId(0), text: "Fix the flaky test".to_owned() });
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
        deploying.apply(&ThreadEvent::MessageWaiting { item: ItemId(0), text: "Deploy the site".to_owned() });
        app.proxy().send(DaemonMessage::Opened { thread: deploying }).unwrap();
        let after_going_back = settled(&app);

        let open = |id| ClientMessage::Open { thread: ThreadId(id) };
        assert_eq!(*sent.borrow(), [open(4), open(2), open(3)]);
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
        assert_eq!(*sent.borrow(), [start(Some("claude"), "/srv/site")]);
        assert!(app.is_quitting(), "ctrl+c in the list did not quit");
    }

    /// What the daemon says when it will not start or open a thread is from outside, and holds what Git or the
    /// system said, so it shows as printable text: its escape sequences, and what they carry, show nothing.
    #[test]
    fn why_the_daemon_will_not_start_or_open_a_thread_shows_as_printable_text() {
        let reason = "Git said \x1b]8;;https://example.com\x07link\x1b]8;;\x07 and \x1b[31mred\x1b[0m\x07";
        let (app, _) = new_thread(Some("test"), PROJECT);
        app.type_text("Hello");
        app.press("enter");
        app.proxy().send(DaemonMessage::Refused { reason: reason.to_owned() }).unwrap();
        let started = settled(&app);
        let (app, _) = listing(80, 24, threads());
        app.press("ctrl+t");
        app.press("enter");
        app.proxy().send(DaemonMessage::Refused { reason: reason.to_owned() }).unwrap();
        let opened = settled(&app);

        assert!(rows(&started).contains(&"Cannot start the thread: Git said link and red".to_owned()), "{started}");
        assert!(rows(&opened).contains(&"Cannot open it: Git said link and red".to_owned()), "{opened}");
        assert!(!started.contains("example") && !opened.contains("example"), "{started}{opened}");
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
        app.proxy().send(Disconnected("the daemon closed the connection".to_owned())).unwrap();
        settled(&app);
        app.press("enter");
        let gone = settled(&app);
        app.press("down");
        app.press("enter");
        let shown = settled(&app);

        assert!(rows(&refused).contains(&"Cannot open it: this daemon has no thread 4".to_owned()), "{refused}");
        assert!(!moved.contains("Cannot open it"), "{moved}");
        assert_eq!(rows(&gone)[0], "Threads disconnected", "{gone}");
        assert!(rows(&gone).contains(&"Cannot open it: the daemon cannot be reached".to_owned()), "{gone}");
        assert_eq!(*sent.borrow(), [ClientMessage::Open { thread: ThreadId(4) }]);
        assert!(rows(&shown)[0].starts_with("Earlier question · ~/project disconnected"), "{shown}");
    }

    /// A title of wide characters is cut to the columns the terminal draws it in, so the bar keeps where the thread
    /// stands in view.
    #[test]
    fn a_title_of_wide_characters_is_cut_to_the_columns_it_takes_and_the_bar_keeps_the_state() {
        let mut thread = Thread::new(THREAD, "test", PROJECT);
        let text = "修复套接字模块里不稳定的测试然后再提交代码".to_owned();
        thread.apply(&ThreadEvent::MessageWaiting { item: ItemId(0), text });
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
        assert_eq!(sent.borrow()[..], [deny]);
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
        let sent_short = sent.borrow().clone();
        app.resize(30, 24);
        settled(&app);
        app.press("ctrl+n");
        let sent_at_once = sent.borrow().clone();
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
        assert_eq!(sent.borrow()[..], [deny]);
    }
}
