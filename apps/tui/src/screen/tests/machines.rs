use super::*;

#[test]
fn a_title_on_another_machine_opens_there_even_when_its_thread_number_matches_the_one_shown() {
    let (app, machines, sent) = among(100, 24, thread_page(earlier()), &["mini"], |_| Machine::HERE);
    let mini = machines.named("mini").unwrap();
    let threads = vec![summary(1, "/Users/someone/app", "Port the app", ThreadState::Idle)];
    let projects = projects_of(&threads);
    let list = WholeList { projects, threads, ..Default::default() };
    app.proxy().send(FromMachine { machine: mini, said: list }).unwrap();
    settled(&app);
    crate::testing::shortcut(&app, "f f");
    app.type_text("Port the app");
    app.advance(search::PAUSE);
    let frame = settled(&app);
    app.press("enter");
    assert_eq!(
        sent.borrow().last(),
        Some(&(mini, ClientMessage::Open(request::Open { thread: THREAD, held: None }))),
        "{frame}"
    );
}

#[test]
fn two_machines_threads_show_together_each_acted_on_at_its_own_machine_and_one_down_leaves_the_other() {
    let (app, machines, sent) = among(100, 24, thread_page(earlier()), &["mini"], |_| Machine::HERE);
    let mini = machines.named("mini").unwrap();
    let list = |projects, threads| {
        let (agents, choosing, remembered) = (vec!["test".to_owned()], Vec::new(), Default::default());
        WholeList { agents, choosing, accounts: Vec::new(), remembered, projects, threads }
    };
    app.proxy().send(list(projects_of(&threads()), threads())).unwrap();
    let far = vec![summary(1, "/Users/someone/app", "Port the app", ThreadState::Asking)];
    app.proxy().send(FromMachine { machine: mini, said: list(projects_of(&far), far) }).unwrap();
    crate::testing::shortcut(&app, "v l");
    let both = settled(&app);
    choose(&app, "Port the app");
    app.press("enter");
    let opening = sent.borrow().last().cloned();
    let far_thread =
        Thread { folder: "/Users/someone/app".to_owned(), project: project_of("/Users/someone/app"), ..earlier() };
    app.proxy().send(FromMachine { machine: mini, said: thread_given(far_thread) }).unwrap();
    let far_page = settled(&app);
    app.proxy().send(FromMachine { machine: mini, said: dropped() }).unwrap();
    crate::testing::shortcut(&app, "v l");
    let one_down = settled(&app);
    choose(&app, "Fix the flaky test");
    app.press("enter");

    assert!(both.contains(" 2 asking"), "{both}");
    assert!(rows(&both).iter().any(|row| row.contains("Earlier question")), "{both}");
    assert!(rows(&both).iter().any(|row| row.contains("Port the app")), "{both}");
    assert_eq!(opening, Some((mini, ClientMessage::Open(request::Open { thread: THREAD, held: None }))));
    assert!(rows(&far_page)[0].ends_with("on mini · idle"), "{far_page}");
    assert!(one_down.contains("mini reconnecting") && one_down.contains(" 1 asking"), "{one_down}");
    assert_eq!(
        sent.borrow().last(),
        Some(&(Machine::HERE, ClientMessage::Open(request::Open { thread: ThreadId(2), held: None })))
    );
}

