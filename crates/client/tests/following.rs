//! The copy the library holds of a thread, as its streams are heard with no app around it.

mod mock;

use lithium_client::daemons::{Daemons, Notice, Page, Shown, Ticket};
use lithium_client::group::GroupKey;
use lithium_client::link::{Disconnected, Heard, Listener, Opened, Outage};
use lithium_client::machine::{Machine, ProjectAt, ThreadAt};
use lithium_client::response::Response;
use lithium_client::response::project::ProjectResponse;
use lithium_client::response::thread::ThreadResponse;
use lithium_client::unsent::DraftOf;
use lithium_protocol::machines::{MachineAccess, Member, WorkSwitches};
use lithium_protocol::{
    At, CachedListing, ClientLine, ClientMessage, DaemonLine, Failure, Favorites, GroupUpdate, ItemId, ItemKind,
    MachinesListed, OrganizeAction, Project, ProjectId, ProjectRepository, Question, RequestId, Source, Task, Thread,
    ThreadEvent, ThreadId, ThreadSummary, ThreadUpdate, Workspace, WorkspaceUpdate,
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
            Notice::Response { ticket, response: Response::Thread(ThreadResponse::Organized(_)) } => {
                let texts = daemons.thread(id).unwrap().items.iter().map(|item| item.text.clone()).collect();
                told.push(Told::Answered(ticket, texts));
            }
            Notice::Dropped { dropped, .. } => told.push(Told::Dropped(dropped.unanswered)),
            _ => {}
        }
    }
    told
}

fn answer_open(client: &mut Client, thread: Thread) -> RequestId {
    let stream = client.request_id(|message| matches!(message, ClientMessage::Open(open) if open.thread == thread.id));
    client.hear_line(lithium_testing::reply(stream, Ok(())));
    client.hear_line(lithium_testing::whole(stream, 1, &ThreadUpdate::Snapshot { thread: Box::new(thread) }));
    stream
}

/// A thread followed on its stream, numbered 1 so far, with a pin asked of it.
fn pinning() -> (Client, ThreadAt, RequestId, Ticket, RequestId) {
    let mut client = Client::new();
    let id = ThreadAt::new(Machine::HERE, ThreadId(3));
    client.daemons.open(id).unwrap();
    let stream = answer_open(&mut client, Thread::new(id.id, "test", "/work/project"));
    let ticket = client.daemons.organize_thread(id, OrganizeAction::Pin).unwrap();
    let asked = client.request_id(|message| matches!(message, ClientMessage::Organize(_)));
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
    let dropped = Disconnected { reason: "gone".to_owned(), outage: Outage::Retrying };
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
    let id = ThreadAt::new(Machine::HERE, ThreadId(3));
    let thread = Thread::new(id.id, "test", "/work/project");
    client.daemons.open(id).unwrap();
    let first = answer_open(&mut client, thread.clone());

    client.daemons.show(Shown::default());
    client.daemons.open(id).unwrap();
    let again = answer_open(&mut client, thread);
    client.hear_line(lithium_testing::item(first, 2, &said(0, "Said before it was left")));
    client.hear_line(lithium_testing::item(again, 2, &said(1, "Said since")));

    let texts: Vec<String> = client.daemons.thread(id).unwrap().items.iter().map(|item| item.text.clone()).collect();
    assert_eq!(texts, ["Said since"]);
}

