use super::*;

#[test]
fn a_reply_grows_on_screen_piece_by_piece_below_the_earlier_conversation() {
    let (app, _) = screen();
    let proxy = app.proxy();
    for message in [
        waiting(2, "Ping"),
        event(ThreadEvent::TurnStarted { message: ItemId(2), at: None }),
        event(ThreadEvent::ItemStarted {
            item: ItemId(3),
            kind: ItemKind::AssistantText,
            text: String::new(),
            at: None,
        }),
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
        app.proxy().send(event(ThreadEvent::TurnStarted { message: ItemId(id), at: None })).unwrap();
        app.proxy().send(event(ThreadEvent::TurnCompleted { at: None })).unwrap();
    }

    let frame = app.render().text();

    for text in typed {
        assert!(frame.contains(text), "{text:?} is not shown as typed:\n{frame}");
    }
}

#[test]
fn a_late_client_draws_what_a_watching_client_draws_after_every_event() {
    let item = ItemId;
    let text = str::to_owned;
    let asked = |id, text: &str, call| ThreadEvent::Asked {
        item: ItemId(id),
        text: text.to_owned(),
        call,
        input: None,
        takes: AcceptedAnswers::default(),
        at: None,
    };
    let input = |id, text: &str| ThreadEvent::AttachmentAdded { item: ItemId(id), attachment: inline(text) };
    let events = [
        ThreadEvent::MessageWaiting {
            agent: None,
            item: item(2),
            text: text("Take notes"),
            send_id: None,
            selection: None,
            attachments: Vec::new(),
            held: false,
            unattended: false,
            scheduled_task: None,
        },
        ThreadEvent::TurnStarted { message: item(2), at: None },
        ThreadEvent::MessageWaiting {
            agent: None,
            item: item(3),
            text: text("And then?"),
            send_id: None,
            selection: None,
            attachments: Vec::new(),
            held: false,
            unattended: false,
            scheduled_task: None,
        },
        ThreadEvent::ItemStarted { item: item(4), kind: ItemKind::Thinking, text: text("Planning"), at: None },
        ThreadEvent::TextAppended { item: item(4), text: text(" the notes.") },
        ThreadEvent::ItemCompleted { item: item(4), at: None },
        ThreadEvent::ItemStarted { item: item(5), kind: ItemKind::ToolCall, text: text("Write a.txt"), at: None },
        asked(6, "Write a.txt", Some(item(5))),
        input(6, "file_path: a.txt"),
        ThreadEvent::Answered { item: item(6), answer: Answer::Allow, at: None },
        input(5, "wrote a.txt"),
        ThreadEvent::AttachmentAdded { item: item(5), attachment: stored("image/png", 48_200, None) },
        ThreadEvent::ItemCompleted { item: item(5), at: None },
        ThreadEvent::ItemStarted { item: item(7), kind: ItemKind::ToolCall, text: text("Bash rm -rf build"), at: None },
        asked(8, "Run rm -rf build", Some(item(7))),
        input(8, "command: rm -rf build"),
        asked(9, "Fetch example.com", None),
        input(9, "url: https://example.com"),
        asked(10, "Search the web", Some(item(99))),
        input(10, "query: notes"),
        ThreadEvent::Answered { item: item(8), answer: Answer::Deny, at: None },
        ThreadEvent::ItemFailed { item: item(7), at: None },
        ThreadEvent::Answered { item: item(9), answer: Answer::Allow, at: None },
        ThreadEvent::ItemFailed { item: item(10), at: None },
        ThreadEvent::ItemStarted { item: item(11), kind: ItemKind::ToolCall, text: text("Read b.txt"), at: None },
        asked(12, "Read b.txt", Some(item(11))),
        ThreadEvent::ItemFailed { item: item(12), at: None },
        ThreadEvent::ItemFailed { item: item(11), at: None },
        ThreadEvent::ItemStarted { item: item(13), kind: ItemKind::AssistantText, text: text("Done"), at: None },
        ThreadEvent::TextAppended { item: item(13), text: text(" with **notes**.\n\n!") },
        ThreadEvent::TextAppended { item: item(13), text: text("[The page](pa") },
        ThreadEvent::TextAppended { item: item(13), text: text("ge.png)") },
        ThreadEvent::TextAppended { item: item(13), text: text("\n\n- ![Before](before.png)") },
        ThreadEvent::TextAppended { item: item(13), text: text("\n- ![After](after.png)") },
        input(13, "exit 0"),
        ThreadEvent::ItemCompleted { item: item(13), at: None },
        ThreadEvent::Questioned { item: item(21), questions: vec![features(), library()], at: None },
        ThreadEvent::Replied { item: item(21), reply: Reply::Chose(vec![0, 2]), at: None },
        ThreadEvent::Replied { item: item(21), reply: Reply::Wrote(text("No")), at: None },
        ThreadEvent::Questioned { item: item(22), questions: vec![library()], at: None },
        ThreadEvent::ItemStarted { item: item(14), kind: ItemKind::ToolCall, text: text("Bash sleep 60"), at: None },
        asked(15, "Run sleep 60", Some(item(14))),
        asked(16, "Write c.txt", None),
        input(16, "file_path: c.txt"),
        ThreadEvent::Questioned { item: item(23), questions: vec![features()], at: None },
        ThreadEvent::ItemFailed { item: item(22), at: None },
        ThreadEvent::ItemFailed { item: item(15), at: None },
        ThreadEvent::ItemFailed { item: item(16), at: None },
        ThreadEvent::ItemFailed { item: item(23), at: None },
        ThreadEvent::ItemFailed { item: item(14), at: None },
        ThreadEvent::ItemStarted {
            item: item(17),
            kind: ItemKind::Interruption,
            text: text("You interrupted."),
            at: None,
        },
        ThreadEvent::ItemCompleted { item: item(17), at: None },
        ThreadEvent::TurnCompleted { at: None },
        ThreadEvent::TurnStarted { message: item(3), at: None },
        ThreadEvent::ItemStarted {
            item: item(18),
            kind: ItemKind::Failure,
            text: text("It \x1b[31mbroke\x1b[0m"),
            at: None,
        },
        ThreadEvent::ItemCompleted { item: item(18), at: None },
        ThreadEvent::TurnCompleted { at: None },
        ThreadEvent::Woke { item: item(19), text: text("A background task finished."), at: None },
        ThreadEvent::ItemStarted { item: item(20), kind: ItemKind::AssistantText, text: text("It passed."), at: None },
        ThreadEvent::ItemCompleted { item: item(20), at: None },
        ThreadEvent::TurnCompleted { at: None },
    ];
    let mut thread = earlier();
    let (watching, _) = showing(80, 120, thread.clone());

    for event in events {
        thread.apply(&event);
        watching.proxy().send(event_of(THREAD, event.clone())).unwrap();
        let (late, _) = showing(80, 120, thread.clone());

        // Compare the two screens at the same point in the spinner's cycle.

        let (watched, opened) = (settled(&watching), settled(&late));
        assert!(watched == opened, "after {event:?}, watching:\n{watched}\nopened late:\n{opened}");
    }
}
