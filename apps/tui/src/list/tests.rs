use super::*;
use crate::testing::rows;
use crate::testing::*;
use lithium_protocol::request;
use lithium_protocol::{
    ClientMessage, ItemId, RemovableWorktree, ThreadEvent, ThreadPlace, ThreadState, ThreadSummary, UncommittedCounts,
    WorkspaceUpdate,
};
use opentui::input::KeyEventKind;
use opentui::testing::TestApp;
use std::cell::RefCell;

#[test]
fn a_thread_whose_subagent_still_runs_stands_waiting_until_it_ends() {
    let mut thread = earlier();
    thread.seen = None;
    let task = lithium_protocol::Task {
        id: 1,
        child: ThreadId(7),
        machine: None,
        member: None,
        title: "Survey the parser".to_owned(),
        agent: "test".to_owned(),
        selection: None,
        request: None,
        after: Some(ItemId(1)),
        ended: None,
        delivered: None,
        native: Some("t1".to_owned()),
        progress: None,
        started: None,
    };
    thread.apply(&ThreadEvent::TaskStarted { task: Box::new(task) });
    let (app, _) = listing(80, 24, vec![thread.summary()]);
    app.press("alt+l");
    let held = settled(&app);
    let status = lithium_protocol::TaskStatus::Completed;
    thread.apply(&ThreadEvent::TaskEnded { task: 1, status, result: inline("Surveyed"), at: None });
    app.proxy().send(listed(thread.summary())).unwrap();
    let ended = settled(&app);

    let says = |frame: &str, word: &str| {
        let row = rows(frame).into_iter().find(|row| row.contains("Earlier question")).unwrap_or_default();
        row.split_whitespace().any(|said| said == word)
    };
    assert!(says(&held, "waiting") && !says(&held, "done"), "{held}");
    assert!(says(&ended, "done") && !says(&ended, "waiting"), "{ended}");
}

#[test]
fn a_thread_reads_idle_only_once_the_command_its_agent_left_running_has_ended() {
    let running = ThreadSummary { commands_running: 1, ..summary(5, PROJECT, "Build the site", ThreadState::Idle) };
    let (app, _) = listing(80, 24, vec![running]);
    app.press("alt+l");
    let runs = settled(&app);
    app.proxy().send(listed(summary(5, PROJECT, "Build the site", ThreadState::Idle))).unwrap();
    let ended = settled(&app);

    let reads_idle = |frame: &str| {
        let row = rows(frame).into_iter().find(|row| row.contains("Build the site")).unwrap_or_default();
        row.split_whitespace().any(|said| said == "idle")
    };
    assert!(!reads_idle(&runs), "{runs}");
    assert!(reads_idle(&ended), "{ended}");
}

#[test]
fn the_list_updates_a_threads_state_and_includes_new_requests_for_attention() {
    let (app, _) = listing(80, 24, threads());
    app.press("alt+l");
    let before = rows(&settled(&app));

    app.proxy().send(listed(summary(2, PROJECT, "Fix the flaky test", ThreadState::Idle))).unwrap();
    app.proxy().send(listed(summary(5, "/srv/site", "Plan the release", ThreadState::Asking))).unwrap();
    let after = rows(&settled(&app));

    assert!(before.iter().any(|row| row.contains("working Fix the flaky test")), "{before:?}");
    assert!(after.iter().any(|row| row.contains("idle Fix the flaky test")), "{after:?}");
    assert!(after.iter().any(|row| row.contains("asking Plan the release")), "{after:?}");
    assert!(after.iter().any(|row| row.contains("2 asking")), "{after:?}");
}

#[test]
fn dismissing_actions_after_scrolling_leaves_enter_to_open_the_marked_thread() {
    let mut threads: Vec<_> = (1..40).map(|id| summary(id, PROJECT, "Other", ThreadState::Idle)).collect();
    threads.push(summary(40, PROJECT, "Needs attention", ThreadState::Asking));
    let (app, sent) = listing(120, 24, threads);
    app.press("alt+l");
    settled(&app);
    for _ in 0..12 {
        app.scroll(5, 5, true);
    }
    settled(&app);
    app.press("alt+.");
    settled(&app);
    app.click(0, 0);
    app.press("enter");

    assert_eq!(besides_visits(&sent.borrow()), [ClientMessage::Open(request::Open { thread: ThreadId(40) })]);
}

