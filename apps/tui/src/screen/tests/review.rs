use super::*;

#[test]
fn ctrl_t_chooses_the_thread_that_asks_and_enter_opens_it_once_the_daemon_has() {
    let (app, sent) = showing(80, 24, notes(4));
    let mut threads = threads();
    threads.push(summary(5, PROJECT, "Write the notes", ThreadState::Asking));
    app.proxy()
        .send(WholeList {
            projects: projects_of(&threads),
            remembered: Default::default(),
            agents: vec!["test".to_owned()],
            threads,
            choosing: Vec::new(),
            accounts: Vec::new(),
        })
        .unwrap();
    app.press("tab");
    settled(&app);
    app.press("alt+l");
    app.press("enter");
    let asked = settled(&app);
    let sent_asking = unnamed(&sent.borrow());
    app.proxy().send(thread_given(notes(5))).unwrap();
    let opened = settled(&app);
    app.press("right");
    app.press("enter");
    let sent_at_once = besides_leaving(&sent.borrow()).len();
    app.press("tab");
    app.press("right");
    app.press("enter");

    assert_eq!(sent_asking, [ClientMessage::Open(request::Open { thread: ThreadId(5) })]);
    assert!(lists(&asked), "the list went before the thread was opened:\n{asked}");
    assert_eq!(rows(&opened)[0], "Write the notes · test asking", "{opened}");
    assert!(opened.contains("? Write notes.txt · asking"), "{opened}");
    assert_eq!(sent_at_once, 1, "an answer key acted the moment the thread showed");
    let allow = ClientMessage::Answer(request::Answer { thread: ThreadId(5), item: ItemId(2), answer: Answer::Allow });
    assert_eq!(besides_leaving(&sent.borrow())[1..], [allow]);
}

#[test]
fn a_request_that_arrives_behind_the_list_requires_review_after_it_closes() {
    let (app, sent) = screen_of_height(30);
    for message in [waiting(2, "Take notes"), event(ThreadEvent::TurnStarted { message: ItemId(2), at: None })] {
        app.proxy().send(message).unwrap();
    }
    settled(&app);
    app.press("alt+l");
    for message in [started(3, ItemKind::ToolCall, WRITE), asks(4, WRITE, Some(ItemId(3)))] {
        app.proxy().send(message).unwrap();
    }
    settled(&app);
    app.press("tab");
    app.proxy().send(attached(4, inline(INPUT))).unwrap();
    app.press("tab");
    app.press("escape");
    settled(&app);
    app.press("right");
    app.press("enter");
    let sent_early = unnamed(&sent.borrow());
    app.press("tab");
    app.press("right");
    app.press("enter");

    assert_eq!(sent_early, [], "a request never seen was answered");
    let allow = ClientMessage::Answer(request::Answer { thread: THREAD, item: ItemId(4), answer: Answer::Allow });
    assert_eq!(unnamed(&sent.borrow())[..], [allow]);
}

#[test]
fn leaving_for_the_list_ends_review_whichever_way_the_user_returns() {
    for back in ["escape", "alt+l", "enter"] {
        let (app, sent) = asked();
        app.proxy().send(WorkspaceUpdate::ProjectListed { project: project(PROJECT) }).unwrap();
        app.proxy().send(listed(summary(1, PROJECT, "Earlier question", ThreadState::Asking))).unwrap();
        settled(&app);
        // Choosing the thread asks the daemon to look where it stands, which is not an answer.
        let answers = || -> Vec<ClientMessage> {
            sent.borrow()
                .iter()
                .filter(|sent| matches!(sent, ClientMessage::Answer(request::Answer { .. })))
                .cloned()
                .collect()
        };
        app.press("alt+l");
        app.press(back);
        app.press("right");
        app.press("enter");
        let sent_early = answers();
        app.press("tab");
        app.press("right");
        app.press("enter");

        assert_eq!(sent_early, [], "{back} back from the list left the keys acting");
        let allow = ClientMessage::Answer(request::Answer { thread: THREAD, item: ItemId(4), answer: Answer::Allow });
        assert_eq!(answers(), [allow], "{back}");
    }
}

#[test]
fn while_another_thread_asks_the_thread_shown_says_so_above_its_message_box() {
    let alone = vec![summary(1, PROJECT, "Earlier question", ThreadState::Asking)];
    let (app, _) = listing(80, 24, alone);
    let own = settled(&app);
    app.proxy().send(listed(summary(2, PROJECT, "Fix the flaky test", ThreadState::Asking))).unwrap();
    let one = settled(&app);
    app.proxy().send(listed(summary(3, "/srv/site", "Deploy the site", ThreadState::Asking))).unwrap();
    let two = settled(&app);
    app.resize(30, 24);
    let narrow = settled(&app);
    app.resize(80, 24);
    for id in [2, 3] {
        app.proxy().send(listed(summary(id, PROJECT, "Answered", ThreadState::Working))).unwrap();
    }
    let none = settled(&app);

    assert_eq!(above_box(&own), "", "{own}");
    assert_eq!(above_box(&one), "another thread is asking · alt+l", "{one}");
    assert_eq!(above_box(&two), "2 other threads are asking · alt+l", "{two}");
    assert_eq!(above_box(&narrow), "2 others are asking", "{narrow}");
    assert_eq!(above_box(&none), "", "{none}");
}

const LONG: &str = "Run cargo test --workspace --all-targets in /home/someone/project and write down the results";

