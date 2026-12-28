use super::*;

#[test]
fn text_from_a_tool_shows_without_the_terminals_codes_wherever_it_shows() {
    let (app, _) = screen_of_height(30);
    for message in [
        waiting(2, "List"),
        event(ThreadEvent::TurnStarted { message: ItemId(2), at: None }),
        started(3, ItemKind::ToolCall, "Bash \x1b[1mls\x1b[0m"),
        asks(4, "Run \x1b]0;title\x07ls", Some(ItemId(3))),
        attached(4, inline("command: \x1b[32mls\x1b[0m")),
        asks(5, "Fetch \x1b[4mexample.com\x1b[0m", None),
        attached(5, inline("url: \x1b[4mexample.com\x1b[0m")),
    ] {
        app.proxy().send(message).unwrap();
    }
    settled(&app);
    app.press("tab");
    let asking = settled(&app);
    for message in [
        event(ThreadEvent::Answered { item: ItemId(4), answer: Answer::Allow, at: None }),
        event(ThreadEvent::Answered { item: ItemId(5), answer: Answer::Allow, at: None }),
        event(ThreadEvent::ItemCompleted { item: ItemId(3), at: None }),
        started(6, ItemKind::Failure, "\x1b[31mexit 1\x1b[0m"),
    ] {
        app.proxy().send(message).unwrap();
    }
    let answered = settled(&app);

    let order = ["? Run ls · asking", "? Fetch example.com · waits its turn", "  command: ls"];
    assert!(in_order(&asking, &order), "{asking}");
    let order = ["✓ Bash ls", "Allowed: Fetch example.com", "  url: example.com", "Turn failed: exit 1"];
    assert!(in_order(&answered, &order), "{answered}");
    for frame in [asking, answered] {
        assert!(!frame.contains('\x1b') && !frame.contains("[0m") && !frame.contains("]0;"), "{frame:?}");
    }
}

#[test]
fn an_interrupted_turn_says_the_user_interrupted_it_and_what_it_cut_off_shows_as_cut_off() {
    let (app, _) = screen();
    for message in [
        waiting(2, "Sleep a minute"),
        event(ThreadEvent::TurnStarted { message: ItemId(2), at: None }),
        started(3, ItemKind::ToolCall, "Bash sleep 60"),
        event(lithium_protocol::ThreadEvent::ItemFailed { item: ItemId(3), at: None }),
        started(4, ItemKind::Interruption, "You interrupted this turn."),
        event(ThreadEvent::ItemCompleted { item: ItemId(4), at: None }),
        event(ThreadEvent::TurnCompleted { at: None }),
    ] {
        app.proxy().send(message).unwrap();
    }

    let frame = app.render().text();

    assert!(in_order(&frame, &["✗ Bash sleep 60", "You interrupted this turn."]), "{frame}");
    assert!(!frame.contains("failed"), "shown as a failure:\n{frame}");
    assert!(frame.lines().next().unwrap().contains("idle"), "the thread still looks busy:\n{frame}");
}

#[test]
fn a_run_shows_the_call_still_running_while_it_is_last_and_once_something_else_ends_it() {
    let (app, _) = screen_of_height(30);
    for message in [
        waiting(2, "Tidy the notes"),
        event(ThreadEvent::TurnStarted { message: ItemId(2), at: None }),
        started(3, ItemKind::Thinking, "The notes may be stale."),
        event(ThreadEvent::ItemCompleted { item: ItemId(3), at: None }),
        started(4, ItemKind::ToolCall, "Bash rustfmt"),
    ] {
        app.proxy().send(message).unwrap();
    }
    let last = settled(&app);
    for message in [
        started(5, ItemKind::Notice, "The agent runs in another mode."),
        event(ThreadEvent::ItemCompleted { item: ItemId(5), at: None }),
    ] {
        app.proxy().send(message).unwrap();
    }
    let ended = settled(&app);

    assert!(last.contains("rustfmt"), "the call running is not shown:\n{last}");
    assert!(ended.contains("rustfmt"), "a call still running reads as done:\n{ended}");
}

