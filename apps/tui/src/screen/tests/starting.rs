use super::*;

#[test]
fn the_check_as_the_interface_opens_reaches_only_the_machines_the_user_chose() {
    use lithium_client::link::MachinesReply;
    use lithium_client::settings::Scope;
    use lithium_protocol::machines::{Channel, MachinesAnswer, MachinesRequest, ReleaseAction, ReleaseStatus};

    let state = TestDirectory::new("startup-checks");
    let keep = |kept: &str| std::fs::write(state.0.join("interface.json"), kept).unwrap();
    // Whether this machine was checked, and whether the group was asked for its machines.
    let reached = || {
        next_interface(Interface::in_state(&state.0));
        let (app, _) = screen();
        app.advance(STARTUP_CHECK_AFTER);
        let asked = |action| MachinesRequest::Release { machine: None, action };
        if let Some((request, _)) = machine_requests().into_iter().find(|(_, q)| *q == asked(ReleaseAction::Status)) {
            let status =
                ReleaseStatus { installed: vec![], running: "1.0.0".into(), channel: Channel::Dev, update: None };
            app.proxy().send(MachinesReply { request, answer: Ok(MachinesAnswer::Release { status }) }).unwrap();
            settled(&app);
        }
        let asked_of = |wanted: MachinesRequest| machine_requests().iter().any(|(_, q)| *q == wanted);
        (asked_of(asked(ReleaseAction::Check)), asked_of(MachinesRequest::List))
    };

    keep(r#"{"update_channel":"dev"}"#);
    let unset = reached();
    assert!(Interface::in_state(&state.0).set_startup_check(Some(Scope::Machine)));
    let machine = reached();
    assert!(Interface::in_state(&state.0).set_startup_check(None));
    let off = reached();
    // As an interface from before the choice had three values keeps it.
    keep(r#"{"check_updates_on_startup":true}"#);
    let earlier = reached();
    assert_eq!([unset, machine, off, earlier], [(false, false), (true, false), (false, false), (true, true)]);
}

/// Once the page has asked where the folder stands, as it does every so often.
fn head_read(app: &TestApp, standing: GitStanding) {
    app.advance(HEADS_EVERY);
    app.proxy().send(replying(|asked| matches!(asked, ClientMessage::Head(_)), Ok(standing))).unwrap();
    settled(app);
}

fn in_repository(app: &TestApp) {
    head_read(app, GitStanding::At(Head::Branch("main".to_owned())));
    let main = lithium_protocol::Branch { name: "main".to_owned(), remote: None, current: true, default: true };
    let listed = BranchList::Listed { branches: vec![main] };
    app.proxy().send(replying(|asked| matches!(asked, ClientMessage::Branches(_)), Ok(listed))).unwrap();
    settled(app);
}

fn start_in_worktree(branch: Option<&str>, base: Option<&str>) -> ClientMessage {
    let worktree = Some(NewWorktree { branch: branch.map(str::to_owned), base: base.map(str::to_owned) });
    ClientMessage::Start(request::Start {
        agent: Some("test".to_owned()),
        selection: None,
        folder: PROJECT.to_owned(),
        worktree,
        first: None,
        send_id: unnamed_id(),
    })
}

fn choice(frame: &str) -> String {
    let top = box_top(frame).unwrap_or_else(|| panic!("no box:\n{frame}"));
    frame.lines().nth(top - 1).unwrap().split_whitespace().collect::<Vec<_>>().join(" ")
}

#[test]
fn a_new_thread_starts_with_its_first_message_which_the_daemon_is_sent_once_the_thread_has_started() {
    let (app, sent) = new_thread(Some("test"), PROJECT);
    let new = settled(&app);
    app.type_text("Hello");
    app.press("enter");
    let started_asked = settled(&app);
    app.type_text("And then");
    app.press("enter");
    crate::testing::shortcut(&app, "v l");
    let held = settled(&app);
    let sent_starting = unnamed(&sent.borrow());
    app.proxy().send(thread_given(Thread::new(ThreadId(7), "test", PROJECT))).unwrap();
    let hello = ThreadEvent::MessageWaiting {
        agent: None,
        item: ItemId(0),
        text: "Hello".to_owned(),
        send_id: None,
        selection: None,
        attachments: Vec::new(),
        held: false,
        unattended: false,
        scheduled_task: None,
    };
    app.proxy().send(event_of(ThreadId(7), hello)).unwrap();
    let started_thread = settled(&app);
    app.press("enter");

    assert_eq!(rows(&new)[0], "new thread · test idle", "{new}");
    assert_eq!(sent_starting, [start(Some("test"), PROJECT)]);
    assert_eq!(rows(&started_asked)[0], "new thread · test starting", "{started_asked}");
    assert!(!boxed(&started_asked).contains("Hello"), "the first message stayed in the box:\n{started_asked}");
    assert!(boxed(&held).contains("And then"), "the page was left as it started:\n{held}");
    assert_eq!(rows(&started_thread)[0], "Hello · test working", "{started_thread}");
    let send = |text: &str| message(ThreadId(7), text);
    assert_eq!(unnamed(&sent.borrow())[1..], [send("Hello"), send("And then")]);
}

#[test]
fn what_is_typed_and_attached_while_a_new_thread_starts_is_that_threads_and_no_later_new_threads() {
    let (app, sent) = new_thread(Some("test"), PROJECT);
    let directory = TestDirectory::new("starting");
    let shot = directory.0.join("shot.png");
    std::fs::write(&shot, b"\x89PNG pixels").unwrap();
    app.type_text("Hello");
    app.press("enter");
    app.type_text("And then");
    app.paste(&shot.display().to_string());
    app.proxy().send(thread_given(Thread::new(ThreadId(7), "test", PROJECT))).unwrap();
    settled(&app);
    app.press("enter");
    let sent_then = unnamed(&sent.borrow()).last().cloned();
    crate::testing::shortcut(&app, "v l");
    crate::testing::shortcut(&app, "t n");
    let new = settled(&app);

    let Some(ClientMessage::Send(request::Send { thread, text, attachments, .. })) = sent_then else {
        panic!("{sent_then:?}")
    };
    let names: Vec<_> = attachments.iter().map(|file| file.name.as_str()).collect();
    assert_eq!((thread, text.as_str(), &names[..]), (ThreadId(7), "And then", &["shot.png"][..]));
    assert!(!new.contains("And then") && !new.contains("shot.png"), "{new}");
}

#[test]
fn a_new_thread_started_while_a_fork_is_answered_is_sent_its_first_message() {
    let (app, sent) = screen();
    crate::testing::shortcut(&app, "t f");
    app.press("enter");
    crate::testing::shortcut(&app, "t n");
    app.type_text("Hello");
    app.press("enter");
    app.proxy().send(thread_given(Thread::new(ThreadId(8), "test", PROJECT))).unwrap();
    settled(&app);
    app.proxy().send(thread_given(Thread::new(ThreadId(7), "test", PROJECT))).unwrap();
    settled(&app);

    let sent = unnamed(&sent.borrow());
    let messages: Vec<&ClientMessage> =
        sent.iter().filter(|sent| matches!(sent, ClientMessage::Send(request::Send { .. }))).collect();
    assert_eq!(messages, [&message(ThreadId(7), "Hello")]);
}

#[test]
fn a_new_thread_that_names_no_agent_shows_the_daemons_first_once_the_daemon_has_named_it() {
    let (app, sent) = new_thread(None, PROJECT);
    let no_agent = settled(&app);
    let agents = vec!["claude".to_owned(), "test".to_owned()];
    app.proxy()
        .send(WholeList {
            projects: projects_of(&threads()),
            remembered: Default::default(),
            agents,
            threads: threads(),
            choosing: Vec::new(),
            accounts: Vec::new(),
        })
        .unwrap();
    let named = settled(&app);
    app.type_text("Hello");
    app.press("enter");

    assert_eq!(rows(&no_agent)[0], "new thread idle", "{no_agent}");
    assert_eq!(rows(&named)[0], "new thread · project · claude idle", "{named}");
    assert_eq!(unnamed(&sent.borrow())[..], [start(Some("claude"), PROJECT)]);
}

#[test]
fn a_new_thread_the_daemon_will_not_start_says_why_and_keeps_its_first_message() {
    let (app, sent) = new_thread(Some("nope"), PROJECT);
    app.type_text("Hello");
    app.press("enter");
    app.type_text("And then");
    app.proxy().send(refusing("this daemon has no agent nope")).unwrap();
    let refused = settled(&app);
    app.press("enter");

    assert!(refused.contains("Cannot start the thread: this daemon has no agent nope"), "{refused}");
    assert!(in_order(&boxed(&refused), &["Hello", "And then"]), "the first message is lost:\n{refused}");
    assert_eq!(rows(&refused)[0], "new thread · nope idle", "{refused}");
    assert_eq!(unnamed(&sent.borrow()), [start(Some("nope"), PROJECT), start(Some("nope"), PROJECT)]);

    let (app, _) = new_thread(Some("test"), PROJECT);
    app.type_text("Hello");
    app.press("enter");
    app.proxy().send(Disconnected { outage: Outage::Refused, ..dropped() }).unwrap();
    settled(&app);
    crate::testing::shortcut(&app, "v l");
    let gone = settled(&app);
    app.press("escape");
    let back = settled(&app);
    let gone_shows = gone.contains("No projects yet");
    assert!(gone_shows, "the list does not show once the start cannot be answered:\n{gone}");
    assert!(rows(&back).join(" ").contains("may or may not have it"), "{back}");
    assert!(boxed(&back).contains("Hello"), "the first message is lost:\n{back}");
}

#[test]
fn alt_w_starts_the_new_thread_in_a_new_worktree_on_the_branch_typed() {
    let (app, sent) = new_thread(Some("test"), PROJECT);
    in_repository(&app);
    let folder_itself = settled(&app);
    crate::testing::shortcut(&app, "g w");
    let chosen = settled(&app);
    app.type_text("feat/login");
    let named = settled(&app);
    app.press("enter");
    app.type_text("Hello");
    let typing = settled(&app);
    app.press("enter");
    let starting = settled(&app);

    assert_eq!(rows(&starting)[0], "new thread · test starting", "{starting}");
    assert_eq!(choice(&starting), "in a new worktree on branch feat/login", "{starting}");
    assert!(!folder_itself.contains("worktree on"), "{folder_itself}");
    assert_eq!(choice(&chosen), "in a new worktree on branch named by the daemon", "{chosen}");
    assert_eq!(choice(&named), "in a new worktree on branch feat/login", "{named}");
    assert!(boxed(&typing).contains("Hello"), "the message was not typed in its box:\n{typing}");
    assert_eq!(unnamed(&sent.borrow()), [start_in_worktree(Some("feat/login"), Some("main"))]);
}

#[test]
fn a_worktree_branch_left_empty_is_the_daemons_to_name_and_alt_w_again_takes_the_worktree_away() {
    let (app, sent) = new_thread(Some("test"), PROJECT);
    in_repository(&app);
    crate::testing::shortcut(&app, "g w");
    app.type_text("  ");
    app.press("tab");
    app.type_text("Hello");
    app.press("enter");
    let (folder_itself, sent_without) = new_thread(Some("test"), PROJECT);
    crate::testing::shortcut(&folder_itself, "g w");
    folder_itself.type_text("feat/login");
    crate::testing::shortcut(&folder_itself, "g w");
    folder_itself.type_text("Hello");
    let typing = settled(&folder_itself);
    folder_itself.press("enter");

    assert_eq!(unnamed(&sent.borrow()), [start_in_worktree(None, Some("main"))]);
    assert!(!typing.contains("worktree on"), "{typing}");
    assert!(boxed(&typing).contains("Hello"), "{typing}");
    assert_eq!(unnamed(&sent_without.borrow()), [start(Some("test"), PROJECT)]);
}

/// Started in the folder itself, the thread's work would land in the user's own checkout unasked.
#[test]
fn a_new_worktree_chosen_before_git_answers_goes_with_the_first_message_whatever_git_says() {
    for standing in [GitStanding::Unsaid, GitStanding::Outside] {
        let (app, sent) = new_thread(Some("test"), PROJECT);
        crate::testing::shortcut(&app, "g w");
        app.press("tab");
        app.type_text("Hello");
        head_read(&app, standing.clone());
        settled(&app);
        app.press("enter");

        assert_eq!(unnamed(&sent.borrow()), [start_in_worktree(None, None)], "{standing:?}");
    }
}

#[test]
fn a_start_in_a_worktree_the_daemon_refuses_keeps_its_choice_and_a_new_thread_starts_without_one() {
    let (app, sent) = new_thread(Some("test"), PROJECT);
    in_repository(&app);
    crate::testing::shortcut(&app, "g w");
    app.type_text("main");
    app.press("tab");
    app.type_text("Hello");
    app.press("enter");
    let reason = "the repository has a branch named main already".to_owned();
    app.proxy().send(refusing(reason)).unwrap();
    let refused = settled(&app);
    crate::testing::shortcut(&app, "v l");
    crate::testing::shortcut(&app, "t n");
    let new = settled(&app);

    assert_eq!(choice(&refused), "in a new worktree on branch main", "{refused}");
    assert!(refused.contains("Cannot start the thread: the repository has a branch named main already"), "{refused}");
    assert!(boxed(&refused).contains("Hello"), "{refused}");
    assert!(!new.contains("worktree on"), "{new}");
    assert_eq!(unnamed(&sent.borrow()), [start_in_worktree(Some("main"), Some("main"))]);
}

#[test]
fn a_thread_chosen_in_the_search_while_a_new_thread_starts_leaves_its_first_message_to_reach_it() {
    let (app, sent) = listing(100, 24, vec![summary(1, PROJECT, "Earlier question", ThreadState::Idle)]);
    crate::testing::shortcut(&app, "v l");
    crate::testing::shortcut(&app, "t n");
    in_repository(&app);
    crate::testing::shortcut(&app, "g w");
    app.type_text("feat/login");
    app.press("tab");
    let pasted = "x".repeat(32 * 1024);
    app.paste(&pasted);
    app.type_text("Hello");
    app.press("enter");
    palette_open(&app, "Earlier question", 1);
    app.proxy().send(thread_given(Thread::new(ThreadId(9), "test", PROJECT))).unwrap();
    settled(&app);

    let Some(ClientMessage::Send(request::Send { thread, text, attachments, .. })) = unnamed(&sent.borrow()).pop()
    else {
        panic!("the first message was not sent")
    };
    assert_eq!((thread, text.as_str(), attachments.len()), (ThreadId(9), "Hello", 1));
    assert_eq!(attachments[0].bytes, Bytes(pasted.into_bytes()));
}

/// A thread made on a branch other than the one the box shows looks right until the user finds their work there.
#[test]
fn a_new_worktree_starts_on_the_branch_its_box_shows_after_its_page_comes_back_from_a_thread_let_go() {
    let (app, sent) = listing(100, 24, vec![summary(1, PROJECT, "Earlier question", ThreadState::Idle)]);
    crate::testing::shortcut(&app, "v l");
    crate::testing::shortcut(&app, "t n");
    in_repository(&app);
    crate::testing::shortcut(&app, "g w");
    app.type_text("feat/login");
    palette_open(&app, "Earlier question", 1);
    app.proxy().send(thread_given(Thread::new(ThreadId(1), "test", PROJECT))).unwrap();
    settled(&app);
    app.proxy().send(ThreadSaid::Gone(ThreadId(1))).unwrap();
    settled(&app);
    crate::testing::shortcut(&app, "g w");
    let shown = choice(&settled(&app));
    app.press("tab");
    app.type_text("Hello");
    app.press("enter");

    let sent = unnamed(&sent.borrow()).pop();
    let branch = shown.strip_prefix("in a new worktree on branch ").unwrap_or_else(|| panic!("{shown}"));
    let named = (branch != "named by the daemon").then_some(branch);
    assert_eq!(sent, Some(start_in_worktree(named, Some("main"))), "the box showed {shown:?}");
}

#[test]
fn a_thread_started_in_a_worktree_and_let_go_becomes_a_new_thread_without_the_worktree_choice() {
    let (app, sent) = new_thread(Some("test"), PROJECT);
    in_repository(&app);
    crate::testing::shortcut(&app, "g w");
    app.type_text("feat/login");
    app.press("tab");
    app.type_text("Hello");
    app.press("enter");
    app.proxy().send(thread_given(Thread::new(THREAD, "test", PROJECT))).unwrap();
    settled(&app);
    back(&app, Vec::new());
    app.proxy().send(refusing("this daemon has no thread 1")).unwrap();
    let let_go = settled(&app);
    app.type_text("Again");
    app.press("enter");

    assert!(!let_go.contains("worktree on"), "{let_go}");
    assert_eq!(unnamed(&sent.borrow()).last(), Some(&start(Some("test"), PROJECT)));
}

#[test]
fn a_new_installation_keeps_the_first_draft_unsent_until_permissions_are_confirmed() {
    use lithium_protocol::Account;

    // Dismissing Welcome and opening past it with an agent named both leave the choice owed.
    for named in [None, Some("codex")] {
        let state = TestDirectory::new(if named.is_some() { "first-draft-named" } else { "first-draft" });
        let launch = |enabled| {
            next_interface(Interface::in_state(&state.0));
            let (app, sent) = starting(100, 26, StartPage::Home { agent: named.map(str::to_owned) });
            let account = Account {
                id: "codex".into(),
                provider: "codex".into(),
                enabled,
                isolated: false,
                preferences: Vec::new(),
                missing_programs: Vec::new(),
                name: "Codex".into(),
                arguments: None,
                through: None,
                limits: Limits::NoSource { pool: None },
                pooled: None,
            };
            let agents: Vec<_> = enabled.then(|| account.id.clone()).into_iter().collect();
            let list =
                WholeList { agents: agents.clone(), choosing: agents, accounts: vec![account], ..WholeList::default() };
            app.proxy()
                .send(GroupUpdate::Reachability {
                    needs_kind: false,
                    kind: MachineKind::Both,
                    by: None,
                    lan: None,
                    listening: Vec::new(),
                })
                .unwrap();
            app.proxy().send(list.with_scratch("/scratch")).unwrap();
            settled(&app);
            (app, sent)
        };
        if named.is_none() {
            let (app, _) = launch(false);
            app.press("escape");
            drop(app);
        }

        let (app, sent) = launch(true);
        app.type_text("Check the project");
        let unsent = || !sent.borrow().iter().any(|m| matches!(m, ClientMessage::Start(_) | ClientMessage::Send(_)));
        app.press("enter");
        settled(&app);
        assert!(unsent());
        app.press("escape");
        app.press("enter");
        settled(&app);
        assert!(unsent());
        app.press("enter");
        app.proxy().send(replying(|m| matches!(m, ClientMessage::SetDefaultMode(_)), Ok(()))).unwrap();
        settled(&app);
        assert!(unsent());
        app.press("enter");
        let thread = Thread { selection: Some(Selection::default()), ..Thread::new(THREAD, "codex", "/scratch/first") };
        app.proxy().send(thread_given(thread)).unwrap();
        settled(&app);
        let sent = sent.borrow();
        let message = sent.iter().find_map(|m| match m {
            ClientMessage::Send(send) => Some((send.text.as_str(), send.selection.as_ref()?.mode)),
            _ => None,
        });
        assert_eq!(message, Some(("Check the project", RuntimeMode::ApprovalRequired)));
    }
}
