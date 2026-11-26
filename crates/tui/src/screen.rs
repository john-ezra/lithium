//! The session screen: a session bar, the conversation and under it the messages that wait, and a message box.
//!
//! The conversation is drawn from the thread alone, as the daemon last told it, so that a client that opens the
//! thread late draws what one that watched every event come draws.

use crate::link::Disconnected;
use nullcode_protocol::{
    Answer, Attachment, ClientMessage, DaemonMessage, Item, ItemId, ItemKind, ItemState, Thread, ThreadEvent,
};
use opentui::input::{KeyEvent, KeyEventKind, strip_ansi_sequences};
use opentui::native::WrapMode;
use opentui::prelude::*;
use opentui::style::Span;
use opentui::widget::MarkdownColors;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

/// Fills `app` with the screen for `thread`. The screen then follows the [`DaemonMessage`]s and the
/// [`Disconnected`] the app receives, and hands each message the user submits, each interrupt, and each answer to a
/// request, to `send`.
pub fn build(app: &App, thread: Thread, send: impl FnMut(ClientMessage) + 'static) {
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
    // Never focused, so that a click in the conversation leaves the keyboard with the message box.
    let scroll = ScrollBox::new(app).grow(1.0).sticky(true).padding_x(1).content_gap(1).focusable(false);
    scroll.add(&conversation).add(&waiting);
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
    app.root().add(&bar).add(&scroll).add(&message_box);

    let screen = Rc::new(RefCell::new(Screen {
        thread,
        disconnected: None,
        asking: Rc::default(),
        ready: false,
        theme,
        title,
        status,
        scroll,
        conversation,
        items: HashMap::new(),
        drawn: 0,
        waiting,
        waiting_messages: Vec::new(),
        message_box,
        send: Box::new(send),
    }));
    screen.borrow_mut().draw_afresh(app);

    app.on_message({
        let screen = screen.clone();
        move |cx, message: &DaemonMessage| {
            let mut screen = screen.borrow_mut();
            match message {
                DaemonMessage::Snapshot { thread } => screen.show(cx.app(), thread.clone()),
                DaemonMessage::Event { thread, event } if *thread == screen.thread.id => screen.apply(cx.app(), event),
                // The link hands over the thread it opened, and only that one's answers come later.
                DaemonMessage::Event { .. } | DaemonMessage::Opened { .. } | DaemonMessage::Refused { .. } => {}
            }
        }
    });
    app.on_message({
        let screen = screen.clone();
        move |cx, Disconnected(reason): &Disconnected| {
            let mut screen = screen.borrow_mut();
            screen.disconnected = Some(reason.clone());
            screen.ready = false;
            screen.refresh_status(cx.app());
        }
    });
    app.on_resize({
        let screen = screen.clone();
        move |cx, _, _| screen.borrow().refresh_status(cx.app())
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
        move |_cx, text| {
            let mut screen = screen.borrow_mut();
            // A message that cannot reach the daemon stays in the box rather than vanish.
            if text.trim().is_empty() || screen.disconnected.is_some() {
                return;
            }
            let thread = screen.thread.id;
            (screen.send)(ClientMessage::Send { thread, text: text.to_owned() });
            message.set_text("");
        }
    });
    message.focus();
}

/// The thread, and the widgets that show it.
struct Screen {
    /// The thread as the daemon last told it, from which everything the conversation shows is drawn.
    thread: Thread,
    /// Why the daemon is gone, once it is.
    disconnected: Option<String>,
    /// The request that asks, as the keys know it, shared with the step that brings it into view.
    asking: Rc<Cell<Option<Asking>>>,
    /// Whether the allow key has been pressed once for the request that asks, which is to be allowed deliberately.
    ready: bool,
    theme: Theme,
    title: Text,
    status: Text,
    scroll: ScrollBox,
    conversation: View,
    /// How each item of the thread shows.
    items: HashMap<ItemId, Shown>,
    /// How many of the thread's items have been given a way to show, which they are in order.
    drawn: usize,
    /// Under the conversation, shown only while a message waits.
    waiting: View,
    /// The messages that wait, oldest first, by their ids, each with the widget that shows it.
    waiting_messages: Vec<(ItemId, View)>,
    /// Whose lower border names the keys that work now.
    message_box: View,
    send: Box<dyn FnMut(ClientMessage)>,
}

