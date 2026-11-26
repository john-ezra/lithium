//! The screen: a thread, or the list of the daemon's threads, which ctrl+t shows in its place.
//!
//! A thread shows as a bar, the conversation and under it the messages that wait, the permission request that asks,
//! and a message box. The conversation is drawn from the thread alone, as the daemon last told it, so that a client
//! that opens the thread late draws what one that watched every event come draws.
//!
//! A thread opened once stays followed, so going back to it shows it at once, as it stands.

use crate::fit::{columns, cut_end, cut_start, fitted, folder_as_shown};
use crate::link::Disconnected;
use crate::list::{Chosen, List, state_word};
use nullcode_protocol::{
    Answer, Attachment, ClientMessage, DaemonMessage, Item, ItemId, ItemKind, ItemState, Thread, ThreadEvent, ThreadId,
};
use opentui::input::{KeyEvent, KeyEventKind, strip_ansi_sequences};
use opentui::native::WrapMode;
use opentui::prelude::*;
use opentui::style::Span;
use opentui::widget::MarkdownColors;
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::{Rc, Weak};
use std::time::Duration;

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
    let title = Text::new(app, "").fg(theme.highlight_fg).bold();
    let status = Text::new(app, "").fg(theme.highlight_fg);
    let bar = View::new(app)
        .row()
        .justify(Justify::SpaceBetween)
        .padding_x(1)
        .bg(theme.highlight_bg)
        .child(&title)
        .child(&status);
    let conversation = View::new(app).column().gap(1);
    let waiting = View::new(app).column().gap(1).visible(false);
    let refusal = Text::new(app, "").fg(theme.error).visible(false);
    // Never focused, so that a click in the conversation leaves the keyboard with the message box.
    let scroll = ScrollBox::new(app).grow(1.0).sticky(true).padding_x(1).content_gap(1).focusable(false);
    scroll.add(&conversation).add(&waiting).add(&refusal);
    let message = Textarea::new(app)
        .placeholder("Message the agent")
        .max_height(8)
        .bind("enter", EditorAction::Submit)
        .bind("shift+enter", EditorAction::Newline)
        .bind("alt+enter", EditorAction::Newline);
    let message_box = View::new(app)
        .border(BorderStyle::Rounded)
        .border_color(theme.border)
        .bottom_title_alignment(Alignment::Right)
        .padding_x(1)
        .child(&message);
    let panel = Panel::new(app);
    let others = Text::new(app, "").fg(theme.warning).padding_x(2).wrap(WrapMode::None).visible(false);
    let page = View::new(app)
        .column()
        .grow(1.0)
        .child(&bar)
        .child(&scroll)
        .child(&panel.view)
        .child(&others)
        .child(&message_box);
    let list = List::new(app, home.clone());
    app.root().add(&page).add(&list.view);
    let (thread, new) = match start {
        Start::Thread(thread) => (thread, None),
        Start::New { agent, folder } => (unstarted(agent.as_deref(), folder), Some(New { agent })),
    };

    let screen = Rc::new_cyclic(|me| {
        RefCell::new(Screen {
            me: me.clone(),
            thread,
            new,
            followed: HashMap::new(),
            opening: VecDeque::new(),
            wanted: None,
            drafts: HashMap::new(),
            list,
            home,
            disconnected: None,
            asking: None,
            arming: 0,
            theme,
            title,
            status,
            conversation,
            items: HashMap::new(),
            drawn: 0,
            waiting,
            waiting_messages: Vec::new(),
            panel,
            message_box,
            message: message.clone(),
            others,
            page,
            scroll: scroll.clone(),
            refusal,
            send: Box::new(send),
        })
    });
    screen.borrow_mut().draw_afresh(app);

    app.on_message({
        let screen = screen.clone();
        move |cx, message: &DaemonMessage| {
            let mut screen = screen.borrow_mut();
            let app = cx.app();
            match message {
                DaemonMessage::Snapshot { thread } if screen.shows(thread.id) => screen.show(app, thread.clone()),
                DaemonMessage::Snapshot { thread } => {
                    if let Some(followed) = screen.followed.get_mut(&thread.id) {
                        *followed = thread.clone();
                    }
                }
                DaemonMessage::Event { thread, event } if screen.shows(*thread) => screen.apply(app, event),
                DaemonMessage::Event { thread, event } => {
                    if let Some(followed) = screen.followed.get_mut(thread) {
                        followed.apply(event);
                    }
                }
                DaemonMessage::Opened { thread } => screen.opened(app, thread.clone()),
                DaemonMessage::Refused { reason } => screen.refused(app, reason),
                DaemonMessage::List { threads } => {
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
            screen.cancel(cx.app());
            screen.draw_panel(cx.app());
            screen.refresh_status(cx.app());
            screen.list_changed(cx.app());
        }
    });
    app.on_resize({
        let screen = screen.clone();
        move |cx, _, _| {
            let mut screen = screen.borrow_mut();
            screen.draw_panel(cx.app());
            screen.refresh_status(cx.app());
            screen.list_changed(cx.app());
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
    message.on_submit({
        let message = message.clone();
        move |cx, text| {
            let mut screen = screen.borrow_mut();
            let screen = &mut *screen;
            // A message that cannot reach the daemon stays in the box rather than vanish.
            if text.trim().is_empty() || screen.disconnected.is_some() {
                return;
            }
            match &screen.new {
                Some(_) if screen.starting() => return,
                Some(New { agent }) => {
                    let start = ClientMessage::Start { agent: agent.clone(), folder: screen.thread.folder.clone() };
                    screen.refusal.visible(false);
                    screen.opening.push_back(Opening::Start(text.to_owned()));
                    (screen.send)(start);
                    screen.refresh_status(cx.app());
                }
                None => {
                    let thread = screen.thread.id;
                    (screen.send)(ClientMessage::Send { thread, text: text.to_owned() });
                }
            }
            message.set_text("");
        }
    });
    message.focus();
}

/// The thread a new thread shows as until its first message starts it. Nothing is sent that names its id, which is
/// no thread's.
fn unstarted(agent: Option<&str>, folder: String) -> Thread {
    Thread::new(ThreadId(0), agent.unwrap_or_default(), folder)
}

/// A thread the screen shows that has yet to start: its first message starts it, on `agent`, or on the daemon's first
/// agent.
struct New {
    agent: Option<String>,
}

/// What the screen has asked the daemon to open, which it answers in the order asked.
enum Opening {
    /// A thread it has, chosen in the list.
    Thread(ThreadId),
    /// The thread the screen shows as new, which is sent this, its first message, once it has started. The screen
    /// shows that thread until the daemon answers, so the answer is always for the thread shown.
    Start(String),
}

/// The thread shown, the others followed, the list, and the widgets that show them.
struct Screen {
    /// The screen itself, for the timer that has the answer keys act.
    me: Weak<RefCell<Screen>>,
    /// The thread as the daemon last told it, from which everything the conversation shows is drawn.
    thread: Thread,
    /// Whether the thread shown has yet to start, and how it will.
    new: Option<New>,
    /// Every other thread the connection follows, as the daemon last told it.
    followed: HashMap<ThreadId, Thread>,
    /// What the daemon has yet to answer, in the order asked.
    opening: VecDeque<Opening>,
    /// The thread chosen in the list that the user waits there to see, until it shows or the user leaves the list.
    wanted: Option<ThreadId>,
    /// What was typed in the message box of each thread followed and not shown, and not sent.
    drafts: HashMap<ThreadId, String>,
    list: List,
    /// The home directory, which folders show from as `~`.
    home: Option<String>,
    /// Why the daemon is gone, once it is.
    disconnected: Option<String>,
    /// The request that asks, as the panel shows it.
    asking: Option<Asking>,
    /// Counts each start of the answer keys' moment, so that only the timer of the latest has them act.
    arming: u64,
    theme: Theme,
    title: Text,
    status: Text,
    conversation: View,
    /// How each item of the thread shows.
    items: HashMap<ItemId, Shown>,
    /// How many of the thread's items have been given a way to show, which they are in order.
    drawn: usize,
    /// Under the conversation, shown only while a message waits.
    waiting: View,
    /// The messages that wait, oldest first, by their ids, each with the widget that shows it.
    waiting_messages: Vec<(ItemId, View)>,
    panel: Panel,
    /// Whose lower border names the keys that work now, but for those that answer a request.
    message_box: View,
    message: Textarea,
    /// Above the message box, while other threads ask the user's permission: how many, and the key to see them.
    others: Text,
    /// Everything that shows the thread, which the list takes the place of.
    page: View,
    scroll: ScrollBox,
    /// Why the daemon would not start the thread shown as new, until it is asked again.
    refusal: Text,
    send: Box<dyn FnMut(ClientMessage)>,
}

/// The permission request that asks, and where the keys that answer it stand.
struct Asking {
    request: ItemId,
    /// The request's line and how many attachments it has, as the panel shows them. A change to either starts the
    /// answer keys' moment over.
    shown: (String, usize),
    /// Whether the answer keys act on it: once it has asked, unchanged, for [`ARM_AFTER`] with no answer key pressed.
    armed: bool,
    /// Whether ctrl+y has been pressed for it, a request to be allowed deliberately, so that enter allows it.
    ready: bool,
}

/// Above the message box, while a request asks, whatever the conversation is scrolled to: the request's line, a
/// glance at the input it would run with, and the keys that answer it, once they act.
struct Panel {
    view: View,
    lines: Lines,
    keys: Text,
}

/// The most rows the request's line takes in the panel.
const LINE_ROWS: u16 = 3;

impl Panel {
    fn new(app: &App) -> Self {
        let theme = app.theme();
        let inside = View::new(app).column();
        let lines = Lines::new(app, &inside);
        lines.line.max_height(LINE_ROWS).overflow(Overflow::Hidden);
        lines.under.overflow(Overflow::Hidden);
        let keys = Text::new(app, "").fg(theme.muted);
        inside.add(&keys);
        // Set off from the conversation as its items are from each other.
        let view = View::new(app).padding_x(1).padding_edge(Edge::Top, 1).child(&quote(app, theme.warning, &inside));
        view.visible(false);
        Self { view, lines, keys }
    }
}

/// How many rows the glance at a request's input takes in the panel of a terminal `height` rows high. It takes
/// none until the bar, the message box, the conversation, and the rest of the panel have room, and then a row for
/// every two more.
fn glance_rows(height: u16) -> u16 {
    (height.saturating_sub(12) / 2).min(GLANCE_LINES as u16 + 1)
}

/// `hints` in rows of at most `width` columns, as many to a row as fit.
fn wrapped(hints: &[&str], width: usize) -> Vec<String> {
    let mut rows: Vec<String> = Vec::new();
    for hint in hints {
        match rows.last_mut() {
            // Every hint is of characters one column wide.
            Some(row) if row.chars().count() + 3 + hint.chars().count() <= width => {
                row.push_str(" · ");
                row.push_str(hint);
            }
            _ => rows.push((*hint).to_owned()),
        }
    }
    rows
}

/// How an item shows.
enum Shown {
    /// In widgets of its own, in a column of the conversation, under which its attachments show, as many as have
    /// been `attached`, unless its body glances at them.
    Own { column: View, body: Body, attached: usize },
    /// Through the call the item, a request, is about: in that call's place while it waits for an answer, and once it
    /// has ended, not at all, since what became of the call says how it was answered.
    Through(ItemId),
}

/// What a person typed, shown exactly as typed, and the daemon's account of an interruption; why a turn failed;
/// agent text and thinking, shown as Markdown, with how much of the item's text it holds; a tool call; and a
/// permission request about no call the screen shows, set off by a line that draws the eye while it asks.
enum Body {
    Plain(Text),
    Failure(Text),
    Markdown(Markdown, usize),
    Tool(Lines),
    Request { line: View, lines: Lines },
}

/// How many lines of each thing a tool returned show under its call, each on one row.
const GLANCE_LINES: usize = 4;

/// How long a request has asked, unchanged, with no answer key pressed, before the answer keys act on it: long
/// enough that a key meant for something else, or held down, as the request comes is not taken for an answer, and
/// short enough not to be waited for.
const ARM_AFTER: Duration = Duration::from_millis(500);

/// A line of text from a tool after a mark of the screen's own, and indented under it a glance at more of what came
/// from the tool. Every text from a tool shows through these, as a terminal would leave it to read.
struct Lines {
    line: Text,
    under: Text,
    muted: Color,
}

impl Lines {
    fn new(app: &App, column: &View) -> Self {
        let line = Text::new(app, "");
        let under = Text::new(app, "").padding_edge(Edge::Left, 2).wrap(WrapMode::None).truncate(true).visible(false);
        column.add(&line).add(&under);
        Self { line, under, muted: app.theme().muted }
    }

    /// Shows `mark`, then `text`, from the tool, then `note`, words of the screen's own, all muted if `muted`.
    fn show(&self, mark: Span<'static>, text: &str, note: &str, muted: bool) {
        let rest = format!(" {}{note}", printable(text));
        self.line.set_text(vec![mark, if muted { rest.fg(self.muted) } else { rest.into() }]);
    }

    /// Shows under the line a glance at each of `attachments`, from the tool, in `color`.
    fn glance(&self, attachments: &[Attachment], color: Color) {
        let glance: Vec<String> = attachments.iter().flat_map(glance).collect();
        self.under.set_text(glance.join("\n").fg(color));
        self.under.visible(!glance.is_empty());
    }

    /// Shows the permission request `request` in the conversation: asking if `asking`, else waiting its turn while
    /// it is open, and once it has ended, how it was answered.
    fn show_request(&self, request: &Item, asking: bool, theme: &Theme) {
        match request.state {
            // The panel shows the rest.
            ItemState::Open if asking => {
                self.show("?".fg(theme.warning).bold(), &request.text, " · asking", false);
                self.glance(&[], theme.muted);
            }
            ItemState::Open => {
                self.show("?".fg(theme.muted), &request.text, " · waits its turn", true);
                self.glance(&[], theme.muted);
            }
            ItemState::Complete | ItemState::Failed => {
                let answered = match request.request.and_then(|request| request.answer) {
                    Some(Answer::Allow) => "Allowed:",
                    Some(Answer::Deny) => "Denied:",
                    None => "Not answered:",
                };
                self.show(answered.fg(theme.muted), &request.text, "", true);
                self.glance(&request.attachments, theme.muted);
            }
        }
    }
}

/// The opening lines of what a tool returned, then a line for what they leave out, if anything.
fn glance(attachment: &Attachment) -> Vec<String> {
    let (text, kept) = match attachment {
        Attachment::Inline { text, .. } => (text.as_str(), None),
        Attachment::Stored { media_type, size, preview, .. } => {
            (preview.as_deref().unwrap_or(""), Some(format!("{media_type} · {}", size_in_words(*size))))
        }
    };
    let text = printable(text);
    let lines: Vec<&str> = text.lines().collect();
    let mut glance: Vec<String> = lines.iter().take(GLANCE_LINES).map(|line| (*line).to_owned()).collect();
    let hidden = lines.len().saturating_sub(GLANCE_LINES);
    match kept {
        Some(kept) if glance.is_empty() => glance.push(kept),
        Some(kept) => glance.push(format!("… {kept}")),
        None if hidden == 1 => glance.push("… 1 more line".to_owned()),
        None if hidden > 1 => glance.push(format!("… {hidden} more lines")),
        None => {}
    }
    glance
}

/// An attachment of an item other than a tool call or a request: an inline one as its text, and stored content as
/// what it is and how large, under its preview.
fn attachment_text(attachment: &Attachment) -> String {
    match attachment {
        Attachment::Inline { text, .. } => printable(text),
        Attachment::Stored { media_type, size, preview, .. } => {
            let label = format!("{media_type} · {}", size_in_words(*size));
            preview.as_ref().map_or_else(|| label.clone(), |preview| format!("{}\n… {label}", printable(preview)))
        }
    }
}

/// `text` as a terminal would leave it to read: without its escape sequences, each of which ends by its line's end
/// at the latest, and each line as [`as_left`] leaves it.
fn printable(text: &str) -> String {
    text.split('\n').map(|line| as_left(&strip_ansi_sequences(line))).collect::<Vec<_>>().join("\n")
}

/// `line`, of no escape sequences, as a terminal leaves it: a carriage return goes back to the line's start, where
/// what follows writes over what was there, a tab is four spaces, and other control characters show nothing.
fn as_left(line: &str) -> String {
    let (mut shown, mut column) = (Vec::with_capacity(line.len()), 0);
    for char in line.chars() {
        let written: &[char] = match char {
            '\r' => {
                column = 0;
                &[]
            }
            '\t' => &[' '; 4],
            char if char.is_control() => &[],
            _ => &[char],
        };
        for &char in written {
            match shown.get_mut(column) {
                Some(there) => *there = char,
                None => shown.push(char),
            }
            column += 1;
        }
    }
    shown.into_iter().collect()
}

/// `bytes` in decimal units, as `812 B` or `48.2 kB`.
fn size_in_words(bytes: u64) -> String {
    if bytes < 1000 {
        return format!("{bytes} B");
    }
    let mut size = bytes as f64 / 1000.0;
    for unit in ["kB", "MB", "GB"] {
        // Rounded to one place, anything from 999.95 up would read as 1000.0.
        if size < 999.95 {
            return format!("{size:.1} {unit}");
        }
        size /= 1000.0;
    }
    format!("{size:.1} TB")
}

/// The item `id` of `thread`.
fn item(thread: &Thread, id: ItemId) -> Option<&Item> {
    // Almost always one of the newest.
    thread.items.iter().rev().find(|item| item.id == id)
}

/// The permission request of `thread` that asks: the oldest still open, which the keys answer. The others that are
/// open wait their turn.
fn asking(thread: &Thread) -> Option<&Item> {
    thread.items.iter().find(|item| item.kind == ItemKind::PermissionRequest && item.state == ItemState::Open)
}

/// The oldest permission request of `thread` still open about the call `call`.
fn open_request_about(thread: &Thread, call: ItemId) -> Option<&Item> {
    let after = thread.items.iter().rposition(|item| item.id == call)?;
    thread.items[after + 1..]
        .iter()
        .find(|item| item.state == ItemState::Open && item.request.is_some_and(|request| request.call == Some(call)))
}

/// The item already in the conversation that `event` changes, if it changes one.
fn changed_by(event: &ThreadEvent) -> Option<ItemId> {
    match event {
        ThreadEvent::TextAppended { item, .. }
        | ThreadEvent::AttachmentAdded { item, .. }
        | ThreadEvent::ItemCompleted { item }
        | ThreadEvent::ItemFailed { item }
        | ThreadEvent::Answered { item, .. } => Some(*item),
        ThreadEvent::MessageWaiting { .. }
        | ThreadEvent::TurnStarted { .. }
        | ThreadEvent::TurnCompleted
        | ThreadEvent::ItemStarted { .. }
        | ThreadEvent::Asked { .. } => None,
    }
}

/// The least of a folder the bar shows, cut from its start, rather than none of it.
const FOLDER_LEAST: usize = 12;

/// The thread's `title`, `folder`, and `agent`, for a bar with `room` columns for them, as many as fit in that order
/// of importance: the agent gives way first, then the title and the folder share the room, the folder taking up to
/// half, cut at its start so that its end stays, and on a bar too narrow for that the title is all there is.
fn bar(title: &str, folder: &str, agent: &str, room: usize) -> String {
    let whole = [title, folder, agent].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ");
    let without_agent = format!("{title} · {folder}");
    match [whole, without_agent].into_iter().find(|shown| columns(shown) <= room) {
        Some(shown) => shown,
        None if columns(folder).min(room / 2) < FOLDER_LEAST => cut_end(title, room),
        None => {
            let folder = cut_start(folder, columns(folder).min(room / 2));
            format!("{} · {folder}", cut_end(title, room.saturating_sub(3 + columns(&folder))))
        }
    }
}

impl Screen {
    /// Shows `thread`, as the daemon tells it whole, in place of everything shown.
    fn show(&mut self, app: &App, thread: Thread) {
        self.thread = thread;
        self.draw_afresh(app);
    }

    /// Draws the thread afresh, in new widgets.
    fn draw_afresh(&mut self, app: &App) {
        self.conversation.clear();
        self.items.clear();
        self.drawn = 0;
        self.waiting.clear();
        self.waiting_messages.clear();
        self.add_new(app);
        self.follow_asking(app);
        self.refresh_status(app);
    }

    fn apply(&mut self, app: &App, event: &ThreadEvent) {
        self.thread.apply(event);
        self.add_new(app);
        if let Some(item) = changed_by(event) {
            self.draw(app, item);
        }
        self.follow_asking(app);
        self.refresh_status(app);
    }

    /// Shows each item and each waiting message of the thread not yet shown, and stops showing each message that no
    /// longer waits.
    fn add_new(&mut self, app: &App) {
        let waiting = &self.thread.waiting;
        self.waiting_messages.retain(|(id, view)| {
            let waits = waiting.iter().any(|message| message.id == *id);
            if !waits {
                view.detach();
            }
            waits
        });
        let muted = self.theme.muted;
        for message in &waiting[self.waiting_messages.len()..] {
            let column = View::new(app)
                .column()
                .child(&Text::new(app, message.text.as_str()).fg(muted))
                .child(&Text::new(app, "waiting").fg(muted).italic());
            let view = quote(app, muted, &column);
            self.waiting.add(&view);
            self.waiting_messages.push((message.id, view));
        }
        self.waiting.visible(!self.waiting_messages.is_empty());
        while let Some(item) = self.thread.items.get(self.drawn) {
            let (id, shown) = (item.id, self.way_to_show(app, item));
            self.items.insert(id, shown);
            self.drawn += 1;
            self.draw(app, id);
        }
    }

    /// The way to show `item`, which joins the end of the conversation.
    fn way_to_show(&self, app: &App, item: &Item) -> Shown {
        let theme = &self.theme;
        if let Some(call) = item.request.and_then(|request| request.call)
            && let Some(Shown::Own { body: Body::Tool(_), .. }) = self.items.get(&call)
        {
            return Shown::Through(call);
        }
        let column = View::new(app).column();
        let body = match item.kind {
            ItemKind::UserMessage => {
                let typed = Text::new(app, "");
                column.add(&quote(app, theme.accent, &typed));
                Body::Plain(typed)
            }
            ItemKind::AssistantText | ItemKind::Thinking => {
                let markdown = Markdown::new(app);
                if item.kind == ItemKind::Thinking {
                    let muted = theme.muted;
                    markdown.colors(MarkdownColors {
                        text: muted,
                        heading: muted,
                        emphasis: muted,
                        ..MarkdownColors::from_theme(theme)
                    });
                }
                column.add(&markdown);
                Body::Markdown(markdown, 0)
            }
            ItemKind::ToolCall => Body::Tool(Lines::new(app, &column)),
            ItemKind::PermissionRequest => {
                let inside = View::new(app).column();
                let lines = Lines::new(app, &inside);
                let line = quote(app, theme.warning, &inside);
                column.add(&line);
                Body::Request { line, lines }
            }
            ItemKind::Interruption => {
                let interruption = Text::new(app, "").fg(theme.muted);
                column.add(&quote(app, theme.muted, &interruption));
                Body::Plain(interruption)
            }
            ItemKind::Failure => {
                let failure = Text::new(app, "").fg(theme.error);
                column.add(&quote(app, theme.error, &failure));
                Body::Failure(failure)
            }
        };
        self.conversation.add(&column);
        Shown::Own { column, body, attached: 0 }
    }

    /// Draws the item `id` as the thread now has it, or, for a request that shows through its call, the call.
    fn draw(&mut self, app: &App, id: ItemId) {
        let (thread, theme) = (&self.thread, &self.theme);
        let Some(item) = item(thread, id) else { return };
        let asks = |request: &Item| asking(thread).is_some_and(|asking| asking.id == request.id);
        let (column, body, attached) = match self.items.get_mut(&id) {
            Some(Shown::Own { column, body, attached }) => (column, body, attached),
            Some(Shown::Through(call)) => {
                let call = *call;
                return self.draw(app, call);
            }
            None => return,
        };
        match body {
            Body::Plain(text) => {
                text.set_text(item.text.as_str());
            }
            Body::Failure(text) => {
                text.set_text(format!("Turn failed: {}", printable(&item.text)));
            }
            Body::Markdown(markdown, held) => {
                if let Some(new) = item.text.get(*held..).filter(|new| !new.is_empty()) {
                    markdown.append(new);
                }
                *held = item.text.len();
                markdown.streaming(item.state == ItemState::Open);
            }
            Body::Tool(lines) => match open_request_about(thread, id) {
                Some(request) => lines.show_request(request, asks(request), theme),
                None => {
                    let (mark, color) = match item.state {
                        ItemState::Open => ("○", theme.muted),
                        ItemState::Complete => ("✓", theme.success),
                        ItemState::Failed => ("✗", theme.error),
                    };
                    lines.show(mark.fg(color), &item.text, "", false);
                    let color = if item.state == ItemState::Failed { theme.error } else { theme.muted };
                    lines.glance(&item.attachments, color);
                }
            },
            Body::Request { line, lines } => {
                let asks = asks(item);
                line.border_color(if asks { theme.warning } else { theme.muted });
                lines.show_request(item, asks, theme);
            }
        }
        if let Body::Plain(_) | Body::Failure(_) | Body::Markdown(..) = body {
            for attachment in &item.attachments[*attached..] {
                column.add(&Text::new(app, attachment_text(attachment)).fg(theme.muted));
            }
            *attached = item.attachments.len();
        }
    }

    /// Follows the request that asks as it changes: draws the one that stopped asking and the one that started, and
    /// the panel, and starts the answer keys' moment over whenever what the panel shows of it changes, which cancels
    /// an allow begun.
    fn follow_asking(&mut self, app: &App) {
        let now = asking(&self.thread).map(|request| (request.id, (request.text.clone(), request.attachments.len())));
        let before = self.asking.as_ref().map(|asking| asking.request);
        let unchanged = match (&self.asking, &now) {
            (Some(asking), Some((request, shown))) => asking.request == *request && asking.shown == *shown,
            (None, None) => true,
            _ => false,
        };
        if !unchanged {
            let after = now.as_ref().map(|(request, _)| *request);
            self.asking = now.map(|(request, shown)| Asking { request, shown, armed: false, ready: false });
            if self.asking.is_some() {
                self.arm(app);
            }
            if after != before {
                for request in before.into_iter().chain(after) {
                    self.draw(app, request);
                }
            }
        }
        self.draw_panel(app);
    }

    /// Starts the answer keys' moment over: they act on the request that asks once [`ARM_AFTER`] has passed.
    fn arm(&mut self, app: &App) {
        if let Some(asking) = &mut self.asking {
            asking.armed = false;
        }
        self.arming += 1;
        let (me, arming) = (self.me.clone(), self.arming);
        app.set_timeout(ARM_AFTER, move |cx| {
            let Some(screen) = me.upgrade() else { return };
            let mut screen = screen.borrow_mut();
            if screen.arming != arming {
                return;
            }
            if let Some(asking) = &mut screen.asking {
                asking.armed = true;
            }
            screen.draw_panel(cx.app());
        });
    }

    /// Shows the request that asks in the panel, or else hides the panel.
    fn draw_panel(&self, app: &App) {
        let (panel, theme) = (&self.panel, &self.theme);
        let Some((asking, request)) =
            self.asking.as_ref().and_then(|asking| Some((asking, item(&self.thread, asking.request)?)))
        else {
            panel.view.visible(false);
            return;
        };
        let (width, height) = app.size();
        panel.lines.show("?".fg(theme.warning).bold(), &request.text, "", false);
        panel.lines.glance(&request.attachments, theme.muted);
        let rows = glance_rows(height);
        panel.lines.under.max_height(rows);
        if rows == 0 {
            panel.lines.under.visible(false);
        }
        let deliberate = request.request.is_some_and(|request| request.deliberate);
        let hints: &[&str] = match (deliberate, asking.ready) {
            (false, _) => &["ctrl+y allow", "ctrl+n deny"],
            (true, false) => &["ctrl+y then enter allow", "ctrl+n deny"],
            (true, true) => &["enter allow", "ctrl+n deny", "any other key cancels"],
        };
        // The panel's margins, the line down its left side, and the space on each side of what it holds.
        let rows = wrapped(hints, usize::from(width).saturating_sub(5));
        // Until the keys act their rows are kept, so that nothing moves as they come.
        let keys = if asking.armed { rows.join("\n") } else { vec![" "; rows.len()].join("\n") };
        panel.keys.set_text(keys);
        panel.keys.visible(self.disconnected.is_none());
        panel.view.visible(true);
    }

    /// Acts on `key` before the message box sees it, and says whether it did. The keys that answer the request that
    /// asks are never text, so the message box keeps every other key; enter allows a request ctrl+y was pressed for,
    /// and any other key cancels that.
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
        let thread = self.thread.id;
        if key.matches("escape")
            && let Some(turn) = self.interruptible()
        {
            self.cancel(app);
            (self.send)(ClientMessage::Interrupt { thread, turn });
            return true;
        }
        let (allow, deny) = (key.matches("ctrl+y"), key.matches("ctrl+n"));
        let Some(&Asking { request, armed, ready, .. }) = self.asking.as_ref().filter(|_| self.disconnected.is_none())
        else {
            return allow || deny;
        };
        let answer = |answer| ClientMessage::Answer { thread, item: request, answer };
        if ready && key.matches("enter") {
            (self.send)(answer(Answer::Allow));
            return true;
        }
        if !allow && !deny {
            self.cancel(app);
            return false;
        }
        // A key pressed as a request comes, or held down since one was answered, is not yet an answer.
        if !armed {
            self.arm(app);
            self.draw_panel(app);
            return true;
        }
        // A key held down is pressed once.
        if key.kind == KeyEventKind::Repeat {
            return true;
        }
        let deliberate =
            item(&self.thread, request).and_then(|item| item.request).is_some_and(|asked| asked.deliberate);
        match (deny, deliberate) {
            (true, _) => (self.send)(answer(Answer::Deny)),
            (false, false) => (self.send)(answer(Answer::Allow)),
            (false, true) => {
                if let Some(asking) = &mut self.asking {
                    asking.ready = true;
                }
                self.draw_panel(app);
                self.refresh_status(app);
            }
        }
        true
    }

    /// Cancels an allow begun, if one was.
    fn cancel(&mut self, app: &App) {
        if let Some(asking) = self.asking.as_mut().filter(|asking| asking.ready) {
            asking.ready = false;
            self.draw_panel(app);
            self.refresh_status(app);
        }
    }

    /// The message whose running turn the user can interrupt, if there is one and the daemon can be reached.
    fn interruptible(&self) -> Option<ItemId> {
        self.thread.running_turn.filter(|_| self.disconnected.is_none())
    }

    /// Shows where the thread stands in the bar, and under the message box the keys that work now but for those that
    /// answer a request, which the panel names, as many as fit.
    fn refresh_status(&self, app: &App) {
        let (thread, width) = (&self.thread, usize::from(app.size().0));
        let status = match &self.disconnected {
            Some(reason) => format!("disconnected: {reason}"),
            None if self.starting() => "starting".to_owned(),
            None => state_word(thread.state(), &self.theme).0.to_owned(),
        };
        let title = thread.title();
        let title = if title.is_empty() { "new thread" } else { &title };
        let folder = folder_as_shown(&thread.folder, self.home.as_deref());
        // The bar's margins, and a gap before the status.
        let room = width.saturating_sub(4 + columns(&status));
        self.title.set_text(bar(title, &folder, &thread.agent, room));
        self.status.set_text(status);
        let mut hints = Vec::new();
        if self.disconnected.is_none() {
            if thread.running_turn.is_some() {
                hints.push("esc interrupt");
            }
            // Enter allows the request ctrl+y was pressed for.
            if !self.asking.as_ref().is_some_and(|asking| asking.ready) {
                hints.push("enter send");
            }
        }
        hints.extend(["ctrl+t threads", "ctrl+c quit", "shift+enter new line"]);
        // The border's two corners, and a stretch of it on each side of the title.
        self.message_box.bottom_title(fitted(&hints, width.saturating_sub(4)));
        let others = match self.disconnected {
            Some(_) => 0,
            None => self.list.asking_besides(self.new.is_none().then_some(thread.id)),
        };
        let says = match others {
            0 => Vec::new(),
            1 => vec!["another thread is asking · ctrl+t".to_owned(), "another thread is asking".to_owned()],
            others => {
                vec![format!("{others} other threads are asking · ctrl+t"), format!("{others} others are asking")]
            }
        };
        let said = says.into_iter().find(|said| columns(said) <= width.saturating_sub(4));
        self.others.visible(said.is_some());
        self.others.set_text(said.unwrap_or_default());
    }

    /// Whether the screen shows the thread `id` the daemon has.
    fn shows(&self, id: ThreadId) -> bool {
        self.new.is_none() && self.thread.id == id
    }

    /// Whether the thread shown, new, has been sent its first message, and the daemon has yet to start it.
    fn starting(&self) -> bool {
        self.opening.iter().any(|opening| matches!(opening, Opening::Start(_)))
    }

    /// Shows `thread` in place of the thread shown, which stays followed with what was typed for it, or which is
    /// forgotten if it had yet to start. `new` says how `thread` starts, if it has yet to.
    fn show_page(&mut self, app: &App, thread: Thread, new: Option<New>) {
        let typed = self.message.text();
        let shown = std::mem::replace(&mut self.thread, thread);
        if std::mem::replace(&mut self.new, new).is_none() {
            if !typed.is_empty() {
                self.drafts.insert(shown.id, typed);
            }
            self.followed.insert(shown.id, shown);
        }
        // Ids are a thread's own, so a request of the thread before must not pass for one of this thread's, nor may
        // its answer keys act here before this thread's own moment.
        self.asking = None;
        self.refusal.visible(false);
        self.message.set_text(self.drafts.remove(&self.thread.id).unwrap_or_default());
        self.draw_afresh(app);
        self.scroll.scroll_to_bottom();
        self.hide_list(app);
    }

    /// Shows the list in place of the thread, choosing the first thread that asks the user's permission, if another
    /// does, and else the thread shown.
    fn show_list(&mut self, app: &App) {
        self.cancel(app);
        self.list.choose_for(self.new.is_none().then_some(self.thread.id));
        self.page.visible(false);
        self.list.view.visible(true);
        app.blur();
        self.list.draw(app, self.disconnected.is_some());
    }

    fn hide_list(&mut self, app: &App) {
        self.wanted = None;
        self.list.view.visible(false);
        self.page.visible(true);
        self.message.focus();
        self.refresh_status(app);
    }

    /// Acts on `key` while the list is shown, and says whether it did. The list takes every key but those the app
    /// acts on itself, such as ctrl+c.
    fn list_key(&mut self, app: &App, key: &KeyEvent) -> bool {
        let folder = self.thread.folder.clone();
        let agent = match &self.new {
            Some(new) => new.agent.clone(),
            None => Some(self.thread.agent.clone()),
        };
        match self.list.key(app, key, (&folder, agent.as_deref())) {
            Some(Chosen::Open(id)) => self.open(app, id),
            Some(Chosen::New { agent, folder }) => {
                self.show_page(app, unstarted(agent.as_deref(), folder), Some(New { agent }));
            }
            Some(Chosen::Back) => self.hide_list(app),
            None => {}
        }
        self.list_changed(app);
        !key.matches("ctrl+c")
    }

    /// Shows the thread `id`, at once if the screen follows it already, else once the daemon has opened it.
    fn open(&mut self, app: &App, id: ThreadId) {
        if self.shows(id) {
            return self.hide_list(app);
        }
        if let Some(thread) = self.followed.remove(&id) {
            return self.show_page(app, thread, None);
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
    /// list. A thread started is the thread shown as new, which becomes it, with whatever has been typed since, and
    /// is sent its first message.
    fn opened(&mut self, app: &App, thread: Thread) {
        let id = thread.id;
        match self.opening.pop_front() {
            Some(Opening::Start(text)) => {
                self.new = None;
                self.show(app, thread);
                (self.send)(ClientMessage::Send { thread: id, text });
            }
            _ if self.wanted == Some(id) => self.show_page(app, thread, None),
            _ => drop(self.followed.insert(id, thread)),
        }
    }

    /// Says why the daemon would not open or start what the screen asked for, where the user waits for it: on the
    /// thread shown as new, with its first message back in the box above whatever has been typed since, or in the
    /// list.
    fn refused(&mut self, app: &App, reason: &str) {
        match self.opening.pop_front() {
            Some(Opening::Start(text)) => {
                let typed = self.message.text();
                self.message.set_text(if typed.is_empty() { text } else { format!("{text}\n{typed}") });
                self.refusal.set_text(format!("Cannot start the thread: {reason}"));
                self.refusal.visible(true);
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
        self.refresh_status(app);
    }
}

/// `child` set off by a heavy line in `color` down its left side.
fn quote(app: &App, color: Color, child: &impl Widget) -> View {
    View::new(app).border(BorderStyle::Heavy).border_sides(Sides::LEFT).border_color(color).padding_x(1).child(child)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nullcode_protocol::{Answer, Attachment, ContentHash, Item, ThreadId, ThreadState, ThreadSummary};
    use opentui::input::{Event, KeyEvent, KeyEventKind};
    use opentui::testing::TestApp;

    const THREAD: ThreadId = ThreadId(1);

    /// A screen for a thread that already holds one exchange, and the messages it hands to the daemon.
    fn screen() -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
        screen_of_height(20)
    }

    fn screen_of_height(height: u16) -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
        showing(80, height, earlier())
    }

    /// A thread that holds one exchange.
    fn earlier() -> Thread {
        Thread {
            id: THREAD,
            agent: "test".to_owned(),
            folder: "/home/someone/project".to_owned(),
            items: vec![
                Item {
                    id: ItemId(0),
                    kind: ItemKind::UserMessage,
                    text: "Earlier question".to_owned(),
                    attachments: Vec::new(),
                    state: ItemState::Complete,
                    request: None,
                },
                Item {
                    id: ItemId(1),
                    kind: ItemKind::AssistantText,
                    text: "Earlier answer".to_owned(),
                    attachments: Vec::new(),
                    state: ItemState::Complete,
                    request: None,
                },
            ],
            waiting: Vec::new(),
            running_turn: None,
        }
    }

    /// A screen `width` by `height` that shows `thread`, as a client that opens it does, and the messages it hands
    /// to the daemon.
    fn showing(width: u16, height: u16, thread: Thread) -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
        starting(width, height, Start::Thread(thread))
    }

    /// A screen `width` by `height` that shows `start` first, for a user whose home directory is `/home/someone`, and
    /// the messages it hands to the daemon.
    fn starting(width: u16, height: u16, start: Start) -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
        let app = TestApp::new(width, height);
        let sent = Rc::new(RefCell::new(Vec::new()));
        build(&app, start, Some("/home/someone".to_owned()), {
            let sent = sent.clone();
            move |message| sent.borrow_mut().push(message)
        });
        (app, sent)
    }

    /// The frame once the screen has drawn everything it was sent and stopped moving.
    fn settled(app: &TestApp) -> String {
        let mut frame = app.render().text();
        for _ in 0..8 {
            if !app.needs_frame() {
                break;
            }
            frame = app.render().text();
        }
        frame
    }

    fn event(event: ThreadEvent) -> DaemonMessage {
        DaemonMessage::Event { thread: THREAD, event }
    }

    #[test]
    fn a_typed_message_goes_to_the_daemon_whole_and_the_box_empties() {
        let (app, sent) = screen();

        app.type_text("What is two plus two?");
        app.press("enter");

        assert_eq!(*sent.borrow(), [ClientMessage::Send { thread: THREAD, text: "What is two plus two?".to_owned() }]);
        assert!(!app.render().text().contains("What is two plus two?"));
    }

    #[test]
    fn a_reply_grows_on_screen_piece_by_piece_below_the_earlier_conversation() {
        let (app, _) = screen();
        let proxy = app.proxy();
        for message in [
            waiting(2, "Ping"),
            event(ThreadEvent::TurnStarted { message: ItemId(2) }),
            event(ThreadEvent::ItemStarted { item: ItemId(3), kind: ItemKind::AssistantText, text: String::new() }),
            event(ThreadEvent::TextAppended { item: ItemId(3), text: "Pong, ".to_owned() }),
        ] {
            proxy.send(message).unwrap();
        }

        let partial = app.render().text();
        proxy.send(event(ThreadEvent::TextAppended { item: ItemId(3), text: "streamed.".to_owned() })).unwrap();
        let whole = app.render().text();

        let order = ["Earlier question", "Earlier answer", "Ping", "Pong,"];
        let positions: Vec<_> = order.iter().map(|text| partial.find(text)).collect();
        assert!(positions.iter().all(Option::is_some), "missing from the frame:\n{partial}");
        assert!(positions.is_sorted(), "out of order:\n{partial}");
        assert!(!partial.contains("streamed."), "the second piece showed early:\n{partial}");
        assert!(whole.contains("Pong, streamed."), "the pieces did not join:\n{whole}");
    }

    #[test]
    fn a_users_message_shows_exactly_as_typed_even_where_markdown_would_consume_it() {
        let (app, _) = screen();
        let typed = ["[docs]: https://example.com", "*stars* and `ticks` stay"];
        for (id, text) in (2..).zip(typed) {
            app.proxy().send(waiting(id, text)).unwrap();
            app.proxy().send(event(ThreadEvent::TurnStarted { message: ItemId(id) })).unwrap();
            app.proxy().send(event(ThreadEvent::TurnCompleted)).unwrap();
        }

        let frame = app.render().text();

        for text in typed {
            assert!(frame.contains(text), "{text:?} is not shown as typed:\n{frame}");
        }
    }

    fn waiting(id: u64, text: &str) -> DaemonMessage {
        event(ThreadEvent::MessageWaiting { item: ItemId(id), text: text.to_owned() })
    }

    /// A message sent while a turn runs is part of the thread at once, and below everything that turn still adds,
    /// until its own turn starts.
    #[test]
    fn a_waiting_message_shows_as_waiting_below_the_running_turn_and_joins_the_conversation_when_its_turn_starts() {
        let (app, _) = screen_of_height(30);
        for message in [
            waiting(2, "Ping"),
            event(ThreadEvent::TurnStarted { message: ItemId(2) }),
            started(3, ItemKind::AssistantText, "Pong"),
            waiting(4, "Second question"),
            event(ThreadEvent::TextAppended { item: ItemId(3), text: ", streamed.".to_owned() }),
        ] {
            app.proxy().send(message).unwrap();
        }

        let waits = app.render().text();
        for message in [
            event(ThreadEvent::ItemCompleted { item: ItemId(3) }),
            event(ThreadEvent::TurnCompleted),
            event(ThreadEvent::TurnStarted { message: ItemId(4) }),
            started(5, ItemKind::AssistantText, "Second answer"),
        ] {
            app.proxy().send(message).unwrap();
        }
        let joined = app.render().text();

        assert!(in_order(&waits, &["Ping", "Pong, streamed.", "Second question", "waiting"]), "{waits}");
        assert!(in_order(&joined, &["Pong, streamed.", "Second question", "Second answer"]), "{joined}");
        assert!(!joined.contains("waiting"), "it still shows as waiting:\n{joined}");
    }

    #[test]
    fn a_snapshot_shows_the_messages_that_wait() {
        let (app, _) = screen();
        let mut thread = Thread::new(THREAD, "test", "/home/someone/project");
        for event in [
            ThreadEvent::MessageWaiting { item: ItemId(0), text: "Running".to_owned() },
            ThreadEvent::TurnStarted { message: ItemId(0) },
            ThreadEvent::MessageWaiting { item: ItemId(1), text: "Next".to_owned() },
        ] {
            thread.apply(&event);
        }

        app.proxy().send(DaemonMessage::Snapshot { thread }).unwrap();

        let frame = app.render().text();
        assert!(in_order(&frame, &["Running", "Next", "waiting"]), "{frame}");
        assert!(frame.lines().next().unwrap().contains("working"), "the turn does not show as running:\n{frame}");
    }

    fn started(id: u64, kind: ItemKind, text: &str) -> DaemonMessage {
        event(ThreadEvent::ItemStarted { item: ItemId(id), kind, text: text.to_owned() })
    }

    /// The keys named in the message box's lower border, which is the last thing on the screen.
    fn keys(frame: &str) -> &str {
        let border = frame.lines().rfind(|line| !line.trim().is_empty()).unwrap();
        border.trim_matches(|char| matches!(char, '╰' | '╯' | '─' | ' '))
    }

    /// Escape stops the running turn, and only then does it do anything, so the keys offer it only while a turn runs.
    #[test]
    fn escape_interrupts_the_running_turn_and_the_keys_offer_it_only_while_a_turn_runs() {
        let (app, sent) = screen();
        let idle = app.render().text();
        app.press("escape");
        let sent_while_idle = sent.borrow().clone();

        for message in [waiting(2, "Ping"), event(ThreadEvent::TurnStarted { message: ItemId(2) })] {
            app.proxy().send(message).unwrap();
        }
        let running = app.render().text();
        app.press("escape");

        assert!(!keys(&idle).contains("esc"), "offered with no turn running:\n{idle}");
        assert!(sent_while_idle.is_empty(), "escape sent {sent_while_idle:?} with no turn running");
        assert!(keys(&running).contains("esc interrupt"), "not offered while a turn runs:\n{running}");
        assert_eq!(*sent.borrow(), [ClientMessage::Interrupt { thread: THREAD, turn: ItemId(2) }]);
    }

    const WRITE: &str = "Write /home/someone/project/notes.txt";
    const INPUT: &str = "file_path: /home/someone/project/notes.txt\ncontent: Two\nlines";

    /// A screen whose running turn calls a tool, as the item 3, and asks permission for it as the item 4, about
    /// the call `call`, to be allowed only deliberately if `deliberate`.
    fn asked_with(call: Option<ItemId>, deliberate: bool) -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
        let (app, sent) = asked_unarmed_with(call, deliberate);
        app.advance(ARM_AFTER);
        settled(&app);
        (app, sent)
    }

    /// The screen of [`asked_with`], the moment the request comes to ask.
    fn asked_unarmed_with(call: Option<ItemId>, deliberate: bool) -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
        let (app, sent) = screen_of_height(30);
        for message in [
            waiting(2, "Take notes"),
            event(ThreadEvent::TurnStarted { message: ItemId(2) }),
            started(3, ItemKind::ToolCall, WRITE),
            asks(4, WRITE, call, deliberate),
            attached(4, inline(INPUT)),
        ] {
            app.proxy().send(message).unwrap();
        }
        settled(&app);
        (app, sent)
    }

    fn asks(item: u64, text: &str, call: Option<ItemId>, deliberate: bool) -> DaemonMessage {
        event(ThreadEvent::Asked { item: ItemId(item), text: text.to_owned(), call, deliberate, input: None })
    }

    /// A screen whose running turn asks permission to write notes, as the item 4, about the call it shows as the
    /// item 3.
    fn asked() -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
        asked_with(Some(ItemId(3)), false)
    }

    fn answer(item: u64, answer: Answer) -> ClientMessage {
        ClientMessage::Answer { thread: THREAD, item: ItemId(item), answer }
    }

    fn send(text: &str) -> ClientMessage {
        ClientMessage::Send { thread: THREAD, text: text.to_owned() }
    }

    /// A request changes nothing about typing and sending, wherever the user clicked: it is answered by keys that are
    /// never text, and the message box keeps the keyboard.
    #[test]
    fn a_request_is_answered_by_keys_that_are_never_text_and_the_message_box_keeps_the_keyboard() {
        let (app, sent) = asked();
        app.click(10, 5);
        app.type_text("yes, and n");
        let typed = app.render().text();
        app.press("enter");
        app.press("ctrl+y");

        assert!(typed.contains("│ yes, and n"), "the typing did not reach the message box:\n{typed}");
        assert_eq!(*sent.borrow(), [send("yes, and n"), answer(4, Answer::Allow)]);

        let (app, sent) = asked();
        app.press("ctrl+n");
        assert_eq!(*sent.borrow(), [answer(4, Answer::Deny)]);
    }

    /// The panel above the message box, row by row: whatever is between the conversation and the message box,
    /// without the line down its left side.
    fn panel(frame: &str) -> Vec<String> {
        let rows: Vec<&str> = frame.lines().collect();
        let Some(top) = rows.iter().rposition(|row| row.trim_start().starts_with('╭')) else { return Vec::new() };
        let panel = rows[..top].iter().rev().take_while(|row| row.trim_start().starts_with('┃'));
        let mut panel: Vec<String> =
            panel.map(|row| row.trim_start().trim_start_matches('┃').trim().to_owned()).collect();
        panel.reverse();
        panel
    }

    /// The request that asks is pinned above the message box: its line, a glance at the input it would run with, and
    /// the keys that answer it. In the conversation its call stays where it is, marked as asking, and the keys under
    /// the message box name only the other keys.
    #[test]
    fn the_request_that_asks_is_pinned_above_the_message_box_with_its_input_and_the_keys_that_answer_it() {
        let (app, sent) = asked();

        let frame = settled(&app);
        app.press("ctrl+y");

        let shown = [&format!("? {WRITE}") as &str, INPUT_LINES[0], INPUT_LINES[1], INPUT_LINES[2], ALLOW];
        assert_eq!(panel(&frame), shown, "{frame}");
        assert!(frame.contains(&format!("? {WRITE} · asking")), "the call is not marked as asking:\n{frame}");
        assert_eq!(frame.matches("content: Two").count(), 1, "the input shows twice:\n{frame}");
        assert_eq!(keys(&frame), "esc interrupt · enter send · ctrl+t threads · ctrl+c quit");
        assert!(frame.lines().next().unwrap().ends_with("asking"), "{frame}");
        assert_eq!(*sent.borrow(), [answer(4, Answer::Allow)]);
    }

    const INPUT_LINES: [&str; 3] = ["file_path: /home/someone/project/notes.txt", "content: Two", "lines"];
    const ALLOW: &str = "ctrl+y allow · ctrl+n deny";

    /// The answer keys act only once the request has asked for a moment, and the panel names them only then, so
    /// that a key meant for something else, pressed as a request comes, answers nothing.
    #[test]
    fn the_answer_keys_act_and_show_only_once_the_request_has_asked_for_a_moment() {
        let (app, sent) = asked_unarmed_with(Some(ItemId(3)), false);
        let coming = settled(&app);
        app.press("ctrl+y");
        app.press("ctrl+n");
        let sent_coming = sent.borrow().clone();
        app.advance(ARM_AFTER);
        let asking = settled(&app);
        app.press("ctrl+n");

        assert_eq!(panel(&coming)[..4], panel(&asking)[..4], "the panel did not show the request at once:\n{coming}");
        assert!(!panel(&coming).iter().any(|row| row.contains("ctrl+")), "keys named before they act:\n{coming}");
        assert!(sent_coming.is_empty(), "a key answered a request that had only just come: {sent_coming:?}");
        assert_eq!(panel(&asking).last().map(String::as_str), Some(ALLOW), "{asking}");
        assert_eq!(*sent.borrow(), [answer(4, Answer::Deny)]);
    }

    /// An answer key held down, as a terminal repeats it, answers the request that asked when it was first pressed
    /// and nothing more: each press while the next request has only just come starts its moment over.
    #[test]
    fn an_answer_key_held_down_answers_only_the_request_that_asked_when_it_was_pressed() {
        let ctrl_y = KeyEvent::from_shortcut("ctrl+y").unwrap();
        let (app, sent) = asked();
        for message in [started(5, ItemKind::ToolCall, "Bash ls"), asks(6, "Run ls", Some(ItemId(5)), false)] {
            app.proxy().send(message).unwrap();
        }
        settled(&app);
        app.press("ctrl+y");
        app.proxy().send(event(ThreadEvent::Answered { item: ItemId(4), answer: Answer::Allow })).unwrap();
        app.advance(std::time::Duration::ZERO);
        for press in 0..30 {
            match press % 2 {
                0 => app.press("ctrl+y"),
                _ => app.event(Event::Key(KeyEvent { kind: KeyEventKind::Repeat, ..ctrl_y })),
            }
            app.advance(std::time::Duration::from_millis(33));
        }
        let sent_held = sent.borrow().clone();
        app.advance(ARM_AFTER);
        app.press("ctrl+y");

        assert_eq!(sent_held, [answer(4, Answer::Allow)], "the held key answered the next request");
        assert_eq!(*sent.borrow(), [answer(4, Answer::Allow), answer(6, Answer::Allow)]);
    }

    /// A request whose line or input changes as it asks is answered only once the change has shown for a moment, so
    /// that the keys answer what the panel shows.
    #[test]
    fn a_request_whose_input_grows_as_it_asks_is_answered_only_once_that_has_shown_for_a_moment() {
        let (app, sent) = asked();
        app.proxy().send(attached(4, inline("and more"))).unwrap();
        let grown = settled(&app);
        app.press("ctrl+y");
        let sent_grown = sent.borrow().clone();
        app.advance(ARM_AFTER);
        app.press("ctrl+y");

        assert!(panel(&grown).iter().any(|row| row == "and more"), "{grown}");
        assert!(!panel(&grown).iter().any(|row| row.contains("ctrl+")), "keys named before the change had shown");
        assert!(sent_grown.is_empty(), "a key answered before the change had shown: {sent_grown:?}");
        assert_eq!(*sent.borrow(), [answer(4, Answer::Allow)]);
    }

    /// A request the agent says a stray keystroke must not allow takes two different keys, ctrl+y and then enter,
    /// and the panel says what is left. Enter then allows and sends nothing; ctrl+y again, held or let go, changes
    /// nothing; any other key cancels it and does what it always does. Denying it still takes one key.
    #[test]
    fn a_request_to_be_allowed_deliberately_takes_ctrl_y_then_enter_and_any_other_key_cancels() {
        let ctrl_y = KeyEvent::from_shortcut("ctrl+y").unwrap();
        let (app, sent) = asked_with(Some(ItemId(3)), true);
        let before = settled(&app);
        app.press("ctrl+y");
        app.event(Event::Key(KeyEvent { kind: KeyEventKind::Release, ..ctrl_y }));
        app.event(Event::Key(KeyEvent { kind: KeyEventKind::Repeat, ..ctrl_y }));
        app.press("ctrl+y");
        let after = settled(&app);
        let sent_after = sent.borrow().clone();
        app.press("x");
        let cancelled = settled(&app);
        app.press("ctrl+y");
        app.press("enter");

        assert_eq!(panel(&before).last().unwrap(), "ctrl+y then enter allow · ctrl+n deny", "{before}");
        assert_eq!(panel(&after).last().unwrap(), "enter allow · ctrl+n deny · any other key cancels", "{after}");
        assert_eq!(keys(&after), "esc interrupt · ctrl+t threads · ctrl+c quit · shift+enter new line", "{after}");
        assert!(sent_after.is_empty(), "ctrl+y alone sent {sent_after:?}");
        assert_eq!(panel(&cancelled).last().unwrap(), "ctrl+y then enter allow · ctrl+n deny", "{cancelled}");
        assert!(cancelled.contains("│ x"), "the other key did not reach the message box:\n{cancelled}");
        assert_eq!(*sent.borrow(), [answer(4, Answer::Allow)], "enter sent the message box");
        assert!(settled(&app).contains("│ x"), "the message box was emptied");

        for keys in [&["ctrl+n"][..], &["ctrl+y", "ctrl+n"]] {
            let (app, sent) = asked_with(Some(ItemId(3)), true);
            keys.iter().for_each(|&key| app.press(key));
            assert_eq!(*sent.borrow(), [answer(4, Answer::Deny)], "{keys:?}");
        }
    }

    /// With more than one request open, the oldest asks, in the panel, and the others wait their turn in the
    /// conversation; the keys answer only the one asking. When the one asking changes, the panel follows it, an
    /// allow begun on the one before is cancelled, and the keys wait their moment again.
    #[test]
    fn with_requests_open_the_oldest_asks_the_others_wait_their_turn_and_the_keys_answer_the_one_asking() {
        let (app, sent) = asked_with(Some(ItemId(3)), true);
        for message in [started(5, ItemKind::ToolCall, "Bash ls"), asks(6, "Run ls", Some(ItemId(5)), true)] {
            app.proxy().send(message).unwrap();
        }
        let two = settled(&app);
        app.press("ctrl+y");
        app.proxy().send(event(ThreadEvent::ItemFailed { item: ItemId(4) })).unwrap();
        let next = settled(&app);
        app.press("ctrl+y");
        app.advance(ARM_AFTER);
        let next_asking = settled(&app);
        app.press("enter");
        let sent_after_enter = sent.borrow().clone();
        app.press("ctrl+y");
        app.press("enter");

        assert_eq!(panel(&two)[0], format!("? {WRITE}"), "{two}");
        assert!(in_order(&two, &[&format!("? {WRITE} · asking"), "? Run ls · waits its turn"]), "{two}");
        assert!(!two.contains("○ Bash ls"), "the waiting request's call shows besides it:\n{two}");
        assert_eq!(panel(&next), ["? Run ls", ""], "the panel did not follow the request that asks:\n{next}");
        assert!(next.contains("? Run ls · asking"), "{next}");
        assert_eq!(panel(&next_asking).last().unwrap(), "ctrl+y then enter allow · ctrl+n deny", "{next_asking}");
        assert!(sent_after_enter.is_empty(), "an allow begun on the request before allowed this one");
        assert_eq!(*sent.borrow(), [answer(6, Answer::Allow)]);
    }

    /// More requests arriving change nothing about the one asking: its panel stays as it was, and its keys answer it.
    #[test]
    fn requests_that_arrive_behind_the_one_asking_leave_its_panel_and_its_keys_as_they_were() {
        let (app, sent) = asked();
        let alone = settled(&app);
        for step in 0..7 {
            let (call, request) = (5 + 2 * step, 6 + 2 * step);
            for message in [
                started(call, ItemKind::ToolCall, &format!("Bash step {step}")),
                asks(request, &format!("Run step {step}"), Some(ItemId(call)), false),
                attached(request, inline(&format!("command: step {step}"))),
            ] {
                app.proxy().send(message).unwrap();
            }
        }
        let behind = settled(&app);
        app.press("ctrl+y");

        assert_eq!(panel(&alone).first(), Some(&format!("? {WRITE}")), "{alone}");
        assert_eq!(panel(&behind), panel(&alone), "the panel changed:\n{behind}");
        assert!(behind.contains("? Run step 6 · waits its turn"), "{behind}");
        assert_eq!(*sent.borrow(), [answer(4, Answer::Allow)]);
    }

    /// The panel is there for as long as the request asks, wherever the conversation is scrolled to.
    #[test]
    fn the_request_that_asks_stays_pinned_while_the_conversation_is_scrolled_away() {
        let mut thread = earlier();
        for id in 2..30 {
            thread.apply(&ThreadEvent::MessageWaiting { item: ItemId(id), text: format!("Message {id:02}") });
            thread.apply(&ThreadEvent::TurnStarted { message: ItemId(id) });
            thread.apply(&ThreadEvent::TurnCompleted);
        }
        let (app, sent) = showing(80, 16, thread);
        for message in [
            waiting(30, "Take notes"),
            event(ThreadEvent::TurnStarted { message: ItemId(30) }),
            started(31, ItemKind::ToolCall, WRITE),
            asks(32, WRITE, Some(ItemId(31)), false),
            attached(32, inline(INPUT)),
        ] {
            app.proxy().send(message).unwrap();
        }
        app.advance(ARM_AFTER);
        settled(&app);
        for _ in 0..200 {
            app.scroll(10, 5, false);
        }
        let away = settled(&app);
        app.press("ctrl+y");

        assert!(away.contains("Earlier question") && !away.contains("Message 29"), "not scrolled away:\n{away}");
        assert_eq!(panel(&away).first().map(String::as_str), Some(&format!("? {WRITE}") as &str), "{away}");
        assert_eq!(panel(&away).last().map(String::as_str), Some(ALLOW), "{away}");
        assert_eq!(*sent.borrow(), [answer(32, Answer::Allow)]);
    }

    /// On a very short terminal the glance at the input gives way first, then the conversation; the request's line
    /// and its keys stay whole, as does the message box.
    #[test]
    fn on_a_short_terminal_the_glance_gives_way_and_the_requests_line_and_keys_stay_whole() {
        let (app, _) = asked();
        app.resize(80, 9);
        let frame = settled(&app);

        assert_eq!(panel(&frame), [&format!("? {WRITE}") as &str, ALLOW], "{frame}");
        assert!(frame.lines().next().unwrap().ends_with("asking"), "the bar is gone:\n{frame}");
        assert!(frame.lines().any(|row| row.trim_start().starts_with('╭')), "the message box is cut:\n{frame}");
        assert_eq!(keys(&frame), "esc interrupt · enter send · ctrl+t threads · ctrl+c quit", "{frame}");
    }

    /// On a narrow terminal the request's line and its keys wrap, and none of them is lost.
    #[test]
    fn on_a_narrow_terminal_the_requests_line_and_keys_wrap_and_none_is_lost() {
        let (app, _) = asked();
        app.resize(30, 30);
        let frame = settled(&app);

        let shown = panel(&frame).join(" ");
        assert!(shown.starts_with("? Write") && shown.contains("notes.txt"), "the line is cut:\n{frame}");
        let rows = panel(&frame);
        assert_eq!(rows[rows.len() - 2..], ["ctrl+y allow", "ctrl+n deny"], "{frame}");
    }

    /// The keys under the message box say only what fits: on a narrow terminal they drop from the least important
    /// end, interrupt kept longest, then send, the list of threads, quit, and new line, and they follow the
    /// terminal's size.
    #[test]
    fn the_keys_drop_from_the_least_important_end_until_they_fit_the_terminal() {
        let (app, _) = asked();
        let mut shown = Vec::new();
        for width in [86, 85, 49, 48, 32, 31, 19, 18] {
            app.resize(width, 30);
            shown.push(keys(&settled(&app)).to_owned());
        }

        let expected = [
            "esc interrupt · enter send · ctrl+t threads · ctrl+c quit · shift+enter new line",
            "esc interrupt · enter send · ctrl+t threads · ctrl+c quit",
            "esc interrupt · enter send · ctrl+t threads",
            "esc interrupt · enter send",
            "esc interrupt · enter send",
            "esc interrupt",
            "esc interrupt",
            "",
        ];
        assert_eq!(shown, expected);
    }

    /// Once the daemon cannot be reached, the keys offer nothing that needs it, and those keys do nothing.
    #[test]
    fn once_the_daemon_is_gone_the_keys_offer_no_send_interrupt_or_answer() {
        let (app, sent) = asked();
        app.proxy().send(Disconnected("the daemon closed the connection".to_owned())).unwrap();

        let frame = settled(&app);
        for key in ["ctrl+y", "ctrl+n", "escape"] {
            app.press(key);
        }

        assert_eq!(keys(&frame), "ctrl+t threads · ctrl+c quit · shift+enter new line");
        assert_eq!(panel(&frame).first(), Some(&format!("? {WRITE}")), "the request no longer shows:\n{frame}");
        assert!(!panel(&frame).iter().any(|row| row.contains("ctrl+")), "the panel offers the keys:\n{frame}");
        assert!(sent.borrow().is_empty(), "sent {:?} with the daemon gone", sent.borrow());
    }

    /// Once a request about a call ends, however it ends, the call shows as any call does, and what became of it
    /// says what the answer was.
    #[test]
    fn a_request_about_a_call_draws_nothing_once_it_ends() {
        for (key, answered) in [("ctrl+y", Some(Answer::Allow)), ("ctrl+n", Some(Answer::Deny)), ("", None)] {
            let (app, sent) = asked();
            if !key.is_empty() {
                app.press(key);
            }
            let ended = match answered {
                Some(answer) => ThreadEvent::Answered { item: ItemId(4), answer },
                None => ThreadEvent::ItemFailed { item: ItemId(4) },
            };
            app.proxy().send(event(ended)).unwrap();
            let frame = settled(&app);

            let sent_answer = sent.borrow().first().cloned();
            assert_eq!(sent_answer, answered.map(|answered| answer(4, answered)));
            assert!(frame.contains(&format!("○ {WRITE}")), "the call does not show as a call:\n{frame}");
            assert_eq!(frame.matches(WRITE).count(), 1, "the request still shows:\n{frame}");
            assert!(!frame.contains("content: Two"), "the request's input still shows:\n{frame}");
            assert!(!keys(&frame).contains("allow"), "still offered:\n{frame}");
        }
    }

    /// A request about no call the screen shows has no call to ask through, so it asks, and then says how it was
    /// answered, by itself.
    #[test]
    fn a_request_about_no_call_shown_asks_by_itself_and_says_how_it_was_answered() {
        for call in [None, Some(ItemId(99))] {
            let (app, _) = asked_with(call, false);

            let pending = app.render().text();
            app.proxy().send(event(ThreadEvent::Answered { item: ItemId(4), answer: Answer::Deny })).unwrap();
            let answered = settled(&app);

            let order = [&format!("○ {WRITE}") as &str, &format!("? {WRITE}"), "  content: Two"];
            assert!(in_order(&pending, &order), "the request does not ask by itself:\n{pending}");
            let order = [&format!("○ {WRITE}") as &str, &format!("Denied: {WRITE}"), "  content: Two"];
            assert!(in_order(&answered, &order), "{answered}");
        }
    }

    /// A client that opens the thread late draws exactly what one that watched every event come draws, a moment after
    /// every event, once the answer keys act for each: whatever became of each request, allowed, denied, withdrawn, or
    /// ended by an interrupt, whether it asked through its call or by itself, deliberate or not, while others wait
    /// their turn behind it.
    #[test]
    fn a_late_client_draws_what_a_watching_client_draws_after_every_event() {
        let item = ItemId;
        let text = str::to_owned;
        let asked = |id, text: &str, call, deliberate| ThreadEvent::Asked {
            item: ItemId(id),
            text: text.to_owned(),
            call,
            deliberate,
            input: None,
        };
        let input = |id, text: &str| ThreadEvent::AttachmentAdded { item: ItemId(id), attachment: inline(text) };
        let events = [
            ThreadEvent::MessageWaiting { item: item(2), text: text("Take notes") },
            ThreadEvent::TurnStarted { message: item(2) },
            ThreadEvent::MessageWaiting { item: item(3), text: text("And then?") },
            ThreadEvent::ItemStarted { item: item(4), kind: ItemKind::Thinking, text: text("Planning") },
            ThreadEvent::TextAppended { item: item(4), text: text(" the notes.") },
            ThreadEvent::ItemCompleted { item: item(4) },
            ThreadEvent::ItemStarted { item: item(5), kind: ItemKind::ToolCall, text: text("Write a.txt") },
            asked(6, "Write a.txt", Some(item(5)), false),
            input(6, "file_path: a.txt"),
            ThreadEvent::Answered { item: item(6), answer: Answer::Allow },
            input(5, "wrote a.txt"),
            ThreadEvent::ItemCompleted { item: item(5) },
            ThreadEvent::ItemStarted { item: item(7), kind: ItemKind::ToolCall, text: text("Bash rm -rf build") },
            asked(8, "Run rm -rf build", Some(item(7)), true),
            input(8, "command: rm -rf build"),
            asked(9, "Fetch example.com", None, false),
            input(9, "url: https://example.com"),
            asked(10, "Search the web", Some(item(99)), false),
            input(10, "query: notes"),
            ThreadEvent::Answered { item: item(8), answer: Answer::Deny },
            ThreadEvent::ItemFailed { item: item(7) },
            ThreadEvent::Answered { item: item(9), answer: Answer::Allow },
            ThreadEvent::ItemFailed { item: item(10) },
            ThreadEvent::ItemStarted { item: item(11), kind: ItemKind::ToolCall, text: text("Read b.txt") },
            asked(12, "Read b.txt", Some(item(11)), false),
            ThreadEvent::ItemFailed { item: item(12) },
            ThreadEvent::ItemFailed { item: item(11) },
            ThreadEvent::ItemStarted { item: item(13), kind: ItemKind::AssistantText, text: text("Done") },
            ThreadEvent::TextAppended { item: item(13), text: text(" with **notes**.") },
            input(13, "exit 0"),
            ThreadEvent::ItemCompleted { item: item(13) },
            ThreadEvent::ItemStarted { item: item(14), kind: ItemKind::ToolCall, text: text("Bash sleep 60") },
            asked(15, "Run sleep 60", Some(item(14)), false),
            asked(16, "Write c.txt", None, true),
            input(16, "file_path: c.txt"),
            ThreadEvent::ItemFailed { item: item(15) },
            ThreadEvent::ItemFailed { item: item(16) },
            ThreadEvent::ItemFailed { item: item(14) },
            ThreadEvent::ItemStarted { item: item(17), kind: ItemKind::Interruption, text: text("You interrupted.") },
            ThreadEvent::ItemCompleted { item: item(17) },
            ThreadEvent::TurnCompleted,
            ThreadEvent::TurnStarted { message: item(3) },
            ThreadEvent::ItemStarted { item: item(18), kind: ItemKind::Failure, text: text("It \x1b[31mbroke\x1b[0m") },
            ThreadEvent::ItemCompleted { item: item(18) },
            ThreadEvent::TurnCompleted,
        ];
        let mut thread = earlier();
        let (watching, _) = showing(80, 120, thread.clone());

        for event in events {
            thread.apply(&event);
            watching.proxy().send(DaemonMessage::Event { thread: THREAD, event: event.clone() }).unwrap();
            let (late, _) = showing(80, 120, thread.clone());

            for screen in [&watching, &late] {
                screen.advance(ARM_AFTER);
            }
            let (watched, opened) = (settled(&watching), settled(&late));
            assert!(watched == opened, "after {event:?}, watching:\n{watched}\nopened late:\n{opened}");
        }
    }

    /// Text from a tool reads as a terminal would leave it wherever it shows: a call's line, a request's line, and
    /// the input a request shows, as it asks and once it has been answered; and so does the reason a turn failed,
    /// which may quote what the agent's program wrote.
    #[test]
    fn text_from_a_tool_shows_without_the_terminals_codes_wherever_it_shows() {
        let (app, _) = screen_of_height(30);
        for message in [
            waiting(2, "List"),
            event(ThreadEvent::TurnStarted { message: ItemId(2) }),
            started(3, ItemKind::ToolCall, "Bash \x1b[1mls\x1b[0m"),
            asks(4, "Run \x1b]0;title\x07ls", Some(ItemId(3)), false),
            attached(4, inline("command: \x1b[32mls\x1b[0m")),
            asks(5, "Fetch \x1b[4mexample.com\x1b[0m", None, false),
            attached(5, inline("url: \x1b[4mexample.com\x1b[0m")),
        ] {
            app.proxy().send(message).unwrap();
        }
        let asking = settled(&app);
        for message in [
            event(ThreadEvent::Answered { item: ItemId(4), answer: Answer::Allow }),
            event(ThreadEvent::Answered { item: ItemId(5), answer: Answer::Allow }),
            event(ThreadEvent::ItemCompleted { item: ItemId(3) }),
            started(6, ItemKind::Failure, "\x1b[31mexit 1\x1b[0m"),
        ] {
            app.proxy().send(message).unwrap();
        }
        let answered = settled(&app);

        let order = ["? Run ls · asking", "? Fetch example.com · waits its turn", "  command: ls"];
        assert!(in_order(&asking, &order), "{asking}");
        let order = ["✓ Bash ls", "Allowed: Fetch example.com", "  url: example.com", "Turn failed: exit 1"];
        assert!(in_order(&answered, &order), "{answered}");
        for frame in [asking, answered] {
            assert!(!frame.contains('\x1b') && !frame.contains("[0m") && !frame.contains("]0;"), "{frame:?}");
        }
    }

    #[test]
    fn an_interrupted_turn_says_the_user_interrupted_it_and_what_it_cut_off_shows_as_cut_off() {
        let (app, _) = screen();
        for message in [
            waiting(2, "Sleep a minute"),
            event(ThreadEvent::TurnStarted { message: ItemId(2) }),
            started(3, ItemKind::ToolCall, "Bash sleep 60"),
            event(ThreadEvent::ItemFailed { item: ItemId(3) }),
            started(4, ItemKind::Interruption, "You interrupted this turn."),
            event(ThreadEvent::ItemCompleted { item: ItemId(4) }),
            event(ThreadEvent::TurnCompleted),
        ] {
            app.proxy().send(message).unwrap();
        }

        let frame = app.render().text();

        assert!(in_order(&frame, &["✗ Bash sleep 60", "You interrupted this turn."]), "{frame}");
        assert!(!frame.contains("failed"), "shown as a failure:\n{frame}");
        assert!(frame.lines().next().unwrap().contains("idle"), "the thread still looks busy:\n{frame}");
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
        let (title, folder) = ("Fix the flaky test in the socket module", "~/projects/nullcode/crates/daemon");
        let shown: Vec<String> =
            [84, 83, 74, 40, 23].into_iter().map(|room| bar(title, folder, "claude", room)).collect();

        let expected = [
            "Fix the flaky test in the socket module · ~/projects/nullcode/crates/daemon · claude",
            "Fix the flaky test in the socket module · ~/projects/nullcode/crates/daemon",
            "Fix the flaky test in the socket modu… · ~/projects/nullcode/crates/daemon",
            "Fix the flaky te… · …lcode/crates/daemon",
            "Fix the flaky test in…",
        ];
        assert_eq!(shown, expected);
        assert_eq!(bar("new thread", "~/project", "", 80), "new thread · ~/project", "an unnamed agent shows");
    }

    #[test]
    fn a_tool_call_shows_what_ran_and_then_how_it_ended() {
        let (app, _) = screen();
        let proxy = app.proxy();
        for message in [
            waiting(1, "Read the notes"),
            event(ThreadEvent::TurnStarted { message: ItemId(1) }),
            started(2, ItemKind::Thinking, "Reading the notes first."),
            event(ThreadEvent::ItemCompleted { item: ItemId(2) }),
            started(3, ItemKind::ToolCall, "Read /home/someone/project/notes.txt"),
            started(4, ItemKind::ToolCall, "Bash rm -rf build"),
        ] {
            proxy.send(message).unwrap();
        }

        let running = app.render().text();
        for message in [
            event(ThreadEvent::ItemCompleted { item: ItemId(3) }),
            attached(4, inline("This command requires approval")),
            event(ThreadEvent::ItemFailed { item: ItemId(4) }),
        ] {
            proxy.send(message).unwrap();
        }
        let ended = app.render().text();

        assert!(running.contains("Reading the notes first."), "the thinking is not shown:\n{running}");
        assert!(running.contains("○ Read /home/someone/project/notes.txt"), "not shown running:\n{running}");
        assert!(running.contains("○ Bash rm -rf build"), "not shown running:\n{running}");
        assert!(ended.contains("✓ Read /home/someone/project/notes.txt"), "not shown done:\n{ended}");
        assert!(ended.contains("✗ Bash rm -rf build"), "not shown failed:\n{ended}");
        assert!(ended.contains("This command requires approval"), "the failure's reason is missing:\n{ended}");
    }

    #[test]
    fn a_failed_turn_says_why_and_the_next_message_still_goes_to_the_daemon() {
        let (app, sent) = screen();
        let proxy = app.proxy();
        for message in [
            waiting(2, "Ping"),
            event(ThreadEvent::TurnStarted { message: ItemId(2) }),
            started(3, ItemKind::AssistantText, "Po"),
            event(ThreadEvent::ItemFailed { item: ItemId(3) }),
            started(4, ItemKind::Failure, "The agent's program stopped before the turn finished."),
            event(ThreadEvent::ItemCompleted { item: ItemId(4) }),
            event(ThreadEvent::TurnCompleted),
        ] {
            proxy.send(message).unwrap();
        }

        let frame = app.render().text();
        app.type_text("Ping again");
        app.press("enter");

        assert!(frame.contains("Turn failed: The agent's program stopped before the turn finished."), "{frame}");
        assert!(frame.lines().next().unwrap().ends_with("failed"), "the thread looks busy:\n{frame}");
        assert_eq!(*sent.borrow(), [ClientMessage::Send { thread: THREAD, text: "Ping again".to_owned() }]);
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

    fn attached(item: u64, attachment: Attachment) -> DaemonMessage {
        event(ThreadEvent::AttachmentAdded { item: ItemId(item), attachment })
    }

    /// What a tool returned is a glance under the call, not the whole of it, and never the terminal's own codes.
    #[test]
    fn a_tool_calls_output_shows_its_opening_lines_indented_under_the_call() {
        let (app, _) = screen_of_height(30);
        let output: Vec<String> = (1..=6).map(|n| format!("\x1b[32mline {n}\x1b[0m")).collect();
        for message in [
            started(2, ItemKind::ToolCall, "Bash cargo test"),
            attached(2, inline(&output.join("\n"))),
            event(ThreadEvent::ItemCompleted { item: ItemId(2) }),
            started(3, ItemKind::ToolCall, "Read /home/someone/project/long.txt"),
            attached(3, stored("text/plain", 12_000, Some("first\nsecond"))),
            attached(3, stored("image/png", 2_048, None)),
            event(ThreadEvent::ItemCompleted { item: ItemId(3) }),
        ] {
            app.proxy().send(message).unwrap();
        }

        let frame = app.render().text();

        let order = [
            "✓ Bash cargo test",
            "  line 1",
            "  line 4",
            "  … 2 more lines",
            "✓ Read /home/someone/project/long.txt",
            "  first",
            "  second",
            "  … text/plain · 12.0 kB",
            "  image/png · 2.0 kB",
        ];
        assert!(in_order(&frame, &order), "not shown under each call:\n{frame}");
        assert!(!frame.contains("line 5") && !frame.contains('\x1b'), "shown too much:\n{frame:?}");
    }

    /// What a tool wrote reads as a terminal would leave it: a carriage return goes back to the start of its line,
    /// where only what follows writes over what was there; an escape sequence in any of its forms goes, payload and
    /// all; and one left unfinished ends with its line, never taking the next.
    #[test]
    fn text_from_a_tool_reads_as_a_terminal_would_leave_it() {
        let cases = [
            ("foo\r\r\nbar\r", "foo\nbar"),
            ("50%\r100%", "100%"),
            ("abcdef\rxy", "xycdef"),
            ("a\tb\r\n", "a    b\n"),
            ("cut \x1b[31\nnext", "cut \nnext"),
            ("title \x1b]0;unfinished\nnext", "title \nnext"),
            ("\x1b]0;title\x07\x1b]8;;https://example.com\x1b\\link", "link"),
            ("\x1b(Bcharset", "charset"),
            ("\x1bPq#0;2;0;0;0\x1b\\device", "device"),
            ("\u{9b}31mone byte\u{9b}0m", "one byte"),
            ("\u{9d}0;title\u{9c}osc", "osc"),
            ("bell\x07 and nul\0", "bell and nul"),
        ];
        for (written, read) in cases {
            assert_eq!(printable(written), read, "{written:?}");
        }
    }

    /// A glance takes a row for each line it shows, however long the line, which is cut to fit the screen.
    #[test]
    fn a_glance_takes_a_row_for_each_line_it_shows_however_long_the_line() {
        let (app, _) = screen_of_height(30);
        let long = format!("{}{}", "x".repeat(1000), "end");
        for message in [
            started(2, ItemKind::ToolCall, "Bash cat bundle.min.js"),
            attached(2, inline(&format!("{long}\nsecond"))),
            event(ThreadEvent::ItemCompleted { item: ItemId(2) }),
        ] {
            app.proxy().send(message).unwrap();
        }

        let frame = settled(&app);

        assert_eq!(frame.lines().filter(|line| line.contains("xxx")).count(), 1, "{frame}");
        assert!(in_order(&frame, &["✓ Bash cat bundle.min.js", "  xxx", "  second"]), "{frame}");
    }

    fn inline(text: &str) -> Attachment {
        Attachment::Inline { media_type: "text/plain".to_owned(), text: text.to_owned() }
    }

    fn stored(media_type: &str, size: u64, preview: Option<&str>) -> Attachment {
        let preview = preview.map(str::to_owned);
        Attachment::Stored { media_type: media_type.to_owned(), sha256: ContentHash([1; 32]), size, preview }
    }

    /// Whether each of `texts` is in `frame`, in order.
    fn in_order(frame: &str, texts: &[&str]) -> bool {
        let positions: Vec<_> = texts.iter().map(|text| frame.find(text)).collect();
        positions.iter().all(Option::is_some) && positions.is_sorted()
    }

    #[test]
    fn an_attachment_shows_under_its_item_as_its_text_or_as_what_the_daemon_kept() {
        let (app, _) = screen();
        for message in [
            event(ThreadEvent::ItemStarted {
                item: ItemId(2),
                kind: ItemKind::AssistantText,
                text: "Ran it.".to_owned(),
            }),
            attached(2, inline("exit 0")),
            attached(2, stored("text/plain", 48_213, Some("running 12 tests"))),
            attached(2, stored("image/png", 2_048, None)),
            event(ThreadEvent::ItemCompleted { item: ItemId(2) }),
            event(ThreadEvent::ItemStarted { item: ItemId(3), kind: ItemKind::UserMessage, text: "Thanks".to_owned() }),
            attached(1, inline("a late note")),
        ] {
            app.proxy().send(message).unwrap();
        }

        let frame = app.render().text();

        let order = [
            "Earlier answer",
            "a late note",
            "Ran it.",
            "exit 0",
            "running 12 tests",
            "text/plain · 48.2 kB",
            "image/png · 2.0 kB",
            "Thanks",
        ];
        assert!(in_order(&frame, &order), "not each under its item:\n{frame}");
    }

    #[test]
    fn a_snapshot_shows_each_items_attachments() {
        let (app, _) = screen();
        let mut thread = Thread::new(THREAD, "test", "/home/someone/project");
        for event in [
            ThreadEvent::ItemStarted { item: ItemId(0), kind: ItemKind::AssistantText, text: "Look:".to_owned() },
            ThreadEvent::AttachmentAdded { item: ItemId(0), attachment: stored("image/png", 999, None) },
            ThreadEvent::ItemCompleted { item: ItemId(0) },
        ] {
            thread.apply(&event);
        }

        app.proxy().send(DaemonMessage::Snapshot { thread }).unwrap();

        let frame = app.render().text();
        assert!(in_order(&frame, &["Look:", "image/png · 999 B"]), "the attachment is missing:\n{frame}");
    }

    const PROJECT: &str = "/home/someone/project";

    fn summary(id: u64, folder: &str, title: &str, state: ThreadState) -> ThreadSummary {
        let (id, agent, folder, title) = (ThreadId(id), "test".to_owned(), folder.to_owned(), title.to_owned());
        ThreadSummary { id, agent, folder, title, state }
    }

    /// The daemon's threads: the one [`earlier`] is, and three more in two folders, one of which asks.
    fn threads() -> Vec<ThreadSummary> {
        vec![
            summary(1, PROJECT, "Earlier question", ThreadState::Idle),
            summary(2, PROJECT, "Fix the flaky test", ThreadState::Working),
            summary(3, "/srv/site", "Deploy the site", ThreadState::Failed),
            summary(4, PROJECT, "Write the notes", ThreadState::Asking),
        ]
    }

    /// A screen `width` by `height` that shows [`earlier`], to which the daemon has listed `threads`.
    fn listing(width: u16, height: u16, threads: Vec<ThreadSummary>) -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
        let (app, sent) = showing(width, height, earlier());
        app.proxy().send(DaemonMessage::List { threads }).unwrap();
        settled(&app);
        (app, sent)
    }

    fn listed(thread: ThreadSummary) -> DaemonMessage {
        DaemonMessage::Listed { thread }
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

    /// The frame's rows that show anything, each without the spaces at its ends and with each run of spaces inside
    /// it as one.
    fn rows(frame: &str) -> Vec<String> {
        let rows = frame.lines().map(|row| row.split_whitespace().collect::<Vec<_>>().join(" "));
        rows.filter(|row| !row.is_empty()).collect()
    }

    /// The row directly above the message box, trimmed.
    fn above_box(frame: &str) -> &str {
        let rows: Vec<&str> = frame.lines().collect();
        let top = rows.iter().rposition(|row| row.trim_start().starts_with('╭')).unwrap();
        rows[top - 1].trim()
    }

    /// The list shows each folder, from home as `~`, above its threads, newest first, each with where it stands, what
    /// it is about, and its agent; and it follows each change the daemon tells, as it comes.
    #[test]
    fn the_list_shows_each_folder_above_its_threads_and_follows_each_change_as_it_comes() {
        let (app, _) = listing(80, 24, threads());
        app.press("ctrl+t");
        let listed_first = settled(&app);
        app.proxy().send(listed(summary(2, PROJECT, "Fix the flaky test", ThreadState::Idle))).unwrap();
        app.proxy().send(listed(summary(5, "/srv/site", "Plan the release", ThreadState::Asking))).unwrap();
        let changed = settled(&app);

        let expected = [
            "Threads 1 asking",
            "~/project",
            "› asking Write the notes test",
            "working Fix the flaky test test",
            "idle Earlier question test",
            "/srv/site",
            "failed Deploy the site test",
            "enter open · n new thread · esc back · ↑↓ choose · ctrl+c quit",
        ];
        assert_eq!(rows(&listed_first), expected, "{listed_first}");
        let expected = [
            "Threads 2 asking",
            "~/project",
            "› asking Write the notes test",
            "idle Fix the flaky test test",
            "idle Earlier question test",
            "/srv/site",
            "asking Plan the release test",
            "failed Deploy the site test",
        ];
        assert_eq!(rows(&changed)[..8], expected, "{changed}");
    }

    /// Ctrl+t from a thread chooses, in the list, the first other thread that asks, and enter opens it once the
    /// daemon has. Its answer keys act only once its request has shown for a moment, as on any thread, though the
    /// thread shown before asked as it does, by a request of the same id, for long enough.
    #[test]
    fn ctrl_t_chooses_the_thread_that_asks_and_enter_opens_it_once_the_daemon_has() {
        let (app, sent) = showing(80, 24, notes(4));
        let mut threads = threads();
        threads.push(summary(5, PROJECT, "Write the notes", ThreadState::Asking));
        app.proxy().send(DaemonMessage::List { threads }).unwrap();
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

    /// A thread opened once stays followed: going back to it asks the daemon for nothing and shows at once what
    /// happened while it was away, and what was typed for each thread waits in its own box.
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

        assert_eq!(*sent.borrow(), [ClientMessage::Open { thread: ThreadId(4) }], "going back asked the daemon");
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
        ClientMessage::Start { agent: agent.map(str::to_owned), folder: folder.to_owned() }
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

    /// The list holds on a small terminal: at 30 columns and in 9 rows, a long folder is cut from its start and a
    /// long title at its end, the agent gives way, and the thread chosen stays in view with any folder above it.
    #[test]
    fn the_list_holds_at_30_columns_and_in_9_rows_and_keeps_the_thread_chosen_in_view() {
        let long = "/home/someone/work/clients/northwind/website";
        let mut threads: Vec<ThreadSummary> = (1..=12)
            .map(|id| summary(id, long, &format!("Thread {id} on a rather long subject"), ThreadState::Idle))
            .collect();
        threads.push(summary(13, "/srv/api", "Short", ThreadState::Working));
        let (app, _) = listing(30, 9, threads);
        app.press("ctrl+t");
        let first = settled(&app);
        for _ in 0..12 {
            app.press("down");
        }
        let last = settled(&app);
        for _ in 0..12 {
            app.press("up");
        }
        let top = settled(&app);

        for frame in [&first, &last, &top] {
            assert_eq!(frame.lines().count(), 9, "{frame}");
            assert!(frame.lines().all(|row| row.chars().count() <= 30), "{frame}");
        }
        let thread = |id| format!("idle Thread {id} on a ra…");
        let mut expected = vec!["Threads".to_owned()];
        expected.extend((2..=7).rev().map(thread));
        expected.extend(["› idle Thread 1 on a ra…".to_owned(), "enter open · n new thread".to_owned()]);
        assert_eq!(rows(&first), expected, "{first}");
        let expected = ["/srv/api", "› working Short", "enter open · n new thread"];
        assert_eq!(rows(&last)[6..], expected, "{last}");
        let expected =
            ["Threads", "…k/clients/northwind/website", "› idle Thread 12 on a r…", "idle Thread 11 on a r…"];
        assert_eq!(rows(&top)[..4], expected, "{top}");
    }
}
