use super::*;
use crate::testing::WholeList;
use crate::testing::*;
use lithium_client::machine::Linked;
use lithium_protocol::Bytes;
use lithium_protocol::machines::{MachineAccess, Member, WorkSwitches};
use lithium_protocol::request;
use lithium_protocol::{
    AcceptedAnswers, Answer, ClientMessage, Deleted, Failure, FileEntry, FileMatches, ForkedFrom, Found, GroupUpdate,
    Head, ItemId, ItemKind, Limit, LimitReading, Limits, ModelList, Models, NewWorktree, Project, ProjectRepository,
    Question, RemoteChild, Reply, RequestId, RuntimeMode, Selection, Setting, Settings, ThreadEvent, ThreadId,
    ThreadPlace, ThreadState, ThreadSummary, Upload, UsedPercent, Window, WorkspaceUpdate,
};
use opentui::testing::TestApp;
use std::num::NonZeroU32;

mod children;
mod deletion;
mod drafts;
mod machines;
mod navigation;
mod notifications;
mod panes;
mod projects;
mod reconnect;
mod review;
mod side_chats;
mod starting;
mod status;

fn palette_open(app: &TestApp, title: &str, thread: u64) {
    use lithium_protocol::FoundThread;
    crate::testing::shortcut(app, "f f");
    app.type_text(title);
    app.advance(search::PAUSE);
    let request = searched().pop().expect("nothing was searched for");
    let threads = vec![FoundThread { thread: ThreadId(thread), hint: None }];
    app.proxy().send(lithium_testing::reply(request, Ok(Found { threads, messages: Vec::new() }))).unwrap();
    settled(app);
    app.press("enter");
}

/// The id each search sent carries, in the order sent.
fn searched() -> Vec<RequestId> {
    let searches =
        requests().into_iter().filter(|(_, sent)| matches!(sent, ClientMessage::Search(request::Search { .. })));
    searches.map(|(request, _)| request).collect()
}

fn changed(mut thread: Thread, events: &[ThreadEvent]) -> Thread {
    for event in events {
        thread.apply(event);
    }
    thread
}

/// Without what an opening says is held of the thread, which only changes how much of it comes.
fn thread_requests(sent: &[ClientMessage]) -> Vec<ClientMessage> {
    sent.iter()
        .filter(|message| {
            !matches!(
                message,
                ClientMessage::Workspace(_)
                    | ClientMessage::Group(_)
                    | ClientMessage::Seen(_)
                    | ClientMessage::LeaveStream(_)
            )
        })
        .cloned()
        .map(|message| match message {
            ClientMessage::Open(open) => ClientMessage::Open(request::Open { held: None, ..open }),
            other => other,
        })
        .collect()
}

fn asked_in(id: u64, folder: &str, text: &str) -> Thread {
    let thread = Thread::new(ThreadId(id), "test", folder);
    changed(
        thread,
        &[
            ThreadEvent::MessageWaiting {
                agent: None,
                item: ItemId(0),
                text: text.to_owned(),
                send_id: None,
                selection: None,
                attachments: Vec::new(),
                held: false,
                unattended: false,
                scheduled_task: None,
            },
            ThreadEvent::TurnStarted { message: ItemId(0), at: None },
            ThreadEvent::ItemStarted {
                item: ItemId(1),
                kind: ItemKind::AssistantText,
                text: "Its answer".into(),
                at: None,
            },
            ThreadEvent::ItemCompleted { item: ItemId(1), at: None },
            ThreadEvent::TurnCompleted { at: None },
        ],
    )
}

/// The project of [`PROJECT`] stays listed once its threads are gone.
fn back(app: &TestApp, threads: Vec<lithium_protocol::ThreadSummary>) {
    app.proxy().send(dropped()).unwrap();
    app.proxy().send(Reconnected).unwrap();
    let mut projects = projects_of(&threads);
    if !projects.iter().any(|project| project.folder == PROJECT) {
        projects.push(project(PROJECT));
    }
    let (agents, remembered) = (vec!["test".to_owned()], Default::default());
    app.proxy()
        .send(WholeList { agents, remembered, projects, threads, choosing: Vec::new(), accounts: Vec::new() })
        .unwrap();
}