/// The quiet fault is a subagent left waiting on an answer the user is never shown to give: here one two levels under
/// the thread shown, each level's task told before its child is made, before the link drops and once it is back.
#[test]
fn a_question_under_a_child_asks_on_the_thread_shown_and_again_once_the_link_is_back() {
    let mut client = Client::new();
    let at = ThreadAt::new(Machine::HERE, ThreadId(3));
    let delegating = |id: u64, child: u64| {
        let mut thread = Thread::new(ThreadId(id), "test", "/work/project");
        let task = Task {
            id: 1,
            child: ThreadId(child),
            child_message: None,
            machine: None,
            member: None,
            title: "Look into it".to_owned(),
            agent: "test".to_owned(),
            selection: None,
            request: None,
            after: None,
            ended: None,
            delivered: None,
            native: None,
            progress: None,
            started: None,
        };
        thread.apply(&ThreadEvent::TaskStarted { task: Box::new(task) });
        thread
    };
    let (parent, child) = (delegating(3, 4), delegating(4, 5));
    let mut asking = Thread::new(ThreadId(5), "test", "/work/project");
    let question =
        Question { header: "Port".to_owned(), text: "Which port?".to_owned(), choices: Vec::new(), several: false };
    asking.apply(&ThreadEvent::Questioned { item: ItemId(1), questions: vec![question], at: None });
    let shown = Shown { page: Page::Thread(at), ..Shown::default() };
    let outlined = |client: &mut Client, thread: &Thread| {
        client.daemons.show(shown.clone());
        let stream = client.request_id(|asked| matches!(asked, ClientMessage::Outline(of) if of.thread == thread.id));
        client.hear_line(lithium_testing::whole(stream, 1, &thread.outline()));
        client.daemons.show(shown.clone());
    };
    let asks =
        |client: &Client| client.daemons.asks_under(at).0.into_iter().map(|asked| asked.thread).collect::<Vec<_>>();

    let workspace = client.request_id(|asked| matches!(asked, ClientMessage::Workspace(_)));
    let snapshot = WorkspaceUpdate::Snapshot { workspace: Box::new(holding(ProjectId(1))) };
    client.hear_line(lithium_testing::whole(workspace, 0, &snapshot));
    let made = |client: &mut Client, number: u64, thread: &Thread| {
        client.daemons.show(shown.clone());
        let early = |line: &ClientLine| {
            matches!(&line.message, ClientMessage::Outline(asked) if asked.thread == thread.id).then_some(line.id)
        };
        let early: Vec<RequestId> = client.sent.borrow().iter().filter_map(early).collect();
        for asked in early {
            client.hear_line(lithium_testing::reply::<()>(asked, Err(Failure::not_found("no such thread"))));
        }
        let listed = WorkspaceUpdate::Listed { thread: thread.summary() };
        client.hear_line(lithium_testing::item(workspace, number, &listed));
    };

    client.daemons.open(at).unwrap();
    answer_open(&mut client, parent.clone());
    made(&mut client, 1, &child);
    outlined(&mut client, &child);
    made(&mut client, 2, &asking);
    outlined(&mut client, &asking);
    let before = asks(&client);
    client.hear(Heard::Dropped(Disconnected { reason: "gone".to_owned(), outage: Outage::Retrying }));
    let down = asks(&client);
    client.hear(Heard::Reconnected);
    answer_open(&mut client, parent);
    assert!(client.daemons.follows(at));
    // Every depth is asked for at once, so the deepest may answer first.
    outlined(&mut client, &asking);
    outlined(&mut client, &child);

    assert_eq!(before, [ThreadId(5)]);
    assert_eq!(down, [], "a question asked over a link that dropped cannot be answered");
    assert_eq!(asks(&client), [ThreadId(5)]);
    let opened = |line: &&ClientLine| matches!(&line.message, ClientMessage::Open(asked) if asked.thread != at.id);
    assert_eq!(client.sent.borrow().iter().filter(opened).count(), 0, "a child's conversation was asked for");
}

/// The quiet fault is a project said to be added while the list does not hold it, so that nothing enters it: here a
/// daemon just started replies at its workspace's count, 0, before the workspace's opening snapshot comes.
#[test]
fn a_reply_at_a_streams_first_count_waits_for_its_opening() {
    let mut client = Client::new();
    let workspace = client.request_id(|message| matches!(message, ClientMessage::Workspace(_)));
    let added = client.daemons.add_project(Machine::HERE, "/work/project".to_owned()).unwrap();
    let asked = client.request_id(|message| matches!(message, ClientMessage::AddProject(_)));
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
        identity: None,
        linked: false,
        id: project,
        title: "project".to_owned(),
        folder: "/work/project".to_owned(),
        added: None,
        active: None,
        defaults: Default::default(),
        actions: Vec::new(),
        checkout: false,
        missing: false,
    };
    Workspace {
        favorites: Default::default(),
        agents: Vec::new(),
        choosing: Vec::new(),
        accounts: Vec::new(),
        proxies: Vec::new(),
        projects: vec![project],
        remembered: Default::default(),
        threads: Vec::new(),
        default_mode: Default::default(),
        agents_start_fast: false,
        keep_awake: None,
        remove_worktrees_on_archive: None,
        last_agent: None,
        writer: None,
        writers: Vec::new(),
        scratch: None,
        not_loaded: Vec::new(),
    }
}

