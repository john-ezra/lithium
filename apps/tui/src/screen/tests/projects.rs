use super::*;

#[test]
fn opening_lands_in_the_project_last_used_or_else_the_most_recent_of_every_machine_whichever_lists_first() {
    let list = |folder: Option<&str>, active| {
        let (agents, choosing, remembered) = (vec!["test".to_owned()], Vec::new(), Default::default());
        let projects = folder.map(|folder| Project { active: Some(active), ..project(folder) }).into_iter().collect();
        WholeList { agents, choosing, accounts: Vec::new(), remembered, projects, threads: Vec::new() }
    };
    for last in [None, Some("mini")] {
        if let Some(machine) = last {
            last_used(Some(machine), "/Users/someone/app");
        }
        let (app, machines, sent) =
            among(100, 24, StartPage::Home { agent: None }, &["framework", "mini"], |_| Machine::HERE);
        let (framework, mini) = (machines.named("framework").unwrap(), machines.named("mini").unwrap());
        let lists = [(framework, "/home/someone/app", 9), (mini, "/Users/someone/app", 1)];
        let first = usize::from(last.is_none());
        app.proxy()
            .send(GroupUpdate::Reachability {
                needs_access: false,
                access: MachineAccess::Full(WorkSwitches::BOTH),
                by: None,
                lan: None,
                listening: Vec::new(),
            })
            .unwrap();
        app.proxy().send(list(None, 0)).unwrap();
        for (machine, folder, active) in [lists[first], lists[1 - first]] {
            app.proxy().send(FromMachine { machine, said: list(Some(folder), active) }).unwrap();
            settled(&app);
        }
        app.type_text("Hello");
        app.press("enter");
        settled(&app);

        let started = sent.borrow().iter().find_map(|(machine, message)| match message {
            ClientMessage::Start(request::Start { folder, .. }) => Some((*machine, folder.clone())),
            _ => None,
        });
        let (machine, folder, _) = lists[usize::from(last.is_some())];
        assert_eq!(started, Some((machine, folder.to_owned())), "last used: {last:?}");
    }
}

/// A machine that runs no threads needs another to host the thread, whatever work it takes from agents. One with
/// limited access can neither start one here nor use the last project to start one on another machine.
#[test]
fn opening_uses_a_project_only_where_this_machine_can_start_a_thread() {
    let list = |folder: &str, active| {
        let (agents, choosing, remembered) = (vec!["test".to_owned()], Vec::new(), Default::default());
        let projects = vec![Project { active: Some(active), ..project(folder) }];
        WholeList { agents, choosing, accounts: Vec::new(), remembered, projects, threads: Vec::new() }
    };
    let (here, there) = ("/home/someone/app", "/Users/someone/app");
    let both = MachineAccess::Full(WorkSwitches::BOTH);
    let full = |run_threads, take_work| MachineAccess::Full(WorkSwitches { run_threads, take_work });
    for (access, mini_is, last_on_mini) in [
        (both, both, false),
        (full(true, false), both, false),
        (full(false, true), both, false),
        (full(false, false), both, false),
        (MachineAccess::Limited, both, false),
        (both, MachineAccess::Limited, true),
    ] {
        let last = if last_on_mini { (Some("mini"), there) } else { (None, here) };
        let mut kept = Interface::kept_nowhere();
        kept.use_project(LastProject { machine: last.0.map(str::to_owned), folder: last.1.to_owned() });
        let linked = vec![Linked { name: "mini".to_owned(), access: mini_is }];
        let group = Machines::new(linked.clone());
        group.here_has(access);
        let avoided = group.avoided().contains(&Machine::HERE);
        let start = crate::home_page(None, &kept, avoided, || Ok(vec![project(here)])).unwrap();
        last_used(last.0, last.1);
        let (app, machines, sent) = among_linked(100, 24, start, linked, |_| Machine::HERE);
        let mini = machines.named("mini").unwrap();
        app.proxy()
            .send(GroupUpdate::Reachability { needs_access: false, access, by: None, lan: None, listening: Vec::new() })
            .unwrap();
        app.proxy().send(list(here, 9)).unwrap();
        app.proxy().send(FromMachine { machine: mini, said: list(there, 1) }).unwrap();
        settled(&app);
        app.type_text("Hello");
        app.press("enter");
        settled(&app);

        let started = sent.borrow().iter().find_map(|(machine, message)| match message {
            ClientMessage::Start(request::Start { folder, .. }) => Some((*machine, folder.clone())),
            _ => None,
        });
        let wanted = match access {
            MachineAccess::Full(WorkSwitches { run_threads: true, .. }) => Some((Machine::HERE, here.to_owned())),
            MachineAccess::Full(_) => Some((mini, there.to_owned())),
            MachineAccess::Limited => None,
        };
        assert_eq!(started, wanted, "{access:?}, with mini {mini_is:?}");
    }
}

