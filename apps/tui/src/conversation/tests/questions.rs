use super::*;

fn replied(item: u64, reply: Reply) -> ThreadSaid {
    event(ThreadEvent::Replied { item: ItemId(item), reply, at: None })
}

/// The question's panel where it stands in the message box's place: the last rows down the page's left edge.
fn answering(frame: &str) -> Vec<String> {
    let rows: Vec<&str> = frame.lines().collect();
    let last = rows.iter().rposition(|row| row.starts_with(" ┃")).unwrap_or_default();
    let first = rows[..=last].iter().rposition(|row| !row.starts_with(" ┃")).map_or(0, |row| row + 1);
    rows[first..=last].iter().map(|row| row[" ┃".len()..].trim().to_owned()).filter(|row| !row.is_empty()).collect()
}

#[test]
fn a_question_leaves_the_draft_alone_and_digits_just_move_the_mark() {
    let (app, sent) = waiting_question(80, 24, vec![library()]);
    app.type_text("jk12");
    for key in ["escape", "tab", "enter", "2"] {
        app.press(key);
    }
    assert!(sent.borrow().is_empty());
    app.press("enter");
    let enter = KeyEvent::from_shortcut("enter").unwrap();
    app.key(KeyEvent { kind: KeyEventKind::Repeat, ..enter });
    assert!(boxed(&settled(&app)).starts_with("jk12"));
    assert_eq!(unnamed(&sent.borrow()), [reply(3, 0, vec![Reply::Chose(vec![1])])]);
}

#[test]
fn the_users_own_answer_is_written_on_its_row_and_the_box_keeps_its_draft_for_after() {
    let (app, sent) = showing(80, 30, earlier());
    app.type_text("Half a thought");
    for message in [
        waiting(2, "Pick a date library"),
        event(ThreadEvent::TurnStarted { message: ItemId(2), at: None }),
        event(ThreadEvent::Questioned { item: ItemId(3), questions: vec![library()], at: None }),
    ] {
        app.proxy().send(message).unwrap();
    }
    settled(&app);
    app.press("tab");
    settled(&app);
    for key in ["up", "enter"] {
        app.press(key);
    }
    app.type_text("Neither, try Temporal");
    let writing = settled(&app);
    app.press("enter");
    app.proxy().send(replied(3, Reply::Wrote("Neither, try Temporal".to_owned()))).unwrap();
    settled(&app);
    app.type_text("!");
    let after = settled(&app);

    assert!(!writing.contains("Half a thought"), "the box shows beside the question:\n{writing}");
    assert_eq!(unnamed(&sent.borrow()), [reply(3, 0, vec![Reply::Wrote("Neither, try Temporal".to_owned())])]);
    assert!(boxed(&after).contains("Half a thought!"), "the box's draft did not come back to it:\n{after}");
}

#[test]
fn the_boxs_own_keys_send_nothing_while_a_question_hides_it_and_send_once_it_shows_again() {
    let (app, sent) = showing(80, 30, earlier());
    app.type_text("Draft");
    for message in [
        waiting(2, "Pick a date library"),
        event(ThreadEvent::TurnStarted { message: ItemId(2), at: None }),
        event(ThreadEvent::Questioned { item: ItemId(3), questions: vec![library()], at: None }),
    ] {
        app.proxy().send(message).unwrap();
    }
    settled(&app);
    app.press("tab");
    settled(&app);
    crate::testing::shortcut(&app, "m q");
    let hidden = unnamed(&sent.borrow());
    app.press("1");
    app.press("enter");
    app.proxy().send(replied(3, Reply::Chose(vec![0]))).unwrap();
    settled(&app);
    crate::testing::shortcut(&app, "m q");

    assert!(hidden.is_empty(), "the hidden draft was sent: {hidden:?}");
    assert_eq!(unnamed(&sent.borrow()), [reply(3, 0, vec![Reply::Chose(vec![0])]), message(THREAD, "Draft")]);
}

#[test]
fn a_question_that_takes_several_replies_with_the_choices_ticked_from_the_review() {
    let (app, sent) = questioned(80, 30, vec![features()]);
    for key in ["right", "enter"] {
        app.press(key);
    }
    let nothing_ticked = sent.borrow().clone();
    // Export, then Sync, then Export let go, then Dark mode.
    for key in ["2", "enter", "3", "enter", "2", "enter", "1", "enter"] {
        app.press(key);
    }
    let ticked = settled(&app);
    for key in ["right", "enter"] {
        app.press(key);
    }

    assert!(nothing_ticked.is_empty(), "replied with nothing ticked: {nothing_ticked:?}");
    let rows = answering(&ticked);
    assert!(in_order(&rows.join("\n"), &["[✓] Dark mode", "[ ] Export", "[✓] Sync"]), "{ticked}");
    assert_eq!(unnamed(&sent.borrow()), [reply(3, 0, vec![Reply::Chose(vec![0, 2])])]);
}

