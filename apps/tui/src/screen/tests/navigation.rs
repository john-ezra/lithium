use super::*;

#[test]
fn the_keys_view_names_a_rebound_command_by_the_key_bound() {
    rebind(r#"[{ "key": "alt+d", "command": "diff.toggle" }]"#);
    let (app, _) = screen();
    crate::testing::shortcut(&app, "s k");
    app.type_text("diff");
    app.advance(search::PAUSE);
    let keys = settled(&app);

    assert!(keys.contains("alt+d"), "the key bound is not named:\n{keys}");
}

#[test]
fn the_threads_beside_the_page_mark_the_thread_it_shows_and_follow_one_opened_from_them() {
    let (app, _) = listing(120, 24, threads());
    let first = settled(&app);
    crate::testing::shortcut(&app, "v l");
    app.press("enter");
    app.proxy().send(thread_given(notes(4))).unwrap();
    let opened = settled(&app);

    let column = |row: &str| row.chars().take(usize::from(frame::THREADS)).collect::<String>();
    let marked = |frame: &str| {
        rows(&frame.lines().filter(|row| row.starts_with('▎')).map(column).collect::<Vec<_>>().join("\n"))
    };
    let shown = |frame: &str| frame.lines().next().unwrap_or_default().trim().to_owned();
    assert!(shown(&first).starts_with("Earlier question"), "{first}");
    assert!(matches!(&marked(&first)[..], [row] if row.ends_with("Earlier question")), "{first}");
    assert!(shown(&opened).starts_with("Write the notes"), "{opened}");
    assert!(matches!(&marked(&opened)[..], [row] if row.ends_with("Write the notes")), "{opened}");
}

#[test]
fn expanding_settled_while_a_thread_opens_keeps_the_next_shortcut_in_the_list() {
    let mut threads = threads();
    let mut old = summary(5, PROJECT, "Finished", ThreadState::Idle);
    old.place.settled = Some(1);
    threads.push(old);
    let (app, sent) = listing(120, 30, threads);
    for label in ["Write the notes", "Settled"] {
        let row = settled(&app).lines().position(|line| line.contains(label)).unwrap() as u16;
        app.click(7, row);
    }
    app.proxy().send(opened_as(notes(4))).unwrap();
    let opened = settled(&app);
    sent.borrow_mut().clear();
    app.press("down");
    shortcut(&app, "t a");

    let archive = request::Organize { thread: ThreadId(5), change: lithium_protocol::OrganizeAction::Archive };
    assert!(opened.contains("Write notes.txt"), "{opened}");
    assert_eq!(besides_visits(&sent.borrow()), [ClientMessage::Organize(archive)]);
}

#[test]
fn a_thread_opened_shows_only_if_it_is_still_the_one_the_user_waits_for() {
    let (app, sent) = listing(80, 24, threads());
    crate::testing::shortcut(&app, "v l");
    app.press("enter");
    for key in ["down", "enter"] {
        app.press(key);
    }
    app.proxy().send(thread_given(notes(4))).unwrap();
    let first = settled(&app);
    let mut fixing = Thread::new(ThreadId(2), "test", PROJECT);
    fixing.apply(&ThreadEvent::MessageWaiting {
        agent: None,
        item: ItemId(0),
        text: "Fix the flaky test".to_owned(),
        send_id: None,
        selection: None,
        attachments: Vec::new(),
        held: false,
        unattended: false,
        scheduled_task: None,
    });
    app.proxy().send(thread_given(fixing)).unwrap();
    let second = settled(&app);
    crate::testing::shortcut(&app, "v l");
    // Past the project of the site, above its thread.
    for key in ["down", "down", "down", "down", "enter"] {
        app.press(key);
    }
    app.press("escape");
    crate::testing::shortcut(&app, "v l");
    let mut deploying = Thread::new(ThreadId(3), "test", "/srv/site");
    deploying.apply(&ThreadEvent::MessageWaiting {
        agent: None,
        item: ItemId(0),
        text: "Deploy the site".to_owned(),
        send_id: None,
        selection: None,
        attachments: Vec::new(),
        held: false,
        unattended: false,
        scheduled_task: None,
    });
    app.proxy().send(thread_given(deploying)).unwrap();
    let after_going_back = settled(&app);

    let open = |id| ClientMessage::Open(request::Open { thread: ThreadId(id), held: None });
    assert_eq!(besides_leaving(&sent.borrow()), [open(4), open(2), open(3)]);
    assert!(lists(&first), "the thread chosen first showed:\n{first}");
    assert_eq!(rows(&second)[0], "Fix the flaky test · test working", "{second}");
    assert!(lists(&after_going_back), "{after_going_back}");
}

#[test]
fn new_in_the_list_shows_a_new_thread_where_the_thread_chosen_works_and_escape_goes_back() {
    let mut threads = threads();
    threads[2].agent = "claude".to_owned();
    let (app, sent) = listing(80, 24, threads);
    crate::testing::shortcut(&app, "v l");
    app.type_text("x");
    app.press("escape");
    let back = settled(&app);
    crate::testing::shortcut(&app, "v l");
    // Past the project of the site, above its thread.
    for _ in 0..4 {
        app.press("down");
    }
    crate::testing::shortcut(&app, "t n");
    let new = settled(&app);
    app.type_text("Deploy it");
    app.press("enter");
    crate::testing::shortcut(&app, "v l");
    crate::testing::shortcut(&app, "s q");

    assert_eq!(rows(&back)[0], "Earlier question · project · test idle", "{back}");
    assert!(boxed(&back).contains("Message the agent"), "a key typed in the list reached the message box:\n{back}");
    assert_eq!(rows(&new)[0], "new thread · site · test idle", "{new}");
    assert!(boxed(&new).contains("Message the agent"), "the key that chose the new thread typed in its box:\n{new}");
    assert_eq!(besides_leaving(&sent.borrow()), [start(Some("test"), "/srv/site")]);
    assert!(!app.is_quitting(), "quit lost the first message before the start was acknowledged");
}

#[test]
fn a_thread_that_cannot_be_opened_says_why_in_the_list_and_one_opened_before_still_shows() {
    let (app, sent) = listing(80, 24, threads());
    crate::testing::shortcut(&app, "v l");
    app.press("enter");
    app.proxy().send(refusing("this daemon has no thread 4")).unwrap();
    let refused = settled(&app);
    app.press("down");
    let moved = settled(&app);
    app.proxy().send(dropped()).unwrap();
    settled(&app);
    app.press("enter");
    let gone = settled(&app);
    app.press("down");
    app.press("enter");
    let shown = settled(&app);

    assert!(rows(&refused).contains(&"Cannot open it: this daemon has no thread 4".to_owned()), "{refused}");
    assert!(!moved.contains("Cannot open it"), "{moved}");
    assert_eq!(rows(&gone)[0], "Projects reconnecting", "{gone}");
    assert!(rows(&gone).contains(&"Cannot open it: the daemon cannot be reached".to_owned()), "{gone}");
    assert_eq!(unnamed(&sent.borrow()), [ClientMessage::Open(request::Open { thread: ThreadId(4), held: None })]);
    assert!(rows(&shown)[0].starts_with("Earlier question · project · test reconnecting"), "{shown}");
}

#[test]
fn search_shows_what_the_daemon_found_for_the_last_query_and_opens_a_message_match_at_find() {
    use lithium_protocol::{FoundMessage, FoundThread};
    let (app, sent) = listing(100, 24, threads());
    let found = |thread: u64| vec![FoundThread { thread: ThreadId(thread), hint: None }];
    let snippet = "I wrote the release notes for the site.";
    let marks = vec![lithium_protocol::MarkedSpan { start: 22, end: 27 }];
    let message = FoundMessage {
        thread: ThreadId(3),
        item: ItemId(1),
        user: false,
        snippet: snippet.to_owned(),
        marks,
        find: "notes".to_owned(),
    };

    let stale = FoundMessage { thread: ThreadId(2), snippet: "the notes, once".to_owned(), ..message.clone() };

    crate::testing::shortcut(&app, "f f");
    app.type_text("the");
    app.advance(search::PAUSE);
    app.type_text(" notes");
    app.advance(search::PAUSE);
    let asked: Vec<String> = unnamed(&sent.borrow())
        .into_iter()
        .filter_map(|sent| match sent {
            ClientMessage::Search(request::Search { query, .. }) => Some(query),
            _ => None,
        })
        .collect();
    let [first, last] = searched()[..] else { panic!("not searched twice: {asked:?}") };
    app.proxy().send(lithium_testing::reply(last, Ok(Found { threads: found(4), messages: vec![message] }))).unwrap();
    app.proxy().send(lithium_testing::reply(first, Ok(Found { threads: found(2), messages: vec![stale] }))).unwrap();
    let shown = settled(&app);
    app.press("down");
    app.press("enter");
    let mut site = earlier();
    site.id = ThreadId(3);
    site.items[1].text =
        "First the plan.\n\nI wrote the release notes for the site, and **more notes** after.".to_owned();
    app.proxy().send(thread_given(site)).unwrap();
    let opened = settled(&app);

    assert_eq!(asked, ["the", "the notes"]);
    assert!(in_order(&shown, &["Threads", "Write the notes", "In messages", "Deploy the site", snippet]), "{shown}");
    assert!(!shown.contains("Fix the flaky test"), "a late answer replaced the last:\n{shown}");
    assert_eq!(
        besides_leaving(&sent.borrow()).last(),
        Some(&ClientMessage::Open(request::Open { thread: ThreadId(3), held: None }))
    );
    assert!(rows(&opened).iter().any(|row| row == "Find notes 1/2"), "{opened}");
}

#[test]
fn a_click_on_what_a_dialog_dims_puts_the_dialog_away_and_replies_to_nothing() {
    let (app, sent) = questioned(120, 30, vec![library()]);
    let frame = settled(&app);
    let row = frame.lines().position(|line| line.contains("Luxon")).unwrap() as u16;
    sent.borrow_mut().clear();
    crate::testing::shortcut(&app, "f f");
    let dialog = settled(&app);
    app.click(110, row);
    let after = settled(&app);

    assert!(dialog.contains("Search commands"), "{dialog}");
    assert_eq!(unnamed(&sent.borrow()), Vec::new(), "a click through the dialog replied");
    assert!(!after.contains("Search commands") && after.contains("Which library?"), "{after}");
}

#[test]
fn search_does_not_open_a_different_thread_after_the_list_moves() {
    let (app, sent) = listing(100, 25, threads());
    crate::testing::shortcut(&app, "f f");
    app.type_text(">next thread");
    settled(&app);
    app.proxy().send(listed(summary(5, "/srv/site", "Another task", ThreadState::Idle))).unwrap();
    settled(&app);
    let before = sent.borrow().len();
    app.press("enter");
    settled(&app);
    assert!(thread_requests(&sent.borrow()[before..]).is_empty(), "{:?}", &sent.borrow()[before..]);
    crate::testing::shortcut(&app, "f f");
    app.type_text(">next thread");
    app.press("enter");
    settled(&app);
    assert_eq!(
        thread_requests(&sent.borrow()[before..]),
        [ClientMessage::Open(request::Open { thread: ThreadId(5), held: None })]
    );
}

#[test]
fn a_refused_palette_action_leaves_the_message_and_its_file_for_the_next_send() {
    let (app, sent) = screen_of_height(30);
    let directory = TestDirectory::new("handoff-draft");
    let file = directory.0.join("notes.txt");
    std::fs::write(&file, "Draft notes").unwrap();
    app.paste(&file.display().to_string());
    app.type_text("Continue");
    crate::testing::shortcut(&app, "f f");
    app.type_text(">handoff");
    app.press("enter");
    let request =
        request_of(|asked| matches!(asked, ClientMessage::Send(sent) if sent.text == lithium_client::handoff::REQUEST));
    app.proxy().send(lithium_testing::reply::<()>(request, Err(Failure::refused("Agent unavailable")))).unwrap();
    settled(&app);
    app.press("enter");

    let sent = sent.borrow();
    let deliveries: Vec<_> = sent
        .iter()
        .filter_map(|message| match message {
            ClientMessage::Send(send) => Some((send.text.as_str(), &send.attachments[..])),
            _ => None,
        })
        .collect();
    let [(lithium_client::handoff::REQUEST, []), ("Continue", [attachment])] = deliveries.as_slice() else {
        panic!("{deliveries:?}");
    };
    assert_eq!(whole(attachment).bytes.0, b"Draft notes");
}

#[test]
fn a_shortcut_acts_on_the_marked_thread_only_while_the_list_has_focus() {
    rebind(r#"[{"key":"ctrl+o","command":"terminal.leader"},{"key":"leader i","command":"thread.pin"}]"#);
    let (app, sent) = listing(100, 30, threads());
    app.feed(b"\x0fvl");
    choose(&app, "Deploy the site");
    app.feed(b"\x0fi");
    app.press("escape");
    app.feed(b"\x0fi");

    let pin =
        |thread| ClientMessage::Organize(request::Organize { thread, change: lithium_protocol::OrganizeAction::Pin });
    assert_eq!(besides_visits(&sent.borrow()), [pin(ThreadId(3)), pin(THREAD)]);
}

#[test]
fn a_command_from_help_still_acts_on_the_marked_thread() {
    let (app, sent) = listing(120, 30, threads());
    shortcut(&app, "v l");
    choose(&app, "Deploy the site");
    shortcut(&app, "s h");
    // Open Getting started and, from its second row, the shortcut menu, then pin the selected thread.
    app.press("enter");
    app.press("down");
    app.press("enter");
    app.press("t");
    app.press("p");

    let pin = request::Organize { thread: ThreadId(3), change: lithium_protocol::OrganizeAction::Pin };
    assert_eq!(besides_visits(&sent.borrow()), [ClientMessage::Organize(pin)]);
}
