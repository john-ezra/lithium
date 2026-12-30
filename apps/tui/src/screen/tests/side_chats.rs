use super::*;

/// Rows are joined as [`wrapped`] broke them: between words, or after a slash.
fn under_bar(frame: &str) -> String {
    // Skips the session row, which for these threads says only that the limits are not yet known.
    let session = |row: &&str| row.trim().starts_with("limits:");
    let rows: Vec<&str> = frame.lines().skip(1).skip_while(session).take_while(|row| !row.trim().is_empty()).collect();
    let rows: Vec<String> = rows.iter().take_while(|row| !row.contains('┃')).map(|row| row.trim().to_owned()).collect();
    rows.join(" ").replace("/ ", "/")
}

#[test]
fn a_side_chat_command_starts_a_side_chat_while_an_approval_waits() {
    let (app, sent) = screen_of_height(30);
    let asks = ThreadEvent::Asked {
        item: ItemId(4),
        text: WRITE.to_owned(),
        call: Some(ItemId(3)),
        input: None,
        takes: AcceptedAnswers { session: false, words: true },
        at: None,
    };
    for message in [
        waiting(2, "Take notes"),
        event(ThreadEvent::TurnStarted { message: ItemId(2), at: None }),
        started(3, ItemKind::ToolCall, WRITE),
        event(asks),
    ] {
        app.proxy().send(message).unwrap();
    }
    settled(&app);

    app.type_text("/side Which file is it?");
    app.press("enter");

    let sent = sent.borrow();
    assert!(
        sent.iter().any(|message| matches!(message, ClientMessage::SideChat(request::SideChat { thread: THREAD, .. })))
    );
    assert!(!sent.iter().any(|message| matches!(message, ClientMessage::Answer(request::Answer { .. }))), "{sent:?}");
}

fn side_chat_opened(app: &TestApp) {
    let from = ForkedFrom { thread: THREAD, turn: Some(ItemId(0)), title: "Side chat".to_owned(), side_chat: true };
    let side_chat = Thread {
        id: ThreadId(2),
        started_by: None,
        forked_from: Some(from),
        turns: Vec::new(),
        items: Vec::new(),
        ended: None,
        seen: None,
        ..earlier()
    };
    app.proxy().send(thread_given(side_chat)).unwrap();
    settled(app);
}

#[test]
fn marking_a_side_chat_read_acknowledges_its_reply_without_a_sidebar_entry() {
    let (app, sent) = screen_of_height(30);
    crate::testing::shortcut(&app, "c n");
    let from = ForkedFrom { thread: THREAD, turn: Some(ItemId(0)), title: "Side chat".to_owned(), side_chat: true };
    let chat = Thread { forked_from: Some(from), ..asked_in(2, PROJECT, "Which file?") };
    app.proxy().send(thread_given(chat)).unwrap();
    settled(&app);
    sent.borrow_mut().clear();

    crate::testing::shortcut(&app, "f f");
    app.type_text(">thread.toggleRead");
    app.press("enter");

    let sent = sent.borrow();
    let marks = sent.iter().filter(|message| matches!(message, ClientMessage::Seen(_) | ClientMessage::MarkUnread(_)));
    assert_eq!(
        marks.cloned().collect::<Vec<_>>(),
        [ClientMessage::Seen(request::Seen { thread: ThreadId(2), turn: ItemId(0) })]
    );
}

#[test]
fn a_late_command_list_cannot_switch_a_marked_side_question_to_a_handoff() {
    let (app, sent) = screen_of_height(30);
    app.type_text("/");
    app.press("up");
    let commands = vec![lithium_protocol::Command { name: "compact".into(), description: None, hint: None }];
    app.proxy()
        .send(replying(
            |asked| matches!(asked, ClientMessage::Commands(_)),
            Ok(lithium_protocol::CommandList::Listed { commands, skills: vec![] }),
        ))
        .unwrap();
    settled(&app);
    app.press("enter");
    app.type_text("Which file?");
    app.press("enter");

    let requests = sent.borrow();
    assert!(requests.iter().any(|msg| matches!(msg, ClientMessage::SideChat(_))), "{requests:?}");
    assert!(!requests.iter().any(|msg| matches!(msg, ClientMessage::Send(_))), "{requests:?}");
}

