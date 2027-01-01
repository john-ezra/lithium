use super::*;

#[test]
fn a_delegated_task_shows_as_a_card_where_it_started_that_says_how_it_ended_and_its_wake_names_it() {
    let (app, _) = screen_of_height(36);
    let task = lithium_protocol::Task {
        id: 1,
        child: lithium_protocol::ThreadId(7),
        child_message: None,
        machine: None,
        member: None,
        title: "Review the diff".to_owned(),
        agent: "test".to_owned(),
        selection: None,
        request: None,
        after: Some(ItemId(2)),
        ended: None,
        delivered: None,
        native: None,
        progress: None,
        started: None,
    };
    for message in [waiting(2, "Get a review"), event(ThreadEvent::TurnStarted { message: ItemId(2), at: None })] {
        app.proxy().send(message).unwrap();
    }
    app.proxy().send(event(ThreadEvent::TaskStarted { task: Box::new(task) })).unwrap();
    app.proxy().send(started(3, ItemKind::AssistantText, "Asked a reviewer.")).unwrap();
    let running = settled(&app);
    let result = inline("First line\nSecond line\nThird line\nFourth line");
    let wake = "Delegated task 1 (Review the diff) in child thread 7 [completed]:\nFirst line";
    for message in [
        event(ThreadEvent::TaskEnded { task: 1, status: TaskStatus::Completed, result, at: None, unmade: false }),
        event(ThreadEvent::WakeWaiting {
            item: ItemId(4),
            text: wake.to_owned(),
            tasks: vec![1],
            news: None,
            question: None,
            held: false,
        }),
    ] {
        app.proxy().send(message).unwrap();
    }
    let ended = settled(&app);

    let card = ["Earlier answer", "Delegated task · running", "Review the diff", "test · its own defaults"];
    assert!(in_order(&running, &[&card[..], &["Asked a reviewer."]].concat()), "{running}");
    let card = ["Earlier answer", "Delegated task · finished", "Review the diff", "Third line", "Asked a reviewer."];
    assert!(in_order(&ended, &card), "{ended}");
    assert!(!ended.contains("Fourth line") && !ended.contains("running"), "{ended}");
    assert!(ended.contains("Delegated task \"Review the diff\" finished"), "{ended}");
    assert!(!ended.contains("in child thread"), "the wake shows as the words given the agent:\n{ended}");
}

#[test]
fn a_delegation_row_gives_way_to_its_card_only_once_its_result_names_the_task() {
    let (app, _) = screen_of_height(30);
    let task = |id: u32, child: u64, title: &str| lithium_protocol::Task {
        id,
        child: lithium_protocol::ThreadId(child),
        child_message: None,
        machine: None,
        member: None,
        title: title.to_owned(),
        agent: "test".to_owned(),
        selection: None,
        request: None,
        after: Some(ItemId(5)),
        ended: None,
        delivered: None,
        native: None,
        progress: None,
        started: None,
    };
    for message in [
        waiting(2, "Review it and nudge the writer"),
        event(ThreadEvent::TurnStarted { message: ItemId(2), at: None }),
        started(3, ItemKind::ToolCall, "mcp__lithium__delegate_task Review the diff"),
        started(4, ItemKind::AssistantText, "Nudging the writer too."),
        started(5, ItemKind::ToolCall, "mcp__lithium__thread_send Once more."),
        attached(5, inline(r#"{"threadId":7,"taskId":2}"#)),
        event(ThreadEvent::ItemCompleted { item: ItemId(5), at: None }),
        event(ThreadEvent::TaskStarted { task: Box::new(task(1, 8, "Review the diff")) }),
        event(ThreadEvent::TaskStarted { task: Box::new(task(2, 7, "Once more.")) }),
    ] {
        app.proxy().send(message).unwrap();
    }
    let waiting = settled(&app);
    for message in [
        attached(3, inline(r#"{"taskId":1,"childThreadId":8,"status":"starting"}"#)),
        event(ThreadEvent::ItemCompleted { item: ItemId(3), at: None }),
    ] {
        app.proxy().send(message).unwrap();
    }
    let answered = settled(&app);

    for frame in [&waiting, &answered] {
        assert!(frame.contains("thread_send Once more."), "{frame}");
        assert!(frame.contains("2 subagents"), "{frame}");
    }
    assert!(waiting.contains("delegate_task Review the diff"), "{waiting}");
    assert!(!answered.contains("delegate_task"), "{answered}");
}