/// The quiet fault is a project left out of its repository's group, as the answer awaited while it changed was read
/// before it did.
#[test]
fn a_project_that_changes_while_its_repository_is_asked_for_is_asked_about_again() {
    let mut client = Client::new();
    let id = ProjectId(1);
    let stream = client.request_id(|message| matches!(message, ClientMessage::Workspace(_)));
    let snapshot = WorkspaceUpdate::Snapshot { workspace: Box::new(holding(id)) };
    client.hear_line(lithium_testing::whole(stream, 0, &snapshot));
    let asked = |client: &Client| client.request_id(|message| matches!(message, ClientMessage::Repositories(_)));
    let repository =
        |named: Option<&str>| vec![ProjectRepository { project: id, repository: named.map(str::to_owned) }];

    let first = asked(&client);
    let project = holding(id).projects.remove(0);
    client.hear_line(lithium_testing::item(stream, 1, &WorkspaceUpdate::ProjectListed { project }));
    client.hear_line(lithium_testing::reply(first, Ok(repository(None))));
    client.hear_line(lithium_testing::reply(asked(&client), Ok(repository(Some("github.com/someone/project")))));

    let key = client.daemons.grouping().key_of(ProjectAt::new(Machine::HERE, id), "/work/project");
    assert!(matches!(key, GroupKey::Repository(_)), "{key:?}");
}

fn group(access: MachineAccess) -> MachinesListed {
    let member = Member {
        name: "studio".into(),
        access,
        addresses: vec![],
        off: false,
        connected: true,
        other_links: None,
        last_connected: None,
    };
    MachinesListed { members: vec![member], ..Default::default() }
}

fn from_studio(client: &mut Client, line: DaemonLine) {
    let machine = client.daemons.machines().member("studio").unwrap();
    _ = client.inbox.hear(machine, Heard::Said(Box::new(line)));
    while client.daemons.notice(&Shown::default()).is_some() {}
}

#[test]
fn lost_access_clears_remote_work_but_keeps_the_draft_for_when_it_returns() {
    let role =
        |access| GroupUpdate::Reachability { needs_access: false, access, by: None, lan: None, listening: vec![] };
    let members = GroupUpdate::Machines(Box::new(group(MachineAccess::Full(WorkSwitches::BOTH))));
    let catalogue = GroupUpdate::Catalogue {
        listings: vec![CachedListing {
            machine: "studio".into(),
            confirmed: 1,
            current: true,
            projects: holding(ProjectId(1)).projects,
            repositories: vec![],
            scratch: None,
            threads: vec![],
        }],
    };
    let mut client = Client::new();
    let workspace = |message: &ClientMessage| matches!(message, ClientMessage::Workspace(_));
    let snapshot = WorkspaceUpdate::Snapshot { workspace: Box::new(holding(ProjectId(1))) };
    client.hear_line(lithium_testing::whole(client.request_id(workspace), 0, &snapshot));
    let group = client.request_id(|message| matches!(message, ClientMessage::Group(_)));
    client.hear_line(lithium_testing::item(group, 1, &members));
    let remote = client.daemons.machines().member("studio").unwrap();
    let first = client.request_id(workspace);
    from_studio(&mut client, lithium_testing::whole(first, 0, &snapshot));
    let project = ProjectAt::new(remote, ProjectId(1));
    assert!(client.daemons.project(project).is_some());
    let id = ThreadAt::new(remote, ThreadId(3));
    let thread = Thread::new(id.id, "test", "/work/project");
    let opened = Opened { thread, stream: RequestId(9999), number: 1 };
    client.daemons.follow(id, opened);
    let draft = DraftOf::Thread(id);
    client.daemons.type_into(draft, "unsent".into());

    client.hear_line(lithium_testing::item(group, 2, &role(MachineAccess::Limited)));
    client.hear_line(lithium_testing::item(group, 3, &catalogue));
    from_studio(&mut client, lithium_testing::whole(first, 1, &snapshot));
    assert!(client.daemons.project(project).is_none());
    assert!(client.daemons.project(ProjectAt::new(Machine::HERE, ProjectId(1))).is_some());
    assert!(!client.daemons.up(remote));
    assert!(!client.daemons.machines().hosts_projects(remote));
    assert!(client.daemons.open(id).is_none());

    client.hear_line(lithium_testing::item(group, 4, &role(MachineAccess::Full(WorkSwitches::BOTH))));
    let next = client.request_id(workspace);
    assert_ne!(next, first);
    from_studio(&mut client, lithium_testing::whole(next, 0, &snapshot));
    assert!(client.daemons.project(project).is_some());
    assert!(
        client
            .sent
            .borrow()
            .iter()
            .any(|line| matches!(&line.message, ClientMessage::Open(ask) if ask.thread == id.id))
    );
    assert_eq!(client.daemons.unsent().draft(draft).text, "unsent");
}

