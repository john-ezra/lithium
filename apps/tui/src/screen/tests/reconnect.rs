use super::*;

#[test]
fn while_the_link_is_down_the_page_says_why_and_that_it_reconnects_and_a_message_stays_in_the_box() {
    let (app, sent) = waiting_approval(Some(ItemId(3)));
    app.proxy().send(dropped()).unwrap();

    app.type_text("Are you there?");
    for key in ["right", "enter", "escape"] {
        app.press(key);
    }
    let frame = settled(&app);
    crate::testing::shortcut(&app, "v l");
    let list = settled(&app);

    assert!(sent.borrow().is_empty(), "sent {:?} while the link was down", sent.borrow());
    assert!(frame.contains("reconnecting") && frame.contains("the daemon closed the connection"), "{frame}");
    assert!(boxed(&frame).contains("Are you there?"), "the message left the box:\n{frame}");
    assert!(list.contains("reconnecting"), "{list}");
}

fn earlier_and_meanwhile() -> Thread {
    changed(
        earlier(),
        &[
            ThreadEvent::MessageWaiting {
                agent: None,
                item: ItemId(2),
                text: "Asked meanwhile".to_owned(),
                send_id: None,
                selection: None,
                attachments: Vec::new(),
                held: false,
                unattended: false,
                scheduled_task: None,
            },
            ThreadEvent::TurnStarted { message: ItemId(2), at: None },
            ThreadEvent::ItemStarted {
                item: ItemId(3),
                kind: ItemKind::AssistantText,
                text: "Answered meanwhile".to_owned(),
                at: None,
            },
            ThreadEvent::ItemCompleted { item: ItemId(3), at: None },
            ThreadEvent::TurnCompleted { at: None },
        ],
    )
}

#[test]
fn once_the_link_is_back_each_thread_followed_is_opened_again_and_shows_what_happened_meanwhile_once() {
    let (app, sent) = listing(80, 30, threads());
    crate::testing::shortcut(&app, "v l");
    app.press("enter");
    app.proxy().send(thread_given(notes(4))).unwrap();
    settled(&app);
    // What is typed for it keeps it followed once it no longer shows.
    app.type_text("Typed for the notes");
    crate::testing::shortcut(&app, "v l");
    for key in ["down", "down", "enter"] {
        app.press(key);
    }
    app.proxy().send(thread_given(earlier())).unwrap();
    app.proxy().send(dropped()).unwrap();
    settled(&app);
    let sent_down = besides_leaving(&sent.borrow());
    let before = sent.borrow().len();
    app.proxy().send(Reconnected).unwrap();
    settled(&app);
    let sent_back = thread_requests(&sent.borrow()[before..]);
    let reopened = sent.borrow().len();
    let answered = [
        ThreadEvent::Answered { item: ItemId(2), answer: Answer::Allow, at: None },
        ThreadEvent::TurnCompleted { at: None },
    ];
    let list = WholeList {
        projects: projects_of(&threads()),
        remembered: Default::default(),
        agents: vec!["test".to_owned()],
        threads: threads(),
        choosing: Vec::new(),
        accounts: Vec::new(),
    };
    app.proxy().send(list).unwrap();
    for thread in [earlier_and_meanwhile(), changed(notes(4), &answered)] {
        app.proxy().send(thread_given(thread)).unwrap();
    }
    let shown = settled(&app);
    crate::testing::shortcut(&app, "v l");
    app.press("enter");
    let other = settled(&app);

    let open = |id| ClientMessage::Open(request::Open { thread: ThreadId(id), held: None });
    assert_eq!(sent_down, [open(4), open(1)]);
    assert_eq!(sent_back.len(), 2, "{sent_back:?}");
    assert!(sent_back.contains(&open(1)) && sent_back.contains(&open(4)), "{sent_back:?}");
    assert!(
        !sent.borrow()[reopened..].iter().any(|request| matches!(request, ClientMessage::Open(_))),
        "going back to the other asked for it again"
    );
    assert!(in_order(&shown, &["Earlier answer", "Asked meanwhile", "Answered meanwhile"]), "{shown}");
    assert_eq!(shown.matches("Earlier answer").count(), 1, "{shown}");
    assert_eq!(shown.matches("Asked meanwhile").count(), 1, "{shown}");
    assert!(!shown.contains("No link"), "{shown}");
    assert_eq!(rows(&other)[0], "Write the notes · test idle", "{other}");
}