#[test]
fn archiving_the_settled_threads_archives_every_settled_thread_and_no_other_whatever_row_is_marked() {
    let mut threads = threads();
    let kept = |id, folder, title, place| ThreadSummary { place, ..summary(id, folder, title, ThreadState::Idle) };
    threads.push(kept(5, PROJECT, "Pinned work", ThreadPlace { pinned: Some(1), ..ThreadPlace::default() }));
    threads.push(kept(6, PROJECT, "Settled work", ThreadPlace { settled: Some(1), ..ThreadPlace::default() }));
    threads.push(kept(7, PROJECT, "Archived work", ThreadPlace { archived: Some(1), settled: Some(1), pinned: None }));
    threads.push(kept(9, "/srv/quiet", "Settled aside", ThreadPlace { settled: Some(2), ..ThreadPlace::default() }));
    let (app, sent) = listing(100, 24, threads);
    app.press("alt+l");
    sent.borrow_mut().clear();
    app.press("ctrl+p");
    app.type_text(">archive settled");
    app.advance(crate::search::PAUSE);
    app.press("enter");

    let mut archived: Vec<u64> = (sent.borrow().iter())
        .filter_map(|message| match message {
            ClientMessage::Organize(request::Organize { thread, change: OrganizeAction::Archive }) => Some(thread.0),
            _ => None,
        })
        .collect();
    archived.sort_unstable();
    assert_eq!(archived, [6, 9], "the shelf was shut, and holds these two alone");
}

#[test]
fn every_thread_shows_pinned_above_the_projects_active_in_its_folder_and_settled_under_their_row() {
    let mut threads = threads();
    let kept = |id, folder, title, place| ThreadSummary { place, ..summary(id, folder, title, ThreadState::Idle) };
    threads.push(kept(5, PROJECT, "Pinned work", ThreadPlace { pinned: Some(1), ..ThreadPlace::default() }));
    threads.push(kept(6, PROJECT, "Settled work", ThreadPlace { settled: Some(1), ..ThreadPlace::default() }));
    threads.push(kept(7, PROJECT, "Archived work", ThreadPlace { archived: Some(1), settled: Some(1), pinned: None }));
    threads.push(kept(8, "/srv/quiet", "Pinned aside", ThreadPlace { pinned: Some(2), ..ThreadPlace::default() }));
    threads.push(kept(9, "/srv/quiet", "Settled aside", ThreadPlace { settled: Some(2), ..ThreadPlace::default() }));
    let (app, _) = listing(100, 24, threads);
    app.press("alt+l");
    let listed = settled(&app);
    app.press("pagedown");
    app.press("enter");
    let opened = settled(&app);
    in_settings(&app, &["Archive"]);
    let archived = settled(&app);
    app.press("escape");
    app.press("escape");
    let back = settled(&app);

    let pinned = ["Pinned aside quiet pinned test", "Pinned work project pinned test"];
    let folders = ["project", "Write the notes", "Fix the flaky test", "Earlier question", "site", "Deploy the site"];
    let order: Vec<&str> = pinned.iter().chain(&folders).copied().chain(["▸ Settled 2"]).collect();
    assert!(in_order(&rows(&listed).join("\n"), &order), "{listed}");
    assert!(!rows(&listed).contains(&"quiet".to_owned()), "a project with no active thread has a folder:\n{listed}");
    assert!(!listed.contains("Settled work") && !listed.contains("Archived work"), "{listed}");
    let settled = ["▾ Settled 2", "Settled aside quiet test", "Settled work project test"];
    assert!(in_order(&rows(&opened).join("\n"), &settled), "{opened}");
    assert!(archived.contains("Archived work") && !archived.contains("Write the notes"), "{archived}");
    assert!(back.contains("Write the notes") && !back.contains("Archived work"), "{back}");
}

