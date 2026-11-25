//! The session screen: a session bar, the conversation, and a message box.

use crate::link::Disconnected;
use nullcode_protocol::{ClientMessage, DaemonMessage, ItemId, ItemKind, Thread, ThreadEvent, ThreadId};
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

/// The widget that shows one item: what a person typed exactly as typed, and agent text as Markdown.
enum ItemView {
    Typed(Text),
    Markdown(Markdown),
}

impl ItemView {
    fn append(&self, text: &str) {
        match self {
            Self::Typed(typed) => {
                typed.set_text(typed.text() + text);
            }
            Self::Markdown(markdown) => {
                markdown.append(text);
            }
        }
    }

    fn complete(&self) {
        if let Self::Markdown(markdown) = self {
            markdown.streaming(false);
        }
    }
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
            ThreadEvent::ItemCompleted { item } => {
                if let Some(view) = self.items.get(item) {
                    view.complete();
                }
            }
        }
    }

    fn add_item(&mut self, app: &App, id: ItemId, kind: ItemKind, text: &str, complete: bool) {
        let view = match kind {
            ItemKind::UserMessage => {
                let typed = Text::new(app, text);
                let quote = View::new(app)
                    .border(BorderStyle::Heavy)
                    .border_sides(Sides::LEFT)
                    .border_color(app.theme().accent)
                    .padding_x(1)
                    .child(&typed);
                self.conversation.add(&quote);
                ItemView::Typed(typed)
            }
            ItemKind::AssistantText => {
                let markdown = Markdown::new(app).streaming(!complete).set_markdown(text);
                self.conversation.add(&markdown);
                ItemView::Markdown(markdown)
            }
        };
        self.items.insert(id, view);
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
    use nullcode_protocol::Item;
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
                    complete: true,
                },
                Item {
                    id: ItemId(1),
                    kind: ItemKind::AssistantText,
                    text: "Earlier answer".to_owned(),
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
}