/// Threads left behind would show twice once it is back, and the daemon, with nothing new to say of them, would leave
/// them missing.
#[test]
fn a_machine_that_goes_takes_what_it_lists_with_it_and_lists_it_again_on_coming_back() {
    let mut client = Client::new();
    let stream = client.request_id(|message| matches!(message, ClientMessage::Group(_)));
    let thread = |id, title: &str| ThreadSummary {
        title: title.to_owned(),
        ..Thread::new(ThreadId(id), "test", "/work/project").summary()
    };
    let listing = |confirmed, threads| CachedListing {
        machine: "studio".into(),
        confirmed,
        current: true,
        projects: vec![],
        repositories: vec![],
        scratch: None,
        threads,
    };
    let first = listing(1, vec![thread(1, "kept"), thread(2, "deleted")]);
    let second = listing(2, vec![thread(1, "renamed"), thread(3, "added")]);
    let changed = |change| GroupUpdate::Listings { changed: Vec::from_iter(change), gone: vec![] };
    let machines = |listed| GroupUpdate::Machines(Box::new(listed));
    let mut hear = |number, update: GroupUpdate| {
        let Client { daemons, inbox, .. } = &mut client;
        _ = inbox.hear(Machine::HERE, Heard::Said(Box::new(lithium_testing::item(stream, number, &update))));
        while let Some(notice) = daemons.notice(&daemons.shows().clone()) {
            // As an app does once it has cleaned up after the machine.
            if let Notice::Went(machine) = notice {
                daemons.forget(machine);
            }
        }
        let list = daemons.thread_list().read();
        let mut titles: Vec<String> = list.threads.values().map(|thread| thread.title.clone()).collect();
        titles.sort_unstable();
        titles
    };

    hear(1, machines(group(MachineAccess::Full(WorkSwitches::BOTH))));
    hear(2, changed(first.since(None)));
    assert_eq!(hear(3, changed(second.since(Some(&first)))), ["added", "renamed"]);
    // It is back before the daemon has said its listing went.
    assert_eq!(hear(4, machines(MachinesListed::default())), [""; 0]);
    assert_eq!(hear(5, machines(group(MachineAccess::Full(WorkSwitches::BOTH)))), ["added", "renamed"]);
}

#[test]
fn favorites_of_a_machine_with_limited_access_cannot_reach_this_machine_through_an_open_workspace() {
    let mut client = Client::new();
    let group_stream = client.request_id(|message| matches!(message, ClientMessage::Group(_)));
    let role = |n, kind| lithium_testing::item(group_stream, n, &GroupUpdate::Machines(Box::new(group(kind))));
    let star = |id: &str| Favorites::default().toggle("test".into(), id.into(), 1);
    client.hear_line(role(1, MachineAccess::Limited));
    let workspace = client.request_id(|message| matches!(message, ClientMessage::Workspace(_)));
    let snapshot = Workspace { favorites: star("initial"), ..holding(ProjectId(1)) };
    let first = WorkspaceUpdate::Snapshot { workspace: Box::new(snapshot) };
    from_studio(&mut client, lithium_testing::whole(workspace, 0, &first));
    let changed = |n, id| lithium_testing::item(workspace, n, &WorkspaceUpdate::Favorites { favorites: star(id) });
    client.hear_line(role(2, MachineAccess::Full(WorkSwitches::BOTH)));
    from_studio(&mut client, changed(1, "approved"));
    client.hear_line(role(3, MachineAccess::Limited));
    from_studio(&mut client, changed(2, "later"));
    let favorite = |id| client.daemons.models().favorite(Machine::HERE, "test", id);
    assert!(!favorite("initial") && favorite("approved") && !favorite("later"));
    let sent = client.sent.borrow();
    let merged = sent.iter().filter_map(|line| match &line.message {
        ClientMessage::MergeFavorites(request) => Some(&request.favorites),
        _ => None,
    });
    assert!(merged.eq([&star("approved")]));
}