fn confirming(width: u16, height: u16) -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
    let (app, sent) = listing(width, height, threads());
    app.press("alt+l");
    crate::testing::shortcut(&app, "delete");
    (app, sent)
}

fn deletes(sent: &RefCell<Vec<ClientMessage>>) -> Vec<u64> {
    let sent = sent.borrow();
    sent.iter()
        .filter_map(|message| match message {
            ClientMessage::Delete(request::Delete { thread, .. }) => Some(thread.0),
            _ => None,
        })
        .collect()
}

#[test]
fn confirming_escape_discards_the_open_draft_even_when_another_thread_needs_an_answer() {
    let (app, sent) = listing(80, 24, threads());
    app.press("alt+n");
    app.type_text("Unsent idea");
    app.press("escape");
    settled(&app);
    app.press("right");
    app.press("enter");
    app.press("alt+l");
    let listed = settled(&app);

    assert!(deletes(&sent).is_empty());
    assert!(!listed.contains("Unsent idea"), "{listed}");
}

#[test]
fn deleting_a_thread_requires_a_fresh_choice_and_enter() {
    let (app, sent) = confirming(80, 24);
    app.press("enter");
    assert!(deletes(&sent).is_empty());
    crate::testing::shortcut(&app, "delete");
    app.paste("2\r");
    app.press("enter");
    assert!(deletes(&sent).is_empty());
    crate::testing::shortcut(&app, "delete");
    app.press("right");
    let enter = KeyEvent::from_shortcut("enter").unwrap();
    app.key(KeyEvent { kind: KeyEventKind::Repeat, ..enter });
    assert!(deletes(&sent).is_empty());
    app.press("enter");
    assert_eq!(deletes(&sent), [4]);
}

#[test]
fn a_confirmation_that_cannot_show_whole_never_confirms() {
    for (width, height) in [(80, 4), (12, 24), (60, 5)] {
        let (app, sent) = confirming(width, height);
        settled(&app);
        app.press("right");
        app.press("enter");
        let sent_small = deletes(&sent);
        app.resize(80, 24);
        crate::testing::shortcut(&app, "delete");
        app.press("right");
        app.press("enter");

        assert!(sent_small.is_empty(), "{width}x{height}: deleted though the confirmation was not whole");
        assert_eq!(deletes(&sent), [4], "{width}x{height}");
    }
}

#[test]
fn a_thread_deleted_leaves_the_list_and_a_confirmation_that_cannot_be_carried_out_says_why() {
    let (app, sent) = confirming(80, 24);
    app.proxy().send(WorkspaceUpdate::Unlisted { thread: ThreadId(4) }).unwrap();
    let unlisted = settled(&app);
    app.press("down");
    crate::testing::shortcut(&app, "delete");
    app.proxy().send(WorkspaceUpdate::Unlisted { thread: ThreadId(1) }).unwrap();
    let before = settled(&app);
    app.press("down");
    crate::testing::shortcut(&app, "delete");
    app.proxy().send(dropped()).unwrap();
    let disconnected = settled(&app);
    crate::testing::shortcut(&app, "delete");
    let pressed_disconnected = settled(&app);

    let shown = ["Projects", "project", "› working Fix the flaky test test", "▎ idle Earlier question test", "site"];
    assert_eq!(rows(&unlisted)[..5], shown);
    assert!(!unlisted.contains("Delete “"), "{unlisted}");
    assert!(before.contains("That thread has been deleted."), "{before}");
    assert!(before.contains("› site"), "the cursor did not take the row after:\n{before}");
    for frame in [&disconnected, &pressed_disconnected] {
        assert!(frame.contains("Not deleted, as the daemon could not be reached."), "{frame}");
        assert!(!frame.contains("Delete “"), "{frame}");
    }
    assert!(sent.borrow().is_empty(), "sent {:?}", sent.borrow());
}

#[test]
fn a_pending_deletion_takes_no_second_request() {
    let (app, sent) = confirming(80, 24);
    app.press("right");
    app.press("enter");
    crate::testing::shortcut(&app, "delete");
    app.press("right");
    app.press("enter");
    assert_eq!(deletes(&sent), [4]);
}

