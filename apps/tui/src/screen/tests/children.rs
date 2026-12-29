use super::*;

fn delegating_twice() -> (Thread, Thread, Thread, WholeList) {
    let (mut parent, child, list) = delegating();
    let mut task = parent.tasks[0].clone();
    (task.id, task.child, task.title) = (2, ThreadId(6), "Review the notes".to_owned());
    parent.tasks.push(task);
    let mut other = notes(6);
    let title = "Review the notes".to_owned();
    other.delegated_from = Some(lithium_protocol::DelegatedFrom { thread: THREAD, task: 2, title, native: true });
    let WholeList { mut threads, .. } = list;
    let mut listed = summary(6, PROJECT, "Review the notes", ThreadState::Asking);
    listed.parent = Some(THREAD);
    threads.push(listed);
    let list = WholeList {
        projects: projects_of(&threads),
        remembered: Default::default(),
        agents: vec!["test".to_owned()],
        threads,
        choosing: Vec::new(),
        accounts: Vec::new(),
    };
    (parent, child, other, list)
}

#[test]
fn a_childs_pane_shows_that_childs_conversation_as_it_goes_on_and_once_the_link_is_back() {
    let (parent, child, other, list) = delegating_twice();
    let (app, _) = showing(200, 30, parent.clone());
    app.proxy().send(list.clone()).unwrap();
    settled(&app);
    for thread in [child.clone(), other.clone()] {
        app.proxy().send(thread_given(thread)).unwrap();
    }
    settled(&app);
    crate::testing::shortcut(&app, "a a");
    app.press("enter");
    let said = |item, text: &str| ThreadEvent::ItemStarted {
        item: ItemId(item),
        kind: ItemKind::AssistantText,
        text: text.into(),
        at: None,
    };
    app.proxy().send(event_of(ThreadId(6), said(3, "Reviewing the notes"))).unwrap();
    app.proxy().send(event_of(ThreadId(5), said(3, "Writing the notes"))).unwrap();
    let going = settled(&app);
    app.proxy().send(dropped()).unwrap();
    app.proxy().send(Reconnected).unwrap();
    let reviewed = changed(other, &[said(3, "Reviewing the notes"), said(4, "Reviewed, and all is well")]);
    app.proxy().send(list).unwrap();
    for thread in [parent, child, reviewed] {
        app.proxy().send(thread_given(thread)).unwrap();
    }
    let back = settled(&app);

    assert!(going.contains("Reviewing the notes"), "{going}");
    assert!(!going.contains("Writing the notes"), "the pane shows another child's conversation:\n{going}");
    assert_eq!(back.matches("Reviewing the notes").count(), 1, "{back}");
    assert!(back.contains("Reviewed, and all is well"), "{back}");
}

/// The quiet fault is an agent waiting on an answer the user cannot see to give: what the screen shows moved, and
/// nothing in the library did, as the parent's copy was held all along by what was typed for it.
#[test]
fn a_childs_request_asks_again_on_its_parents_page_once_the_page_comes_back_to_the_parent() {
    let (parent, child, list) = delegating();
    let (app, _) = showing(80, 24, parent);
    app.proxy().send(list).unwrap();
    settled(&app);
    app.proxy().send(thread_given(child)).unwrap();
    settled(&app);
    app.type_text("draft");
    crate::testing::shortcut(&app, "a a");
    settled(&app);
    app.press("ctrl+enter");
    settled(&app);
    let on_child = settled(&app);
    crate::testing::shortcut(&app, "v b");
    settled(&app);
    app.press("tab");
    let back = settled(&app);

    assert!(rows(&on_child)[0].contains("Write the notes"), "{on_child}");
    assert!(rows(&back)[0].contains("Earlier question"), "{back}");
    assert!(back.contains("? Write the notes: Write notes.txt"), "{back}");
}

