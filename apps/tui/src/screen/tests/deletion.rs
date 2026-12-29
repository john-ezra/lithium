use super::*;

#[test]
fn deleting_a_thread_discards_its_input_and_unconfirmed_sends() {
    let (app, sent) = listing(80, 24, threads());
    app.type_text("Sent and not shown");
    app.press("enter");
    app.type_text("Typed for it");
    app.proxy().send(ThreadSaid::Gone(THREAD)).unwrap();
    app.proxy().send(WorkspaceUpdate::Unlisted { thread: THREAD }).unwrap();
    let gone = settled(&app);
    app.press("enter");
    assert!(!gone.contains("Earlier answer"), "{gone}");
    assert!(!boxed(&gone).contains("Typed for it") && !boxed(&gone).contains("Sent and not shown"), "{gone}");
    assert_eq!(unnamed(&sent.borrow()), [message(THREAD, "Sent and not shown")]);
}

#[test]
fn a_deleted_thread_is_opened_afresh_even_if_its_number_is_reused() {
    let (app, sent) = listing(80, 24, threads());
    app.type_text("Draft for the earlier thread");
    crate::testing::shortcut(&app, "v l");
    app.press("enter");
    app.proxy().send(thread_given(notes(4))).unwrap();
    settled(&app);
    app.proxy().send(ThreadSaid::Gone(THREAD)).unwrap();
    let gone = settled(&app);
    crate::testing::shortcut(&app, "v l");
    for _ in 0..2 {
        app.press("down");
    }
    app.press("enter");

    assert!(gone.contains("Write the notes"), "the thread shown changed:\n{gone}");
    let open = |id| ClientMessage::Open(request::Open { thread: ThreadId(id), held: None });
    assert_eq!(unnamed(&sent.borrow()), [open(4), open(1)]);
}

#[test]
fn a_deletion_confirmed_is_sent_and_answered_in_the_order_asked() {
    let (app, sent) = listing(80, 24, threads());
    crate::testing::shortcut(&app, "v l");
    crate::testing::shortcut(&app, "t d");
    app.press("right");
    app.press("enter");
    app.press("down");
    app.press("enter");
    app.proxy().send(WorkspaceUpdate::Unlisted { thread: ThreadId(4) }).unwrap();
    app.proxy().send(replying(|asked| matches!(asked, ClientMessage::Delete(_)), Ok(Deleted::default()))).unwrap();
    app.proxy().send(refusing("this daemon has no thread 2")).unwrap();
    let refused = settled(&app);

    let (delete, open) = (
        ClientMessage::Delete(request::Delete { thread: ThreadId(4), remove_worktree: false }),
        ClientMessage::Open(request::Open { thread: ThreadId(2), held: None }),
    );
    assert_eq!(unnamed(&sent.borrow()), [delete, open]);
    assert!(refused.contains("Cannot open it: this daemon has no thread 2"), "{refused}");
    assert!(!refused.contains("Write the notes"), "{refused}");
}

#[test]
fn nothing_is_deleted_by_a_number_from_before_the_link_came_back_until_the_daemon_lists_its_threads() {
    let (app, sent) = listing(80, 24, threads());
    crate::testing::shortcut(&app, "v l");
    app.proxy().send(dropped()).unwrap();
    app.proxy().send(Reconnected).unwrap();
    settled(&app);
    crate::testing::shortcut(&app, "t d");
    let waiting = settled(&app);
    app.press("right");
    app.press("enter");
    let sent_before = unnamed(&sent.borrow());
    let elsewhere = vec![summary(4, "/srv/other", "Another store's thread", ThreadState::Idle)];
    app.proxy()
        .send(WholeList {
            projects: projects_of(&elsewhere),
            remembered: Default::default(),
            agents: vec!["test".to_owned()],
            threads: elsewhere,
            choosing: Vec::new(),
            accounts: Vec::new(),
        })
        .unwrap();
    settled(&app);
    crate::testing::shortcut(&app, "t d");
    let asked = settled(&app);
    app.press("right");
    app.press("enter");

    assert!(waiting.contains("Not deleted, as the daemon had yet to list its threads again."), "{waiting}");
    assert!(
        !sent_before.contains(&ClientMessage::Delete(request::Delete { thread: ThreadId(4), remove_worktree: false })),
        "{sent_before:?}"
    );
    assert!(asked.contains("Delete “Another store's thread”?"), "{asked}");
    assert_eq!(
        sent.borrow().last(),
        Some(&ClientMessage::Delete(request::Delete { thread: ThreadId(4), remove_worktree: false }))
    );
}