fn questioning(questions: Vec<Question>, replies: &[Reply]) -> Thread {
    let mut events = vec![
        ThreadEvent::MessageWaiting {
            agent: None,
            item: ItemId(2),
            text: "Pick a date library".to_owned(),
            send_id: None,
            selection: None,
            attachments: Vec::new(),
            held: false,
            unattended: false,
            scheduled_task: None,
        },
        ThreadEvent::TurnStarted { message: ItemId(2), at: None },
        ThreadEvent::Questioned { item: ItemId(3), questions, at: None },
    ];
    events.extend(replies.iter().map(|reply| ThreadEvent::Replied { item: ItemId(3), reply: reply.clone(), at: None }));
    changed(earlier(), &events)
}

#[test]
fn a_reply_lost_as_the_link_drops_leaves_the_question_asking_and_the_words_written() {
    let (app, sent) = questioned(80, 30, vec![library()]);
    app.press("3");
    app.type_text("Neither");
    app.press("enter");
    let reply = sent.borrow().last().cloned().unwrap();
    app.proxy().send(dropped()).unwrap();
    // The drop shows before the link is back, as reaching the daemon again takes a while.
    settled(&app);
    app.proxy().send(Reconnected).unwrap();
    app.proxy().send(thread_given(questioning(vec![library()], &[]))).unwrap();
    let caught_up = settled(&app);
    app.press("enter");
    let sent_at_once = thread_requests(&sent.borrow());
    app.press("tab");
    let reviewed = settled(&app);
    for key in ["3", "enter", "enter"] {
        app.press(key);
    }

    assert!(caught_up.contains("? Which library? · asking"), "{caught_up}");
    assert!(reviewed.contains("3. Neither"), "the words written are gone:\n{reviewed}");
    let open = ClientMessage::Open(request::Open { thread: THREAD, held: None });
    assert_eq!(sent_at_once, [reply.clone(), open.clone()]);
    assert_eq!(thread_requests(&sent.borrow()), [reply.clone(), open, reply]);
}

#[test]
fn questions_replied_to_while_the_link_was_down_show_the_next_once_caught_up_with_a_fresh_mark() {
    let (app, sent) = questioned(80, 30, vec![features(), library()]);
    for key in ["down", "enter"] {
        app.press(key);
    }
    app.proxy().send(dropped()).unwrap();
    app.proxy().send(Reconnected).unwrap();
    let meanwhile = questioning(vec![features(), library()], &[Reply::Chose(vec![0])]);
    app.proxy().send(thread_given(meanwhile)).unwrap();
    let caught_up = settled(&app);
    app.press("enter");
    let sent_at_once = thread_requests(&sent.borrow());
    app.press("tab");
    settled(&app);
    app.press("enter");
    assert_eq!(sent_at_once, thread_requests(&sent.borrow()));
    app.press("down");
    app.press("enter");

    assert!(!caught_up.contains("no longer has"), "the copy held was let go:\n{caught_up}");
    assert_eq!(
        sent_at_once,
        [ClientMessage::Open(request::Open { thread: THREAD, held: None })],
        "a key acted the moment the thread was caught up"
    );
    let reply = ClientMessage::Reply(request::Reply {
        thread: THREAD,
        item: ItemId(3),
        first: 1,
        replies: vec![Reply::Chose(vec![0])],
    });
    assert_eq!(sent.borrow().last(), Some(&reply));
}

#[test]
fn reconnecting_requires_review_again_before_answering() {
    let (app, sent) = asked();
    app.press("right");
    let mut thread = earlier();
    let asking = [
        waiting(2, "Take notes"),
        event(ThreadEvent::TurnStarted { message: ItemId(2), at: None }),
        started(3, ItemKind::ToolCall, WRITE),
        asks(4, WRITE, Some(ItemId(3))),
        attached(4, inline(INPUT)),
    ];
    for message in asking {
        if let ThreadSaid::Event { event, .. } = message {
            thread.apply(&event);
        }
    }
    app.proxy().send(dropped()).unwrap();
    app.proxy().send(Reconnected).unwrap();
    settled(&app);
    app.type_text("Too soon");
    for key in ["right", "enter", "escape"] {
        app.press(key);
    }
    let catching_up = settled(&app);
    let sent_catching_up = thread_requests(&sent.borrow());
    app.proxy().send(thread_given(thread)).unwrap();
    settled(&app);
    app.press("tab");
    app.press("enter");
    let sent_at_once = thread_requests(&sent.borrow());
    app.press("right");
    app.press("enter");
    app.press("enter");

    let open = ClientMessage::Open(request::Open { thread: THREAD, held: None });
    assert_eq!(sent_catching_up, std::slice::from_ref(&open));
    assert!(boxed(&catching_up).contains("Too soon"), "{catching_up}");
    assert_eq!(sent_at_once, sent_catching_up, "an answer key acted the moment the thread was caught up");
    let allow = ClientMessage::Answer(request::Answer { thread: THREAD, item: ItemId(4), answer: Answer::Allow });
    let send = message_into(THREAD, "Too soon", ItemId(2));
    assert_eq!(unnamed(&thread_requests(&sent.borrow())), [open, allow, send]);
}

