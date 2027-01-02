use super::*;

#[test]
fn a_turn_that_ends_unseen_shows_done_until_its_thread_shows_and_one_marked_unread_stays_so() {
    let (app, sent) = listing(80, 24, vec![summary(1, PROJECT, "Earlier question", ThreadState::Idle)]);
    let seen = |turn| ClientMessage::Seen(request::Seen { thread: THREAD, turn });
    for message in [waiting(2, "Ping"), event(ThreadEvent::TurnStarted { message: ItemId(2), at: None })] {
        app.proxy().send(message).unwrap();
    }
    crate::testing::shortcut(&app, "v l");
    crate::testing::shortcut(&app, "f f");
    app.proxy().send(event(ThreadEvent::TurnCompleted { at: None })).unwrap();
    let unseen = summary(1, PROJECT, "Earlier question", ThreadState::Idle);
    let unseen = lithium_protocol::ThreadSummary { unseen: true, ..unseen };
    app.proxy().send(listed(unseen)).unwrap();
    settled(&app);
    app.press("escape");
    let covered = settled(&app);
    let while_covered = sent.borrow().clone();
    app.press("escape");
    let on_showing = unnamed(&sent.borrow());
    app.proxy().send(event(ThreadEvent::Seen { turn: Some(ItemId(2)) })).unwrap();
    crate::testing::shortcut(&app, "v l");
    crate::testing::shortcut(&app, "t u");
    app.proxy().send(event(ThreadEvent::Seen { turn: None })).unwrap();
    app.press("escape");
    settled(&app);

    assert!(rows(&covered).iter().any(|row| row.contains("done Earlier question")), "{covered}");
    assert!(!while_covered.contains(&seen(ItemId(2))), "seen while the list covered it");
    assert_eq!(on_showing.last(), Some(&seen(ItemId(2))), "{on_showing:?}");
    let marked = &sent.borrow()[on_showing.len()..];
    assert_eq!(marked, [ClientMessage::MarkUnread(request::MarkUnread { thread: THREAD })], "the mark did not stay");
}

fn build_listing(confirmed: u64, state: ThreadState, current: bool) -> GroupUpdate {
    let mut thread = summary(1, "/build", "Deploy", state);
    thread.activity.input_item = (state == ThreadState::Asking).then_some(ItemId(confirmed));
    GroupUpdate::Catalogue {
        listings: vec![lithium_protocol::CachedListing {
            machine: "Build".into(),
            confirmed,
            current,
            projects: vec![project("/build")],
            repositories: vec![],
            scratch: None,
            threads: vec![thread],
        }],
    }
}

#[test]
fn a_remote_approval_rings_only_when_the_owner_reports_it_through_the_hub() {
    let (app, machines, _) = among(104, 24, thread_page(earlier()), &["Desk", "Build"], |_| Machine::HERE);
    let owner = machines.named("Build").unwrap();
    in_settings(&app, &["This machine", "Interface"]);
    choose_value(&app, "Thread notifications", "Sound only");
    (0..3).for_each(|_| app.press("escape"));
    let member = |name: &str, connected, other_links| Member {
        name: name.into(),
        addresses: Vec::new(),
        access: MachineAccess::STANDALONE,
        off: false,
        connected,
        other_links: Some(other_links),
        last_connected: None,
    };
    let group = |online: bool| {
        GroupUpdate::Machines(Box::new(lithium_protocol::MachinesListed {
            hub: "Desk".into(),
            members: vec![
                member("Desk", true, if online { vec!["Build".into()] } else { vec![] }),
                member("Build", false, if online { vec!["Desk".into()] } else { vec![] }),
            ],
            ..Default::default()
        }))
    };
    let report = |update| {
        app.proxy().send(update).unwrap();
        settled(&app);
    };
    report(group(true));
    report(build_listing(1, ThreadState::Working, true));
    report(build_listing(2, ThreadState::Asking, true));
    assert_eq!(notifications(), ["bell"]);

    app.proxy().send(FromMachine { machine: owner, said: dropped() }).unwrap();
    settled(&app);
    report(build_listing(2, ThreadState::Asking, true));
    assert!(notifications().is_empty(), "the same approval rang again after a failed direct connection");

    report(group(false));
    report(build_listing(2, ThreadState::Asking, false));
    report(group(true));
    report(build_listing(2, ThreadState::Asking, false));
    report(build_listing(3, ThreadState::Idle, true));
    assert!(notifications().is_empty(), "an approval answered during the outage rang again");

    report(build_listing(4, ThreadState::Working, true));
    report(group(false));
    report(build_listing(5, ThreadState::Asking, false));
    report(group(true));
    report(build_listing(5, ThreadState::Asking, false));
    assert!(notifications().is_empty(), "a cached request rang before the owner confirmed it");
    report(build_listing(5, ThreadState::Asking, true));
    assert_eq!(notifications(), ["bell"]);
    report(build_listing(5, ThreadState::Asking, false));
    report(build_listing(5, ThreadState::Asking, true));
    assert!(notifications().is_empty(), "the same request rang again when reconfirmed");
    report(build_listing(5, ThreadState::Asking, false));
    report(build_listing(6, ThreadState::Asking, true));
    assert_eq!(notifications(), ["bell"], "a different request from the same thread was silent");
}