#[test]
fn opening_a_side_chat_keeps_the_draft_and_its_file_in_the_parent() {
    let (app, sent) = screen_of_height(30);
    let directory = TestDirectory::new("side-parent");
    let file = directory.0.join("notes.txt");
    std::fs::write(&file, "For the parent").unwrap();
    app.paste(&file.display().to_string());
    app.type_text("Continue");
    crate::testing::shortcut(&app, "c n");
    side_chat_opened(&app);
    app.type_text("An aside");
    app.press("enter");
    crate::testing::shortcut(&app, "w j");
    app.press("enter");
    let sent = sent.borrow();
    let deliveries: Vec<_> = sent
        .iter()
        .filter_map(|message| match message {
            ClientMessage::Send(send) => Some((send.thread, send.text.as_str(), &send.attachments[..])),
            _ => None,
        })
        .collect();
    let [(ThreadId(2), "An aside", []), (THREAD, "Continue", [attachment])] = deliveries.as_slice() else {
        panic!("{deliveries:?}");
    };
    assert_eq!(whole(attachment).bytes.0, b"For the parent");
}

/// What the side chat's pane shows of [`side_chat_with_a_message`], and nothing else does.
const FIRST: &str = "Which file is it?";

/// A side chat beside the thread shown, with the keys, whose first message waits.
fn side_chat_with_a_message() -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
    let (app, sent) = screen_of_height(30);
    app.type_text("/side Which file is it?");
    app.press("enter");
    side_chat_opened(&app);
    let first = sent.borrow().iter().find_map(|message| match message {
        ClientMessage::Send(request::Send { thread: ThreadId(2), send_id, .. }) => Some(*send_id),
        _ => None,
    });
    let waits = ThreadEvent::MessageWaiting {
        agent: None,
        item: ItemId(1),
        text: "Which file is it?".to_owned(),
        send_id: Some(first.expect("the side chat is sent its first message")),
        selection: None,
        attachments: Vec::new(),
        held: false,
        unattended: false,
        scheduled_task: None,
    };
    app.proxy().send(event_of(ThreadId(2), waits)).unwrap();
    (app, sent)
}

#[test]
fn an_attachment_sent_alone_in_a_side_chat_goes_only_to_that_chat() {
    let (app, sent) = side_chat_with_a_message();
    settled(&app);
    sent.borrow_mut().clear();
    let directory = TestDirectory::new("side-attachment");
    let file = directory.0.join("notes.txt");
    std::fs::write(&file, "For the side chat").unwrap();

    app.paste(&file.display().to_string());
    app.press("enter");
    crate::testing::shortcut(&app, "w j");
    app.type_text("Continue");
    app.press("enter");

    let sent = sent.borrow();
    let deliveries: Vec<_> = sent
        .iter()
        .filter_map(|message| match message {
            ClientMessage::Send(send) => Some((send.thread, send.text.as_str(), &send.attachments[..])),
            _ => None,
        })
        .collect();
    let [(ThreadId(2), "", [attachment]), (THREAD, "Continue", [])] = deliveries.as_slice() else {
        panic!("{deliveries:?}");
    };
    assert_eq!(whole(attachment).bytes.0, b"For the side chat");
}

/// A message the user sent a side chat is their work, which closing its pane before the side chat has run would
/// delete.
#[test]
fn closing_a_side_chat_whose_message_waits_keeps_it() {
    let (app, sent) = side_chat_with_a_message();
    let open = settled(&app);

    app.press("escape");
    let closed = settled(&app);

    assert!(open.contains(FIRST) && !closed.contains(FIRST), "{open}\n{closed}");
    let deleted = sent.borrow().iter().any(|message| matches!(message, ClientMessage::Delete(request::Delete { .. })));
    assert!(!deleted, "{:?}", sent.borrow());
}

