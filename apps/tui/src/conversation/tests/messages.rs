use super::*;
use lithium_client::data::BackgroundCommand;

#[test]
fn a_message_goes_into_the_running_turn_or_waits_and_one_waiting_is_edited_removed_or_sent_now() {
    let (app, sent) = showing(100, 24, earlier());
    for message in [waiting(2, "Ping"), event(ThreadEvent::TurnStarted { message: ItemId(2), at: None })] {
        app.proxy().send(message).unwrap();
    }
    app.proxy().send(started(3, ItemKind::AssistantText, "Pong")).unwrap();
    app.type_text("Also this");
    app.press("enter");
    app.type_text("Then that");
    // Pressing M before releasing Control sends Enter in a stock terminal. It must not send the draft.
    app.feed(&[crate::testing::LEADER, b'\r']);
    assert_eq!(unnamed(&sent.borrow()), [message_into(THREAD, "Also this", ItemId(2))]);
    app.feed(&[crate::testing::LEADER, b'm', b'q']);
    for message in [waiting(4, "Queued one"), waiting(5, "Queued two")] {
        app.proxy().send(message).unwrap();
    }
    app.type_text("draft");
    crate::testing::shortcut(&app, "m e");
    crate::testing::shortcut(&app, "m e");
    app.type_text(", changed");
    let editing = settled(&app);
    app.press("enter");
    let saved = settled(&app);
    crate::testing::shortcut(&app, "m e");
    app.feed(&[crate::testing::LEADER]);
    assert!(!sent.borrow().iter().any(|message| matches!(message, ClientMessage::RemoveWaiting(_))));
    app.press("esc");
    app.press("ctrl+g");
    crate::testing::shortcut(&app, "m s");
    crate::testing::shortcut(&app, "m e");
    app.type_text(" again");
    app.proxy().send(event(ThreadEvent::Steered { message: ItemId(5), at: None })).unwrap();
    let gone = settled(&app);

    let edited = ClientMessage::EditWaiting(request::EditWaiting {
        thread: THREAD,
        item: ItemId(4),
        text: "Queued one, changed".to_owned(),
    });
    assert_eq!(
        unnamed(&sent.borrow()),
        [
            message_into(THREAD, "Also this", ItemId(2)),
            message(THREAD, "Then that"),
            edited,
            ClientMessage::RemoveWaiting(request::RemoveWaiting { thread: THREAD, item: ItemId(5) }),
            ClientMessage::SendNow(request::SendNow { thread: THREAD, item: ItemId(4), turn: ItemId(2) }),
        ]
    );
    assert!(in_order(&editing, &["Queued one", "editing", "Queued two", "queued"]), "{editing}");
    assert!(boxed(&editing).contains("Queued one, changed"), "{editing}");
    assert!(boxed(&saved).contains("draft") && !saved.contains("editing"), "{saved}");
    assert!(boxed(&gone).contains("draft") && !gone.contains("editing"), "the edit outlived its message:\n{gone}");
}

#[test]
fn sending_now_names_the_users_oldest_unread_message_though_the_agent_already_holds_it() {
    let (app, sent) = showing(100, 24, earlier());
    for message in [
        waiting(2, "Ping"),
        event(ThreadEvent::TurnStarted { message: ItemId(2), at: None }),
        started(3, ItemKind::AssistantText, "Pong"),
        waiting(4, "Read this"),
        event(ThreadEvent::Steering { message: ItemId(4) }),
        waiting(5, "Queued after it"),
    ] {
        app.proxy().send(message).unwrap();
    }
    settled(&app);
    crate::testing::shortcut(&app, "m s");

    assert_eq!(
        unnamed(&sent.borrow()),
        [ClientMessage::SendNow(request::SendNow { thread: THREAD, item: ItemId(4), turn: ItemId(2) })]
    );
}

