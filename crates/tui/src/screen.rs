//! The session screen: a session bar, the conversation, and a message box.

use crate::link::Disconnected;
use nullcode_protocol::{Attachment, ClientMessage, DaemonMessage, ItemId, ItemKind, Thread, ThreadEvent, ThreadId};
use opentui::prelude::*;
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
                DaemonMessage::Event { .. } => {}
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

/// What a person typed, shown exactly as typed, or agent text, shown as Markdown.
enum Body {
    Typed(Text),
    Markdown(Markdown),
}

impl ItemView {
    fn append(&self, text: &str) {
        match &self.body {
            Body::Typed(typed) => {
                typed.set_text(typed.text() + text);
            }
            Body::Markdown(markdown) => {
                markdown.append(text);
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

    fn complete(&self) {
        if let Body::Markdown(markdown) = &self.body {
            markdown.streaming(false);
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
        self.turn_running = thread.turn_running;
        self.conversation.clear();
        self.items.clear();
        for item in thread.items {
            self.add_item(app, item.id, item.kind, &item.text, item.complete);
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
            ThreadEvent::ItemStarted { item, kind, text } => self.add_item(app, *item, *kind, text, false),
            ThreadEvent::TextAppended { item, text } => {
                if let Some(view) = self.items.get(item) {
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
                    view.complete();
                }
            }
        }
    }

    fn add_item(&mut self, app: &App, id: ItemId, kind: ItemKind, text: &str, complete: bool) {
        let column = View::new(app).column();
        let body = match kind {
            ItemKind::UserMessage => {
                let typed = Text::new(app, text);
                let quote = View::new(app)
                    .border(BorderStyle::Heavy)
                    .border_sides(Sides::LEFT)
                    .border_color(app.theme().accent)
                    .padding_x(1)
                    .child(&typed);
                column.add(&quote);
                Body::Typed(typed)
            }
            ItemKind::AssistantText => {
                let markdown = Markdown::new(app).streaming(!complete).set_markdown(text);
                column.add(&markdown);
                Body::Markdown(markdown)
            }
        };
        self.conversation.add(&column);
        self.items.insert(id, ItemView { body, column });
    }

    fn refresh_bar(&self) {
        self.title.set_text(format!("Null Code · {}", self.agent));
        self.status.set_text(match (&self.disconnected, self.turn_running) {
            (Some(reason), _) => format!("disconnected: {reason}"),
            (None, true) => "working".to_owned(),
            (None, false) => "idle".to_owned(),
        });
    }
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
            items: vec![
                Item {
                    id: ItemId(0),
                    kind: ItemKind::UserMessage,
                    text: "Earlier question".to_owned(),
                    attachments: Vec::new(),
                    complete: true,
                },
                Item {
                    id: ItemId(1),
                    kind: ItemKind::AssistantText,
                    text: "Earlier answer".to_owned(),
                    attachments: Vec::new(),
                    complete: true,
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
        let mut thread = Thread::new(THREAD, "Test agent");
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
