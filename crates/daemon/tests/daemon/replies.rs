use crate::client::{Client, SocketPath, start_daemon, temp_folder};
use lithium_protocol::environment::CheckoutId;
use lithium_protocol::{
    AccountChange, Answer, BrowserAction, BrowserSize, Bytes, ClientMessage, ContentHash, DaemonLine, GitAct, Incoming,
    ItemId, LinearAsk, MemberId, MergeMethod, OrganizeAction, ProjectId, ProxyChange, PullRequestAct, Reply, RequestId,
    RuntimeMode, ScheduleAct, ScheduleId, SendId, TerminalId, TerminalNumber, TerminalSize, ThreadId, WorkflowAsk,
    WorkflowCommand, decode, request,
};
use lithium_testing::TestFolder;
use lithiumd::{Agents, TestAgent};
use std::collections::HashMap;
use std::time::Duration;

/// Each kind of request, by its place in [`each_request`]. A kind added fails to compile here until it is placed, and
/// the test fails until it is asked.
fn kind(asked: &ClientMessage) -> usize {
    use ClientMessage as M;
    match asked {
        M::Start(_) => 0,
        M::StartTask(_) => 64,
        M::Open(_) => 1,
        M::Fork(_) => 2,
        M::SideChat(_) => 3,
        M::Send(_) => 4,
        M::SendNow(_) => 5,
        M::EditWaiting(_) => 6,
        M::RemoveWaiting(_) => 7,
        M::Interrupt(_) => 8,
        M::Stop(_) => 9,
        M::StopSubagent(_) => 10,
        M::Resume(_) => 11,
        M::Answer(_) => 12,
        M::PrivateReply(_) => 66,
        M::Delete(_) => 13,
        M::Rewind(_) => 14,
        M::Worktree(_) => 15,
        M::Reply(_) => 16,
        M::Look(_) => 17,
        M::Models(_) => 18,
        M::Commands(_) => 19,
        M::Files(_) => 20,
        M::Head(_) => 21,
        M::Branches(_) => 22,
        M::Search(_) => 23,
        M::Diff(_) => 24,
        M::PullRequest(_) => 25,
        M::PullRequestDiff(_) => 26,
        M::PullRequestImage(_) => 86,
        M::PullRequestAct(_) => 27,
        M::Content(_) => 28,
        M::File(_) => 29,
        M::LeaveStream(_) => 30,
        M::CloseTerminal(_) => 31,
        M::TerminalInput(_) => 32,
        M::ResizeTerminal(_) => 33,
        M::AddProject(_) => 34,
        M::ProjectCheckout(_) => 65,
        M::Browse(_) => 35,
        M::EditProject(_) => 36,
        M::RemoveProject(_) => 37,
        M::LocateProject(_) => 84,
        M::NoProject(_) => 38,
        M::ProjectFromThread(_) => 39,
        M::Linear(_) => 40,
        M::SetDefaultMode(_) => 41,
        M::Seen(_) => 42,
        M::MarkUnread(_) => 43,
        M::Organize(_) => 44,
        M::ChangeAccount(_) => 45,
        M::SetWriter(_) => 46,
        M::RegenerateTitle(_) => 47,
        M::Schedules(_) => 48,
        M::Schedule(_) => 49,
        M::Repositories(_) => 50,
        M::Switch(_) => 51,
        M::GitStatus(_) => 52,
        M::GitAct(_) => 53,
        M::OpenTerminal(_) => 54,
        M::FollowTerminal(_) => 55,
        M::Workspace(_) => 56,
        M::Group(_) => 57,
        M::Picture(_) => 58,
        M::Handoff(_) => 59,
        M::MergeFavorites(_) => 60,
        M::RefreshProviders(_) => 61,
        M::ProviderSignIn(_) => 67,
        M::ProviderLoginStatus(_) => 75,
        M::ProviderLogin(_) => 76,
        M::ProviderLoginInput(_) => 77,
        M::Usage(_) => 62,
        M::LetAgentsStartFast(_) => 63,
        M::SetKeepAwake(_) => 82,
        M::SetRemoveWorktreesOnArchive(_) => 85,
        M::AddCheckout(_) => 68,
        M::StopCheckout(_) => 69,
        M::ArchiveSubagents(_) => 70,
        M::AgentSend(_) => 71,
        M::MoveWaiting(_) => 72,
        M::AgentInterrupt(_) => 73,
        M::ListThreads(_) => 74,
        M::ChangeProxy(_) => 78,
        M::PooledAccounts(_) => 79,
        M::Outline(_) => 80,
        M::FollowTask(_) => 81,
        M::Piece(_) => 83,
        M::ProjectWorkflows(_) => 87,
        M::ResumeRun(_) => 88,
        M::OpenBrowser(_) => 89,
        M::BrowserInput(_) => 90,
        M::RunCommand(_) => 91,
        M::EndCommand(_) => 92,
        M::ReadWithin(_) => 93,
        M::AwaitAnswer(_) => 94,
        M::WorkingCopy(_) => 95,
    }
}

