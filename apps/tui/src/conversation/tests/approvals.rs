use super::*;

#[test]
fn an_approval_leaves_typing_alone_and_needs_an_explicit_choice() {
    let (app, sent) = waiting_approval(Some(ItemId(3)));
    app.type_text("yes, and n");
    for key in ["enter", "tab", "enter"] {
        app.press(key);
    }
    app.paste("a\r");
    app.press("enter");
    assert_eq!(unnamed(&sent.borrow()), [send("yes, and n")]);
    app.press("right");
    let enter = KeyEvent::from_shortcut("enter").unwrap();
    app.key(KeyEvent { kind: KeyEventKind::Repeat, ..enter });
    assert_eq!(unnamed(&sent.borrow()), [send("yes, and n")]);
    app.press("enter");
    assert_eq!(unnamed(&sent.borrow()), [send("yes, and n"), answer(4, Answer::Allow)]);
}

#[test]
fn a_selected_permission_cannot_carry_over_to_the_next_request() {
    let (app, sent) = asked();
    app.press("right");
    for message in [started(5, ItemKind::ToolCall, "Bash ls"), asks(6, "Run ls", Some(ItemId(5)))] {
        app.proxy().send(message).unwrap();
    }
    settled(&app);
    app.proxy().send(event(ThreadEvent::ItemFailed { item: ItemId(4), at: None })).unwrap();
    settled(&app);
    for key in ["enter", "tab", "enter"] {
        app.press(key);
    }
    assert!(unnamed(&sent.borrow()).is_empty());
    app.press("left");
    app.press("enter");
    assert_eq!(unnamed(&sent.borrow()), [answer(6, Answer::Deny)]);
}

#[test]
fn an_incoming_request_cannot_take_the_current_answer() {
    let (app, sent) = asked();
    app.press("right");
    app.proxy().send(asks(5, "Run another command", None)).unwrap();
    settled(&app);
    app.press("enter");

    assert_eq!(unnamed(&sent.borrow()), [answer(4, Answer::Allow)]);
}

#[test]
fn once_the_daemon_is_gone_the_request_offers_no_answer_and_no_key_answers_or_interrupts() {
    let (app, sent) = asked();
    app.proxy().send(dropped()).unwrap();

    settled(&app);
    for key in ["right", "enter", "escape"] {
        app.press(key);
    }

    assert!(sent.borrow().is_empty(), "sent {:?} with the daemon gone", sent.borrow());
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

#[test]
fn a_session_grant_requires_confirmation_even_on_a_single_page() {
    let (app, sent) = screen();
    for message in [
        waiting(2, "Run the tests"),
        event(ThreadEvent::TurnStarted { message: ItemId(2), at: None }),
        event(ThreadEvent::Asked {
            item: ItemId(3),
            text: "Run cargo test".to_owned(),
            call: None,
            input: None,
            takes: AcceptedAnswers { session: true, words: true },
            at: None,
        }),
    ] {
        app.proxy().send(message).unwrap();
    }
    settled(&app);
    app.press("tab");
    for key in ["ctrl+y", "ctrl+n", "ctrl+s", "enter"] {
        app.press(key);
    }
    assert!(unnamed(&sent.borrow()).is_empty());
    let frame = settled(&app);
    let (x, y) = frame
        .lines()
        .enumerate()
        .find_map(|(y, line)| {
            let (before, _) = line.split_once("Allow for session")?;
            Some((before.chars().count() as u16, y as u16))
        })
        .unwrap();
    app.click(x, y);
    assert!(unnamed(&sent.borrow()).is_empty());
    settled(&app);
    app.click(x, y);
    assert_eq!(unnamed(&sent.borrow()), [answer(3, Answer::AllowForSession)]);
}