/// The permission request that asks, and, once the screen has brought it into view, how many frames had been
/// painted before the one that first showed it there.
#[derive(Clone, Copy)]
struct Asking {
    request: ItemId,
    shown_after: Option<u64>,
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

    /// Shows the permission request `request`: asking if `asking`, else waiting its turn while it is open, and once
    /// it has ended, how it was answered.
    fn show_request(&self, request: &Item, asking: bool, theme: &Theme) {
        match request.state {
            ItemState::Open if asking => {
                self.show("?".fg(theme.warning).bold(), &request.text, "", false);
                self.glance(&request.attachments, theme.muted);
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

/// `hints`, the most important first, as the title of the message box's lower border in a terminal `width` wide:
/// as many as fit, dropped from the least important end.
fn fitted(hints: &[String], width: u16) -> String {
    // The border's two corners, and a stretch of it on each side of the title.
    let room = usize::from(width).saturating_sub(4);
    (1..=hints.len())
        .rev()
        .map(|kept| format!(" {} ", hints[..kept].join(" · ")))
        // Every hint is of characters one column wide.
        .find(|title| title.chars().count() <= room)
        .unwrap_or_default()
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

    /// Follows the request that asks as it changes: draws the one that stopped asking and the one that started,
    /// starts over an allow begun on the one before, and brings the new one into view.
    fn follow_asking(&mut self, app: &App) {
        let now = asking(&self.thread).map(|request| request.id);
        let before = self.asking.get().map(|asking| asking.request);
        if now == before {
            return;
        }
        self.ready = false;
        self.asking.set(now.map(|request| Asking { request, shown_after: None }));
        for request in before.into_iter().chain(now) {
            self.draw(app, request);
        }
        if let Some(request) = now {
            self.bring_into_view(app, request);
        }
    }

    /// Scrolls the request `request`, which has just come to ask, into view, and notes from when it shows there.
    fn bring_into_view(&self, app: &App, request: ItemId) {
        let shown = match self.items.get(&request) {
            Some(Shown::Through(call)) => self.items.get(call),
            shown => shown,
        };
        let column = match shown {
            Some(Shown::Own { column, .. }) => Some(column.clone()),
            Some(Shown::Through(_)) | None => None,
        };
        let (scroll, asking) = (self.scroll.clone(), self.asking.clone());
        let mut frames = 0;
        app.animate(move |cx, _| {
            frames += 1;
            // Scrolling goes by the latest frame's layout, which a request just added is in only once a frame has
            // passed.
            if frames < 2 {
                return true;
            }
            if asking.get().is_some_and(|asking| asking.request == request) {
                if let Some(column) = &column {
                    scroll.scroll_into_view(column);
                }
                asking.set(Some(Asking { request, shown_after: Some(cx.app().frame_number()) }));
            }
            false
        });
    }

    /// Acts on `key` before the message box sees it, and says whether it did. The keys that answer the request that
    /// asks are never text, so the message box keeps every other key; any other key starts over an allow begun.
    fn key(&mut self, app: &App, key: &KeyEvent) -> bool {
        if key.kind == KeyEventKind::Release {
            return false;
        }
        let thread = self.thread.id;
        if key.matches("escape")
            && let Some(turn) = self.interruptible()
        {
            self.start_over(app);
            (self.send)(ClientMessage::Interrupt { thread, turn });
            return true;
        }
        let (allow, deny) = (key.matches("ctrl+y"), key.matches("ctrl+n"));
        if !allow && !deny {
            self.start_over(app);
            return false;
        }
        // A key held down is pressed once.
        if key.kind == KeyEventKind::Repeat {
            return true;
        }
        let Some(request) = self.answerable(app) else { return true };
        let (item, deliberate) = (request.id, request.request.is_some_and(|request| request.deliberate));
        let answer = match (deny, deliberate, self.ready) {
            (true, _, _) => Some(Answer::Deny),
            (false, true, false) => None,
            (false, false, _) | (false, true, true) => Some(Answer::Allow),
        };
        self.ready = answer.is_none();
        if let Some(answer) = answer {
            (self.send)(ClientMessage::Answer { thread, item, answer });
        }
        self.refresh_status(app);
        true
    }

    /// Starts over an allow begun, if one was.
    fn start_over(&mut self, app: &App) {
        if self.ready {
            self.ready = false;
            self.refresh_status(app);
        }
    }

    /// The request that asks, if the screen has shown it asking and the daemon can be reached to hear the answer.
    fn answerable(&self, app: &App) -> Option<&Item> {
        let asking = self.asking.get().filter(|_| self.disconnected.is_none())?;
        let shown = asking.shown_after.is_some_and(|after| app.frame_number() > after);
        item(&self.thread, asking.request).filter(|_| shown)
    }

    /// The message whose running turn the user can interrupt, if there is one and the daemon can be reached.
    fn interruptible(&self) -> Option<ItemId> {
        self.thread.running_turn.filter(|_| self.disconnected.is_none())
    }

    /// Shows where the thread stands in the bar, and under the message box the keys that work now, as many as fit.
    fn refresh_status(&self, app: &App) {
        let thread = &self.thread;
        self.title.set_text(format!("Null Code · thread {} · {} · {}", thread.id.0, thread.agent, thread.folder));
        self.status.set_text(match (&self.disconnected, asking(thread), thread.running_turn) {
            (Some(reason), _, _) => format!("disconnected: {reason}"),
            (None, Some(_), _) => "needs an answer".to_owned(),
            (None, None, Some(_)) => "working".to_owned(),
            (None, None, None) => "idle".to_owned(),
        });
        let mut hints = Vec::new();
        if self.disconnected.is_none() {
            if let Some(request) = asking(thread) {
                let allow = match (request.request.is_some_and(|request| request.deliberate), self.ready) {
                    (false, _) => "ctrl+y allow",
                    (true, false) => "ctrl+y twice allow",
                    (true, true) => "ctrl+y again allow",
                };
                hints.push(format!("{allow} · ctrl+n deny"));
            }
            if thread.running_turn.is_some() {
                hints.push("esc interrupt".to_owned());
            }
            hints.push("enter send".to_owned());
        }
        hints.extend(["ctrl+c quit".to_owned(), "shift+enter new line".to_owned()]);
        self.message_box.bottom_title(fitted(&hints, app.size().0));
    }
}

/// `child` set off by a heavy line in `color` down its left side.
fn quote(app: &App, color: Color, child: &impl Widget) -> View {
    View::new(app).border(BorderStyle::Heavy).border_sides(Sides::LEFT).border_color(color).padding_x(1).child(child)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nullcode_protocol::{Answer, Attachment, ContentHash, Item, ThreadId};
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
        let app = TestApp::new(width, height);
        let sent = Rc::new(RefCell::new(Vec::new()));
        build(&app, thread, {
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

    /// A request the agent says a stray keystroke must not allow takes the allow key twice, and the keys say so and
    /// then what is left. Any other key starts it over and does what it always does; a key let go or held, which some
    /// terminals report, is not a second press. Denying it still takes one.
    #[test]
    fn a_request_to_be_allowed_deliberately_takes_ctrl_y_twice_and_any_other_key_starts_it_over() {
        let ctrl_y = KeyEvent::from_shortcut("ctrl+y").unwrap();
        let (app, sent) = asked_with(Some(ItemId(3)), true);
        let pending = app.render().text();
        app.press("ctrl+y");
        app.event(Event::Key(KeyEvent { kind: KeyEventKind::Release, ..ctrl_y }));
        app.event(Event::Key(KeyEvent { kind: KeyEventKind::Repeat, ..ctrl_y }));
        let after_one = app.render().text();
        let sent_after_one = sent.borrow().clone();
        app.press("x");
        let started_over = app.render().text();
        app.press("ctrl+y");
        app.press("enter");
        let sent_after_enter = sent.borrow().clone();
        app.press("ctrl+y");
        app.press("ctrl+y");

        assert_eq!(keys(&pending), "ctrl+y twice allow · ctrl+n deny · esc interrupt · enter send");
        assert!(sent_after_one.is_empty(), "one press sent {sent_after_one:?}");
        assert!(keys(&after_one).starts_with("ctrl+y again allow · ctrl+n deny"), "{after_one}");
        assert!(keys(&started_over).starts_with("ctrl+y twice allow"), "{started_over}");
        assert!(started_over.contains("│ x"), "the other key did not reach the message box:\n{started_over}");
        assert_eq!(sent_after_enter, [send("x")], "enter did not keep its meaning");
        assert_eq!(*sent.borrow(), [send("x"), answer(4, Answer::Allow)]);

        let (app, sent) = asked_with(Some(ItemId(3)), true);
        app.press("ctrl+n");
        assert_eq!(*sent.borrow(), [answer(4, Answer::Deny)]);
    }

    /// With more than one request open, the oldest asks and the others wait their turn, and look it; the keys answer
    /// only the one asking. When the one asking changes, an allow begun on the one before starts over.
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
        let sent_after_one = sent.borrow().clone();
        app.press("ctrl+y");

        assert!(in_order(&two, &[&format!("? {WRITE}"), "  content: Two", "? Run ls · waits its turn"]), "{two}");
        assert!(!two.contains("○ Bash ls"), "the waiting request's call shows besides it:\n{two}");
        assert!(next.contains("? Run ls") && !next.contains("waits its turn"), "the next does not ask:\n{next}");
        assert!(keys(&next).starts_with("ctrl+y twice allow"), "the allow begun did not start over:\n{next}");
        assert!(sent_after_one.is_empty(), "one press after the change sent {sent_after_one:?}");
        assert_eq!(*sent.borrow(), [answer(6, Answer::Allow)]);
    }

    /// A key names the request the user was shown asking: one pressed after another request has become the one
    /// asking, but before the screen has shown it so, answers nothing.
    #[test]
    fn an_answer_key_pressed_before_the_request_asking_is_on_screen_answers_nothing() {
        let (app, sent) = asked();
        for message in [started(5, ItemKind::ToolCall, "Bash ls"), asks(6, "Run ls", Some(ItemId(5)), false)] {
            app.proxy().send(message).unwrap();
        }
        settled(&app);
        app.proxy().send(event(ThreadEvent::Answered { item: ItemId(4), answer: Answer::Allow })).unwrap();
        // Takes the answer in without drawing a frame.
        app.advance(std::time::Duration::ZERO);
        app.press("ctrl+y");
        let sent_unseen = sent.borrow().clone();
        settled(&app);
        app.press("ctrl+y");

        assert!(sent_unseen.is_empty(), "a key answered a request not yet shown asking: {sent_unseen:?}");
        assert_eq!(*sent.borrow(), [answer(6, Answer::Allow)]);
    }

    /// The request that comes to ask is brought into view, even when the user has scrolled away from it.
    #[test]
    fn the_request_that_comes_to_ask_is_brought_into_view() {
        let mut thread = earlier();
        for id in 2..30 {
            thread.apply(&ThreadEvent::MessageWaiting { item: ItemId(id), text: format!("Message {id:02}") });
            thread.apply(&ThreadEvent::TurnStarted { message: ItemId(id) });
            thread.apply(&ThreadEvent::TurnCompleted);
        }
        let (app, _) = showing(80, 16, thread);
        for message in [
            waiting(30, "Take notes"),
            event(ThreadEvent::TurnStarted { message: ItemId(30) }),
            started(31, ItemKind::ToolCall, WRITE),
            asks(32, WRITE, Some(ItemId(31)), false),
            started(33, ItemKind::ToolCall, "Bash ls"),
            asks(34, "Run ls", Some(ItemId(33)), false),
        ] {
            app.proxy().send(message).unwrap();
        }
        settled(&app);
        for _ in 0..200 {
            app.scroll(10, 5, false);
        }
        let away = settled(&app);
        app.proxy().send(event(ThreadEvent::Answered { item: ItemId(32), answer: Answer::Allow })).unwrap();
        let asking = settled(&app);

        assert!(away.contains("Message 02") && !away.contains("Run ls"), "not scrolled away:\n{away}");
        assert!(asking.contains("? Run ls") && !asking.contains("waits its turn"), "not in view:\n{asking}");
    }

    /// The keys say only what fits: on a narrow terminal they drop from the least important end, the keys that
    /// answer a request kept longest, then interrupt, send, quit, and new line, and they follow the terminal's size.
    #[test]
    fn the_keys_drop_from_the_least_important_end_until_they_fit_the_terminal() {
        let (app, _) = asked();
        let mut shown = Vec::new();
        for width in [98, 80, 60, 33, 31] {
            app.resize(width, 30);
            shown.push(keys(&settled(&app)).to_owned());
        }

        let all = "ctrl+y allow · ctrl+n deny · esc interrupt · enter send · ctrl+c quit · shift+enter new line";
        let expected = [
            all,
            "ctrl+y allow · ctrl+n deny · esc interrupt · enter send · ctrl+c quit",
            "ctrl+y allow · ctrl+n deny · esc interrupt",
            "ctrl+y allow · ctrl+n deny",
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

        assert_eq!(keys(&frame), "ctrl+c quit · shift+enter new line");
        assert!(sent.borrow().is_empty(), "sent {:?} with the daemon gone", sent.borrow());
    }

    /// A request reads at a glance as its call asking: one line for what would run, marked as a question, the
    /// input it would run with, and the keys that answer it.
    #[test]
    fn a_pending_request_shows_as_its_call_asking_with_its_input_and_the_keys_that_answer_it() {
        let (app, sent) = asked();

        let frame = app.render().text();
        app.press("ctrl+y");

        let order = [&format!("? {WRITE}") as &str, "  file_path: /home/someone/project/notes.txt", "  content: Two"];
        assert!(in_order(&frame, &order), "the request does not read as its call asking:\n{frame}");
        assert_eq!(frame.matches(WRITE).count(), 1, "the call and its request both show:\n{frame}");
        assert!(keys(&frame).starts_with("ctrl+y allow · ctrl+n deny · esc interrupt"), "{frame}");
        assert!(frame.lines().next().unwrap().contains("needs an answer"), "{frame}");
        assert_eq!(*sent.borrow(), [answer(4, Answer::Allow)]);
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

    /// A client that opens the thread late draws exactly what one that watched every event come draws, after every
    /// event: whatever became of each request, allowed, denied, withdrawn, or ended by an interrupt, whether it asked
    /// through its call or by itself, deliberate or not, while others wait their turn behind it.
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

        let order = ["? Run ls", "  command: ls", "? Fetch example.com · waits its turn"];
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
    fn the_bar_names_the_thread_its_agent_and_the_folder_it_works_in() {
        let (app, _) = screen();

        let frame = app.render().text();

        let bar = frame.lines().next().unwrap();
        assert!(bar.contains("thread 1 · test · /home/someone/project"), "{bar}");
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
        assert!(frame.lines().next().unwrap().contains("idle"), "the thread still looks busy:\n{frame}");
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
}
