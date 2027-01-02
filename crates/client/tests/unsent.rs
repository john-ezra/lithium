//! What the user typed and no daemon has taken, held by the library with no app around it: a stand-in link records what
//! is sent, and what the daemon says is heard as the links would hear it.

mod mock;

use lithium_client::chooser;
use lithium_client::client::NewThreadState;
use lithium_client::link::{Disconnected, Heard, Outage};
use lithium_client::machine::Machine;
use lithium_client::new_thread::NewThread;
use lithium_client::unsent::{DraftOf, Opens};
use lithium_protocol::{ClientMessage, RuntimeMode, Selection, Thread, ThreadId, ThreadUpdate};
use mock::Client;

const PROJECT: &str = "/work/project";
const OTHER: &str = "/work/other";

#[test]
fn a_thread_starting_as_the_link_drops_is_started_by_the_same_start_asked_again_once_the_link_is_back() {
    let mut client = Client::new();
    client.daemons.open_new_thread(NewThread::named(Some("test".to_owned()), PROJECT.to_owned()));
    client.daemons.type_into(DraftOf::New, "Hello".to_owned());
    client.daemons.start(Machine::HERE, false).unwrap();
    client.hear(Heard::Dropped(Disconnected {
        reason: "the daemon closed the connection".to_owned(),
        outage: Outage::Retrying,
    }));
    client.hear(Heard::Reconnected);
    let asked = client.request_id(|message| matches!(message, ClientMessage::Start(_)));
    client.hear_line(lithium_testing::reply(asked, Ok(())));
    let thread = Box::new(Thread::new(ThreadId(7), "test", PROJECT));
    client.hear_line(lithium_testing::whole(asked, 1, &ThreadUpdate::Snapshot { thread }));

    let sent = client.sent.borrow();
    let requests: Vec<_> = sent
        .iter()
        .map(|line| &line.message)
        .filter(|message| matches!(message, ClientMessage::Start(_) | ClientMessage::Send(_)))
        .collect();
    let [ClientMessage::Start(start), ClientMessage::Start(again), ClientMessage::Send(message)] = requests[..] else {
        panic!("{requests:?}");
    };
    assert_eq!(start, again, "the start was sent again by another name");
    assert_eq!((message.thread, message.text.as_str()), (ThreadId(7), "Hello"));
    assert!(client.daemons.unsent().draft(DraftOf::New).is_empty(), "the first message is back in the box");
}

#[test]
fn a_new_thread_starts_once_where_and_on_what_the_app_last_drew_whatever_moved_since() {
    let mut client = Client::new();
    let choices = NewThread::named(Some("claude".to_owned()), PROJECT.to_owned());
    let selection =
        Selection { model: Some("drawn".to_owned()), mode: RuntimeMode::ApprovalRequired, ..Selection::default() };
    let drawn = NewThreadState {
        choices: choices.clone(),
        agent: Some("claude".to_owned()),
        selection: Some(selection.clone()),
        ..NewThreadState::default()
    };
    client.daemons.open_new_thread(choices);
    client.daemons.type_into(DraftOf::New, "Hello".to_owned());
    client.daemons.move_new(Machine::HERE, OTHER.to_owned());
    client.daemons.apply_choice(None, "codex".to_owned(), Selection::default(), chooser::Part::Model);
    client.daemons.choose_new_mode(RuntimeMode::FullAccess);
    // Drawn before its machine said what the agent picked takes, it shows no permissions, and does not start.
    client.daemons.start_drawn(&NewThreadState { selection: None, ..drawn.clone() }).unwrap();
    client.daemons.start_drawn(&drawn).unwrap();
    client.daemons.type_into(DraftOf::New, "Hello again".to_owned());
    client.daemons.start_drawn(&drawn).unwrap();

    let sent = client.sent.borrow();
    let starts =
        sent.iter().filter_map(|line| if let ClientMessage::Start(start) = &line.message { Some(start) } else { None });
    let [start] = starts.collect::<Vec<_>>()[..] else { panic!("not one start: {sent:?}") };
    assert_eq!((start.folder.as_str(), start.agent.as_deref()), (PROJECT, Some("claude")));
    assert_eq!(start.selection.as_ref(), Some(&selection));
}

#[test]
fn a_new_threads_draft_stays_in_its_project_while_a_new_thread_elsewhere_shows_and_comes_back_whole() {
    let mut client = Client::new();
    client.daemons.open_new_thread(NewThread::named(None, PROJECT.to_owned()));
    client.daemons.type_into(DraftOf::New, "for the project".to_owned());
    let parked = client.daemons.leave_new(Machine::HERE, false).expect("put aside under its project");
    let aside = client.daemons.unsent().aside();
    assert_eq!(aside.opens(None, Machine::HERE, OTHER), Opens::Fresh);
    client.daemons.open_new_thread(NewThread::named(None, OTHER.to_owned()));
    assert!(client.daemons.unsent().draft(DraftOf::New).is_empty(), "the draft went with the page");

    client.daemons.leave_new(Machine::HERE, false);
    assert_eq!(client.daemons.take_up_parked(parked), Some(Machine::HERE));
    assert_eq!(client.daemons.unsent().draft(DraftOf::New).text, "for the project");
    assert_eq!(client.daemons.unsent().new_thread().folder, PROJECT);
}

#[test]
fn an_older_daemon_cannot_start_a_copy_from_a_commit_and_lose_uncommitted_work() {
    let mut client = Client::new();
    client.daemons.open_new_thread(NewThread::named(Some("test".to_owned()), PROJECT.to_owned()));
    client.daemons.choose_placement(chooser::Placement::Isolated);
    client.daemons.type_into(DraftOf::New, "Review my edits".into());
    client.daemons.start(Machine::HERE, false).unwrap();

    assert!(!client.sent.borrow().iter().any(|line| matches!(line.message, ClientMessage::Start(_))));
    assert_eq!(client.daemons.unsent().draft(DraftOf::New).text, "Review my edits");
}