/// Matches the thread 4 of [`threads`].
fn notes(id: u64) -> Thread {
    let mut thread = Thread::new(ThreadId(id), "test", PROJECT);
    for event in [
        ThreadEvent::MessageWaiting {
            agent: None,
            item: ItemId(0),
            text: "Write the notes".to_owned(),
            send_id: None,
            selection: None,
            attachments: Vec::new(),
            held: false,
            unattended: false,
            scheduled_task: None,
        },
        ThreadEvent::TurnStarted { message: ItemId(0), at: None },
        ThreadEvent::ItemStarted {
            item: ItemId(1),
            kind: ItemKind::ToolCall,
            text: "Write notes.txt".to_owned(),
            at: None,
        },
        ThreadEvent::Asked {
            item: ItemId(2),
            text: "Write notes.txt".to_owned(),
            call: Some(ItemId(1)),
            input: None,
            takes: AcceptedAnswers::default(),
            at: None,
        },
    ] {
        thread.apply(&event);
    }
    thread
}

fn new_thread(agent: Option<&str>, folder: &str) -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
    starting(80, 24, StartPage::New { agent: agent.map(str::to_owned), folder: folder.to_owned() })
}

fn start(agent: Option<&str>, folder: &str) -> ClientMessage {
    ClientMessage::Start(request::Start {
        agent: agent.map(str::to_owned),
        selection: None,
        folder: folder.to_owned(),
        worktree: None,
        first: None,
        send_id: unnamed_id(),
    })
}

/// `resets` is seconds after [`EPOCH`].
fn heard_of(minutes: u32, models: Option<Models>, used: Option<u8>, resets: Option<u64>) -> LimitReading {
    let window = Window { minutes: NonZeroU32::new(minutes).unwrap(), models };
    let used = used.map(|used| UsedPercent::try_from(used).unwrap());
    LimitReading { limit: Limit::new(window, used, resets.map(|resets| EPOCH + resets)).unwrap(), heard: EPOCH - 60 }
}

fn heard(minutes: u32, used: u8, resets: u64) -> LimitReading {
    heard_of(minutes, None, Some(used), Some(resets))
}

fn delegating() -> (Thread, Thread, WholeList) {
    let mut parent = earlier();
    parent.tasks.push(lithium_protocol::Task {
        id: 1,
        child: ThreadId(5),
        child_message: None,
        machine: None,
        member: None,
        title: "Write the notes".to_owned(),
        agent: "test".to_owned(),
        selection: None,
        request: None,
        after: Some(ItemId(1)),
        ended: None,
        delivered: None,
        native: None,
        progress: None,
        started: None,
    });
    let mut child = notes(5);
    child.delegated_from = Some(lithium_protocol::DelegatedFrom {
        thread: THREAD,
        task: 1,
        title: "Write the notes".to_owned(),
        native: false,
    });
    let mut listed = summary(5, PROJECT, "Write the notes", ThreadState::Asking);
    listed.parent = Some(THREAD);
    let threads = vec![summary(THREAD.0, PROJECT, "Earlier question", ThreadState::Working), listed];
    (
        parent,
        child,
        WholeList {
            projects: projects_of(&threads),
            remembered: Default::default(),
            agents: vec!["test".to_owned()],
            threads,
            choosing: Vec::new(),
            accounts: Vec::new(),
        },
    )
}

fn choose(app: &TestApp, title: &str) {
    let chosen = |frame: &str| rows(frame).into_iter().any(|row| row.starts_with('›') && row.contains(title));
    for key in std::iter::repeat_n("up", 12).chain(std::iter::repeat_n("down", 24)) {
        if chosen(&settled(app)) {
            return;
        }
        app.press(key);
    }
    panic!("no row holds {title:?}:\n{}", settled(app));
}