#[test]
fn a_thread_the_daemon_opens_again_of_another_start_than_the_one_shown_is_another_and_takes_nothing() {
    let started_by = Some(SendId::new().unwrap());
    let elsewhere = || Thread { started_by, ..asked_in(1, "/srv/other", "Another store's question") };
    let listed = || vec![summary(1, "/srv/other", "Another store's question", ThreadState::Idle)];
    let (app, sent) = screen();
    app.type_text("Typed for the earlier thread");
    back(&app, listed());
    app.proxy().send(thread_given(elsewhere())).unwrap();
    let let_go = settled(&app);
    app.type_text("A new question");
    app.press("enter");
    let sent_then = unnamed(&thread_requests(&sent.borrow()));

    assert_eq!(rows(&let_go)[0], "new thread · project · test idle", "{let_go}");
    assert!(!boxed(&let_go).contains("Typed for the earlier thread"), "{let_go}");
    assert!(!let_go.contains("Earlier answer") && !let_go.contains("Another store's"), "{let_go}");
    let open = ClientMessage::Open(request::Open { thread: THREAD, held: None });
    assert_eq!(sent_then, [open, start(Some("test"), PROJECT)]);

    let (app, sent) = screen();
    app.type_text("Typed for the earlier thread");
    back(&app, listed());
    app.proxy().send(thread_given(elsewhere())).unwrap();
    settled(&app);
    crate::testing::shortcut(&app, "v l");
    app.press("enter");
    app.proxy().send(thread_given(elsewhere())).unwrap();
    let other = settled(&app);
    app.press("enter");

    assert_eq!(rows(&other)[0], "Another store's question · test idle", "{other}");
    assert!(other.contains("Its answer") && !other.contains("Earlier answer"), "{other}");
    assert!(!boxed(&other).contains("Typed for"), "what was typed for the thread let go went to another:\n{other}");
    let open = ClientMessage::Open(request::Open { thread: THREAD, held: None });
    assert_eq!(thread_requests(&sent.borrow()), [open.clone(), open], "choosing the other only opens it");
}

#[test]
fn a_thread_the_daemon_does_not_have_is_forgotten_and_its_number_is_free_for_a_thread_of_the_daemons() {
    let (app, sent) = screen();
    app.type_text("Typed for the earlier thread");
    back(&app, Vec::new());
    app.proxy().send(refusing("this daemon has no thread 1")).unwrap();
    let forgotten = settled(&app);
    app.proxy().send(listed(summary(1, PROJECT, "Made anew", ThreadState::Idle))).unwrap();
    settled(&app);
    crate::testing::shortcut(&app, "v l");
    app.press("enter");
    let chosen = settled(&app);
    app.proxy().send(thread_given(asked_in(1, PROJECT, "Made anew"))).unwrap();
    let opened = settled(&app);
    let before = sent.borrow().len();
    back(&app, Vec::new());
    settled(&app);

    assert!(forgotten.contains("this daemon has no thread 1"), "{forgotten}");
    assert!(!forgotten.contains("Typed for the earlier thread"));
    assert!(!forgotten.contains("Earlier answer"), "{forgotten}");
    assert!(!chosen.contains("Earlier answer"), "the thread forgotten showed for the daemon's:\n{chosen}");
    assert_eq!(rows(&opened)[0], "Made anew · test idle", "{opened}");
    let open = ClientMessage::Open(request::Open { thread: THREAD, held: None });
    assert_eq!(thread_requests(&sent.borrow()[..before]), [open.clone(), open.clone()]);
    assert_eq!(thread_requests(&sent.borrow()[before..]), [open]);
}

