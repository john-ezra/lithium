//! The session screen: a session bar, the conversation and under it the messages that wait, and a message box.

use crate::link::Disconnected;
use nullcode_protocol::{
    Answer, Attachment, ClientMessage, DaemonMessage, ItemId, ItemKind, ItemState, Request, Thread, ThreadEvent,
    ThreadId, WaitingMessage,
};
use opentui::input::KeyEventKind;
use opentui::prelude::*;
use opentui::widget::MarkdownColors;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// Fills `app` with the screen for `thread`. The screen then follows the [`DaemonMessage`]s and the
/// [`Disconnected`] the app receives, and hands each message the user submits, and each interrupt, to `send`.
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
    let scroll = ScrollBox::new(app).grow(1.0).sticky(true).padding_x(1).content_gap(1);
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
        thread: thread.id,
        agent: String::new(),
        folder: String::new(),
        running_turn: None,
        disconnected: None,
        title,
        status,
        conversation,
        items: HashMap::new(),
        waiting,
        waiting_messages: Vec::new(),
        requests: Vec::new(),
        ready: None,
        asking_through: HashMap::new(),
        message: message.clone(),
        message_box,
        send: Box::new(send),
    }));
    screen.borrow_mut().show(app, thread);

    app.on_message({
        let screen = screen.clone();
        move |cx, message: &DaemonMessage| {
            let mut screen = screen.borrow_mut();
            match message {
                DaemonMessage::Snapshot { thread } => screen.show(cx.app(), thread.clone()),
                DaemonMessage::Event { thread, event } if *thread == screen.thread => screen.apply(cx.app(), event),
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
            screen.refresh_status(cx.app());
        }
    });
    app.on_key_capture({
        let screen = screen.clone();
        move |cx, key| {
            if key.kind == KeyEventKind::Release {
                return;
            }
            let mut screen = screen.borrow_mut();
            let (thread, asking) = (screen.thread, screen.asking());
            let answer = |item, answer| ClientMessage::Answer { thread, item, answer };
            // A request to be allowed deliberately is made ready by y and allowed by the enter right after it.
            let ready = asking.filter(|request| request.deliberate && key.matches("y")).map(|request| request.id);
            let message = match (screen.interruptible(), asking) {
                (Some(turn), _) if key.matches("escape") => Some(ClientMessage::Interrupt { thread, turn }),
                (_, Some(request)) if key.matches("n") => Some(answer(request.id, Answer::Deny)),
                (_, Some(request)) if !request.deliberate && key.matches("y") => {
                    Some(answer(request.id, Answer::Allow))
                }
                (_, Some(request)) if screen.ready == Some(request.id) && key.matches("enter") => {
                    Some(answer(request.id, Answer::Allow))
                }
                _ => None,
            };
            if screen.ready != ready {
                screen.ready = ready;
                screen.refresh_status(cx.app());
            }
            let handled = message.is_some() || ready.is_some();
            if let Some(message) = message {
                (screen.send)(message);
            }
            if handled {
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
            let thread = screen.thread;
            (screen.send)(ClientMessage::Send { thread, text: text.to_owned() });
            message.set_text("");
        }
    });
    message.focus();
}

/// What the screen shows of the thread, and the widgets that show it.
struct Screen {
    thread: ThreadId,
    agent: String,
    folder: String,
    /// The message whose turn is running, if a turn is.
    running_turn: Option<ItemId>,
    /// Why the daemon is gone, once it is.
    disconnected: Option<String>,
    title: Text,
    status: Text,
    conversation: View,
    /// Every item in the conversation, each shown by its own widget.
    items: HashMap<ItemId, ItemView>,
    /// Under the conversation, shown only while a message waits.
    waiting: View,
    /// The messages that wait, oldest first, each with the widget that shows it.
    waiting_messages: Vec<(WaitingMessage, View)>,
    /// The permission requests still open, oldest first. The oldest takes the keyboard until it is answered.
    requests: Vec<Pending>,
    /// The request to be allowed deliberately that the key just pressed made ready to allow, if it did.
    ready: Option<ItemId>,
    /// The open requests that show as the calls they are about, asking, each with its call. Such a request has no
    /// widget of its own, and once it ends shows nothing: what became of its call says how it was answered.
    asking_through: HashMap<ItemId, ItemId>,
    message: Textarea,
    /// Whose border names the keys that work now.
    message_box: View,
    send: Box<dyn FnMut(ClientMessage)>,
}

/// A permission request that waits for an answer.
#[derive(Clone, Copy)]
struct Pending {
    id: ItemId,
    /// Whether allowing it takes y and then enter, rather than y alone.
    deliberate: bool,
}

/// The widgets that show one item: its body, and under it each of its attachments, in the item's own column.
struct ItemView {
    body: Body,
    column: View,
}

/// What a person typed, shown exactly as typed, agent text and thinking, shown as Markdown, and a tool call, a
/// permission request, or a failure, shown as plain lines marked by how they stand.
enum Body {
    Typed(Text),
    Markdown(Markdown),
    Tool(ToolView),
    Request(RequestView),
}

/// How many lines of each thing a tool returned show under its call.
const GLANCE_LINES: usize = 4;

/// A tool call: a mark for how it stands and what ran, and indented under that a glance at what the tool returned,
/// which for a call that failed is why. While a request about the call waits for an answer, the call shows the
/// request in their place.
struct ToolView {
    call: Text,
    output: Text,
    text: String,
    glance: Vec<String>,
    state: ItemState,
    asking: Option<Asking>,
    theme: Theme,
}

impl ToolView {
    /// A view of the call `text`, standing as `state`, added to `column`.
    fn new(app: &App, column: &View, text: &str, state: ItemState) -> Self {
        let (call, output) = (Text::new(app, ""), Text::new(app, "").padding_edge(Edge::Left, 2).visible(false));
        column.add(&call).add(&output);
        let (text, glance, theme) = (text.to_owned(), Vec::new(), app.theme());
        let view = Self { call, output, text, glance, state, asking: None, theme };
        view.draw();
        view
    }

    fn attach(&mut self, attachment: &Attachment) {
        self.glance.extend(glance(attachment));
        self.draw();
    }

    /// Changes what the request the call shows asks, if it shows one.
    fn change_asking(&mut self, change: impl FnOnce(&mut Asking)) {
        if let Some(asking) = &mut self.asking {
            change(asking);
            self.draw();
        }
    }

    fn draw(&self) {
        if let Some(asking) = &self.asking {
            return asking.draw(&self.theme, &self.call, &self.output);
        }
        let (mark, color) = match self.state {
            ItemState::Open => ("○", self.theme.muted),
            ItemState::Complete => ("✓", self.theme.success),
            ItemState::Failed => ("✗", self.theme.error),
        };
        self.call.set_text(vec![mark.fg(color), format!(" {}", self.text).into()]);
        let color = if self.state == ItemState::Failed { self.theme.error } else { self.theme.muted };
        self.output.set_text(self.glance.join("\n").fg(color));
        self.output.visible(!self.glance.is_empty());
    }
}

/// What a permission request asks while it waits for an answer: its line, marked as a question, and indented
/// under that a glance at the input the tool would run with.
struct Asking {
    text: String,
    input: Vec<String>,
}

impl Asking {
    fn new(text: &str) -> Self {
        Self { text: text.to_owned(), input: Vec::new() }
    }

    fn draw(&self, theme: &Theme, line: &Text, under: &Text) {
        line.set_text(vec!["?".fg(theme.warning).bold(), format!(" {}", self.text).into()]);
        under.set_text(self.input.join("\n").fg(theme.muted));
        under.visible(!self.input.is_empty());
    }
}

/// A permission request about no call the screen shows, which asks by itself, set off by a line that draws the eye
/// until it is answered, and then says how it was answered.
struct RequestView {
    line: View,
    asked: Text,
    input: Text,
    asking: Asking,
    state: ItemState,
    answer: Option<Answer>,
    theme: Theme,
}

impl RequestView {
    /// A view of the request `text`, standing as `state`, added to `column`.
    fn new(app: &App, column: &View, text: &str, state: ItemState) -> Self {
        let (asked, input) = (Text::new(app, ""), Text::new(app, "").padding_edge(Edge::Left, 2).visible(false));
        let line = quote(app, app.theme().warning, &View::new(app).column().child(&asked).child(&input));
        column.add(&line);
        let (asking, theme) = (Asking::new(text), app.theme());
        let view = Self { line, asked, input, asking, state, answer: None, theme };
        view.draw();
        view
    }

    fn draw(&self) {
        if self.state == ItemState::Open {
            self.line.border_color(self.theme.warning);
            return self.asking.draw(&self.theme, &self.asked, &self.input);
        }
        let answered = match self.answer {
            Some(Answer::Allow) => "Allowed",
            Some(Answer::Deny) => "Denied",
            None => "Not answered",
        };
        self.line.border_color(self.theme.muted);
        self.asked.set_text(format!("{answered}: {}", self.asking.text).fg(self.theme.muted));
        self.input.set_text(self.asking.input.join("\n").fg(self.theme.muted));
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

/// `text` as a terminal would leave it to read: without escape sequences or control characters, each line only
/// what its last carriage return left, and tabs as spaces.
fn printable(text: &str) -> String {
    let mut printable = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(char) = chars.next() {
        match char {
            '\x1b' => match chars.next() {
                // A control sequence: parameters, then one final character.
                Some('[') => while chars.next().is_some_and(|char| !('\x40'..='\x7e').contains(&char)) {},
                // An operating system command, such as a window title: up to a bell or a string terminator.
                Some(']') => {
                    while let Some(char) = chars.next() {
                        if char == '\x07' || (char == '\x1b' && chars.next_if_eq(&'\\').is_some()) {
                            break;
                        }
                    }
                }
                _ => {}
            },
            '\r' if chars.peek() == Some(&'\n') => {}
            '\r' => printable.truncate(printable.rfind('\n').map_or(0, |end| end + 1)),
            '\t' => printable.push_str("    "),
            '\n' => printable.push('\n'),
            char if char.is_control() => {}
            char => printable.push(char),
        }
    }
    printable
}

impl ItemView {
    fn append(&mut self, text: &str) {
        match &mut self.body {
            Body::Request(request) => {
                request.asking.text.push_str(text);
                request.draw();
            }
            Body::Typed(typed) => {
                typed.set_text(typed.text() + text);
            }
            Body::Markdown(markdown) => {
                markdown.append(text);
            }
            Body::Tool(tool) => {
                tool.text.push_str(text);
                tool.draw();
            }
        }
    }

    /// Shows an inline attachment as its text, and stored content as what it is and how large, under its preview;
    /// a tool call shows a glance at each.
    fn attach(&mut self, app: &App, attachment: &Attachment) {
        match &mut self.body {
            Body::Tool(tool) => return tool.attach(attachment),
            Body::Request(request) => {
                request.asking.input.extend(glance(attachment));
                return request.draw();
            }
            Body::Typed(_) | Body::Markdown(_) => {}
        }
        let shown = match attachment {
            Attachment::Inline { text, .. } => printable(text),
            Attachment::Stored { media_type, size, preview, .. } => {
                let label = format!("{media_type} · {}", size_in_words(*size));
                preview.as_ref().map_or_else(|| label.clone(), |preview| format!("{}\n… {label}", printable(preview)))
            }
        };
        self.column.add(&Text::new(app, shown).fg(app.theme().muted));
    }

    /// Ends the item as `state` says, a request with the user's `answer` if it has one.
    fn end(&mut self, state: ItemState, answer: Option<Answer>) {
        match &mut self.body {
            Body::Request(request) => {
                (request.state, request.answer) = (state, answer);
                request.draw();
            }
            Body::Typed(_) => {}
            Body::Markdown(markdown) => {
                markdown.streaming(false);
            }
            Body::Tool(tool) => {
                tool.state = state;
                tool.draw();
            }
        }
    }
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

impl Screen {
    /// Replaces everything shown with `thread`.
    fn show(&mut self, app: &App, thread: Thread) {
        self.thread = thread.id;
        self.agent = thread.agent;
        self.folder = thread.folder;
        self.running_turn = thread.running_turn;
        self.conversation.clear();
        self.items.clear();
        self.waiting.clear();
        self.waiting_messages.clear();
        self.requests.clear();
        self.asking_through.clear();
        for message in thread.waiting {
            self.add_waiting(app, message);
        }
        for item in thread.items {
            match item.request {
                Some(request) => self.add_request(app, item.id, &item.text, request, item.state),
                None => self.add_item(app, item.id, item.kind, &item.text, item.state),
            }
            for attachment in &item.attachments {
                self.attach(app, item.id, attachment);
            }
            if item.state != ItemState::Open {
                self.end(app, item.id, item.state, item.request.and_then(|request| request.answer));
            }
        }
        self.refresh_status(app);
    }

    fn apply(&mut self, app: &App, event: &ThreadEvent) {
        match event {
            ThreadEvent::MessageWaiting { item, text } => {
                self.add_waiting(app, WaitingMessage { id: *item, text: text.clone() });
            }
            ThreadEvent::TurnStarted { message } => {
                self.running_turn = Some(*message);
                if let Some(position) = self.waiting_messages.iter().position(|(waiting, _)| waiting.id == *message) {
                    let (WaitingMessage { id, text }, view) = self.waiting_messages.remove(position);
                    view.detach();
                    self.waiting.visible(!self.waiting_messages.is_empty());
                    self.add_item(app, id, ItemKind::UserMessage, &text, ItemState::Complete);
                }
                self.refresh_status(app);
            }
            ThreadEvent::TurnCompleted => {
                self.running_turn = None;
                self.refresh_status(app);
            }
            ThreadEvent::ItemStarted { item, kind, text } => self.add_item(app, *item, *kind, text, ItemState::Open),
            ThreadEvent::Asked { item, text, call, deliberate } => {
                let request = Request { call: *call, deliberate: *deliberate, answer: None };
                self.add_request(app, *item, text, request, ItemState::Open);
            }
            ThreadEvent::TextAppended { item, text } => match self.asked_through(*item) {
                Some(call) => call.change_asking(|asking| asking.text.push_str(text)),
                None => {
                    if let Some(view) = self.items.get_mut(item) {
                        view.append(text);
                    }
                }
            },
            ThreadEvent::AttachmentAdded { item, attachment } => self.attach(app, *item, attachment),
            ThreadEvent::ItemCompleted { item } => self.end(app, *item, ItemState::Complete, None),
            ThreadEvent::ItemFailed { item } => self.end(app, *item, ItemState::Failed, None),
            ThreadEvent::Answered { item, answer } => self.end(app, *item, ItemState::Complete, Some(*answer)),
        }
    }

    fn attach(&mut self, app: &App, item: ItemId, attachment: &Attachment) {
        if let Some(call) = self.asked_through(item) {
            return call.change_asking(|asking| asking.input.extend(glance(attachment)));
        }
        if let Some(view) = self.items.get_mut(&item) {
            view.attach(app, attachment);
        }
    }

    fn end(&mut self, app: &App, item: ItemId, state: ItemState, answer: Option<Answer>) {
        if let Some(call) = self.asked_through(item) {
            call.asking = None;
            call.draw();
            self.asking_through.remove(&item);
        } else if let Some(view) = self.items.get_mut(&item) {
            view.end(state, answer);
        }
        if let Some(position) = self.requests.iter().position(|request| request.id == item) {
            self.requests.remove(position);
            self.refresh_status(app);
        }
    }

    fn add_item(&mut self, app: &App, id: ItemId, kind: ItemKind, text: &str, state: ItemState) {
        let theme = app.theme();
        let column = View::new(app).column();
        let body = match kind {
            ItemKind::UserMessage => {
                let typed = Text::new(app, text);
                column.add(&quote(app, theme.accent, &typed));
                Body::Typed(typed)
            }
            ItemKind::AssistantText | ItemKind::Thinking => {
                let markdown = Markdown::new(app).streaming(state == ItemState::Open).set_markdown(text);
                if kind == ItemKind::Thinking {
                    let muted = theme.muted;
                    markdown.colors(MarkdownColors {
                        text: muted,
                        heading: muted,
                        emphasis: muted,
                        ..MarkdownColors::from_theme(&theme)
                    });
                }
                column.add(&markdown);
                Body::Markdown(markdown)
            }
            ItemKind::ToolCall => Body::Tool(ToolView::new(app, &column, text, state)),
            ItemKind::PermissionRequest => {
                let request = Request { call: None, deliberate: false, answer: None };
                return self.add_request(app, id, text, request, state);
            }
            ItemKind::Interruption => {
                let interruption = Text::new(app, text).fg(theme.muted);
                column.add(&quote(app, theme.muted, &interruption));
                Body::Typed(interruption)
            }
            ItemKind::Failure => {
                let failure = Text::new(app, format!("Turn failed: {text}")).fg(theme.error);
                column.add(&quote(app, theme.error, &failure));
                Body::Typed(failure)
            }
        };
        self.conversation.add(&column);
        self.items.insert(id, ItemView { body, column });
    }

    /// Adds the permission request `id` to the conversation. An open request about a call the screen shows asks
    /// through that call, and one that has ended shows nothing; any other asks by itself.
    fn add_request(&mut self, app: &App, id: ItemId, text: &str, request: Request, state: ItemState) {
        let open = state == ItemState::Open;
        let shown = request.call.and_then(|call| match self.items.get_mut(&call) {
            Some(ItemView { body: Body::Tool(tool), .. }) => Some((call, tool)),
            _ => None,
        });
        match shown {
            Some((call, tool)) if open => {
                tool.asking = Some(Asking::new(text));
                tool.draw();
                self.asking_through.insert(id, call);
            }
            Some(_) => {}
            None => {
                let column = View::new(app).column();
                let body = Body::Request(RequestView::new(app, &column, text, state));
                self.conversation.add(&column);
                self.items.insert(id, ItemView { body, column });
            }
        }
        if open {
            self.requests.push(Pending { id, deliberate: request.deliberate });
            self.refresh_status(app);
        }
    }

    /// The call the open request `request` shows as, asking, if it shows as one.
    fn asked_through(&mut self, request: ItemId) -> Option<&mut ToolView> {
        match self.items.get_mut(self.asking_through.get(&request)?)? {
            ItemView { body: Body::Tool(tool), .. } => Some(tool),
            _ => None,
        }
    }

    /// Shows `message` under those that wait already, set off as not yet part of the conversation.
    fn add_waiting(&mut self, app: &App, message: WaitingMessage) {
        let muted = app.theme().muted;
        let column = View::new(app)
            .column()
            .child(&Text::new(app, message.text.as_str()).fg(muted))
            .child(&Text::new(app, "waiting").fg(muted).italic());
        let view = quote(app, muted, &column);
        self.waiting.add(&view);
        self.waiting.visible(true);
        self.waiting_messages.push((message, view));
    }

    /// The message whose running turn the user can interrupt, if there is one and the daemon can be reached.
    fn interruptible(&self) -> Option<ItemId> {
        self.running_turn.filter(|_| self.disconnected.is_none())
    }

    /// The oldest open permission request, which the user answers next, if there is one and the daemon can be
    /// reached.
    fn asking(&self) -> Option<Pending> {
        self.requests.first().copied().filter(|_| self.disconnected.is_none())
    }

    /// Shows where the thread stands in the bar, and the keys that work now under the message box. A request that
    /// waits for an answer takes the keyboard from the message box, which takes it back once none waits.
    fn refresh_status(&self, app: &App) {
        self.title.set_text(format!("Null Code · thread {} · {} · {}", self.thread.0, self.agent, self.folder));
        self.status.set_text(match (&self.disconnected, self.asking(), self.running_turn) {
            (Some(reason), _, _) => format!("disconnected: {reason}"),
            (None, Some(_), _) => "needs an answer".to_owned(),
            (None, None, Some(_)) => "working".to_owned(),
            (None, None, None) => "idle".to_owned(),
        });
        let interrupt = if self.interruptible().is_some() { "esc interrupt · " } else { "" };
        let keys = match self.asking() {
            Some(request) if self.ready == Some(request.id) => {
                format!(" enter allow · n deny · {interrupt}ctrl+c quit ")
            }
            Some(request) if request.deliberate => format!(" y then enter allow · n deny · {interrupt}ctrl+c quit "),
            Some(_) => format!(" y allow · n deny · {interrupt}ctrl+c quit "),
            None => format!(" enter send · shift+enter new line · {interrupt}ctrl+c quit "),
        };
        self.message_box.bottom_title(keys);
        match self.asking() {
            Some(_) => app.blur(),
            None if app.focused().is_none() => app.focus(&self.message),
            None => {}
        }
    }
}

/// `child` set off by a heavy line in `color` down its left side.
fn quote(app: &App, color: Color, child: &impl Widget) -> View {
    View::new(app).border(BorderStyle::Heavy).border_sides(Sides::LEFT).border_color(color).padding_x(1).child(child)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nullcode_protocol::{Answer, Attachment, ContentHash, Item};
    use opentui::input::{Event, KeyEvent, KeyEventKind};
    use opentui::testing::TestApp;

    const THREAD: ThreadId = ThreadId(1);

    /// A screen for a thread that already holds one exchange, and the messages it hands to the daemon.
    fn screen() -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
        screen_of_height(20)
    }

    fn screen_of_height(height: u16) -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
        let app = TestApp::new(80, height);
        let thread = Thread {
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
        };
        let sent = Rc::new(RefCell::new(Vec::new()));
        build(&app, thread, {
            let sent = sent.clone();
            move |message| sent.borrow_mut().push(message)
        });
        (app, sent)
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

    /// The keys under the message box, which is the last thing on the screen.
    fn keys(frame: &str) -> &str {
        frame.lines().rfind(|line| !line.trim().is_empty()).unwrap()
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
            event(ThreadEvent::Asked { item: ItemId(4), text: WRITE.to_owned(), call, deliberate }),
            attached(4, inline(INPUT)),
        ] {
            app.proxy().send(message).unwrap();
        }
        // Delivers them, which a key pressed first would not wait for.
        app.render();
        (app, sent)
    }

    /// A screen whose running turn asks permission to write notes, as the item 4, about the call it shows as the
    /// item 3.
    fn asked() -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
        asked_with(Some(ItemId(3)), false)
    }

    /// A request the agent says a stray keystroke must not allow takes two keys to allow, and the keys say which;
    /// any other key pressed between them starts it over, though a key let go, which some terminals report, does not.
    /// Denying it still takes one.
    #[test]
    fn a_request_to_be_allowed_deliberately_takes_y_then_enter_and_n_still_denies_at_once() {
        let allow = ClientMessage::Answer { thread: THREAD, item: ItemId(4), answer: Answer::Allow };
        let (app, sent) = asked_with(Some(ItemId(3)), true);
        let pending = app.render().text();
        app.press("enter");
        app.press("y");
        app.event(Event::Key(KeyEvent { kind: KeyEventKind::Release, ..KeyEvent::from_shortcut("y").unwrap() }));
        let after_y = app.render().text();
        let sent_after_y = sent.borrow().clone();
        app.press("x");
        app.press("enter");
        let sent_after_x = sent.borrow().clone();
        app.press("y");
        app.press("enter");

        assert!(keys(&pending).contains(" y then enter allow · n deny · esc interrupt"), "{pending}");
        assert!(sent_after_y.is_empty(), "y alone sent {sent_after_y:?}");
        assert!(keys(&after_y).contains(" enter allow · n deny · esc interrupt"), "{after_y}");
        assert!(sent_after_x.is_empty(), "enter after another key sent {sent_after_x:?}");
        assert_eq!(*sent.borrow(), [allow]);

        let (app, sent) = asked_with(Some(ItemId(3)), true);
        app.press("n");
        assert_eq!(*sent.borrow(), [ClientMessage::Answer { thread: THREAD, item: ItemId(4), answer: Answer::Deny }]);
    }

    /// A request reads at a glance as its call asking: one line for what would run, marked as a question, the
    /// input it would run with, and the keys that answer it, which then take the keyboard, so an answer never lands
    /// in the message box.
    #[test]
    fn a_pending_request_shows_as_its_call_asking_with_its_input_and_the_keys_that_answer_it() {
        let (app, sent) = asked();

        let frame = app.render().text();
        app.press("y");

        let order = [&format!("? {WRITE}") as &str, "  file_path: /home/someone/project/notes.txt", "  content: Two"];
        assert!(in_order(&frame, &order), "the request does not read as its call asking:\n{frame}");
        assert_eq!(frame.matches(WRITE).count(), 1, "the call and its request both show:\n{frame}");
        assert!(keys(&frame).contains("y allow · n deny · esc interrupt"), "the keys are not offered:\n{frame}");
        assert!(frame.lines().next().unwrap().contains("needs an answer"), "{frame}");
        assert_eq!(*sent.borrow(), [ClientMessage::Answer { thread: THREAD, item: ItemId(4), answer: Answer::Allow }]);
        let after = app.render().text();
        assert!(after.contains("Message the agent"), "the answer reached the message box:\n{after}");
    }

    /// Once a request about a call ends, however it ends, the call shows as any call does, and what became of it
    /// says what the answer was.
    #[test]
    fn a_request_about_a_call_draws_nothing_once_it_ends_and_the_message_box_takes_the_keyboard_again() {
        for (key, answered) in [("y", Some(Answer::Allow)), ("n", Some(Answer::Deny)), ("", None)] {
            let (app, sent) = asked();
            if !key.is_empty() {
                app.press(key);
            }
            let ended = match answered {
                Some(answer) => ThreadEvent::Answered { item: ItemId(4), answer },
                None => ThreadEvent::ItemFailed { item: ItemId(4) },
            };
            app.proxy().send(event(ended)).unwrap();
            app.render();
            app.type_text("Next");
            let frame = app.render().text();

            let sent_answer = sent.borrow().first().cloned();
            let answer = answered.map(|answer| ClientMessage::Answer { thread: THREAD, item: ItemId(4), answer });
            assert_eq!(sent_answer, answer);
            assert!(frame.contains(&format!("○ {WRITE}")), "the call does not show as a call:\n{frame}");
            assert_eq!(frame.matches(WRITE).count(), 1, "the request still shows:\n{frame}");
            assert!(!frame.contains("content: Two"), "the request's input still shows:\n{frame}");
            assert!(!keys(&frame).contains("y allow"), "still offered:\n{frame}");
            assert!(frame.contains("Next"), "the message box did not take the keyboard again:\n{frame}");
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
            let answered = app.render().text();

            let order = [&format!("○ {WRITE}") as &str, &format!("? {WRITE}"), "  content: Two"];
            assert!(in_order(&pending, &order), "the request does not ask by itself:\n{pending}");
            assert!(in_order(&answered, &[&format!("○ {WRITE}"), &format!("Denied: {WRITE}")]), "{answered}");
        }
    }

    /// A client that opens the thread later shows its requests as one that watched them come would.
    #[test]
    fn a_snapshot_shows_a_pending_request_as_its_call_asking_and_an_answered_one_not_at_all() {
        let (app, _) = screen();
        let mut thread = Thread::new(THREAD, "test", "/home/someone/project");
        let asked =
            |item, call| ThreadEvent::Asked { item: ItemId(item), text: "Write".to_owned(), call, deliberate: false };
        for event in [
            ThreadEvent::MessageWaiting { item: ItemId(0), text: "Take notes".to_owned() },
            ThreadEvent::TurnStarted { message: ItemId(0) },
            ThreadEvent::ItemStarted { item: ItemId(1), kind: ItemKind::ToolCall, text: "Write a.txt".to_owned() },
            asked(2, Some(ItemId(1))),
            ThreadEvent::AttachmentAdded { item: ItemId(2), attachment: inline("file_path: a.txt") },
            ThreadEvent::Answered { item: ItemId(2), answer: Answer::Allow },
            ThreadEvent::ItemCompleted { item: ItemId(1) },
            ThreadEvent::ItemStarted { item: ItemId(3), kind: ItemKind::ToolCall, text: "Write b.txt".to_owned() },
            asked(4, Some(ItemId(3))),
            ThreadEvent::AttachmentAdded { item: ItemId(4), attachment: inline("file_path: b.txt") },
        ] {
            thread.apply(&event);
        }

        app.proxy().send(DaemonMessage::Snapshot { thread }).unwrap();

        let frame = app.render().text();
        assert!(in_order(&frame, &["✓ Write a.txt", "? Write", "  file_path: b.txt"]), "{frame}");
        assert!(!frame.contains("file_path: a.txt"), "the answered request shows:\n{frame}");
        assert!(!frame.contains("Write b.txt"), "the pending request's call shows besides it:\n{frame}");
        assert!(keys(&frame).contains("y allow"), "the keys are not offered:\n{frame}");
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