/// A pane whose thread was left would go on showing a conversation that no longer changes.
#[test]
fn a_side_chat_is_followed_while_its_pane_shows_and_left_once_the_pane_closes() {
    let (app, sent) = side_chat_with_a_message();
    let left = || sent.borrow().contains(&leaving(ThreadId(2)));
    let (kind, text) = (ItemKind::AssistantText, "It is main.rs.".to_owned());
    for event in [
        ThreadEvent::TurnStarted { message: ItemId(1), at: None },
        ThreadEvent::ItemStarted { item: ItemId(2), kind, text, at: None },
    ] {
        app.proxy().send(event_of(ThreadId(2), event)).unwrap();
    }
    let beside = settled(&app);
    let left_beside = left();
    app.press("escape");
    settled(&app);

    assert!(beside.contains("It is main.rs.") && !left_beside, "{:?}\n{beside}", sent.borrow());
    assert!(left(), "{:?}", sent.borrow());
}

#[test]
fn side_chat_deletion_defaults_to_keep() {
    let (app, sent) = side_chat_with_a_message();
    let deleted =
        || sent.borrow().iter().any(|message| matches!(message, ClientMessage::Delete(request::Delete { .. })));

    crate::testing::shortcut(&app, "c d");
    let asked = settled(&app);
    app.press("enter");
    let kept = settled(&app);
    let unasked = deleted();
    crate::testing::shortcut(&app, "c d");
    app.press("right");
    app.press("enter");
    let closed = settled(&app);

    assert!(asked.contains("Delete this side chat?"), "{asked}");
    assert!(!unasked && kept.contains(FIRST), "{:?}\n{kept}", sent.borrow());
    let delete = ClientMessage::Delete(request::Delete { thread: ThreadId(2), remove_worktree: false });
    assert!(sent.borrow().contains(&delete), "{:?}", sent.borrow());
    assert!(!closed.contains(FIRST), "{closed}");
}

/// The costly fault is the user's words, or a deletion, reaching another conversation: a daemon back on other state
/// holds another under the side chat's number, so its pane closes as the page says why, and neither the daemon coming
/// back again nor the page coming back to the thread opens it.
#[test]
fn a_side_chat_whose_number_names_another_conversation_once_the_daemon_is_back_closes_for_good() {
    let (app, sent) = screen_of_height(30);
    app.type_text("/side Which file is it?");
    app.press("enter");
    let from = ForkedFrom { thread: THREAD, turn: Some(ItemId(0)), title: "Side chat".to_owned(), side_chat: true };
    let side_chat = Thread {
        id: ThreadId(2),
        started_by: Some(SendId::new().unwrap()),
        forked_from: Some(from),
        turns: Vec::new(),
        items: Vec::new(),
        ended: None,
        seen: None,
        ..earlier()
    };
    app.proxy().send(thread_given(side_chat)).unwrap();
    settled(&app);
    let other =
        || Thread { started_by: Some(SendId::new().unwrap()), ..asked_in(2, "/srv/other", "Another store's question") };
    let back = || {
        app.proxy().send(dropped()).unwrap();
        app.proxy().send(Reconnected).unwrap();
        app.proxy().send(opened_as(other())).unwrap();
        app.proxy().send(thread_given(earlier())).unwrap();
        settled(&app)
    };
    crate::testing::shortcut(&app, "c d");
    let closed = back();
    app.press("right");
    app.press("enter");
    crate::testing::shortcut(&app, "w j");
    app.type_text("Meant for the side chat");
    app.press("enter");
    back();
    for place in ["t n", "v b"] {
        crate::testing::shortcut(&app, place);
        settled(&app);
    }
    app.proxy().send(opened_as(other())).unwrap();
    let returned = settled(&app);

    let why = "The daemon no longer has the thread “Side chat”: what it holds as thread 2 is another conversation";
    assert!(under_bar(&closed).contains(why), "{closed}");
    assert!(rows(&returned)[0].starts_with("Earlier question"), "{returned}");
    for frame in [&closed, &returned] {
        assert!(!frame.contains("Side chat ·") && !frame.contains("Its answer"), "{frame}");
    }
    let reached = |sent: &ClientMessage| match sent {
        ClientMessage::Send(request::Send { thread, .. }) | ClientMessage::Delete(request::Delete { thread, .. }) => {
            *thread == ThreadId(2)
        }
        _ => false,
    };
    let words = sent.borrow().iter().filter(|sent| reached(sent)).count();
    assert_eq!(words, 1, "only the side chat's first message, before the daemon went: {:?}", sent.borrow());
}