const KINDS: usize = 96;

/// Each asks of a thread, a project, or a task the daemon does not have, or of what is harmless to ask here, so that
/// none reaches beyond the test's folder.
fn each_request(folder: &str) -> Vec<ClientMessage> {
    let (thread, item, project, number) = (ThreadId(4242), ItemId(7), ProjectId(4242), TerminalNumber(1));
    let size = TerminalSize { cols: 80, rows: 24 };
    let send_id = || SendId::new().unwrap();
    let folder = || folder.to_owned();
    let (host, repository, number_of) = ("github.com".to_owned(), "owner/name".to_owned(), 1);
    vec![
        request::Start {
            agent: Some("test".to_owned()),
            selection: None,
            folder: folder(),
            worktree: None,
            first: None,
            send_id: send_id(),
        }
        .into(),
        request::StartTask {
            start: request::Start {
                agent: Some("test".to_owned()),
                selection: None,
                folder: folder(),
                worktree: None,
                first: None,
                send_id: send_id(),
            },
            for_workflow: false,
        }
        .into(),
        request::Open { thread, held: None }.into(),
        request::Outline { thread }.into(),
        request::FollowTask { thread, message: Some(send_id()) }.into(),
        request::Fork { thread, reply: item, send_id: send_id() }.into(),
        request::SideChat { agent: None, selection: None, thread, send_id: send_id() }.into(),
        request::Handoff { selection: None, agent: None, thread, send_id: send_id() }.into(),
        request::MergeFavorites { favorites: Default::default() }.into(),
        request::Send {
            agent: None,
            thread,
            text: "Hello".to_owned(),
            send_id: send_id(),
            selection: None,
            attachments: Vec::new(),
            steer: None,
        }
        .into(),
        request::AgentSend {
            send: request::Send {
                agent: None,
                thread,
                text: "Hello".to_owned(),
                send_id: send_id(),
                selection: None,
                attachments: Vec::new(),
                steer: None,
            },
            restart: false,
        }
        .into(),
        request::SendNow { thread, item, turn: item }.into(),
        request::EditWaiting { thread, item, text: "Edited".to_owned() }.into(),
        request::RemoveWaiting { thread, item }.into(),
        request::MoveWaiting { thread, item, before: None }.into(),
        request::Interrupt { thread, turn: item }.into(),
        request::AgentInterrupt { thread, turn: item }.into(),
        request::ListThreads { project: Some(project) }.into(),
        request::Stop { thread }.into(),
        request::StopSubagent { thread, task: 1 }.into(),
        request::Resume { thread }.into(),
        request::Answer { thread, item, answer: Answer::Allow }.into(),
        request::PrivateReply { thread, request: send_id(), value: None }.into(),
        request::Delete { thread, remove_worktree: false }.into(),
        request::Rewind { thread, message: item, files: false }.into(),
        request::Worktree { thread }.into(),
        request::Reply { thread, item, first: 0, replies: vec![Reply::Chose(vec![0])] }.into(),
        request::Look { thread }.into(),
        request::RefreshProviders {}.into(),
        request::ProviderSignIn { agent: "test".to_owned() }.into(),
        request::ProviderLoginStatus { agent: "test".to_owned() }.into(),
        request::ProviderLogin { agent: "test".to_owned() }.into(),
        request::ProviderLoginInput { session: send_id(), bytes: Bytes(Vec::new()) }.into(),
        request::Models { agent: "test".to_owned() }.into(),
        request::Commands { agent: "test".to_owned(), folder: folder() }.into(),
        request::Files { folder: folder(), query: "x".to_owned() }.into(),
        request::Head { folder: folder() }.into(),
        request::Branches { folder: folder() }.into(),
        request::Search { query: "x".to_owned() }.into(),
        request::Usage { starts: vec![0] }.into(),
        request::Diff { thread, turn: None }.into(),
        request::PullRequest { thread, host: host.clone(), repository: repository.clone(), number: number_of }.into(),
        request::PullRequestDiff {
            thread,
            host: host.clone(),
            repository: repository.clone(),
            number: number_of,
            page: None,
        }
        .into(),
        request::PullRequestImage {
            thread,
            image: lithium_protocol::GitHubImage::File {
                repository: repository.clone(),
                revision: "main".to_owned(),
                path: "image.png".to_owned(),
            },
        }
        .into(),
        request::PullRequestAct {
            thread,
            host,
            repository,
            number: number_of,
            act: PullRequestAct::Merge { method: MergeMethod::Squash, head: "0".to_owned() },
        }
        .into(),
        request::Content { sha256: ContentHash([0; 32]) }.into(),
        request::Piece { thread, sha256: ContentHash([0; 32]), at: 0, bytes: Bytes(Vec::new()) }.into(),
        request::File { thread, path: "README.md".to_owned() }.into(),
        request::Picture { thread, path: "shot.png".to_owned() }.into(),
        request::LeaveStream { stream: RequestId(4242) }.into(),
        request::CloseTerminal { thread, number }.into(),
        request::TerminalInput { thread, number, bytes: Bytes(b"x".to_vec()), reply: false }.into(),
        request::ResizeTerminal { thread, number, size }.into(),
        request::AddProject { folder: folder() }.into(),
        request::ProjectCheckout {
            identity: None,
            register: false,
            remote: "https://example.org/team/project.git".into(),
            folder: None,
        }
        .into(),
        // Refused by its address before the folder is looked at.
        request::AddCheckout {
            copy_to: None,
            identity: None,
            register: false,
            assign_to: None,
            remote: "elsewhere".to_owned(),
            within: None,
            folder: folder(),
            from: CheckoutId { member: MemberId("nobody".to_owned()), project },
            files: None,
            setup: None,
        }
        .into(),
        request::StopCheckout { folder: folder(), copy_to: None }.into(),
        request::ProjectWorkflows { project, ask: WorkflowAsk::List }.into(),
        request::ResumeRun { thread }.into(),
        request::Browse { path: folder(), from: None }.into(),
        request::EditProject { machine: None, project, change: request::ProjectChange::Rename("Renamed".to_owned()) }
            .into(),
        request::RemoveProject { project }.into(),
        request::LocateProject { project, folder: folder() }.into(),
        request::NoProject {}.into(),
        request::ProjectFromThread { thread }.into(),
        request::Linear { ask: LinearAsk::Disconnect }.into(),
        request::SetDefaultMode { mode: RuntimeMode::ApprovalRequired }.into(),
        request::LetAgentsStartFast { allowed: true }.into(),
        request::SetKeepAwake { enabled: false }.into(),
        request::SetRemoveWorktreesOnArchive { enabled: false }.into(),
        request::Seen { thread, turn: item }.into(),
        request::MarkUnread { thread }.into(),
        request::Organize { thread, change: OrganizeAction::Pin }.into(),
        request::ArchiveSubagents { threads: vec![thread] }.into(),
        request::ChangeAccount { change: AccountChange::Remove { account: "nobody".to_owned() } }.into(),
        request::ChangeProxy { change: ProxyChange::Remove { connection: "none".to_owned() } }.into(),
        request::PooledAccounts { connection: "none".to_owned() }.into(),
        request::SetWriter { writer: None }.into(),
        request::RegenerateTitle { thread }.into(),
        request::Schedules {}.into(),
        request::Schedule { act: ScheduleAct::RunNow { task: ScheduleId(4242) } }.into(),
        request::Repositories {}.into(),
        request::Switch { folder: folder(), branch: "elsewhere".to_owned(), create: false }.into(),
        request::GitStatus { thread }.into(),
        request::GitAct { thread, act: GitAct::Pull }.into(),
        request::OpenBrowser { thread, size: BrowserSize { width: 800, height: 600, scale_percent: 100 } }.into(),
        request::BrowserInput { thread, session: 1, action: BrowserAction::Ack }.into(),
        request::OpenTerminal { thread, number, size }.into(),
        request::FollowTerminal { thread, number, terminal: TerminalId(4242), size }.into(),
        request::RunCommand { name: send_id(), folder: folder(), command: WorkflowCommand::Line("true".to_owned()) }
            .into(),
        request::EndCommand { name: send_id() }.into(),
        request::ReadWithin { folder: folder(), path: "README.md".to_owned() }.into(),
        request::AwaitAnswer { message: send_id(), last: None }.into(),
        request::WorkingCopy { name: send_id(), action: request::CopyAction::Prepare }.into(),
        request::Workspace::default().into(),
        request::Group::default().into(),
    ]
}