#[test]
fn a_thread_started_with_the_number_of_one_forgotten_is_asked_for_once_on_the_next_connection() {
    let (app, sent) = screen();
    app.type_text("Typed for the earlier thread");
    back(&app, Vec::new());
    app.proxy().send(refusing("this daemon has no thread 1")).unwrap();
    settled(&app);
    let starting = sent.borrow().len();
    app.type_text("A new question");
    app.press("enter");
    app.proxy().send(thread_given(Thread::new(THREAD, "test", PROJECT))).unwrap();
    settled(&app);
    let before = sent.borrow().len();
    back(&app, Vec::new());
    settled(&app);

    let first = message(THREAD, "A new question");
    assert_eq!(unnamed(&thread_requests(&sent.borrow()[starting..before])), [start(Some("test"), PROJECT), first]);
    assert_eq!(
        thread_requests(&sent.borrow()[before..]),
        [ClientMessage::Open(request::Open { thread: THREAD, held: None })]
    );
}

#[test]
fn a_message_the_link_did_not_send_is_sent_again_by_its_name_once_the_link_is_back() {
    let (app, sent) = screen();
    link_takes(false);
    app.type_text("Not taken");
    app.press("enter");
    link_takes(true);
    app.type_text("Typed after");
    app.proxy().send(dropped()).unwrap();
    let down = settled(&app);
    app.proxy().send(Reconnected).unwrap();
    app.proxy().send(thread_given(earlier())).unwrap();
    let caught_up = settled(&app);

    assert!(!down.contains("Not taken") && boxed(&down).contains("Typed after"), "{down}");
    assert_eq!(
        unnamed(&thread_requests(&sent.borrow())),
        [ClientMessage::Open(request::Open { thread: THREAD, held: None }), message(THREAD, "Not taken")]
    );
    assert!(!boxed(&caught_up).contains("Not taken"), "{caught_up}");
}

#[test]
fn a_message_the_daemon_had_not_shown_it_took_as_the_link_dropped_is_sent_again_unless_the_thread_holds_its_name() {
    let asked = |held: &dyn Fn(SendId) -> Option<SendId>| {
        let (app, sent) = screen();
        app.type_text("Asked as it dropped");
        app.press("enter");
        let ClientMessage::Send(request::Send { send_id, .. }) = sent.borrow()[0] else {
            panic!("{:?}", sent.borrow())
        };
        let before = sent.borrow().len();
        app.proxy().send(dropped()).unwrap();
        app.proxy().send(Reconnected).unwrap();
        let waiting = ThreadEvent::MessageWaiting {
            agent: None,
            item: ItemId(2),
            text: "Asked as it dropped".to_owned(),
            send_id: held(send_id),
            selection: None,
            attachments: Vec::new(),
            held: false,
            unattended: false,
            scheduled_task: None,
        };
        app.proxy().send(thread_given(changed(earlier(), &[waiting]))).unwrap();
        let frame = settled(&app);
        let again: Vec<_> = sent.borrow()[before..]
            .iter()
            .filter(|message| matches!(message, ClientMessage::Send(_)))
            .cloned()
            .collect();
        (frame, send_id, again)
    };
    let (taken, _, sent_again) = asked(&Some);
    let (anothers, send_id, sent_after_anothers) = asked(&|_| Some(SendId::new().unwrap()));
    let (unnamed_one, unnamed_id, sent_after_unnamed) = asked(&|_| None);

    assert_eq!(sent_again, [], "a message the thread holds was sent again");
    assert_eq!(taken.matches("Asked as it dropped").count(), 1, "{taken}");
    let again = |send_id| {
        ClientMessage::Send(request::Send {
            agent: None,
            steer: None,
            thread: THREAD,
            text: "Asked as it dropped".to_owned(),
            send_id,
            selection: None,
            attachments: Vec::new(),
        })
    };
    assert_eq!(sent_after_anothers, [again(send_id)], "another's message of the same text passed for it");
    assert_eq!(sent_after_unnamed, [again(unnamed_id)], "an unnamed message of the same text passed for it");
    for frame in [&taken, &anothers, &unnamed_one] {
        assert!(!boxed(frame).contains("Asked as it dropped"), "the message is back in the box:\n{frame}");
    }
}