#[test]
fn a_project_removed_from_the_list_while_the_page_drafts_in_it_leaves_the_page_out_of_it() {
    let (app, sent) = new_thread(Some("test"), PROJECT);
    let (agents, choosing, remembered) = (vec!["test".to_owned()], Vec::new(), Default::default());
    let projects = vec![project(PROJECT)];
    let listed = WholeList { agents, choosing, accounts: Vec::new(), remembered, projects, threads: vec![] };
    app.proxy().send(listed).unwrap();
    settled(&app);
    crate::testing::shortcut(&app, "v l");
    crate::testing::shortcut(&app, "p d");
    app.press("right");
    app.press("enter");
    app.press("escape");
    let id = project_of(PROJECT);
    app.proxy().send(replying(|asked| matches!(asked, ClientMessage::RemoveProject(_)), Ok(()))).unwrap();
    app.proxy().send(WorkspaceUpdate::ProjectUnlisted { project: id }).unwrap();
    let shown = settled(&app);
    app.type_text("hello");
    app.press("enter");

    assert!(sent.borrow().contains(&ClientMessage::RemoveProject(request::RemoveProject { project: id })), "{shown}");
    let starts_in = |message: &ClientMessage| matches!(message, ClientMessage::Start(request::Start { folder, .. }) if folder == PROJECT);
    assert!(!sent.borrow().iter().any(starts_in), "{shown}\n{:?}", sent.borrow());
}

/// The quiet fault is a page still drafting in a project gone from the list, as no change named the project: here
/// it goes as the daemon lists everything anew.
#[test]
fn a_project_gone_from_a_listing_anew_while_the_page_drafts_in_it_leaves_the_page_out_of_it() {
    let (app, sent) = new_thread(Some("test"), PROJECT);
    let whole = |projects| WholeList {
        agents: vec!["test".to_owned()],
        choosing: Vec::new(),
        accounts: Vec::new(),
        remembered: Default::default(),
        projects,
        threads: Vec::new(),
    };
    app.proxy().send(whole(vec![project(PROJECT), project("/elsewhere")])).unwrap();
    settled(&app);
    app.proxy().send(whole(vec![project("/elsewhere")])).unwrap();
    let shown = settled(&app);
    app.type_text("hello");
    app.press("enter");

    let starts_in = |message: &ClientMessage| matches!(message, ClientMessage::Start(request::Start { folder, .. }) if folder == PROJECT);
    assert!(!sent.borrow().iter().any(starts_in), "{shown}\n{:?}", sent.borrow());
}

#[test]
fn a_project_removed_while_one_of_its_threads_shows_leaves_the_page_out_of_it() {
    let (app, sent) = listing(80, 24, threads());
    let id = project_of(PROJECT);
    // As the daemon tells it, all before the screen draws again.
    for thread in [1, 2, 4] {
        app.proxy().send(WorkspaceUpdate::Unlisted { thread: ThreadId(thread) }).unwrap();
    }
    app.proxy().send(ThreadSaid::Gone(THREAD)).unwrap();
    app.proxy().send(WorkspaceUpdate::ProjectUnlisted { project: id }).unwrap();
    app.proxy().send(replying(|asked| matches!(asked, ClientMessage::RemoveProject(_)), Ok(()))).unwrap();
    let shown = settled(&app);
    app.type_text("hello");
    app.press("enter");

    let starts_in = |message: &ClientMessage| matches!(message, ClientMessage::Start(request::Start { folder, .. }) if folder == PROJECT);
    assert!(!sent.borrow().iter().any(starts_in), "{shown}\n{:?}", sent.borrow());
}