#[test]
fn a_childs_request_asks_on_its_parents_page_and_is_answered_in_the_child() {
    let (parent, child, list) = delegating();
    let (app, sent) = showing(80, 24, parent);
    app.proxy().send(list).unwrap();
    settled(&app);
    let asked_open = unnamed(&sent.borrow());
    app.proxy().send(thread_given(child)).unwrap();
    settled(&app);
    app.press("tab");
    let asking = settled(&app);
    app.press("right");
    app.press("enter");
    let answered = unnamed(&sent.borrow());
    let answer = ThreadEvent::Answered { item: ItemId(2), answer: Answer::Allow, at: None };
    app.proxy().send(event_of(ThreadId(5), answer)).unwrap();
    let after = settled(&app);

    assert_eq!(asked_open, [ClientMessage::Open(request::Open { thread: ThreadId(5), held: None })]);
    assert!(asking.contains("? Write the notes: Write notes.txt"), "{asking}");
    let allow = ClientMessage::Answer(request::Answer { thread: ThreadId(5), item: ItemId(2), answer: Answer::Allow });
    assert_eq!(answered.last(), Some(&allow), "{answered:?}");
    assert!(!after.contains("Write notes.txt"), "{after}");
}

/// The quiet fault is another file of the same name: a child may work in another folder than its parent, and on
/// another machine, so what it names is its own folder's, read through its own thread, however the link is followed.
#[test]
fn a_file_a_child_names_is_read_from_the_childs_folder_through_the_childs_thread() {
    let (mut parent, child, list) = delegating();
    parent.tasks[0].machine = Some("mini".to_owned());
    let mut far = asked_in(5, "/Users/someone/notes", "Write the notes");
    far.delegated_from = child.delegated_from;
    far.items[1].text = "Wrote [Summary](./summary.md) from `src/main.rs:3`.".to_owned();
    let (app, machines, sent) = among(200, 30, thread_page(parent), &["mini"], |_| Machine::HERE);
    let mini = machines.named("mini").unwrap();
    app.proxy().send(list).unwrap();
    crate::testing::shortcut(&app, "a a");
    app.press("enter");
    app.proxy().send(FromMachine { machine: mini, said: thread_given(far) }).unwrap();
    settled(&app);
    crate::testing::shortcut(&app, "m l");
    app.press("enter");
    let beside = settled(&app);
    let link = |(row, line): (usize, &str)| Some((row, line.split_once("Summary")?.0.chars().count()));
    let (row, column) = beside.lines().enumerate().find_map(link).unwrap();
    app.click(u16::try_from(column).unwrap(), u16::try_from(row).unwrap());

    let read = |(machine, message): &(Machine, ClientMessage)| match message {
        ClientMessage::File(request::File { thread, path }) => Some((*machine, *thread, path.clone())),
        _ => None,
    };
    let read: Vec<_> = sent.borrow().iter().filter_map(read).collect();
    let childs = |path: &str| (mini, ThreadId(5), format!("/Users/someone/notes/{path}"));
    assert_eq!(read, [childs("src/main.rs"), childs("summary.md")]);
}