/// In the page's own machine and folder the work would land in the wrong place, and a wider mode than chosen would
/// let the agent act unasked.
#[test]
fn a_new_thread_moved_to_another_machine_starts_there_in_that_machines_folder_and_mode() {
    let cases = [
        ("a p", "Supervised", (RuntimeMode::ApprovalRequired, false)),
        ("a p", "Propose a plan", (RuntimeMode::AutoAcceptEdits, true)),
        ("a m", "first", (RuntimeMode::AutoAcceptEdits, false)),
    ];
    for (opens, named, runs_in) in cases {
        let start = StartPage::New { agent: None, folder: "/home/someone/lithium".to_owned() };
        let (app, machines, sent) = among(80, 24, start, &["mini"], |_| Machine::HERE);
        let mini = machines.named("mini").unwrap();
        let list = |agent: &str, folder: &str| {
            let (agents, remembered) = (vec![agent.to_owned()], Default::default());
            let threads = vec![summary(1, folder, "Fix the list", ThreadState::Idle)];
            let projects = projects_of(&threads);
            WholeList { choosing: agents.clone(), agents, accounts: Vec::new(), remembered, projects, threads }
        };
        app.proxy().send(FromMachine { machine: Machine::HERE, said: list("test", "/home/someone/lithium") }).unwrap();
        app.proxy().send(FromMachine { machine: mini, said: list("other", "/Users/someone/lithium") }).unwrap();
        let new_threads = WorkspaceUpdate::NewThreads { mode: RuntimeMode::AutoAcceptEdits, agent: None };
        app.proxy().send(FromMachine { machine: mini, said: new_threads }).unwrap();
        settled(&app);
        for (machine, request) in repositories_asked() {
            let home = if machine == mini { "/Users/someone" } else { "/home/someone" };
            let project = project_of(&format!("{home}/lithium"));
            let projects =
                vec![ProjectRepository { project, repository: Some("github.com/someone/lithium".to_owned()) }];
            let said = lithium_testing::reply(request, Ok(projects));
            app.proxy().send(FromMachine { machine, said }).unwrap();
        }
        crate::testing::shortcut(&app, opens);
        if opens == "a m" {
            let model = |id: &str| lithium_protocol::Model {
                id: id.to_owned(),
                name: id.to_owned(),
                description: String::new(),
                project: None,
            };
            let models = ModelList::Listed {
                models: vec![model("first"), model("second")],
                options: Default::default(),
                default: Some("second".to_owned()),
                resolved: Default::default(),
            };
            app.proxy().send(models_offered("test", models)).unwrap();
        }
        // The cursor moves a line a press, so as many presses each way as there are lines reach any of them.
        let on = || settled(&app).lines().any(|line| line.contains("› ") && line.contains(named));
        for key in ["up", "down"] {
            for _ in 0..8 {
                if !on() {
                    app.press(key);
                }
            }
        }
        assert!(on(), "{}", settled(&app));
        app.press("enter");
        app.type_text("Port it");
        crate::testing::shortcut(&app, "p m");
        app.press("down");
        app.press("enter");
        let moved = settled(&app);
        sent.borrow_mut().clear();
        app.press("enter");
        let thread = Thread { selection: Some(Selection::default()), ..Thread::new(THREAD, "other", "/Users/someone") };
        app.proxy().send(FromMachine { machine: mini, said: thread_given(thread) }).unwrap();
        settled(&app);

        assert!(boxed(&moved).contains("Port it"), "{moved}");
        let started = sent.borrow().iter().find_map(|(machine, message)| match message {
            ClientMessage::Start(request::Start { folder, .. }) => Some((*machine, folder.clone())),
            _ => None,
        });
        assert_eq!(started, Some((mini, "/Users/someone/lithium".to_owned())));
        let modes: Vec<_> = sent
            .borrow()
            .iter()
            .filter_map(|(machine, message)| match message {
                ClientMessage::Send(request::Send { selection, .. }) => {
                    Some((*machine, selection.as_ref().map(|chosen| (chosen.mode, chosen.plan))))
                }
                _ => None,
            })
            .collect();
        assert_eq!(modes, [(mini, Some(runs_in))], "chosen: {named}");
    }
}

/// A project with no thread has no folder in the list, so the headline is the way to it, and what was typed must
/// go with the thread to that project's machine and folder.
#[test]
fn a_new_thread_moved_to_another_machines_project_from_its_headline_starts_there_with_what_was_typed() {
    let start = StartPage::New { agent: None, folder: "/home/someone/lithium".to_owned() };
    let (app, machines, sent) = among(80, 24, start, &["mini"], |_| Machine::HERE);
    let mini = machines.named("mini").unwrap();
    let list = |projects, threads| {
        let (agents, remembered) = (vec!["test".to_owned()], Default::default());
        WholeList { choosing: agents.clone(), agents, accounts: Vec::new(), remembered, projects, threads }
    };
    let here = vec![summary(1, "/home/someone/lithium", "Fix the list", ThreadState::Idle)];
    app.proxy().send(FromMachine { machine: Machine::HERE, said: list(projects_of(&here), here) }).unwrap();
    app.proxy()
        .send(FromMachine { machine: mini, said: list(vec![project("/Users/someone/notes")], Vec::new()) })
        .unwrap();
    settled(&app);
    app.type_text("Write it down");
    crate::testing::shortcut(&app, "p p");
    app.type_text("not");
    app.press("enter");
    settled(&app);
    sent.borrow_mut().clear();
    app.press("enter");
    let thread = Thread::new(THREAD, "test", "/Users/someone/notes");
    app.proxy().send(FromMachine { machine: mini, said: thread_given(thread) }).unwrap();
    settled(&app);

    let sent = sent.borrow();
    let started = sent.iter().find_map(|(machine, message)| match message {
        ClientMessage::Start(request::Start { folder, .. }) => Some((*machine, folder.as_str())),
        _ => None,
    });
    assert_eq!(started, Some((mini, "/Users/someone/notes")));
    let said = sent.iter().find_map(|(machine, message)| match message {
        ClientMessage::Send(request::Send { text, .. }) => Some((*machine, text.as_str())),
        _ => None,
    });
    assert_eq!(said, Some((mini, "Write it down")));
}