#[tokio::test(flavor = "multi_thread")]
async fn every_request_is_replied_to_exactly_once() {
    let path = SocketPath::new();
    start_daemon(&path, Agents::new().register("test", |_, _| Box::new(TestAgent::new(Duration::ZERO))));
    let mut client = Client::join(&path.0).await;
    let asked = each_request(&temp_folder());
    let mut placed: Vec<usize> = asked.iter().map(kind).collect();
    placed.sort_unstable();
    assert_eq!(placed, (0..KINDS).collect::<Vec<_>>(), "not each kind is asked, once");

    let mut lines = Vec::new();
    let mut unreplied = HashMap::new();
    for asked in asked {
        let tag = serde_json::to_value(&asked).unwrap()["type"].as_str().unwrap().to_owned();
        let (id, line) = client.asking(asked);
        unreplied.insert(id, tag);
        lines.extend(line);
    }
    client.write(&lines).await;
    // Asked last, and replied to at once, so that a second reply to any asked before has had the same time to come as
    // the first.
    let mut replied: HashMap<_, usize> = HashMap::new();
    let mut last = None;
    while !unreplied.is_empty() || last.is_none_or(|last| !replied.contains_key(&last)) {
        if unreplied.is_empty() && last.is_none() {
            last = Some(client.send(request::LeaveStream { stream: RequestId(4242) }).await);
        }
        let said = tokio::time::timeout(Duration::from_secs(60), client.said()).await;
        let Ok(said) = said else { panic!("never replied to: {:?}", unreplied.values().collect::<Vec<_>>()) };
        match said.expect("the daemon closed the connection") {
            DaemonLine::Reply(reply) => {
                unreplied.remove(&reply.request);
                *replied.entry(reply.request).or_default() += 1;
            }
            DaemonLine::Stream { .. } => {}
        }
    }

    let twice: Vec<_> = replied.into_iter().filter(|(_, replies)| *replies > 1).collect();
    assert!(twice.is_empty(), "replied to more than once: {twice:?}");
}