#[test]
fn a_failed_turn_says_why_and_the_next_message_still_goes_to_the_daemon() {
    let (app, sent) = screen();
    let proxy = app.proxy();
    for message in [
        waiting(2, "Ping"),
        event(ThreadEvent::TurnStarted { message: ItemId(2), at: None }),
        started(3, ItemKind::AssistantText, "Po"),
        event(lithium_protocol::ThreadEvent::ItemFailed { item: ItemId(3), at: None }),
        started(4, ItemKind::Failure, "The agent's program stopped before the turn finished."),
        event(ThreadEvent::ItemCompleted { item: ItemId(4), at: None }),
        event(ThreadEvent::TurnCompleted { at: None }),
    ] {
        proxy.send(message).unwrap();
    }

    let frame = app.render().text();
    app.type_text("Ping again");
    app.press("enter");

    assert!(frame.contains("Turn failed: The agent's program stopped before the turn finished."), "{frame}");
    assert!(frame.lines().next().unwrap().ends_with("failed"), "the thread looks busy:\n{frame}");
    assert_eq!(besides_visits(&sent.borrow()), [message(THREAD, "Ping again")]);
}

#[test]
fn a_folded_turn_keeps_its_last_reply_a_task_still_running_and_the_work_of_a_turn_that_failed_in_sight() {
    let (app, _) = screen_of_height(40);
    let task = Task {
        id: 1,
        child: ThreadId(7),
        child_message: None,
        machine: None,
        member: None,
        title: "Review the diff".to_owned(),
        agent: "test".to_owned(),
        selection: None,
        request: None,
        after: Some(ItemId(3)),
        ended: None,
        delivered: None,
        native: None,
        progress: None,
        started: None,
    };
    for message in [
        waiting(2, "Get it reviewed"),
        event(ThreadEvent::TurnStarted { message: ItemId(2), at: None }),
        started(3, ItemKind::ToolCall, "Bash git diff"),
        event(ThreadEvent::ItemCompleted { item: ItemId(3), at: None }),
        event(ThreadEvent::TaskStarted { task: Box::new(task) }),
        started(4, ItemKind::AssistantText, "A reviewer has it."),
        event(ThreadEvent::ItemCompleted { item: ItemId(4), at: None }),
        event(ThreadEvent::TurnCompleted { at: None }),
        waiting(5, "Build it"),
        event(ThreadEvent::TurnStarted { message: ItemId(5), at: None }),
        started(6, ItemKind::ToolCall, "Bash cargo build"),
        event(ThreadEvent::ItemFailed { item: ItemId(6), at: None }),
        started(7, ItemKind::Failure, "The agent's program stopped."),
        event(ThreadEvent::ItemCompleted { item: ItemId(7), at: None }),
        event(ThreadEvent::TurnCompleted { at: None }),
    ] {
        app.proxy().send(message).unwrap();
    }

    let frame = settled(&app);

    for shown in ["A reviewer has it.", "Review the diff", "cargo build"] {
        assert!(frame.contains(shown), "{shown:?} is hidden:\n{frame}");
    }
}

