use super::*;

#[test]
fn an_approval_leaves_typing_alone_and_needs_an_explicit_choice() {
    let (app, sent) = waiting_approval(Some(ItemId(3)));
    app.type_text("yes, and n");
    for key in ["ctrl+y", "ctrl+n", "enter", "tab", "enter"] {
        app.press(key);
    }
    app.paste("a\r");
    assert_eq!(unnamed(&sent.borrow()), [send("yes, and n")]);
    app.press("right");
    let enter = KeyEvent::from_shortcut("enter").unwrap();
    app.key(KeyEvent { kind: KeyEventKind::Repeat, ..enter });
    assert_eq!(unnamed(&sent.borrow()), [send("yes, and n")]);
    app.press("enter");
    app.press("ctrl+n");
    assert_eq!(unnamed(&sent.borrow()), [send("yes, and n"), answer(4, Answer::Allow)]);
}

#[test]
fn with_requests_open_the_oldest_asks_the_others_wait_their_turn_and_the_keys_answer_the_one_asking() {
    let (app, sent) = asked_with(Some(ItemId(3)));
    for message in [started(5, ItemKind::ToolCall, "Bash ls"), asks(6, "Run ls", Some(ItemId(5)))] {
        app.proxy().send(message).unwrap();
    }
    settled(&app);
    app.proxy().send(event(ThreadEvent::ItemFailed { item: ItemId(4), at: None })).unwrap();
    settled(&app);
    app.press("ctrl+y");
    let sent_at_once = sent.borrow().clone();
    app.press("tab");
    settled(&app);
    app.press("ctrl+y");

    assert!(sent_at_once.is_empty(), "a key answered the request the moment it came to ask: {sent_at_once:?}");
    assert_eq!(unnamed(&sent.borrow()), [answer(6, Answer::Allow)]);
}

#[test]
fn requests_that_arrive_behind_the_one_asking_leave_its_panel_and_its_keys_as_they_were() {
    let (app, sent) = asked();
    settled(&app);
    for step in 0..7 {
        let (call, request) = (5 + 2 * step, 6 + 2 * step);
        for message in [
            started(call, ItemKind::ToolCall, &format!("Bash step {step}")),
            asks(request, &format!("Run step {step}"), Some(ItemId(call))),
            attached(request, inline(&format!("command: step {step}"))),
        ] {
            app.proxy().send(message).unwrap();
        }
    }
    settled(&app);
    app.press("ctrl+y");

    assert_eq!(unnamed(&sent.borrow()), [answer(4, Answer::Allow)]);
}

#[test]
fn the_request_that_asks_stays_pinned_while_the_conversation_is_scrolled_away() {
    let mut thread = earlier();
    for id in 2..30 {
        thread.apply(&ThreadEvent::MessageWaiting {
            agent: None,
            item: ItemId(id),
            text: format!("Message {id:02}"),
            send_id: None,
            selection: None,
            attachments: Vec::new(),
            held: false,
            unattended: false,
        });
        thread.apply(&ThreadEvent::TurnStarted { message: ItemId(id), at: None });
        thread.apply(&ThreadEvent::TurnCompleted { at: None });
    }
    let (app, sent) = showing(80, 16, thread);
    for message in [
        waiting(30, "Take notes"),
        event(ThreadEvent::TurnStarted { message: ItemId(30), at: None }),
        started(31, ItemKind::ToolCall, WRITE),
        asks(32, WRITE, Some(ItemId(31))),
        attached(32, inline(INPUT)),
    ] {
        app.proxy().send(message).unwrap();
    }
    settled(&app);
    app.press("tab");
    settled(&app);
    for _ in 0..200 {
        app.scroll(10, 5, false);
    }
    let away = settled(&app);
    app.press("ctrl+y");

    assert!(away.contains("Earlier question") && !away.contains("Message 29"), "not scrolled away:\n{away}");
    assert_eq!(besides_visits(&sent.borrow()), [answer(32, Answer::Allow)]);
}

#[test]
fn once_the_daemon_is_gone_the_request_offers_no_answer_and_no_key_answers_or_interrupts() {
    let (app, sent) = asked();
    app.proxy().send(dropped()).unwrap();

    settled(&app);
    for key in ["ctrl+y", "ctrl+n", "escape"] {
        app.press(key);
    }

    assert!(sent.borrow().is_empty(), "sent {:?} with the daemon gone", sent.borrow());
}

#[test]
fn a_request_about_a_call_draws_nothing_once_it_ends() {
    for (key, answered) in [("ctrl+y", Some(Answer::Allow)), ("ctrl+n", Some(Answer::Deny)), ("", None)] {
        let (app, sent) = asked();
        if !key.is_empty() {
            app.press(key);
        }
        let ended = match &answered {
            Some(answer) => ThreadEvent::Answered { item: ItemId(4), answer: answer.clone(), at: None },
            None => ThreadEvent::ItemFailed { item: ItemId(4), at: None },
        };
        app.proxy().send(event(ended)).unwrap();
        let frame = settled(&app);

        let sent_answer = sent.borrow().first().cloned();
        assert_eq!(sent_answer, answered.map(|answered| answer(4, answered)));
        assert!(frame.contains(&format!("○ {WRITE}")), "the call does not show as a call:\n{frame}");
        assert_eq!(frame.matches(WRITE).count(), 1, "the request still shows:\n{frame}");
        assert!(!frame.contains("content: Two"), "the request's input still shows:\n{frame}");
    }
}

#[test]
fn a_request_about_no_call_shown_asks_by_itself_and_says_how_it_was_answered() {
    for call in [None, Some(ItemId(99))] {
        let (app, _) = asked_with(call);

        let pending = app.render().text();
        app.proxy().send(event(ThreadEvent::Answered { item: ItemId(4), answer: Answer::Deny, at: None })).unwrap();
        let answered = settled(&app);

        let order = [&format!("○ {WRITE}") as &str, &format!("? {WRITE}"), "  content: Two"];
        assert!(in_order(&pending, &order), "the request does not ask by itself:\n{pending}");
        let order = [&format!("○ {WRITE}") as &str, &format!("Denied: {WRITE}"), "  content: Two"];
        assert!(in_order(&answered, &order), "{answered}");
    }
}

#[test]
fn a_secret_paste_stays_off_screen_and_out_of_the_message_draft() {
    use lithium_protocol::{PrivatePrompt, PrivateRequest, SecretValue, SendId};

    let (app, sent) = screen();
    app.type_text("Keep this draft");
    let id = SendId::new().unwrap();
    let prompt =
        PrivatePrompt { title: "Project key".to_owned(), description: "Store in .env".to_owned(), secret: true };
    for message in [
        waiting(2, "Set up the project"),
        event(ThreadEvent::TurnStarted { message: ItemId(2), at: None }),
        event(ThreadEvent::PrivateRequest { request: Some(Box::new(PrivateRequest { id, prompt })) }),
    ] {
        app.proxy().send(message).unwrap();
    }
    settled(&app);
    app.press("tab");
    settled(&app);
    let marker = "test-paste";
    app.paste(marker);
    assert!(!settled(&app).contains(marker));
    app.press("enter");
    app.press("enter");
    let private = ClientMessage::PrivateReply(request::PrivateReply {
        thread: THREAD,
        request: id,
        value: Some(SecretValue(marker.to_owned())),
    });
    assert_eq!(unnamed(&sent.borrow()), [private, send("Keep this draft")]);
}