#[test]
fn the_ticks_of_one_question_never_carry_to_the_next() {
    let two = question("Which two?", &[("Alpha", "First"), ("Beta", "Second")], true);
    let (app, sent) = questioned(80, 30, vec![features(), two]);
    for key in ["3", "enter", "right", "1", "enter", "right", "enter"] {
        app.press(key);
    }

    assert_eq!(unnamed(&sent.borrow()), [reply(3, 0, vec![Reply::Chose(vec![2]), Reply::Chose(vec![0])])]);
}

#[test]
fn a_reply_sent_and_not_taken_leaves_the_question_answerable_and_the_words_written() {
    let (app, sent) = questioned(80, 30, vec![library()]);
    app.press("3");
    app.type_text("Neither");
    app.press("enter");
    app.press("tab");
    let after = settled(&app);
    for key in ["2", "enter"] {
        app.press(key);
    }

    assert!(answering(&after).contains(&"3. Neither ✓".to_owned()), "the words written are gone:\n{after}");
    assert_eq!(
        unnamed(&sent.borrow()),
        [reply(3, 0, vec![Reply::Wrote("Neither".to_owned())]), reply(3, 0, vec![Reply::Chose(vec![1])])]
    );
}

#[test]
fn the_questions_of_a_call_are_answered_in_any_order_and_sent_together_from_the_review() {
    let (app, sent) = questioned(80, 30, vec![features(), library()]);
    // The second first: its pick moves on, here to the review, which sends nothing while the first has no answer.
    for key in ["right", "2", "enter", "enter"] {
        app.press(key);
    }
    let sent_short = sent.borrow().clone();
    for key in ["1", "enter", "3", "enter", "right", "right", "enter"] {
        app.press(key);
    }

    assert!(sent_short.is_empty(), "sent with a question not answered: {sent_short:?}");
    let replies = vec![Reply::Chose(vec![0, 2]), Reply::Chose(vec![1])];
    assert_eq!(unnamed(&sent.borrow()), [reply(3, 0, replies)]);
}

#[test]
fn a_request_that_comes_while_a_question_asks_waits_its_turn_behind_it() {
    let (app, sent) = questioned(80, 30, vec![library()]);
    for message in [started(5, ItemKind::ToolCall, "Bash ls"), asks(6, "Run ls", Some(ItemId(5)))] {
        app.proxy().send(message).unwrap();
    }
    let waits = settled(&app);
    app.press("2");
    app.press("enter");
    app.proxy().send(replied(3, Reply::Chose(vec![1]))).unwrap();
    settled(&app);
    app.press("right");
    app.press("enter");
    app.press("tab");
    app.press("right");
    app.press("enter");

    assert_eq!(answering(&waits)[1], "Which library?", "{waits}");
    assert!(in_order(&waits, &["? Which library? · asking", "? Run ls · waits its turn"]), "{waits}");
    assert_eq!(unnamed(&sent.borrow()), [reply(3, 0, vec![Reply::Chose(vec![1])]), answer(6, Answer::Allow)]);
}

#[test]
fn questions_once_ended_show_how_they_were_answered_or_that_they_were_not() {
    let (app, _) = questioned(80, 30, vec![features(), library()]);
    for message in [
        replied(3, Reply::Chose(vec![0, 2])),
        replied(3, Reply::Wrote("Neither, try\nTemporal".to_owned())),
        event(ThreadEvent::Questioned { item: ItemId(4), questions: vec![library()], at: None }),
        event(ThreadEvent::ItemFailed { item: ItemId(4), at: None }),
    ] {
        app.proxy().send(message).unwrap();
    }
    let frame = settled(&app);

    let order = [
        "Answered: Which features?",
        "  Dark mode, Sync",
        "Answered: Which library?",
        "  Neither, try Temporal",
        "Not answered: Which library?",
    ];
    assert!(in_order(&frame, &order), "{frame}");
    assert!(panel(&frame).is_empty(), "the panel still shows:\n{frame}");
}

#[test]
fn questions_behind_a_request_wait_their_turn_and_ask_once_it_is_answered() {
    let (app, sent) = asked();
    app.proxy().send(event(ThreadEvent::Questioned { item: ItemId(5), questions: vec![library()], at: None })).unwrap();
    let waits = settled(&app);
    app.press("right");
    app.press("enter");
    app.proxy().send(event(ThreadEvent::Answered { item: ItemId(4), answer: Answer::Allow, at: None })).unwrap();
    settled(&app);
    app.press("tab");
    let asks = settled(&app);
    app.press("down");
    app.press("enter");

    assert!(waits.contains("? Which library? · waits its turn"), "{waits}");
    assert_eq!(answering(&asks)[1], "Which library?", "{asks}");
    assert_eq!(unnamed(&sent.borrow()), [answer(4, Answer::Allow), reply(5, 0, vec![Reply::Chose(vec![0])])]);
}

#[test]
fn once_the_daemon_is_gone_a_question_shows_but_no_key_replies_to_it() {
    let (app, sent) = questioned(80, 24, vec![library()]);
    app.proxy().send(dropped()).unwrap();

    settled(&app);
    for key in ["1", "down", "enter"] {
        app.press(key);
    }

    assert!(sent.borrow().is_empty(), "sent {:?} with the daemon gone", sent.borrow());
}