fn asked_long(height: u16, notice: bool) -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
    let (app, sent) = showing(30, height, earlier());
    for message in [
        waiting(2, "Run the tests"),
        event(ThreadEvent::TurnStarted { message: ItemId(2), at: None }),
        started(3, ItemKind::ToolCall, "Bash cargo test"),
        asks(4, LONG, Some(ItemId(3))),
    ] {
        app.proxy().send(message).unwrap();
    }
    if notice {
        app.proxy().send(listed(summary(5, PROJECT, "Write the notes", ThreadState::Asking))).unwrap();
    }
    settled(&app);
    app.press("tab");
    settled(&app);
    (app, sent)
}

#[test]
fn on_a_terminal_too_short_for_the_keys_they_do_nothing_and_nothing_names_them() {
    let (app, sent) = asked_long(7, false);
    settled(&app);
    app.press("right");
    app.press("enter");
    let sent_short = unnamed(&sent.borrow());
    app.resize(30, 24);
    settled(&app);
    app.press("right");
    app.press("enter");
    let sent_at_once = unnamed(&sent.borrow());
    app.press("tab");
    settled(&app);
    app.press("left");
    app.press("enter");

    assert_eq!(sent_short, [], "a key acted that the screen had no room for");
    assert_eq!(sent_at_once, [], "a key acted the moment it came on screen");
    let deny = ClientMessage::Answer(request::Answer { thread: THREAD, item: ItemId(4), answer: Answer::Deny });
    assert_eq!(unnamed(&sent.borrow())[..], [deny]);
}

/// A reply is acted on by the agent and cannot be taken back.
#[test]
fn a_click_opens_review_and_a_drag_cannot_answer() {
    let (app, sent) = waiting_question(80, 30, vec![library()]);
    let frame = settled(&app);
    let review = frame.lines().position(|line| line.contains("review")).unwrap() as u16;
    app.click(10, review);
    app.press("up");
    app.press("enter");
    app.type_text("Custom answer");
    let frame = settled(&app);
    let row = frame.lines().position(|line| line.contains("Luxon")).unwrap() as u16;
    app.click(12, row);
    settled(&app);
    app.mouse(MouseEventKind::Down(MouseButton::Left), 12, row);
    app.mouse(MouseEventKind::Up(MouseButton::Left), 12, row - 8);
    assert!(unnamed(&sent.borrow()).is_empty());
    settled(&app);
    app.press("enter");
    let replies = vec![Reply::Chose(vec![1])];
    assert_eq!(
        unnamed(&sent.borrow()),
        vec![ClientMessage::Reply(request::Reply { thread: THREAD, item: ItemId(3), first: 0, replies })]
    );
}

#[test]
fn accepting_feedback_cannot_erase_the_same_words_in_the_draft() {
    let (app, sent) = screen_of_height(30);
    let words = "Please use the other folder";
    app.type_text(words);
    for message in [
        waiting(2, "Take notes"),
        event(ThreadEvent::TurnStarted { message: ItemId(2), at: None }),
        started(3, ItemKind::ToolCall, WRITE),
        event(ThreadEvent::Asked {
            item: ItemId(4),
            text: WRITE.to_owned(),
            call: Some(ItemId(3)),
            input: None,
            takes: AcceptedAnswers { session: false, words: true },
            at: None,
        }),
    ] {
        app.proxy().send(message).unwrap();
    }
    settled(&app);
    for key in ["tab", "left", "enter"] {
        app.press(key);
    }
    app.type_text(words);
    app.press("enter");
    let answer = Answer::DenyWith(words.to_owned());
    assert_eq!(
        unnamed(&sent.borrow()),
        [ClientMessage::Answer(request::Answer { thread: THREAD, item: ItemId(4), answer: answer.clone() })]
    );
    app.proxy().send(event(ThreadEvent::Answered { item: ItemId(4), answer, at: None })).unwrap();
    settled(&app);
    app.press("enter");
    assert_eq!(unnamed(&sent.borrow()).last(), Some(&message_into(THREAD, words, ItemId(2))));
}

#[test]
fn a_childs_partial_answer_survives_a_parent_approval() {
    let (parent, mut child, list) = delegating();
    child.items.pop();
    child.apply(&ThreadEvent::Questioned { item: ItemId(2), questions: vec![library()], at: None });
    let (app, sent) = showing(90, 30, parent);
    app.proxy().send(list).unwrap();
    settled(&app);
    app.proxy().send(thread_given(child)).unwrap();
    settled(&app);
    for key in ["tab", "up", "enter"] {
        app.press(key);
    }
    app.type_text("Try another library");
    for message in [
        waiting(2, "New work"),
        event(ThreadEvent::TurnStarted { message: ItemId(2), at: None }),
        asks(3, "Run tests", None),
    ] {
        app.proxy().send(message).unwrap();
    }
    settled(&app);
    app.press("enter");
    assert!(!sent.borrow().iter().any(|msg| matches!(msg, ClientMessage::Answer(_) | ClientMessage::Reply(_))));
    app.proxy().send(event(ThreadEvent::Answered { item: ItemId(3), answer: Answer::Allow, at: None })).unwrap();
    settled(&app);
    for key in ["tab", "up", "enter", "enter"] {
        app.press(key);
    }
    let replies = vec![Reply::Wrote("Try another library".to_owned())];
    assert_eq!(
        sent.borrow().last(),
        Some(&ClientMessage::Reply(request::Reply { thread: ThreadId(5), item: ItemId(2), first: 0, replies }))
    );
}