#[test]
fn a_waiting_message_says_below_the_running_turn_what_it_waits_for_and_joins_the_conversation_as_its_turn_starts() {
    let (app, _) = screen_of_height(30);
    for message in [
        waiting(2, "Ping"),
        event(ThreadEvent::TurnStarted { message: ItemId(2), at: None }),
        started(3, ItemKind::AssistantText, "Pong"),
        waiting(4, "Second question"),
        event(ThreadEvent::TextAppended { item: ItemId(3), text: ", streamed.".to_owned() }),
    ] {
        app.proxy().send(message).unwrap();
    }

    let waits = app.render().text();
    app.proxy().send(event(ThreadEvent::Steering { message: ItemId(4) })).unwrap();
    let steering = app.render().text();
    for message in [
        event(ThreadEvent::ItemCompleted { item: ItemId(3), at: None }),
        event(ThreadEvent::TurnCompleted { at: None }),
        event(ThreadEvent::TurnStarted { message: ItemId(4), at: None }),
        started(5, ItemKind::AssistantText, "Second answer"),
    ] {
        app.proxy().send(message).unwrap();
    }
    let joined = app.render().text();

    assert!(in_order(&waits, &["Ping", "Pong, streamed.", "Second question", "queued"]), "{waits}");
    assert!(in_order(&steering, &["Pong, streamed.", "Second question", "waiting to be read"]), "{steering}");
    assert!(in_order(&joined, &["Pong, streamed.", "Second question", "Second answer"]), "{joined}");
    assert!(!joined.contains("waiting") && !joined.contains("queued"), "it still shows as waiting:\n{joined}");
}

#[test]
fn a_snapshot_shows_the_messages_that_wait() {
    let (app, _) = screen();
    let mut thread = Thread::new(THREAD, "test", "/home/someone/project");
    for event in [
        ThreadEvent::MessageWaiting {
            agent: None,
            item: ItemId(0),
            text: "Running".to_owned(),
            send_id: None,
            selection: None,
            attachments: Vec::new(),
            held: false,
            unattended: false,
            scheduled_task: None,
        },
        ThreadEvent::TurnStarted { message: ItemId(0), at: None },
        ThreadEvent::MessageWaiting {
            agent: None,
            item: ItemId(1),
            text: "Next".to_owned(),
            send_id: None,
            selection: None,
            attachments: Vec::new(),
            held: false,
            unattended: false,
            scheduled_task: None,
        },
    ] {
        thread.apply(&event);
    }

    app.proxy().send(ThreadSaid::Snapshot(Box::new(thread))).unwrap();

    let frame = app.render().text();
    assert!(in_order(&frame, &["Running", "Next", "queued"]), "{frame}");
    assert!(frame.lines().next().unwrap().contains("working"), "the turn does not show as running:\n{frame}");
}

#[test]
fn escape_leaves_a_running_turn_running() {
    let (app, sent) = screen();
    app.proxy().send(waiting(2, "Ping")).unwrap();
    app.render();
    app.press("escape");
    app.proxy().send(event(ThreadEvent::TurnStarted { message: ItemId(2), at: None })).unwrap();
    app.render();
    app.press("escape");

    assert!(sent.borrow().is_empty(), "escape sent {:?}", sent.borrow());
}

#[test]
fn a_turn_the_agent_starts_by_itself_shows_why_above_what_it_says_and_the_stop_key_interrupts_it() {
    let (app, sent) = screen();
    let why = "Background command \"Wait\" completed (exit code 0)";
    for message in [
        event(ThreadEvent::Woke { item: ItemId(2), text: why.to_owned(), at: None }),
        started(3, ItemKind::AssistantText, "The command printed marker-done."),
    ] {
        app.proxy().send(message).unwrap();
    }

    let frame = settled(&app);
    crate::testing::shortcut(&app, "t x");

    assert!(in_order(&frame, &["Earlier answer", why, "The command printed marker-done."]), "{frame}");
    assert!(frame.lines().next().unwrap().contains("working"), "the turn does not show as running:\n{frame}");
    assert_eq!(
        unnamed(&sent.borrow()),
        [ClientMessage::Interrupt(request::Interrupt { thread: THREAD, turn: ItemId(2) })]
    );
}

#[test]
fn a_thread_waiting_between_turns_says_what_for_above_the_message_box_until_the_wait_ends() {
    let (app, _) = screen();
    let build = BackgroundCommand { id: Some("b1".to_owned()), text: "Build the archive".to_owned(), awaited: true };
    app.proxy().send(event(ThreadEvent::Commands { commands: vec![build] })).unwrap();
    let waiting = settled(&app);
    app.proxy().send(event(ThreadEvent::Commands { commands: Vec::new() })).unwrap();
    let ended = settled(&app);

    // The page's bar names the command too, above the conversation.
    let under_the_conversation = |frame: &str| {
        let rows = frame.lines().skip_while(|row| !row.contains("Earlier answer"));
        rows.take_while(|row| !row.contains("Message the agent")).any(|row| row.contains("Build the archive"))
    };
    assert!(under_the_conversation(&waiting), "{waiting}");
    assert!(!under_the_conversation(&ended), "{ended}");
}