#[test]
fn an_approval_reported_through_the_hub_survives_losing_the_direct_view() {
    let (app, machines, _) = among(104, 24, thread_page(earlier()), &["Build"], |_| Machine::HERE);
    let owner = machines.named("Build").unwrap();
    in_settings(&app, &["This machine", "Interface"]);
    choose_value(&app, "Thread notifications", "Sound only");
    (0..3).for_each(|_| app.press("escape"));
    let direct = WholeList {
        projects: vec![project("/build")],
        threads: vec![summary(1, "/build", "Deploy", ThreadState::Working)],
        ..Default::default()
    };
    app.proxy().send(FromMachine { machine: owner, said: direct }).unwrap();
    settled(&app);
    app.proxy().send(build_listing(2, ThreadState::Asking, true)).unwrap();
    settled(&app);
    assert!(notifications().is_empty());
    app.proxy().send(FromMachine { machine: owner, said: dropped() }).unwrap();
    settled(&app);
    assert_eq!(notifications(), ["bell"]);
}

#[test]
fn the_user_is_told_of_each_thread_that_comes_to_want_them_as_they_chose() {
    let (app, _) = listing(80, 24, threads());
    crate::testing::shortcut(&app, "v l");
    let unseen = |summary| lithium_protocol::ThreadSummary { unseen: true, ..summary };
    app.proxy().send(listed(unseen(summary(2, PROJECT, "Fix the flaky test", ThreadState::Idle)))).unwrap();
    settled(&app);
    let while_off = notifications();
    app.proxy().send(listed(summary(2, PROJECT, "Fix the flaky test", ThreadState::Working))).unwrap();
    in_settings(&app, &["This machine", "Interface"]);
    choose_value(&app, "Thread notifications", "Notifications with sound");
    (0..3).for_each(|_| app.press("escape"));
    app.event(opentui::input::Event::Focus(false));
    app.proxy().send(listed(unseen(summary(2, PROJECT, "Fix the flaky test", ThreadState::Idle)))).unwrap();
    app.proxy().send(listed(unseen(summary(9, PROJECT, "Arrived done", ThreadState::Idle)))).unwrap();
    settled(&app);
    let unfocused = notifications();
    app.event(opentui::input::Event::Focus(true));
    app.proxy().send(listed(summary(2, PROJECT, "Fix the flaky test", ThreadState::Asking))).unwrap();
    settled(&app);

    assert_eq!(while_off, Vec::<String>::new());
    assert_eq!(unfocused, ["bell", "Thread completed: Fix the flaky test"]);
    assert_eq!(notifications(), ["bell"]);
}

#[test]
fn a_child_on_another_machine_that_asks_is_told_of_on_its_parents_page() {
    let (app, machines, _) = among(100, 24, thread_page(earlier()), &["mini"], |_| Machine::HERE);
    let mini = machines.named("mini").unwrap();
    let list = |threads: Vec<ThreadSummary>| {
        let (agents, choosing, remembered) = (vec!["test".to_owned()], Vec::new(), Default::default());
        let projects = projects_of(&threads);
        WholeList { agents, choosing, accounts: Vec::new(), remembered, projects, threads }
    };
    let on_mini = vec![RemoteChild { machine: "mini".to_owned(), member: None, thread: ThreadId(1) }];
    let parent = summary(THREAD.0, PROJECT, "Earlier question", ThreadState::Working);
    app.proxy().send(list(vec![ThreadSummary { remote_children: on_mini, ..parent }])).unwrap();
    let far = vec![summary(1, "/Users/someone/app", "Port the app", ThreadState::Asking)];
    app.proxy().send(FromMachine { machine: mini, said: list(far) }).unwrap();
    let shown = settled(&app);

    assert!(shown.contains("another thread is asking"), "{shown}");
}
