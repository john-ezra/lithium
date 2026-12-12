//! The copy the library holds of a thread, as its streams are heard with no app around it.

mod mock;

use lithium_client::daemons::{Daemons, Notice, Shown, Ticket};
use lithium_client::link::{Disconnected, Heard, Listener, Opened};
use lithium_client::machine::{Machine, ProjectAt, ThreadAt};
use lithium_client::response::Response;
use lithium_client::response::project::ProjectResponse;
use lithium_client::response::thread::ThreadResponse;
use lithium_protocol::{
    At, ClientMessage, DaemonLine, ItemId, ItemKind, OrganizeAction, Project, ProjectId, RequestId, Source, Thread,
    ThreadEvent, ThreadId, ThreadUpdate, Workspace, WorkspaceUpdate, Writer, request,
};
use mock::Client;

/// What the app is told of each, in order: the texts the copy holds as it hears an answer, and the tickets a drop
/// leaves unanswered.
#[derive(Debug, PartialEq)]
enum Told {
    Answered(Ticket, Vec<String>),
    Dropped(Vec<Ticket>),
}

fn told(client: &mut Client, id: ThreadAt, heard: Heard) -> Vec<Told> {
    let Client { daemons, inbox, .. } = client;
    _ = inbox.hear(Machine::HERE, heard);
    let mut told = Vec::new();
    while let Some(notice) = daemons.notice(&daemons.shows().clone()) {
        match notice {
            Notice::Response { ticket, response: Response::Thread(ThreadResponse::Organized) } => {
                let texts = daemons.thread(id).unwrap().items.iter().map(|item| item.text.clone()).collect();
                told.push(Told::Answered(ticket, texts));
            }
            Notice::Dropped { dropped, .. } => told.push(Told::Dropped(dropped.unanswered)),
            _ => {}
        }
    }
    told
}

/// A thread followed on its stream, numbered 1 so far, with a pin asked of it.
fn pinning() -> (Client, ThreadAt, RequestId, Ticket, RequestId) {
    let mut client = Client::new();
    let id = ThreadAt::new(Machine::HERE, ThreadId(3));
    let stream = RequestId(1);
    client.daemons.follow(id, Opened { thread: Thread::new(id.id, "test", "/work/project"), stream, number: 1 });
    let ticket = client.daemons.organize_thread(id, OrganizeAction::Pin).unwrap();
    let asked = client.last_id();
    (client, id, stream, ticket, asked)
}

/// The quiet fault is an answer told while the copy does not yet show what it answers.
#[test]
fn a_reply_is_told_only_once_the_copy_holds_the_change_it_names() {
    let (mut client, id, stream, ticket, asked) = pinning();
    let at = At::of(Source::Thread(id.id), 2);

    let replied = told(&mut client, id, Heard::Said(Box::new(lithium_testing::reply_at(asked, Ok(()), at))));
    let folded = lithium_testing::item(stream, 2, &said(0, "Pinned"));
    let caught_up = told(&mut client, id, Heard::Said(Box::new(folded)));

    assert_eq!(replied, []);
    assert_eq!(caught_up, [Told::Answered(ticket, vec!["Pinned".to_owned()])]);
}

/// A reply held when the link drops is answered as the drop answers every other: never, and said so.
#[test]
fn a_reply_held_when_the_link_drops_goes_unanswered() {
    let (mut client, id, _, ticket, asked) = pinning();
    let at = At::of(Source::Thread(id.id), 2);

    told(&mut client, id, Heard::Said(Box::new(lithium_testing::reply_at(asked, Ok(()), at))));
    let dropped = Disconnected { reason: "gone".to_owned(), retrying: true, untried: false };
    let after = told(&mut client, id, Heard::Dropped(dropped));

    assert_eq!(after, [Told::Dropped(vec![ticket])]);
}