#[test]
fn the_issues_of_one_machine_neither_show_nor_act_on_another_machines_thread_of_the_same_number() {
    use lithium_protocol::{Binding, IssueRow, LinearAnswer, LinearAsk, LinearStatus, TeamIssues};
    let (app, machines, sent) = among(100, 24, thread_page(earlier()), &["mini"], |_| Machine::HERE);
    let mini = machines.named("mini").unwrap();
    let list = |projects, threads| {
        let (agents, choosing, remembered) = (vec!["test".to_owned()], Vec::new(), Default::default());
        WholeList { agents, choosing, accounts: Vec::new(), remembered, projects, threads }
    };
    app.proxy().send(list(projects_of(&threads()), threads())).unwrap();
    let far = vec![summary(1, "/Users/someone/app", "Port the app", ThreadState::Idle)];
    app.proxy().send(FromMachine { machine: mini, said: list(projects_of(&far), far) }).unwrap();
    let answer = |answer| {
        let Some((_, ClientMessage::Linear(request::Linear { .. }))) = sent.borrow().last().cloned() else { panic!() };
        let request = request_of(|asked| matches!(asked, ClientMessage::Linear(request::Linear { .. })));
        app.proxy().send(lithium_testing::reply(request, Ok(answer))).unwrap();
        settled(&app)
    };
    crate::testing::shortcut(&app, "p i");
    settled(&app);
    let project = project_of(PROJECT);
    let teams = vec![lithium_protocol::Team { key: "ENG".to_owned(), name: "Engineering".to_owned() }];
    let bindings = vec![Binding { project, teams: vec!["ENG".to_owned()] }];
    let account = Some("ada".to_owned());
    let status = LinearStatus { connected: true, account, workspace: None, detail: None, teams, bindings };
    answer(LinearAnswer::Status { status });
    let issue = IssueRow {
        key: "ENG-7".to_owned(),
        title: "The flaky test".to_owned(),
        url: "https://linear.app/stand-in/issue/ENG-7".to_owned(),
        state: "Todo".to_owned(),
        closed: false,
        assignee: None,
        updated_at: "2026-01-01T00:00:00.000Z".to_owned(),
    };
    let here = answer(LinearAnswer::Issues {
        teams: vec![TeamIssues { team: "ENG".to_owned(), project, issues: vec![issue], error: None }],
    });
    app.press("escape");
    crate::testing::shortcut(&app, "v l");
    choose(&app, "Port the app");
    app.press("enter");
    let far_thread =
        Thread { folder: "/Users/someone/app".to_owned(), project: project_of("/Users/someone/app"), ..earlier() };
    app.proxy().send(FromMachine { machine: mini, said: thread_given(far_thread) }).unwrap();
    settled(&app);
    crate::testing::shortcut(&app, "p i");
    let there = settled(&app);
    let asked = sent.borrow().len();
    app.press("x");
    app.press("l");
    settled(&app);

    assert!(here.contains("ada") && here.contains("ENG-7"), "{here}");
    assert!(!there.contains("ada") && !there.contains("ENG-7"), "{there}");
    let status = matches!(&sent.borrow()[asked - 1], (on, ClientMessage::Linear(request::Linear { ask: LinearAsk::Status, .. })) if *on == mini);
    assert!(status, "{:?}", sent.borrow().last());
    let acted =
        |(_, message): &(Machine, ClientMessage)| matches!(message, ClientMessage::Linear(request::Linear { .. }));
    assert!(!sent.borrow()[asked..].iter().any(acted), "{:?}", &sent.borrow()[asked..]);
}

