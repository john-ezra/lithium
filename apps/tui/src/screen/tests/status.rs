use super::*;

#[test]
fn the_bar_names_the_project_and_follows_the_branch_git_says_the_folder_is_on() {
    let list = || {
        let (agents, choosing, remembered) = (vec!["test".to_owned()], Vec::new(), Default::default());
        let projects = vec![Project { title: "Lithium".to_owned(), ..project(PROJECT) }];
        WholeList { agents, choosing, accounts: Vec::new(), remembered, projects, threads: threads() }
    };
    let (app, _) = screen();
    let unlisted = settled(&app);
    app.proxy().send(list()).unwrap();
    let unknown = settled(&app);
    let mut heads = Vec::new();
    for head in [Some(Head::Branch("main".to_owned())), Some(Head::Detached("1a2b3c4".to_owned())), None] {
        app.proxy().send(event(ThreadEvent::HeadChanged { head })).unwrap();
        heads.push(rows(&settled(&app))[0].clone());
    }
    let made = Thread {
        head: Some(Head::Branch("lithium-1".to_owned())),
        worktree: true,
        project: project_of(PROJECT),
        ..Thread::new(THREAD, "test", "/home/someone/.lithium/worktrees/project/lithium-1")
    };
    let (app, _) = showing(110, 10, made.clone());
    app.proxy().send(list()).unwrap();
    let in_worktree = rows(&settled(&app))[0].clone();
    let (app, _) = showing(110, 10, Thread { head: None, ..made });
    app.proxy().send(list()).unwrap();
    let worktree_gone = rows(&settled(&app))[0].clone();

    assert!(!rows(&unlisted)[0].contains("Lithium"), "{unlisted}");
    assert!(rows(&unknown)[0].contains("Lithium"), "{unknown}");
    assert!(heads[0].contains("main"), "{heads:?}");
    assert!(heads[1].contains("1a2b3c4") && !heads[1].contains("main"), "{heads:?}");
    assert!(!heads[2].contains("1a2b3c4") && !heads[2].contains("main"), "{heads:?}");
    assert!(in_worktree.contains("Lithium") && in_worktree.contains("lithium-1"), "{in_worktree}");
    assert!(worktree_gone.contains("worktree") && !worktree_gone.contains("lithium-1"), "{worktree_gone}");
}

#[test]
fn a_reason_from_outside_shows_cleaned_and_never_cuts_off_what_is_said_around_it() {
    let reason = "cut\roff\tby \x1b]0;payload\x07this";
    let (app, _) = screen();
    app.proxy().send(Disconnected { reason: reason.to_owned(), ..dropped() }).unwrap();
    let down = settled(&app);
    let (app, _) = listing(80, 24, threads());
    crate::testing::shortcut(&app, "v l");
    app.press("down");
    app.press("enter");
    app.proxy().send(refusing(reason)).unwrap();
    let list = settled(&app);

    for frame in [down, list] {
        assert!(frame.contains("off by this") && !frame.contains("payload"), "{frame}");
    }
}

fn in_session(settings: Settings, limits: Limits) -> Thread {
    let mut thread = Thread::new(THREAD, "claude", "/home/someone/Projects/Apps/Lithium");
    let text = "Fix the flaky test in the socket module".to_owned();
    thread.apply(&ThreadEvent::MessageWaiting {
        agent: None,
        item: ItemId(0),
        text,
        send_id: None,
        selection: None,
        attachments: Vec::new(),
        held: false,
        unattended: false,
        scheduled_task: None,
    });
    Thread { head: Some(Head::Branch("feat/session-information".to_owned())), settings, limits, ..thread }
}

fn claude_settings() -> Settings {
    Settings {
        model: Setting::new("claude-fable-5-2"),
        mode: Setting::new("accept edits"),
        runtime_mode: None,
        plan: false,
    }
}

#[test]
fn the_row_says_the_mode_the_session_moved_itself_into_until_a_message_waits_in_another() {
    let said = |words: &str, mode: RuntimeMode| Settings {
        model: Setting::new("claude-fable-5-2"),
        mode: Setting::new(words),
        runtime_mode: Some(mode),
        plan: false,
    };
    let supervised = Selection { mode: RuntimeMode::ApprovalRequired, ..Selection::default() };
    let thread = in_session(said("default", RuntimeMode::ApprovalRequired), Limits::NotYetKnown);
    let (app, _) = showing(100, 20, Thread { selection: Some(supervised), ..thread });
    let footer = |app: &TestApp| boxed(&settled(app)).lines().last().unwrap_or_default().to_owned();
    let before = footer(&app);

    let moved = said("accept edits", RuntimeMode::AutoAcceptEdits);
    app.proxy().send(event(ThreadEvent::SettingsChanged { settings: moved })).unwrap();
    let moved = footer(&app);
    let full_access = Selection { mode: RuntimeMode::FullAccess, ..Selection::default() };
    let waiting = ThreadEvent::MessageWaiting {
        agent: None,
        item: ItemId(1),
        text: "Then run the tests".to_owned(),
        send_id: None,
        selection: Some(full_access),
        attachments: Vec::new(),
        held: false,
        unattended: false,
        scheduled_task: None,
    };
    app.proxy().send(event(waiting)).unwrap();
    let chosen = footer(&app);

    assert!(before.contains("Supervised"), "{before}");
    assert!(moved.contains("Auto-accept edits") && !moved.contains("Supervised"), "{moved}");
    assert!(chosen.contains("Full access"), "{chosen}");
}

#[test]
fn a_short_limits_line_keeps_the_highest_usage_that_has_not_reset() {
    let windows = vec![
        heard(300, 74, 1800),
        heard_of(7 * 24 * 60, None, Some(75), None),
        heard_of(90, Some(Models::Opus), Some(100), Some(0)),
    ];
    let (app, _) = showing(16, 12, in_session(claude_settings(), Limits::Heard { windows }));

    let frame = settled(&app);

    assert!(frame.contains("7d 75%") && !frame.contains("100%"), "{frame}");
}

#[test]
fn a_limit_says_how_old_it_is_once_that_matters_and_its_reset_draws_nearer_as_time_passes() {
    let limits = Limits::Heard { windows: vec![heard(300, 12, 2 * 3600 + 900)] };
    let (app, _) = showing(100, 10, in_session(claude_settings(), limits));
    let mut shown = Vec::new();
    for later in [0, 20 * 60, 2 * 3600 + 900] {
        set_now(EPOCH + later);
        app.advance(AGES_EVERY);
        shown.push(settled(&app));
    }
    set_now(EPOCH);

    assert!(shown[0].contains("12%") && shown[0].contains("2h"), "{}", shown[0]);
    assert!(shown[1].contains("12%") && shown[1].contains("115m") && shown[1].contains("21m"), "{}", shown[1]);
    assert!(!shown[2].contains("12%") && shown[2].contains("reset"), "{}", shown[2]);
}