fn said(item: u64, text: &str) -> ThreadUpdate {
    let event =
        ThreadEvent::ItemStarted { item: ItemId(item), kind: ItemKind::AssistantText, text: text.into(), at: None };
    ThreadUpdate::Event { event }
}

/// The quiet fault is a copy that shows what a stream left behind said, over what the daemon holds.
#[test]
fn what_a_left_stream_still_says_changes_nothing_of_the_thread_opened_again() {
    let mut client = Client::new();
    client.sent.borrow_mut().clear();
    let id = ThreadAt::new(Machine::HERE, ThreadId(3));
    let thread = Thread::new(id.id, "test", "/work/project");
    let first = RequestId(1);
    client.daemons.follow(id, Opened { thread: thread.clone(), stream: first, number: 1 });

    client.daemons.show(Shown::default());
    client.daemons.open(id).unwrap();
    let again = client.last_id();
    client.hear_line(lithium_testing::reply(again, Ok(())));
    client.hear_line(lithium_testing::whole(again, 1, &ThreadUpdate::Snapshot { thread: Box::new(thread) }));
    client.hear_line(lithium_testing::item(first, 2, &said(0, "Said before it was left")));
    client.hear_line(lithium_testing::item(again, 2, &said(1, "Said since")));

    let asked = client.messages();
    assert_eq!(
        asked,
        [ClientMessage::LeaveStream(request::LeaveStream { stream: first }), request::Open { thread: id.id }.into()]
    );
    let texts: Vec<String> = client.daemons.thread(id).unwrap().items.iter().map(|item| item.text.clone()).collect();
    assert_eq!(texts, ["Said since"]);
}

/// The quiet fault is a project said to be added while the list does not hold it, so that nothing enters it: here a
/// daemon just started replies at its workspace's count, 0, before the workspace's opening snapshot comes.
#[test]
fn a_reply_at_a_streams_first_count_waits_for_its_opening() {
    let mut client = Client::new();
    let workspace =
        client.sent.borrow().iter().find(|line| matches!(line.message, ClientMessage::Workspace(_))).unwrap().id;
    let added = client.daemons.add_project(Machine::HERE, "/work/project".to_owned()).unwrap();
    let asked = client.last_id();
    let project = ProjectId(1);
    let at = At::of(Source::Workspace, 0);
    let told_made = |daemons: &mut Daemons, line: DaemonLine| {
        _ = client.inbox.hear(Machine::HERE, Heard::Said(Box::new(line)));
        let mut made = false;
        while let Some(notice) = daemons.notice(&daemons.shows().clone()) {
            if let Notice::Response { ticket, response: Response::Project(ProjectResponse::Made(id)) } = notice {
                assert_eq!((ticket, id), (added, project));
                made = true;
                let listed = daemons.project(ProjectAt::new(Machine::HERE, project));
                assert!(listed.is_some(), "told the project was added before the list held it");
            }
        }
        made
    };

    let replied = told_made(&mut client.daemons, lithium_testing::reply_at(asked, Ok(project), at));
    let snapshot = WorkspaceUpdate::Snapshot { workspace: Box::new(holding(project)) };
    let opened = told_made(&mut client.daemons, lithium_testing::whole(workspace, 0, &snapshot));

    assert_eq!((replied, opened), (false, true));
}

fn holding(project: ProjectId) -> Workspace {
    let project = Project {
        id: project,
        title: "project".to_owned(),
        folder: "/work/project".to_owned(),
        added: None,
        active: None,
        defaults: Default::default(),
        actions: Vec::new(),
        checkout: false,
    };
    Workspace {
        agents: Vec::new(),
        choosing: Vec::new(),
        accounts: Vec::new(),
        projects: vec![project],
        remembered: Default::default(),
        threads: Vec::new(),
        default_mode: Default::default(),
        last_agent: None,
        writer: Writer::default(),
        writers: Vec::new(),
        scratch: None,
        not_loaded: Vec::new(),
    }
}
