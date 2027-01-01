use super::*;

#[test]
fn a_typed_message_goes_to_the_daemon_whole_and_the_box_empties() {
    let (app, sent) = screen();

    app.type_text("What is two plus two?");
    app.press("enter");

    assert_eq!(unnamed(&sent.borrow()), [message(THREAD, "What is two plus two?")]);
    assert!(!app.render().text().contains("What is two plus two?"));
}

#[test]
fn a_pasted_path_and_a_long_paste_are_attached_to_the_message_sent() {
    let (app, sent) = screen();
    let directory = TestDirectory::new("attaching");
    let shot = directory.0.join("a shot.png");
    std::fs::write(&shot, b"\x89PNG pixels").unwrap();
    let long = "x".repeat(32 * 1024);

    // Windows pastes a dropped path with a space in double quotes.
    let shot_pasted =
        if cfg!(windows) { format!("\"{}\"", shot.display()) } else { shot.display().to_string().replace(' ', "\\ ") };
    app.paste(&shot_pasted);
    app.paste(&long);
    app.type_text("Look");
    app.press("enter");

    let image = Upload {
        name: "a shot.png".to_owned(),
        media_type: "image/png".to_owned(),
        bytes: Bytes(b"\x89PNG pixels".to_vec()),
        pasted: false,
    };
    let text = Upload {
        name: "pasted-text.txt".to_owned(),
        media_type: "text/plain".to_owned(),
        bytes: Bytes(long.into_bytes()),
        pasted: true,
    };
    let ClientMessage::Send(request::Send { text: typed, attachments, .. }) = &unnamed(&sent.borrow())[0] else {
        panic!()
    };
    assert_eq!((typed.as_str(), &attachments[..]), ("[Image 1] Look", &[image.into(), text.into()][..]));
}

#[test]
fn removing_a_draft_image_sends_only_the_other_files_with_the_text() {
    let (app, sent) = screen();
    let directory = TestDirectory::new("remove-image");
    for (name, contents) in [("notes.txt", "notes"), ("private.png", "private"), ("share.png", "share")] {
        let file = directory.0.join(name);
        std::fs::write(&file, contents).unwrap();
        app.paste(&format!("\"{}\"", file.display()));
    }
    app.type_text("Look");
    crate::testing::shortcut(&app, "m o");
    for key in ["left", "backspace", "enter"] {
        app.press(key);
    }

    let sent = sent.borrow();
    let [ClientMessage::Send(send)] = sent.as_slice() else { panic!("{sent:?}") };
    let files: Vec<_> = send.attachments.iter().map(|file| whole(file).bytes.0.as_slice()).collect();
    // The text placed both images as they were attached, and what is left of it names the one that stays.
    assert_eq!((send.text.as_str(), files), ("[Image 1] Look", vec![b"notes".as_slice(), b"share".as_slice()]));
}

#[test]
fn up_recalls_the_prompts_sent_newest_first_and_never_replaces_what_is_typed() {
    let mut thread = earlier();
    thread.apply(&ThreadEvent::MessageWaiting {
        agent: None,
        item: ItemId(2),
        text: "Second".to_owned(),
        send_id: None,
        selection: None,
        attachments: Vec::new(),
        held: false,
        unattended: false,
        scheduled_task: None,
    });
    thread.apply(&ThreadEvent::TurnStarted { message: ItemId(2), at: None });
    let (app, sent) = showing(80, 20, thread);

    for key in ["up", "up", "down", "enter"] {
        app.press(key);
    }
    app.type_text("A draft");
    for key in ["up", "enter", "up", "down"] {
        app.press(key);
    }
    app.type_text("Fresh");
    app.press("enter");

    let texts = ["Second", "A draft", "Fresh"];
    // The turn the second message opened still runs, so each goes into it.
    assert_eq!(unnamed(&sent.borrow()), texts.map(|text| message_into(THREAD, text, ItemId(2))));
}