#[test]
fn what_is_done_in_the_one_no_project_group_goes_to_the_machine_of_the_thread_or_of_the_page_shown() {
    const SCRATCH: &str = "/home/someone/.lithium/scratch";
    let alone = Thread { folder: format!("{SCRATCH}/sort"), project: project_of(SCRATCH), ..earlier() };
    let (app, machines, sent) = among(100, 24, thread_page(alone.clone()), &["mini"], |_| Machine::HERE);
    let mini = machines.named("mini").unwrap();
    let list = |title: &str| {
        let (agents, choosing, remembered) = (vec!["test".to_owned()], Vec::new(), Default::default());
        let threads = vec![summary(1, SCRATCH, title, ThreadState::Idle)];
        let projects = vec![Project { title: "No project".to_owned(), ..project(SCRATCH) }];
        WholeList { agents, choosing, accounts: Vec::new(), remembered, projects, threads }
    };
    app.proxy().send(list("Sort the photos").with_scratch(SCRATCH)).unwrap();
    app.proxy().send(FromMachine { machine: mini, said: list("Read the paper").with_scratch(SCRATCH) }).unwrap();
    crate::testing::shortcut(&app, "v l");
    let grouped = settled(&app);
    choose(&app, "Read the paper");
    crate::testing::shortcut(&app, "t g");
    let retitled = sent.borrow().last().cloned();
    choose(&app, "No project");
    crate::testing::shortcut(&app, "p d");
    app.press("right");
    app.press("enter");
    let removed = sent.borrow().last().cloned();
    choose(&app, "Read the paper");
    app.press("enter");
    app.proxy().send(FromMachine { machine: mini, said: thread_given(alone) }).unwrap();
    settled(&app);
    crate::testing::shortcut(&app, "v l");
    choose(&app, "No project");
    crate::testing::shortcut(&app, "p r");
    app.type_text(" of mine");
    app.press("enter");

    let named = rows(&grouped).into_iter().filter(|row| row.contains("No project")).count();
    assert_eq!(named, 1, "{grouped}");
    assert!(grouped.contains("Sort the photos") && grouped.contains("Read the paper"), "{grouped}");
    assert_eq!(retitled, Some((mini, ClientMessage::RegenerateTitle(request::RegenerateTitle { thread: THREAD }))));
    let project = project_of(SCRATCH);
    assert_eq!(removed, Some((Machine::HERE, ClientMessage::RemoveProject(request::RemoveProject { project }))));
    let renamed = ClientMessage::EditProject(request::EditProject {
        machine: Some("mini".to_owned()),
        project,
        change: request::ProjectChange::Rename("No project of mine".to_owned()),
    });
    assert_eq!(sent.borrow().last(), Some(&(Machine::HERE, renamed)));
}

#[test]
fn the_projects_of_one_repository_on_two_machines_show_as_one_group_and_one_without_a_remote_stays_apart() {
    let (app, machines, _) = among(100, 24, thread_page(earlier()), &["mini"], |_| Machine::HERE);
    let mini = machines.named("mini").unwrap();
    let list = |threads: Vec<ThreadSummary>| {
        let (agents, choosing, remembered) = (vec!["test".to_owned()], Vec::new(), Default::default());
        let projects = projects_of(&threads);
        WholeList { agents, choosing, accounts: Vec::new(), remembered, projects, threads }
    };
    let here = vec![
        summary(1, "/home/someone/lithium", "Fix the list", ThreadState::Idle),
        summary(2, "/home/someone/notes", "Write it down", ThreadState::Idle),
    ];
    let far = vec![
        summary(1, "/Users/someone/lithium", "Port the app", ThreadState::Idle),
        summary(2, "/Users/someone/notes", "Read it back", ThreadState::Idle),
    ];
    app.proxy().send(list(here)).unwrap();
    app.proxy().send(FromMachine { machine: mini, said: list(far) }).unwrap();
    let repository = |folder: &str, repository: Option<&str>| ProjectRepository {
        project: project_of(folder),
        repository: repository.map(str::to_owned),
    };
    crate::testing::shortcut(&app, "v l");
    for (machine, request) in repositories_asked() {
        let home = if machine == mini { "/Users/someone" } else { "/home/someone" };
        let projects = vec![
            repository(&format!("{home}/lithium"), Some("github.com/someone/lithium")),
            repository(&format!("{home}/notes"), None),
        ];
        let said = lithium_testing::reply(request, Ok(projects));
        app.proxy().send(FromMachine { machine, said }).unwrap();
    }
    let grouped = settled(&app);

    let rows = rows(&grouped);
    let titled = |title: &str| rows.iter().filter(|row| row.starts_with(title)).count();
    assert_eq!((titled("lithium"), titled("notes")), (1, 2), "{grouped}");
    let lithium = rows.iter().position(|row| row.starts_with("lithium")).unwrap();
    let under: Vec<&String> = rows[lithium + 1..].iter().take_while(|row| !row.starts_with("notes")).collect();
    assert!(under.iter().any(|row| row.contains("Fix the list")), "{grouped}");
    assert!(under.iter().any(|row| row.contains("Port the app")), "{grouped}");
}