/// Typed and not yet taken, the first message would be lost with the machine.
#[test]
fn a_new_thread_starting_on_a_machine_that_leaves_the_group_gives_its_first_message_back() {
    let start = StartPage::New { agent: Some("test".to_owned()), folder: "/Users/someone/notes".to_owned() };
    let (app, machines, sent) = among(80, 24, start, &["mini"], |machines| machines.named("mini").unwrap());
    let mini = machines.named("mini").unwrap();
    let (agents, remembered) = (vec!["test".to_owned()], Default::default());
    let projects = vec![project("/Users/someone/notes")];
    let list =
        WholeList { choosing: agents.clone(), agents, accounts: Vec::new(), remembered, projects, threads: Vec::new() };
    app.proxy().send(FromMachine { machine: Machine::HERE, said: list.clone() }).unwrap();
    app.proxy().send(FromMachine { machine: mini, said: list }).unwrap();
    settled(&app);
    app.type_text("Write it down");
    app.press("enter");
    let starting = settled(&app);
    let asked = sent
        .borrow()
        .iter()
        .any(|(on, message)| *on == mini && matches!(message, ClientMessage::Start(request::Start { .. })));
    app.proxy().send(GroupUpdate::Machines(Default::default())).unwrap();
    let back = settled(&app);
    assert!(asked && !boxed(&starting).contains("Write it down"), "{starting}");
    assert!(boxed(&back).contains("Write it down"), "the first message was lost:\n{back}");
}

#[test]
fn a_machine_removed_leaves_each_other_machine_acted_on_at_its_own_daemon() {
    let (app, machines, sent) = among(100, 24, thread_page(earlier()), &["A", "B"], |_| Machine::HERE);
    let (a, b) = (machines.named("A").unwrap(), machines.named("B").unwrap());
    let list = |folder: &str, title: &str| {
        let (agents, choosing, remembered) = (vec!["test".to_owned()], Vec::new(), Default::default());
        let threads = vec![summary(1, folder, title, ThreadState::Idle)];
        let projects = projects_of(&threads);
        WholeList { agents, choosing, accounts: Vec::new(), remembered, projects, threads }
    };
    app.proxy().send(FromMachine { machine: a, said: list("/Users/a/app", "Port the app") }).unwrap();
    app.proxy().send(FromMachine { machine: b, said: list("/Users/b/web", "Fix the site") }).unwrap();
    let reached = |address: &str| {
        let addresses = vec![address.parse().unwrap()];
        let b = Member {
            name: "B".to_owned(),
            addresses,
            access: MachineAccess::STANDALONE,
            off: false,
            connected: true,
            other_links: Some(Vec::new()),
            last_connected: None,
        };
        GroupUpdate::Machines(Box::new(lithium_protocol::MachinesListed { members: vec![b], ..Default::default() }))
    };
    app.proxy().send(reached("192.0.2.8:7300")).unwrap();
    crate::testing::shortcut(&app, "v l");
    let left = settled(&app);
    choose(&app, "Fix the site");
    crate::testing::shortcut(&app, "t g");
    let retitled = sent.borrow().last().cloned();
    choose(&app, "web");
    crate::testing::shortcut(&app, "p r");
    app.type_text(" two");
    app.press("enter");
    let renamed = sent.borrow().last().cloned();
    let said = replying(|asked| matches!(asked, ClientMessage::EditProject(_)), Ok(()));
    app.proxy().send(said).unwrap();
    choose(&app, "Fix the site");
    app.press("enter");
    let far = Thread { folder: "/Users/b/web".to_owned(), project: project_of("/Users/b/web"), ..earlier() };
    app.proxy().send(FromMachine { machine: b, said: thread_given(far) }).unwrap();
    settled(&app);
    app.type_text("Hello");
    app.press("enter");
    let (on, last) = sent.borrow().last().cloned().unwrap();
    app.proxy().send(reached("192.0.2.9:7300")).unwrap();
    crate::testing::shortcut(&app, "v l");
    let moved = settled(&app);

    assert!(!left.contains("Port the app") && left.contains("Fix the site"), "{left}");
    assert_eq!(retitled, Some((b, ClientMessage::RegenerateTitle(request::RegenerateTitle { thread: THREAD }))));
    let project = project_of("/Users/b/web");
    assert_eq!(
        renamed,
        Some((
            Machine::HERE,
            ClientMessage::EditProject(request::EditProject {
                machine: Some("B".to_owned()),
                project,
                change: request::ProjectChange::Rename("web two".to_owned()),
            })
        ))
    );
    assert_eq!((on, unnamed(&[last])), (b, vec![message(THREAD, "Hello")]));
    assert!(moved.contains("Fix the site"), "{moved}");
}
