//! The session screen: a session bar, the conversation, and a message box.

use crate::link::Disconnected;
use nullcode_protocol::{Attachment, ClientMessage, DaemonMessage, ItemId, ItemKind, Thread, ThreadEvent, ThreadId};
use opentui::prelude::*;
use opentui::widget::MarkdownColors;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// Fills `app` with the screen for `thread`. The screen then follows the [`DaemonMessage`]s and the
/// [`Disconnected`] the app receives, and hands each message the user submits to `send`.
pub fn build(app: &App, thread: Thread, mut send: impl FnMut(ClientMessage) + 'static) {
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
    let conversation = ScrollBox::new(app).grow(1.0).sticky(true).padding_x(1).content_gap(1);
    let message = Textarea::new(app)
        .placeholder("Message the agent")
        .max_height(8)
        .bind("enter", EditorAction::Submit)
        .bind("shift+enter", EditorAction::Newline)
        .bind("alt+enter", EditorAction::Newline);
    let message_box = View::new(app)
        .border(BorderStyle::Rounded)
        .border_color(theme.border)
        .bottom_title(" enter send · shift+enter new line · ctrl+c quit ")
        .bottom_title_alignment(Alignment::Right)
        .padding_x(1)
        .child(&message);
    app.root().add(&bar).add(&conversation).add(&message_box);

    let screen = Rc::new(RefCell::new(Screen {
        thread: thread.id,
        agent: String::new(),
        folder: String::new(),
        turn_running: false,
        disconnected: None,
        title,
        status,
        conversation,
        items: HashMap::new(),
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
        move |_cx, Disconnected(reason): &Disconnected| {
            let mut screen = screen.borrow_mut();
            screen.disconnected = Some(reason.clone());
            screen.refresh_bar();
        }
    });
    message.on_submit({
        let message = message.clone();
        move |_cx, text| {
            let screen = screen.borrow();
            // A message that cannot reach the daemon stays in the box rather than vanish.
            if text.trim().is_empty() || screen.disconnected.is_some() {
                return;
            }
            send(ClientMessage::Send { thread: screen.thread, text: text.to_owned() });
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
    turn_running: bool,
    /// Why the daemon is gone, once it is.
    disconnected: Option<String>,
    title: Text,
    status: Text,
    conversation: ScrollBox,
    /// Every item in the conversation, each shown by its own widget.
    items: HashMap<ItemId, ItemView>,
}

/// The widgets that show one item: its body, and under it each of its attachments, in the item's own column.
struct ItemView {
    body: Body,
    column: View,
}

/// What a person typed, shown exactly as typed, agent text and thinking, shown as Markdown, and a tool call or a
/// failure, shown as plain lines marked by how they stand.
enum Body {
    Typed(Text),
    Markdown(Markdown),
    Tool(ToolView),
}

/// A tool call: a mark for how it stands, what ran, and below that why it failed, if it did.
struct ToolView {
    widget: Text,
    text: String,
    theme: Theme,
}

enum Ending {
    Completed,
    Failed,
}

impl ToolView {
    fn new(app: &App, text: &str, ending: Option<Ending>) -> Self {
        let view = Self { widget: Text::new(app, ""), text: text.to_owned(), theme: app.theme() };
        view.draw(ending);
        view
    }

    fn draw(&self, ending: Option<Ending>) {
        let (mark, color) = match ending {
            None => ("○", self.theme.muted),
            Some(Ending::Completed) => ("✓", self.theme.success),
            Some(Ending::Failed) => ("✗", self.theme.error),
        };
        let (call, reason) = self.text.split_once('\n').unwrap_or((&self.text, ""));
        let mut spans = vec![mark.fg(color), format!(" {call}").into()];
        if !reason.is_empty() {
            spans.push(format!("\n  {}", reason.replace('\n', "\n  ")).fg(self.theme.error));
        }
        self.widget.set_text(spans);
    }
}

impl ItemView {
    fn append(&mut self, text: &str) {
        match &mut self.body {
            Body::Typed(typed) => {
                typed.set_text(typed.text() + text);
            }
            Body::Markdown(markdown) => {
                markdown.append(text);
            }
            Body::Tool(tool) => {
                tool.text.push_str(text);
                tool.draw(None);
            }
        }
    }

    /// Shows an inline attachment as its text, and stored content as what it is and how large, under its preview.
    fn attach(&self, app: &App, attachment: &Attachment) {
        let shown = match attachment {
            Attachment::Inline { text, .. } => text.clone(),
            Attachment::Stored { media_type, size, preview, .. } => {
                let label = format!("{media_type} · {}", size_in_words(*size));
                preview.as_ref().map_or_else(|| label.clone(), |preview| format!("{preview}\n… {label}"))
            }
        };
        self.column.add(&Text::new(app, shown).fg(app.theme().muted));
    }

    fn end(&self, ending: Ending) {
        match &self.body {
            Body::Typed(_) => {}
            Body::Markdown(markdown) => {
                markdown.streaming(false);
            }
            Body::Tool(tool) => tool.draw(Some(ending)),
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
        self.turn_running = thread.turn_running;
        self.conversation.clear();
        self.items.clear();
        for item in thread.items {
            let ending = match (item.complete, item.failed) {
                (false, _) => None,
                (true, false) => Some(Ending::Completed),
                (true, true) => Some(Ending::Failed),
            };
            self.add_item(app, item.id, item.kind, &item.text, ending);
            for attachment in &item.attachments {
                self.items[&item.id].attach(app, attachment);
            }
        }
        self.refresh_bar();
    }

    fn apply(&mut self, app: &App, event: &ThreadEvent) {
        match event {
            ThreadEvent::TurnStarted | ThreadEvent::TurnCompleted => {
                self.turn_running = matches!(event, ThreadEvent::TurnStarted);
                self.refresh_bar();
            }
            ThreadEvent::ItemStarted { item, kind, text } => self.add_item(app, *item, *kind, text, None),
            ThreadEvent::TextAppended { item, text } => {
                if let Some(view) = self.items.get_mut(item) {
                    view.append(text);
                }
            }
            ThreadEvent::AttachmentAdded { item, attachment } => {
                if let Some(view) = self.items.get(item) {
                    view.attach(app, attachment);
                }
            }
            ThreadEvent::ItemCompleted { item } => {
                if let Some(view) = self.items.get(item) {
                    view.end(Ending::Completed);
                }
            }
            ThreadEvent::ItemFailed { item } => {
                if let Some(view) = self.items.get(item) {
                    view.end(Ending::Failed);
                }
            }
        }
    }

    fn add_item(&mut self, app: &App, id: ItemId, kind: ItemKind, text: &str, ending: Option<Ending>) {
        let theme = app.theme();
        let column = View::new(app).column();
        let body = match kind {
            ItemKind::UserMessage => {
                let typed = Text::new(app, text);
                column.add(&quote(app, theme.accent, &typed));
                Body::Typed(typed)
            }
            ItemKind::AssistantText | ItemKind::Thinking => {
                let markdown = Markdown::new(app).streaming(ending.is_none()).set_markdown(text);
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
            ItemKind::ToolCall => {
                let tool = ToolView::new(app, text, ending);
                column.add(&tool.widget);
                Body::Tool(tool)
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

    fn refresh_bar(&self) {
        self.title.set_text(format!("Null Code · {} · {}", self.agent, self.folder));
        self.status.set_text(match (&self.disconnected, self.turn_running) {
            (Some(reason), _) => format!("disconnected: {reason}"),
            (None, true) => "working".to_owned(),
            (None, false) => "idle".to_owned(),
        });
    }
}

/// `child` set off by a heavy line in `color` down its left side.
fn quote(app: &App, color: Color, child: &Text) -> View {
    View::new(app).border(BorderStyle::Heavy).border_sides(Sides::LEFT).border_color(color).padding_x(1).child(child)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nullcode_protocol::{Attachment, ContentHash, Item};
    use opentui::testing::TestApp;

    const THREAD: ThreadId = ThreadId(1);

    /// A screen for a thread that already holds one exchange, and the messages it hands to the daemon.
    fn screen() -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
        let app = TestApp::new(80, 20);
        let thread = Thread {
            id: THREAD,
            agent: "Test agent".to_owned(),
            folder: "/home/someone/project".to_owned(),
            items: vec![
                Item {
                    id: ItemId(0),
                    kind: ItemKind::UserMessage,
                    text: "Earlier question".to_owned(),
                    attachments: Vec::new(),
                    complete: true,
                    failed: false,
                },
                Item {
                    id: ItemId(1),
                    kind: ItemKind::AssistantText,
                    text: "Earlier answer".to_owned(),
                    attachments: Vec::new(),
                    complete: true,
                    failed: false,
                },
            ],
            turn_running: false,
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
            event(ThreadEvent::TurnStarted),
            event(ThreadEvent::ItemStarted { item: ItemId(2), kind: ItemKind::UserMessage, text: "Ping".to_owned() }),
            event(ThreadEvent::ItemCompleted { item: ItemId(2) }),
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
            let item = ItemId(id);
            app.proxy()
                .send(event(ThreadEvent::ItemStarted { item, kind: ItemKind::UserMessage, text: text.to_owned() }))
                .unwrap();
            app.proxy().send(event(ThreadEvent::ItemCompleted { item })).unwrap();
        }

        let frame = app.render().text();

        for text in typed {
            assert!(frame.contains(text), "{text:?} is not shown as typed:\n{frame}");
        }
    }

    fn started(id: u64, kind: ItemKind, text: &str) -> DaemonMessage {
        event(ThreadEvent::ItemStarted { item: ItemId(id), kind, text: text.to_owned() })
    }

    #[test]
    fn the_bar_names_the_agent_and_the_folder_it_works_in() {
        let (app, _) = screen();

        let frame = app.render().text();

        let bar = frame.lines().next().unwrap();
        assert!(bar.contains("Test agent") && bar.contains("/home/someone/project"), "{bar}");
    }

    #[test]
    fn a_tool_call_shows_what_ran_and_then_how_it_ended() {
        let (app, _) = screen();
        let proxy = app.proxy();
        for message in [
            event(ThreadEvent::TurnStarted),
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
            event(ThreadEvent::TextAppended { item: ItemId(4), text: "\nThis command requires approval".to_owned() }),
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
            event(ThreadEvent::TurnStarted),
            started(2, ItemKind::UserMessage, "Ping"),
            event(ThreadEvent::ItemCompleted { item: ItemId(2) }),
            started(3, ItemKind::AssistantText, "Po"),
            event(ThreadEvent::ItemFailed { item: ItemId(3) }),
            started(4, ItemKind::Failure, "The Claude adapter stopped before the turn finished."),
            event(ThreadEvent::ItemCompleted { item: ItemId(4) }),
            event(ThreadEvent::TurnCompleted),
        ] {
            proxy.send(message).unwrap();
        }

        let frame = app.render().text();
        app.type_text("Ping again");
        app.press("enter");

        assert!(frame.contains("Turn failed: The Claude adapter stopped before the turn finished."), "{frame}");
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
        let attached = |item, attachment| event(ThreadEvent::AttachmentAdded { item: ItemId(item), attachment });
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
        let mut thread = Thread::new(THREAD, "Test agent", "/home/someone/project");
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