/// A checkout drawn as a second project would show its copy of the name and settings as the project's, and a new
/// thread started in one would run on a machine the user set to take delegated work only. A thread started in it
/// before its machine stopped running threads must not leave the list with the project that held it.
#[test]
fn a_project_shows_once_by_its_home_with_a_limited_machines_folder_as_its_checkout_and_a_new_thread_starts_on_the_home()
{
    let worker = Linked { name: "mini".to_owned(), access: MachineAccess::Limited };
    let (app, machines, sent) = among_linked(100, 30, thread_page(earlier()), vec![worker], |_| Machine::HERE);
    let mini = machines.named("mini").unwrap();
    let (home, checkout) = ("/home/someone/atlas", "/Users/someone/atlas");
    let list = |project: Project, threads: Vec<ThreadSummary>| {
        let (agents, choosing, remembered) = (vec!["test".to_owned()], Vec::new(), Default::default());
        WholeList { agents, choosing, accounts: Vec::new(), remembered, projects: vec![project], threads }
    };
    let kept = Project { title: "Atlas".to_owned(), ..project(home) };
    app.proxy().send(list(kept, vec![summary(1, home, "Fix the list", ThreadState::Idle)])).unwrap();
    let far = list(
        Project { checkout: true, ..project(checkout) },
        vec![summary(1, checkout, "Port the app", ThreadState::Idle)],
    );
    app.proxy().send(FromMachine { machine: mini, said: far }).unwrap();
    crate::testing::shortcut(&app, "v l");
    for (machine, request) in repositories_asked() {
        let folder = if machine == mini { checkout } else { home };
        let repository = Some("github.com/someone/atlas".to_owned());
        let projects = vec![ProjectRepository { project: project_of(folder), repository }];
        app.proxy().send(FromMachine { machine, said: lithium_testing::reply(request, Ok(projects)) }).unwrap();
    }
    let grouped = settled(&app);
    in_settings(&app, &["Projects", "Atlas"]);
    let settings = settled(&app);
    app.press("escape");
    app.press("escape");
    app.press("escape");
    choose(&app, "Port the app");
    crate::testing::shortcut(&app, "t n");
    app.type_text("hello");
    app.press("enter");
    let started = sent.borrow().iter().find_map(|(machine, message)| match message {
        ClientMessage::Start(request::Start { folder, .. }) => Some((*machine, folder.clone())),
        _ => None,
    });

    let rows = rows(&grouped);
    let titled: Vec<&String> = rows.iter().filter(|row| row.to_lowercase().contains("atlas")).collect();
    assert_eq!(titled.len(), 1, "{grouped}");
    assert!(titled[0].starts_with("Atlas"), "{grouped}");
    assert!(grouped.contains("Fix the list") && grouped.contains("Port the app"), "{grouped}");
    assert_eq!(started, Some((Machine::HERE, home.to_owned())), "{:?}", sent.borrow());
    let entries = settings.lines().filter(|line| line.contains("Remove project")).count();
    let beside = settings.lines().any(|line| line.contains("checkout on mini") && line.contains(checkout));
    assert!(entries == 1 && beside, "{settings}");
}

/// Reconnecting to the preferred machine while typing must never redirect the draft back to it.
#[test]
fn choosing_another_checkout_pins_the_new_thread_to_its_folder_when_the_preferred_machine_returns() {
    let (app, machines, sent) = among(100, 30, thread_page(earlier()), &["mini"], |_| Machine::HERE);
    let mini = machines.named("mini").unwrap();
    let (here, there) = ("/home/someone/atlas", "/Users/someone/atlas");
    let list = |project: Project, threads: Vec<ThreadSummary>| WholeList {
        agents: vec!["test".to_owned()],
        choosing: Vec::new(),
        accounts: Vec::new(),
        remembered: Default::default(),
        projects: vec![project],
        threads,
    };
    let local = Project { checkout: true, ..project(here) };
    app.proxy().send(list(local, vec![summary(1, here, "Fix the list", ThreadState::Idle)])).unwrap();
    app.proxy().send(FromMachine { machine: mini, said: list(project(there), vec![]) }).unwrap();
    crate::testing::shortcut(&app, "v l");
    for (machine, request) in repositories_asked() {
        let folder = if machine == mini { there } else { here };
        let repository = Some("github.com/someone/atlas".to_owned());
        let projects = vec![ProjectRepository { project: project_of(folder), repository }];
        app.proxy().send(FromMachine { machine, said: lithium_testing::reply(request, Ok(projects)) }).unwrap();
    }
    settled(&app);
    app.proxy().send(FromMachine { machine: mini, said: dropped() }).unwrap();
    settled(&app);
    crate::testing::shortcut(&app, "t n");
    let alternatives = settled(&app);
    app.press("enter");
    app.type_text("Check the setup");
    app.proxy().send(FromMachine { machine: mini, said: Reconnected }).unwrap();
    app.proxy().send(FromMachine { machine: mini, said: list(project(there), vec![]) }).unwrap();
    settled(&app);
    app.press("enter");
    let starts: Vec<_> = sent
        .borrow()
        .iter()
        .filter_map(|(machine, message)| match message {
            ClientMessage::Start(request::Start { folder, .. }) => Some((*machine, folder.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(starts, vec![(Machine::HERE, here.to_owned())], "{alternatives}");
}