#[test]
fn editing_and_steering_a_side_chats_queue_leaves_both_drafts_in_their_own_boxes() {
    let (app, sent) = side_chat_with_a_message();
    let side = ThreadId(2);
    app.proxy().send(event_of(side, ThreadEvent::TurnStarted { message: ItemId(1), at: None })).unwrap();
    app.proxy()
        .send(event_of(
            side,
            ThreadEvent::MessageWaiting {
                agent: None,
                item: ItemId(2),
                text: "Next".to_owned(),
                send_id: None,
                selection: None,
                attachments: Vec::new(),
                held: false,
                unattended: false,
                scheduled_task: None,
            },
        ))
        .unwrap();
    settled(&app);
    sent.borrow_mut().clear();
    crate::testing::shortcut(&app, "w j");
    app.type_text("Parent draft");
    crate::testing::shortcut(&app, "w j");
    app.type_text("Side draft");
    crate::testing::shortcut(&app, "m e");
    app.type_text(" step");
    crate::testing::shortcut(&app, "m e");
    crate::testing::shortcut(&app, "m s");
    crate::testing::shortcut(&app, "m q");
    crate::testing::shortcut(&app, "w j");
    app.press("enter");

    assert_eq!(
        thread_requests(&unnamed(&sent.borrow())),
        [
            ClientMessage::EditWaiting(request::EditWaiting {
                thread: side,
                item: ItemId(2),
                text: "Next step".to_owned()
            }),
            ClientMessage::SendNow(request::SendNow { thread: side, item: ItemId(2), turn: ItemId(1) }),
            message(side, "Side draft"),
            message(THREAD, "Parent draft"),
        ]
    );
}

#[test]
fn a_side_chat_keeps_the_edit_and_the_draft_when_a_waiting_message_starts_running() {
    let (app, sent) = side_chat_with_a_message();
    let side = ThreadId(2);
    settled(&app);
    app.type_text("Another thought");
    crate::testing::shortcut(&app, "m e");
    app.type_text(" Include the path.");
    app.proxy().send(event_of(side, ThreadEvent::TurnStarted { message: ItemId(1), at: None })).unwrap();
    settled(&app);
    crate::testing::shortcut(&app, "m q");

    assert!(sent.borrow().iter().any(|request| matches!(request, ClientMessage::Send(send)
        if send.thread == side && send.text.contains("Include the path.") && send.text.contains("Another thought")
    )));
}

#[test]
fn searching_a_side_chat_never_sends_or_changes_its_draft() {
    let (app, sent) = screen_of_height(30);
    crate::testing::shortcut(&app, "c n");
    side_chat_opened(&app);

    app.type_text("A draft");
    crate::testing::shortcut(&app, "f t");
    app.type_text("needle");
    app.press("enter");
    app.press("escape");
    app.type_text(" to send");
    app.press("enter");

    let sends: Vec<_> = unnamed(&sent.borrow()).into_iter().filter(|m| matches!(m, ClientMessage::Send(_))).collect();
    assert_eq!(sends, [message(ThreadId(2), "A draft to send")]);
}