#[test]
fn a_call_chosen_by_its_keys_opens_to_all_its_input_and_output_read_from_the_daemon_and_closes_again() {
    let (app, sent) = screen_of_height(40);
    let given = |item: u64, input: Input| event(ThreadEvent::InputGiven { item: ItemId(item), input });
    let command = Input::Command { command: inline("cargo test\n  --locked") };
    let read_input = Input::Tool { input: inline(r#"{"offset":5,"file_path":"/home/someone/project/long.txt"}"#) };
    let output: Vec<String> = (1..=6).map(|n| format!("line {n}")).collect();
    let kept = stored("text/plain", 12_000, Some("first\nsecond"));
    let Attachment::Stored { sha256, .. } = kept else { unreachable!("stored") };
    for message in [
        waiting(4, "Test it"),
        event(ThreadEvent::TurnStarted { message: ItemId(4), at: None }),
        started(2, ItemKind::ToolCall, "Bash cargo test"),
        given(2, command),
        attached(2, inline(&output.join("\n"))),
        event(ThreadEvent::ItemCompleted { item: ItemId(2), at: None }),
        started(3, ItemKind::ToolCall, "Read /home/someone/project/long.txt"),
        given(3, read_input),
        attached(3, kept),
        event(ThreadEvent::ItemCompleted { item: ItemId(3), at: None }),
        started(5, ItemKind::AssistantText, "Tested."),
    ] {
        app.proxy().send(message).unwrap();
    }
    app.render();

    crate::testing::shortcut(&app, "m m");
    for key in ["enter", "down", "enter"] {
        app.press(key);
    }
    let opened = app.render().text();
    app.press("down");
    app.press("enter");
    let asked = sent.borrow().last().cloned();
    let reading = app.render().text();
    let whole: String = (1..=10).map(|n| format!("row {n}\n")).collect();
    let request = request_of(|asked| matches!(asked, ClientMessage::Content(request::Content { .. })));
    app.proxy().send(lithium_testing::reply(request, Ok(Bytes(whole.into_bytes())))).unwrap();
    let read = app.render().text();
    app.press("enter");
    app.press("escape");
    let closed = app.render().text();

    let shown = ["✓ Bash cargo test", "  cargo test", "    --locked", "  line 5", "  line 6", "✓ Read"];
    assert!(in_order(&opened, &shown) && !opened.contains("more lines"), "not opened whole:\n{opened}");
    let read_whole = ["✓ Read", "  offset 5", "  file_path /home/someone/project/long.txt", "  row 1", "  row 10"];
    assert_eq!(asked, Some(ClientMessage::Content(request::Content { sha256 })));
    assert!(reading.contains("  Loading output…"), "not shown as read:\n{reading}");
    assert!(in_order(&read, &read_whole) && !read.contains("first"), "not read:\n{read}");
    assert!(!closed.contains("row 1") && !closed.contains("first"), "not closed:\n{closed}");
    assert!(in_order(&closed, &["line 6", "✓ Read"]), "not closed:\n{closed}");
    assert!(!closed.contains("offset"), "input shown closed:\n{closed}");
    assert_eq!(sent.borrow().len(), 1, "a key that chose asked for more: {:?}", sent.borrow());
}

#[test]
fn the_code_block_or_message_marked_is_what_is_copied() {
    let (app, _) = screen_of_height(100);
    let reply = "Totals:\n| crate | lines |\n|---|---|\n| tui | 9 |\n```sh\ncargo build\ncargo test\n```\n\n\
                 ![The page](page.png)\n\n1. In a list, ![a step](step.png):\n\n   ```\n   nested\n   ```\n\n\
                 > Then:\n\n```rust\nfn main() {}\n```\n\nDone.";
    for message in
        [started(6, ItemKind::AssistantText, reply), event(ThreadEvent::ItemCompleted { item: ItemId(6), at: None })]
    {
        app.proxy().send(message).unwrap();
    }
    app.render();
    let marked_rows = || {
        let (frame, highlight) = (app.render(), app.app().theme().highlight_bg);
        let marked = |y| (0..frame.width).any(|x| frame.cell(x, y).is_some_and(|cell| cell.bg == highlight));
        (0..frame.height).filter(|y| marked(*y)).map(|y| frame.row(y).trim().to_owned()).collect::<Vec<_>>()
    };

    crate::testing::shortcut(&app, "m m");
    let last = marked_rows();
    app.press("enter");
    // Past the reply's two pictures, which come between its code blocks.
    for _ in 0..3 {
        app.press("up");
    }
    let first = marked_rows();
    app.press("enter");
    app.press("up");
    app.press("enter");

    assert_eq!(last, ["fn main() {}"]);
    assert_eq!(first, ["cargo build", "cargo test"]);
    assert_eq!(copied(), ["fn main() {}", "cargo build\ncargo test", reply]);
}

#[test]
fn enter_while_choosing_takes_what_is_marked_and_sends_nothing_the_box_holds() {
    let (app, sent) = screen_of_height(40);
    for message in [
        started(6, ItemKind::AssistantText, "```sh\ncargo test\n```"),
        event(ThreadEvent::ItemCompleted { item: ItemId(6), at: None }),
    ] {
        app.proxy().send(message).unwrap();
    }
    app.render();
    app.type_text("/side not yet");
    sent.borrow_mut().clear();

    crate::testing::shortcut(&app, "m m");
    app.press("enter");

    assert_eq!(copied(), ["cargo test"]);
    assert!(sent.borrow().is_empty(), "sent: {:?}", sent.borrow());
    assert!(app.render().text().contains("/side not yet"));
}

#[test]
fn each_way_to_show_tool_calls_leaves_out_what_it_says_and_no_more() {
    let (app, _) = screen_of_height(30);
    for message in [
        waiting(2, "Ship it"),
        event(ThreadEvent::TurnStarted { message: ItemId(2), at: None }),
        started(3, ItemKind::ToolCall, "Bash cargo test"),
        event(ThreadEvent::ItemCompleted { item: ItemId(3), at: None }),
        started(4, ItemKind::AssistantText, "Tests pass."),
        event(ThreadEvent::ItemCompleted { item: ItemId(4), at: None }),
        started(5, ItemKind::ToolCall, "Bash git push"),
        event(ThreadEvent::ItemFailed { item: ItemId(5), at: None }),
    ] {
        app.proxy().send(message).unwrap();
    }
    let choose = |mode: &str| {
        in_settings(&app, &["Interface"]);
        choose_value(&app, "Tool calls in chat", mode);
        app.press("escape");
        app.press("escape");
        settled(&app)
    };
    let successful = choose("Hide successful");
    let all = choose("Hide all");
    let zen = choose("Zen");
    app.proxy().send(event(ThreadEvent::TurnCompleted { at: None })).unwrap();
    let ended = settled(&app);

    assert!(!successful.contains("cargo test"), "a call that succeeded still shows:\n{successful}");
    assert!(successful.contains("✗ Bash git push"), "the call that failed is hidden:\n{successful}");
    assert!(!all.contains("Bash") && all.contains("Tests pass."), "{all}");
    assert!(!zen.contains("Bash") && zen.contains("Tests pass."), "{zen}");
    assert!(ended.contains("Tests pass.") && !ended.contains("Working"), "the turn's answer is hidden:\n{ended}");
}

#[test]
fn stepping_find_across_duplicate_paragraphs_highlights_only_the_active_match() {
    let mut thread = earlier();
    thread.items[1].text =
        "Repeated needle line.\n\nMiddle line.\n\nRepeated needle line.\n\nLast needle line.".to_owned();
    let (app, _) = showing(80, 30, thread);
    settled(&app);
    crate::testing::shortcut(&app, "f t");
    app.type_text("needle");
    app.advance(crate::find::PAUSE);

    let active_bg = crate::find::FindStyles::new(&app.app().theme()).active.bg.expect("active find bg");
    let active_rows = || {
        let frame = app.render();
        (0..frame.height)
            .filter(|&y| (0..frame.width).any(|x| frame.cell(x, y).is_some_and(|cell| cell.bg == active_bg)))
            .collect::<Vec<_>>()
    };

    let mut visited = Vec::new();
    for _ in 0..3 {
        let rows = active_rows();
        assert_eq!(rows.len(), 1, "expected exactly one active highlighted row, got {rows:?}");
        visited.push(rows[0]);
        app.press("enter");
    }
    let wrapped = active_rows();
    assert_eq!(wrapped, vec![visited[0]], "expected step 4 to wrap back to first match row");
    visited.sort_unstable();
    visited.dedup();
    assert_eq!(visited.len(), 3, "expected 3 distinct highlighted rows across steps: {visited:?}");
}