/// Over a slow link, all the user does while one comes would wait for the rest of it.
#[tokio::test(flavor = "multi_thread")]
async fn a_large_reply_on_its_way_holds_up_no_other_and_comes_whole() {
    let path = SocketPath::new();
    start_daemon(&path, Agents::new().register("test", |_, _| Box::new(TestAgent::new(Duration::ZERO))));
    let folder = TestFolder::new("lithium-large-reply", 0);
    // More than the socket holds unread.
    let picture: Vec<u8> = (0..1_000_000_u32).flat_map(u32::to_le_bytes).collect();
    std::fs::write(folder.path().join("large.png"), &picture).unwrap();
    let (mut client, thread) = Client::with_thread(&path.0, "test", folder.path().to_str().unwrap()).await;

    let large = client.send(request::Picture { thread: thread.id, path: "large.png".to_owned() }).await;
    let mut parts = Incoming::default();
    let mut replied = Vec::new();
    assert!(parts.take(client.line().await.unwrap()).is_none(), "the reply did not come in parts");
    let small = client.send(request::LeaveStream { stream: RequestId(4242) }).await;
    while replied.len() < 2 {
        let Some(line) = parts.take(client.line().await.unwrap()) else { continue };
        if let DaemonLine::Reply(reply) = decode(&line).unwrap() {
            replied.push(reply);
        }
    }

    assert_eq!(replied.iter().map(|reply| reply.request).collect::<Vec<_>>(), [small, large]);
    let sent = replied.pop().unwrap().read::<Bytes>().unwrap();
    assert!(sent.0 == picture, "the picture came otherwise than it was");
}