#[test]
fn a_message_the_daemon_could_not_keep_is_back_in_the_box_saying_so_and_is_not_sent_again() {
    let (app, sent) = screen();
    app.type_text("Not kept");
    app.press("enter");
    let ClientMessage::Send(request::Send { send_id, .. }) = sent.borrow()[0] else { panic!("{:?}", sent.borrow()) };
    let reason = "File too large (os error 27)".to_owned();
    let request = request_of(|asked| matches!(asked, ClientMessage::Send(sent) if sent.send_id == send_id));
    app.proxy().send(lithium_testing::reply::<()>(request, Err(Failure::refused(reason.clone())))).unwrap();
    let told = settled(&app);
    app.proxy().send(dropped()).unwrap();
    app.proxy().send(Reconnected).unwrap();
    app.proxy().send(thread_given(earlier())).unwrap();
    let caught_up = settled(&app);
    app.proxy().send(Disconnected { outage: Outage::Refused, ..dropped() }).unwrap();
    let ended = settled(&app);

    assert!(boxed(&told).contains("Not kept"), "{told}");
    assert!(told.contains(&reason), "{told}");
    assert_eq!(
        thread_requests(&sent.borrow()[1..]),
        [ClientMessage::Open(request::Open { thread: THREAD, held: None })]
    );
    for frame in [&caught_up, &ended] {
        assert_eq!(frame.matches("Not kept").count(), 1, "{frame}");
        assert!(!frame.contains("may have arrived") && !frame.contains("It may"), "{frame}");
    }
}

#[test]
fn a_new_threads_first_message_cut_off_by_a_drop_is_sent_again_once_the_thread_shows_it_never_came() {
    let (app, sent) = new_thread(Some("test"), PROJECT);
    app.type_text("Hello");
    app.press("enter");
    let ClientMessage::Start(request::Start { send_id, .. }) = sent.borrow()[0] else { panic!("{:?}", sent.borrow()) };
    let started = || Thread { started_by: Some(send_id), ..Thread::new(ThreadId(7), "test", PROJECT) };
    app.proxy().send(thread_given(started())).unwrap();
    settled(&app);
    app.proxy().send(dropped()).unwrap();
    app.proxy().send(Reconnected).unwrap();
    app.proxy().send(thread_given(started())).unwrap();
    let frame = settled(&app);

    let requests = thread_requests(&sent.borrow());
    let [ClientMessage::Start(_), ClientMessage::Send(first), ClientMessage::Open(open), ClientMessage::Send(again)] =
        &requests[..]
    else {
        panic!("{requests:?}");
    };
    assert_eq!((first.thread, first.text.as_str()), (ThreadId(7), "Hello"));
    assert_eq!(open.thread, first.thread);
    assert_eq!(again, first);
    assert!(!boxed(&frame).contains("Hello"), "the first message is back in the box:\n{frame}");
}

#[test]
fn a_snapshot_settles_what_was_handed_to_the_daemon_as_a_catch_up_does() {
    let (app, sent) = screen();
    app.type_text("Asked before falling behind");
    app.press("enter");
    let ClientMessage::Send(request::Send { send_id, .. }) = sent.borrow()[0] else { panic!("{:?}", sent.borrow()) };
    let answered = changed(
        earlier(),
        &[
            ThreadEvent::MessageWaiting {
                agent: None,
                item: ItemId(2),
                text: "Asked before falling behind".to_owned(),
                send_id: Some(send_id),
                selection: None,
                attachments: Vec::new(),
                held: false,
                unattended: false,
                scheduled_task: None,
            },
            ThreadEvent::TurnStarted { message: ItemId(2), at: None },
            ThreadEvent::ItemStarted {
                item: ItemId(3),
                kind: ItemKind::AssistantText,
                text: "Its answer".into(),
                at: None,
            },
            ThreadEvent::ItemCompleted { item: ItemId(3), at: None },
            ThreadEvent::TurnCompleted { at: None },
        ],
    );
    app.proxy().send(ThreadSaid::Snapshot(Box::new(answered))).unwrap();
    let caught_up = settled(&app);
    app.proxy().send(Disconnected { outage: Outage::Refused, ..dropped() }).unwrap();
    let ended = settled(&app);

    assert_eq!(caught_up.matches("Asked before falling behind").count(), 1, "{caught_up}");
    assert!(caught_up.contains("Its answer"), "{caught_up}");
    assert!(!boxed(&ended).contains("Asked before"), "a message the snapshot settled was given back:\n{ended}");
}

#[test]
fn a_link_refused_for_good_gives_back_what_the_daemon_had_not_shown_it_took() {
    let (app, _) = screen();
    app.type_text("Asked as it dropped");
    app.press("enter");
    app.proxy().send(dropped()).unwrap();
    let reason = "the daemon speaks protocol 99, and this lithium speaks 7".to_owned();
    app.proxy().send(Disconnected { reason, outage: Outage::Refused }).unwrap();
    let frame = settled(&app);

    assert!(boxed(&frame).contains("Asked as it dropped"), "{frame}");
    assert!(rows(&frame).join(" ").contains("may or may not have it"), "{frame}");
}