#[test]
fn an_unconfirmed_queue_edit_returns_to_the_side_chat_when_the_link_drops() {
    let (app, sent) = side_chat_with_a_message();
    settled(&app);
    app.type_text("Old thought");
    crate::testing::shortcut(&app, "m e");
    app.type_text(" My correction");
    app.press("enter");
    assert!(sent.borrow().iter().any(|m| matches!(m, ClientMessage::EditWaiting(_))));

    app.proxy().send(dropped()).unwrap();
    let frame = settled(&app);
    assert!(frame.contains("My correction") && frame.contains("Old thought"), "{frame}");
}

/// The costly fault is a goal, a rewind, or a fork of the main thread where the side chat had the keys: its prompt goes
/// to the wrong agent, or its conversation is gone.
#[test]
fn what_is_asked_of_a_side_chat_with_the_keys_is_asked_of_it_and_not_of_the_main_thread() {
    let (app, sent) = screen_of_height(30);
    crate::testing::shortcut(&app, "c n");
    let from = ForkedFrom { thread: THREAD, turn: Some(ItemId(0)), title: "Side chat".to_owned(), side_chat: true };
    let chat = Thread { forked_from: Some(from), rewinds: true, ..asked_in(2, PROJECT, "Which file?") };
    app.proxy().send(thread_given(chat)).unwrap();
    settled(&app);
    sent.borrow_mut().clear();

    app.type_text("/goal Find the file");
    app.press("enter");
    crate::testing::shortcut(&app, "t f");
    settled(&app);
    app.press("enter");
    crate::testing::shortcut(&app, "m r");
    settled(&app);
    for key in ["enter", "right", "enter"] {
        app.press(key);
    }
    settled(&app);

    let asked: Vec<_> = sent
        .borrow()
        .iter()
        .filter_map(|message| match message {
            ClientMessage::Send(send) => Some((send.thread, "goal")),
            ClientMessage::Fork(fork) => Some((fork.thread, "fork")),
            ClientMessage::Rewind(rewind) => Some((rewind.thread, "rewind")),
            _ => None,
        })
        .collect();
    let side = ThreadId(2);
    assert_eq!(asked, [(side, "goal"), (side, "fork"), (side, "rewind")], "{:?}", sent.borrow());
}

#[test]
fn reconnect_uses_the_focused_side_chats_own_login() {
    let (app, sent) = showing(112, 35, Thread { agent: "claude".into(), ..earlier() });
    let account = |id: &str| lithium_protocol::Account {
        id: id.into(),
        provider: "claude".into(),
        enabled: true,
        isolated: id != "claude",
        preferences: vec![],
        missing_programs: vec![],
        name: id.into(),
        arguments: Some(String::new()),
        through: None,
        limits: Limits::NoSource { pool: None },
        pooled: None,
    };
    let agents = vec!["claude".into(), "work".into()];
    app.proxy()
        .send(WholeList {
            agents: agents.clone(),
            choosing: agents,
            accounts: vec![account("claude"), account("work")],
            ..WholeList::default()
        })
        .unwrap();
    settled(&app);
    crate::testing::shortcut(&app, "c n");
    let side_chat = Thread {
        id: ThreadId(2),
        agent: "work".into(),
        started_by: None,
        forked_from: Some(ForkedFrom {
            thread: THREAD,
            turn: Some(ItemId(0)),
            title: "Side chat".to_owned(),
            side_chat: true,
        }),
        turns: Vec::new(),
        items: Vec::new(),
        ended: None,
        seen: None,
        ..earlier()
    };
    app.proxy().send(thread_given(side_chat)).unwrap();
    settled(&app);
    crate::testing::shortcut(&app, "a s");
    settled(&app);
    let sent = sent.borrow();
    let logins: Vec<_> = sent
        .iter()
        .filter_map(|message| match message {
            ClientMessage::ProviderLogin(asked) => Some(asked.agent.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(logins, ["work"]);
}
