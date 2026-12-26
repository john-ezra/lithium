use super::*;
use lithium_protocol::{LinkSource, PullRequestLink};

/// What the pane right of the conversation draws, a row to a line, at a width with no details column beyond it.
fn beside(frame: &str) -> String {
    let rows = frame.lines().filter_map(|row| row.split_once('│')).map(|(_, pane)| pane.trim());
    rows.filter(|row| !row.is_empty()).collect::<Vec<_>>().join("\n")
}

/// The quiet fault is an empty pane that goes on offering what its thread had as the pane opened, so that an agent
/// started or a pull request linked since looks as if nothing could show it.
#[test]
fn an_empty_pane_offers_the_agent_and_the_pull_request_its_thread_gains_while_it_is_open() {
    let (parent, _, list) = delegating();
    let task = Box::new(parent.tasks[0].clone());
    let (app, _) = showing(140, 24, Thread { tasks: Vec::new(), ..parent });
    app.proxy().send(list).unwrap();
    settled(&app);
    crate::testing::shortcut(&app, "w s right");
    settled(&app);
    let link = Box::new(PullRequestLink {
        host: "github.com".to_owned(),
        repository: "someone/project".to_owned(),
        number: 7,
        url: "https://github.com/someone/project/pull/7".to_owned(),
        source: LinkSource::Agent,
        snapshot: None,
        watch: None,
        linked: None,
    });
    app.proxy().send(said_of_thread(event(ThreadEvent::PullRequestLinked { link }))).unwrap();
    app.proxy().send(said_of_thread(event(ThreadEvent::TaskStarted { task }))).unwrap();
    let offered = beside(&settled(&app));

    assert!(offered.contains("#7") && offered.contains("Write the notes"), "{offered}");
}

#[test]
fn a_pane_cannot_submit_a_draft_while_the_user_is_reading_changes() {
    let (app, sent) = showing(140, 25, earlier());
    app.type_text("unsent draft");
    crate::testing::shortcut(&app, "g c");
    settled(&app);
    crate::testing::shortcut(&app, "m q");
    assert!(!sent.borrow().iter().any(|request| matches!(request, ClientMessage::Send(_))));
}
