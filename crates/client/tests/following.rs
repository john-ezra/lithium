//! The copy the library holds of a thread, as its streams are heard with no app around it.

use lithium_client::daemons::{Daemons, Notice, Shown, Ticket};
use lithium_client::drafts::Drafts;
use lithium_client::inbox::{Inbox, Waker};
use lithium_client::link::{Disconnected, Heard, Listener, Opened, Transport};
use lithium_client::machine::{Machine, Machines, ProjectAt, ThreadAt};
use lithium_client::response::Response;
use lithium_client::response::project::ProjectResponse;
use lithium_client::response::thread::ThreadResponse;
use lithium_protocol::machines::MachinesRequest;
use lithium_protocol::{
    At, ClientLine, ClientMessage, DaemonLine, ItemId, ItemKind, OrganizeAction, Project, ProjectId, RequestId, Source,
    Thread, ThreadEvent, ThreadId, ThreadUpdate, Workspace, WorkspaceUpdate, Writer, request,
};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

struct Sent(Rc<RefCell<Vec<ClientLine>>>);

impl Transport for Sent {
    fn send(&mut self, _: Machine, line: ClientLine) -> bool {
        self.0.borrow_mut().push(line);
        true
    }

    fn link(&mut self, _: Machine, _: &str) {}

    fn unlink(&mut self, _: Machine) {}

    fn reconnected(&mut self, _: Machine) {}

    fn ask_machines(&mut self, _: u64, _: MachinesRequest) {}
}

struct Asleep;

impl Waker for Asleep {
    fn wake(&self) -> bool {
        true
    }
}

fn hear(daemons: &mut Daemons, inbox: &Inbox, line: DaemonLine) {
    _ = inbox.hear(Machine::HERE, Heard::Said(Box::new(line)));
    while daemons.notice(&daemons.shows().clone()).is_some() {}
}

/// What the app is told of each, in order: the texts the copy holds as it hears an answer, and the tickets a drop
/// leaves unanswered.
#[derive(Debug, PartialEq)]
enum Told {
    Answered(Ticket, Vec<String>),
    Dropped(Vec<Ticket>),
}

fn told(daemons: &mut Daemons, inbox: &Inbox, id: ThreadAt, heard: Heard) -> Vec<Told> {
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
fn pinning() -> (Daemons, Inbox, ThreadAt, RequestId, Ticket, RequestId) {
    let sent = Rc::new(RefCell::new(Vec::new()));
    let inbox = Inbox::new(Arc::new(Asleep));
    let mut daemons = Daemons::new(Box::new(Sent(sent.clone())), inbox.clone(), Machines::here_only(), Drafts::none());
    let id = ThreadAt::new(Machine::HERE, ThreadId(3));
    let stream = RequestId(1);
    daemons.follow(id, Opened { thread: Thread::new(id.id, "test", "/work/project"), stream, number: 1 });
    let ticket = daemons.organize_thread(id, OrganizeAction::Pin).unwrap();
    let asked = sent.borrow().last().unwrap().id;
    (daemons, inbox, id, stream, ticket, asked)
}

/// The quiet fault is an answer told while the copy does not yet show what it answers.
#[test]
fn a_reply_is_told_only_once_the_copy_holds_the_change_it_names() {
    let (mut daemons, inbox, id, stream, ticket, asked) = pinning();
    let at = At::of(Source::Thread(id.id), 2);

    let replied = told(&mut daemons, &inbox, id, Heard::Said(Box::new(lithium_testing::reply_at(asked, Ok(()), at))));
    let folded = lithium_testing::item(stream, 2, &said(0, "Pinned"));
    let caught_up = told(&mut daemons, &inbox, id, Heard::Said(Box::new(folded)));

    assert_eq!(replied, []);
    assert_eq!(caught_up, [Told::Answered(ticket, vec!["Pinned".to_owned()])]);
}

/// A reply held when the link drops is answered as the drop answers every other: never, and said so.
#[test]
fn a_reply_held_when_the_link_drops_goes_unanswered() {
    let (mut daemons, inbox, id, _, ticket, asked) = pinning();
    let at = At::of(Source::Thread(id.id), 2);

    told(&mut daemons, &inbox, id, Heard::Said(Box::new(lithium_testing::reply_at(asked, Ok(()), at))));
    let dropped = Disconnected { reason: "gone".to_owned(), retrying: true, untried: false };
    let after = told(&mut daemons, &inbox, id, Heard::Dropped(dropped));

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
    let sent = Rc::new(RefCell::new(Vec::new()));
    let inbox = Inbox::new(Arc::new(Asleep));
    let mut daemons = Daemons::new(Box::new(Sent(sent.clone())), inbox.clone(), Machines::here_only(), Drafts::none());
    sent.borrow_mut().clear();
    let id = ThreadAt::new(Machine::HERE, ThreadId(3));
    let thread = Thread::new(id.id, "test", "/work/project");
    let first = RequestId(1);
    daemons.follow(id, Opened { thread: thread.clone(), stream: first, number: 1 });

    daemons.show(Shown::default());
    daemons.open(id).unwrap();
    let again = sent.borrow().last().unwrap().id;
    hear(&mut daemons, &inbox, lithium_testing::reply(again, Ok(())));
    hear(&mut daemons, &inbox, lithium_testing::whole(again, 1, &ThreadUpdate::Snapshot { thread: Box::new(thread) }));
    hear(&mut daemons, &inbox, lithium_testing::item(first, 2, &said(0, "Said before it was left")));
    hear(&mut daemons, &inbox, lithium_testing::item(again, 2, &said(1, "Said since")));

    let asked: Vec<ClientMessage> = sent.borrow().iter().map(|line| line.message.clone()).collect();
    assert_eq!(
        asked,
        [ClientMessage::LeaveStream(request::LeaveStream { stream: first }), request::Open { thread: id.id }.into()]
    );
    let texts: Vec<String> = daemons.thread(id).unwrap().items.iter().map(|item| item.text.clone()).collect();
    assert_eq!(texts, ["Said since"]);
}

/// The quiet fault is a project said to be added while the list does not hold it, so that nothing enters it: here a
/// daemon just started replies at its workspace's count, 0, before the workspace's opening snapshot comes.
#[test]
fn a_reply_at_a_streams_first_count_waits_for_its_opening() {
    let sent = Rc::new(RefCell::new(Vec::new()));
    let inbox = Inbox::new(Arc::new(Asleep));
    let mut daemons = Daemons::new(Box::new(Sent(sent.clone())), inbox.clone(), Machines::here_only(), Drafts::none());
    let workspace = sent.borrow().iter().find(|line| matches!(line.message, ClientMessage::Workspace(_))).unwrap().id;
    let added = daemons.add_project(Machine::HERE, "/work/project".to_owned()).unwrap();
    let asked = sent.borrow().last().unwrap().id;
    let project = ProjectId(1);
    let at = At::of(Source::Workspace, 0);
    let told_made = |daemons: &mut Daemons, line: DaemonLine| {
        _ = inbox.hear(Machine::HERE, Heard::Said(Box::new(line)));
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

    let replied = told_made(&mut daemons, lithium_testing::reply_at(asked, Ok(project), at));
    let snapshot = WorkspaceUpdate::Snapshot { workspace: Box::new(holding(project)) };
    let opened = told_made(&mut daemons, lithium_testing::whole(workspace, 0, &snapshot));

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