#[test]
fn enter_in_an_open_menu_mentions_the_file_and_sends_nothing() {
    let (app, sent) = screen();
    app.type_text("Read @mai");
    let request = request_of(
        |sent| matches!(sent, ClientMessage::Files(request::Files { folder, query }) if folder == "/home/someone/project" && query == "mai"),
    );
    let entries = vec![FileEntry { path: "src/main.rs".to_owned(), folder: false }];
    app.proxy().send(lithium_testing::reply(request, Ok(FileMatches { entries, truncated: false }))).unwrap();
    settled(&app);

    app.press("enter");
    let sends = |sent: &[ClientMessage]| {
        unnamed(sent)
            .into_iter()
            .filter(|sent| matches!(sent, ClientMessage::Send(request::Send { .. })))
            .collect::<Vec<_>>()
    };
    assert_eq!(sends(&sent.borrow()), []);
    app.type_text("please");
    app.press("enter");

    assert_eq!(sends(&sent.borrow()), [message(THREAD, "Read [main.rs](src/main.rs) please")]);
}

#[test]
fn returning_to_a_draft_after_visiting_another_machine_keeps_its_input_and_destination() {
    let (app, machines, sent) = among(100, 24, thread_page(earlier()), &["mini"], |_| Machine::HERE);
    let mini = machines.named("mini").unwrap();
    for (machine, title) in [(Machine::HERE, "Local notes"), (mini, "Remote notes")] {
        let threads = vec![summary(1, PROJECT, title, ThreadState::Idle)];
        let said = WholeList {
            agents: vec!["test".to_owned()],
            choosing: Vec::new(),
            accounts: Vec::new(),
            remembered: Default::default(),
            projects: projects_of(&threads),
            threads,
        };
        app.proxy().send(FromMachine { machine, said }).unwrap();
    }
    settled(&app);
    crate::testing::shortcut(&app, "v l");
    choose(&app, "Remote notes");
    crate::testing::shortcut(&app, "t n");
    app.type_text("An idea for later");
    crate::testing::shortcut(&app, "v l");
    choose(&app, "Local notes");
    app.press("enter");
    app.proxy().send(FromMachine { machine: Machine::HERE, said: thread_given(earlier()) }).unwrap();
    let left = settled(&app);
    assert!(!boxed(&left).contains("An idea for later"), "{left}");
    crate::testing::shortcut(&app, "v l");
    choose(&app, "An idea for later");
    app.press("enter");
    let back = settled(&app);
    assert!(boxed(&back).contains("An idea for later"), "{back}");
    app.press("enter");
    let starts = sent
        .borrow()
        .iter()
        .filter_map(|(on, message)| match message {
            ClientMessage::Start(_) => Some(*on),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(starts, [mini]);
}

#[test]
fn going_back_to_a_thread_shows_at_once_what_happened_while_away_and_what_was_typed_for_it() {
    let (app, sent) = listing(80, 24, threads());
    app.type_text("Half a thought");
    crate::testing::shortcut(&app, "v l");
    app.press("enter");
    app.proxy().send(thread_given(notes(4))).unwrap();
    let opened = settled(&app);
    app.type_text("For the notes");
    for message in [
        waiting(2, "While away"),
        event(ThreadEvent::TurnStarted { message: ItemId(2), at: None }),
        started(3, ItemKind::AssistantText, "Answered while away"),
    ] {
        app.proxy().send(message).unwrap();
    }
    let away = settled(&app);
    crate::testing::shortcut(&app, "v l");
    for key in ["down", "down", "enter"] {
        app.press(key);
    }
    let back = settled(&app);
    crate::testing::shortcut(&app, "v l");
    app.press("enter");
    let again = settled(&app);

    let look = |id| ClientMessage::Look(request::Look { thread: ThreadId(id) });
    assert_eq!(
        unnamed(&sent.borrow()),
        [ClientMessage::Open(request::Open { thread: ThreadId(4), held: None }), look(1), look(4)]
    );
    assert!(!opened.contains("Half a thought"), "what was typed for one thread shows in another:\n{opened}");
    assert!(!away.contains("Answered while away"), "{away}");
    assert_eq!(rows(&back)[0], "Earlier question · project · test working", "{back}");
    assert!(in_order(&back, &["Earlier answer", "While away", "Answered while away"]), "{back}");
    assert!(boxed(&back).contains("Half a thought") && !back.contains("For the notes"), "{back}");
    assert_eq!(rows(&again)[0], "Write the notes · test asking", "{again}");
    assert!(boxed(&again).contains("For the notes") && !again.contains("Half a thought"), "{again}");
}

#[test]
fn quit_protects_a_draft_outside_the_current_thread_and_cannot_repeat_through() {
    let (app, _) = listing(100, 28, threads());
    app.type_text("Keep this thought");
    crate::testing::shortcut(&app, "t j");
    app.proxy().send(thread_given(notes(4))).unwrap();
    settled(&app);
    crate::testing::shortcut(&app, "s q");
    crate::testing::shortcut(&app, "s q");
    app.press("enter");
    assert!(!app.is_quitting());
    crate::testing::shortcut(&app, "v b");
    assert!(boxed(&settled(&app)).contains("Keep this thought"));
    crate::testing::shortcut(&app, "f f");
    app.type_text(">quit");
    app.press("enter");
    assert!(!app.is_quitting());
    app.press("down");
    app.press("enter");
    assert!(app.is_quitting());
}

#[test]
fn a_threads_draft_outlasts_switching_to_it_from_a_thread_with_a_pane_open() {
    let (app, _) = listing(200, 30, threads());
    app.type_text("Half a thought");
    crate::testing::shortcut(&app, "v l");
    app.press("enter");
    app.proxy().send(thread_given(notes(4))).unwrap();
    settled(&app);
    app.type_text("For the notes");
    crate::testing::shortcut(&app, "g c");
    crate::testing::shortcut(&app, "v b");
    let back = beside_details(&settled(&app), 200);
    crate::testing::shortcut(&app, "v f");
    let forward = beside_details(&settled(&app), 200);

    assert!(boxed(&back).contains("Half a thought") && !back.contains("For the notes"), "{back}");
    assert!(boxed(&forward).contains("For the notes") && !forward.contains("Half a thought"), "{forward}");
}

#[test]
fn an_edit_of_a_waiting_message_outlasts_opening_another_thread_and_is_kept_once_the_message_has_gone() {
    let others = vec![
        summary(1, PROJECT, "Earlier question", ThreadState::Idle),
        summary(2, PROJECT, "Fix the flaky test", ThreadState::Idle),
    ];
    let (app, sent) = listing(100, 24, others);
    for message in
        [waiting(2, "Ping"), event(ThreadEvent::TurnStarted { message: ItemId(2), at: None }), waiting(3, "Queued")]
    {
        app.proxy().send(message).unwrap();
    }
    settled(&app);
    let away_and_back = |app: &TestApp, meanwhile: Option<ThreadEvent>| {
        palette_open(app, "Fix the flaky test", 2);
        app.proxy().send(thread_given(Thread::new(ThreadId(2), "test", PROJECT))).unwrap();
        if let Some(meanwhile) = meanwhile {
            app.proxy().send(event(meanwhile)).unwrap();
        }
        settled(app);
        palette_open(app, "Earlier question", 1);
        settled(app)
    };
    app.type_text("draft");
    crate::testing::shortcut(&app, "m e");
    app.type_text(", changed");
    let back = away_and_back(&app, None);
    app.press("enter");
    let saved = settled(&app);
    crate::testing::shortcut(&app, "m e");
    app.type_text(" again");
    let gone = away_and_back(&app, Some(ThreadEvent::Steered { message: ItemId(3), at: None }));

    assert!(in_order(&back, &["Queued", "editing"]) && boxed(&back).contains("Queued, changed"), "{back}");
    assert!(boxed(&saved).contains("draft") && !saved.contains("editing"), "{saved}");
    let edited = ClientMessage::EditWaiting(request::EditWaiting {
        thread: THREAD,
        item: ItemId(3),
        text: "Queued, changed".to_owned(),
    });
    assert!(sent.borrow().contains(&edited), "the edit was not saved");
    assert!(gone.contains("no longer waits") && in_order(&boxed(&gone), &["Queued again", "draft"]), "{gone}");
    assert!(!gone.contains("editing"), "the edit outlived its message:\n{gone}");
}