#[test]
fn a_child_has_no_row_while_its_parent_is_held_archived_or_not_and_one_once_it_is_not() {
    const APP: &str = "/Users/someone/app";
    let machines = &["studio", "mini"];
    let (app, machines, _) = among(100, 24, thread_page(earlier()), machines, |_| Machine::HERE);
    let (studio, mini) = (machines.named("studio").unwrap(), machines.named("mini").unwrap());
    let list = |threads: Vec<ThreadSummary>| {
        let (agents, choosing, remembered) = (vec!["test".to_owned()], Vec::new(), Default::default());
        let projects = projects_of(&threads);
        WholeList { agents, choosing, accounts: Vec::new(), remembered, projects, threads }
    };
    let on_mini = |thread| vec![RemoteChild { machine: "mini".to_owned(), member: None, thread: ThreadId(thread) }];
    let parent = summary(2, PROJECT, "Plan the release", ThreadState::Working);
    let archived = summary(7, PROJECT, "Old plan", ThreadState::Idle);
    let here = vec![
        summary(1, PROJECT, "Earlier question", ThreadState::Idle),
        ThreadSummary { remote_children: on_mini(1), ..parent },
        ThreadSummary {
            remote_children: on_mini(2),
            place: ThreadPlace { archived: Some(1), ..ThreadPlace::default() },
            ..archived
        },
        ThreadSummary { parent: Some(ThreadId(7)), ..summary(8, PROJECT, "Check the old plan", ThreadState::Idle) },
    ];
    let far = vec![
        summary(1, APP, "Port the app", ThreadState::Working),
        summary(2, APP, "Review the port", ThreadState::Idle),
    ];
    app.proxy().send(FromMachine { machine: studio, said: list(here) }).unwrap();
    app.proxy().send(FromMachine { machine: mini, said: list(far) }).unwrap();
    crate::testing::shortcut(&app, "v l");
    let listed = settled(&app);
    let unlisted = WorkspaceUpdate::Unlisted { thread: ThreadId(2) };
    app.proxy().send(FromMachine { machine: studio, said: unlisted }).unwrap();
    let unlisted = settled(&app);

    assert!(listed.contains("Plan the release") && !listed.contains("Port the app"), "{listed}");
    assert!(!listed.contains("Review the port") && !listed.contains("Check the old plan"), "{listed}");
    assert!(unlisted.contains("Port the app"), "{unlisted}");
}

/// A parent with its first three agents running, shown, and what starts and ends more of them in one frame.
fn delegating_many() -> (TestApp, impl Fn(&[u32], &[u32])) {
    let (mut parent, _, _) = delegating();
    let first = parent.tasks.pop().unwrap();
    let task = move |id: u32| lithium_protocol::Task {
        id,
        child: ThreadId(100 + u64::from(id)),
        title: format!("Task {id}"),
        ..first.clone()
    };
    parent.tasks.extend((1..=3).map(&task));
    let (app, _) = showing(100, 40, parent);
    settled(&app);
    let machine = app.proxy();
    let change = move |starts: &[u32], ends: &[u32]| {
        for id in starts {
            machine.send(event(ThreadEvent::TaskStarted { task: Box::new(task(*id)) })).unwrap();
        }
        for id in ends {
            let (task, status, result) = (*id, lithium_protocol::TaskStatus::Completed, inline("Done."));
            machine.send(event(ThreadEvent::TaskEnded { task, status, result, at: None })).unwrap();
        }
    };
    (app, change)
}

#[test]
fn the_mark_stays_with_an_agent_that_ends_as_others_start() {
    let (app, change) = delegating_many();
    crate::testing::shortcut(&app, "a a");
    app.press("down");
    let before = settled(&app);
    change(&[4, 5], &[2]);
    let after = settled(&app);

    let marked = |text: &str, row: &str| text.lines().any(|line| line.contains('›') && line.contains(row));
    assert!(marked(&before, "Task 2"), "{before}");
    assert!(marked(&after, "Previous agents"), "{after}");
}

#[test]
fn a_click_opens_the_agent_it_was_made_on_though_the_rows_move_before_it_is_acted_on() {
    let (app, change) = delegating_many();
    crate::testing::shortcut(&app, "a a");
    let shown = settled(&app);
    let on = |(y, line): (usize, &str)| {
        let (before, _) = line.split_once("Task 2").filter(|(_, rest)| rest.contains("test"))?;
        Some((before.chars().count() as u16, y as u16))
    };
    let (x, y) = shown.lines().enumerate().filter_map(on).last().unwrap();
    change(&[4, 5], &[3]);
    app.click(x, y);
    settled(&app);
    let mut child = earlier();
    child.id = ThreadId(102);
    child.items[1].text = "I am the second agent.".to_owned();
    app.proxy().send(thread_given(child)).unwrap();
    let opened = settled(&app);

    assert!(opened.contains("I am the second agent."), "{opened}");
}