fn confirming_worktree(removable: Option<RemovableWorktree>) -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
    let mut threads = threads();
    threads[3].worktree = true;
    let (app, sent) = listing(80, 24, threads);
    app.press("alt+l");
    crate::testing::shortcut(&app, "delete");
    settled(&app);
    app.proxy().send(replying(|asked| matches!(asked, ClientMessage::Worktree(_)), Ok(removable))).unwrap();
    (app, sent)
}

fn worktree(uncommitted: Option<UncommittedCounts>) -> Option<RemovableWorktree> {
    let folder = "/home/someone/.lithium/worktrees/project/lithium-1".to_owned();
    Some(RemovableWorktree { folder, uncommitted })
}

fn deletions(sent: &RefCell<Vec<ClientMessage>>) -> Vec<(u64, bool)> {
    let sent = sent.borrow();
    sent.iter()
        .filter_map(|message| match message {
            ClientMessage::Delete(request::Delete { thread, remove_worktree }) => Some((thread.0, *remove_worktree)),
            _ => None,
        })
        .collect()
}

#[test]
fn only_delete_with_worktree_removes_the_checkout() {
    let (app, sent) = confirming_worktree(worktree(Some(UncommittedCounts { changed: 2, untracked: 1 })));
    let asked: Vec<ClientMessage> = sent.borrow().clone();
    let offered = rows(&settled(&app)).join(" ");
    app.press("end");
    app.press("enter");
    let (again, again_sent) = confirming_worktree(worktree(Some(UncommittedCounts::default())));
    let clean = rows(&settled(&again)).join(" ");
    again.press("right");
    again.press("enter");
    let (plain, plain_sent) = listing(80, 24, threads());
    plain.press("alt+l");
    crate::testing::shortcut(&plain, "delete");

    assert_eq!(asked, [ClientMessage::Worktree(request::Worktree { thread: ThreadId(4) })]);
    assert!(offered.contains("2 uncommitted changes") && offered.contains("1 untracked file"), "{offered}");
    assert!(!clean.contains("loses"), "{clean}");
    assert_eq!(deletions(&sent), [(4, true)]);
    assert_eq!(deletions(&again_sent), [(4, false)]);
    assert!(plain_sent.borrow().is_empty(), "asked of a thread in no worktree: {:?}", plain_sent.borrow());
}

#[test]
fn an_unavailable_worktree_deletion_cannot_be_selected() {
    let (app, sent) = confirming_worktree(None);
    app.type_text("3");
    app.press("enter");
    assert!(deletions(&sent).is_empty());
}

#[test]
fn project_removal_names_the_threads_at_risk_and_defaults_to_keep() {
    let (app, sent) = listing(80, 24, threads());
    app.press("alt+l");
    app.press("up");
    crate::testing::shortcut(&app, "delete");
    let asked = settled(&app);
    app.press("enter");
    let sent_early = sent.borrow().clone();
    crate::testing::shortcut(&app, "delete");
    app.press("right");
    app.press("enter");
    let id = project_of(PROJECT);
    for thread in [4, 2, 1] {
        app.proxy().send(WorkspaceUpdate::Unlisted { thread: ThreadId(thread) }).unwrap();
    }
    app.proxy().send(WorkspaceUpdate::ProjectUnlisted { project: id }).unwrap();
    app.proxy().send(replying(|asked| matches!(asked, ClientMessage::RemoveProject(_)), Ok(()))).unwrap();
    let removed = settled(&app);

    let says = ["Remove project “project” and delete its 3 threads?", "Path: ~/project"];
    assert!(in_order(&asked, &says), "{asked}");
    assert!(sent_early.is_empty());
    assert_eq!(*sent.borrow(), [ClientMessage::RemoveProject(request::RemoveProject { project: id })]);
    assert!(removed.contains("Removed “project”."), "{removed}");
    assert_eq!(rows(&removed)[..3], ["Projects", "› site", "failed Deploy the site test"], "{removed}");
}
