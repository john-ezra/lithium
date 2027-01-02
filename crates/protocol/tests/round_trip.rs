use lithium_protocol::request;
use lithium_protocol::{
    AcceptedAnswers, Account, AccountChange, Action, Answer, At, Attachment, BackgroundCommand, Bytes, Change,
    ChangedFile, CheckRerun, CheckStatus, Choice, ClientMessage, Command, CommandList, ContentHash, Contents,
    ContextUsage, Cost, Cut, DaemonLine, DefaultModel, Defaults, DelegatedFrom, Deleted, Delivery, Diff, DiffPage,
    Discussion, Ended, Failure, FailureKind, FileDiff, FileEntry, FileMatches, ForkedFrom, Found, FoundMessage,
    FoundThread, GitAct, GitAction, GitDone, GitStatus, Goal, GoalStatus, Head, Hello, Hint, HintField, Input,
    IssueLink, IssueLinkSource, ItemData, ItemId, ItemKind, ItemState, Limit, LimitReading, Limits, Lines, LinkSource,
    MarkedSpan, MergeMethod, Model, ModelList, ModelOption, ModelUsage, Models, NewWorktree, OptionValue, Options,
    OrganizeAction, PeriodThreads, PeriodUsage, Pool, Project, ProjectAction, ProjectId, PullRequestAccess,
    PullRequestAct, PullRequestActOutcome, PullRequestCheck, PullRequestDetail, PullRequestLink, PullRequestSnapshot,
    PullRequestState, PullRequestWatch, Question, QuestionWake, Questions, Remark, RememberedChoice, RemovableWorktree,
    Replied, Reply, Request, RequestId, Reviewer, RuntimeMode, Selection, SendId, Setting, Settings, Since, Skill,
    Source, StreamLine, Streamed, Subscription, Task, TaskEnd, TaskStatus, TerminalEvent, TerminalId, TerminalNumber,
    TerminalSize, Thread, ThreadEvent, ThreadId, ThreadPlace, ThreadState, ThreadSummary, ThreadUpdate, Todo,
    TodoState, Tokens, TurnEnd, UncommittedCounts, UsageReport, UsedPercent, Verdict, WaitingMessage, WatchWake,
    Window, Workspace, WorkspaceUpdate, Writer, decode, encode,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::collections::BTreeMap;
use std::fmt::Debug;
use std::num::NonZeroU32;

fn round_trip<T: Serialize + DeserializeOwned + PartialEq + Debug>(message: &T) {
    let line = encode(message);
    let text = std::str::from_utf8(&line).expect("a line is UTF-8");
    assert_eq!(text.find('\n'), Some(text.len() - 1), "one line, ending in its only newline: {text:?}");
    assert_eq!(&decode::<T>(text).expect("decodes"), message);
}

/// A stream's items and its end survive their lines, numbered from 1, and read back as the stream's own types.
fn stream_round_trip<S: Subscription>(asked: &S, items: Vec<S::Item>, end: Ended<S::Outcome>)
where
    S::Item: Clone + PartialEq + Debug,
    S::Outcome: Clone + PartialEq + Debug,
{
    let mut streamer = asked.streamer(RequestId(7));
    let mut lines: Vec<DaemonLine> = items.iter().map(|item| streamer.item(item)).collect();
    lines.push(streamer.end(end.clone()));
    let (mut numbers, mut read) = (Vec::new(), Vec::new());
    for line in lines {
        round_trip(&line);
        let Ok(DaemonLine::Stream { stream: RequestId(7), line }) =
            decode(std::str::from_utf8(&encode(&line)).unwrap())
        else {
            panic!("not a line of the stream")
        };
        if let StreamLine::Item { number, .. } = line {
            numbers.push(number);
        }
        read.push(line.read::<S::Item, S::Outcome>().expect("reads as the stream's types"));
    }
    assert_eq!(numbers, (1..=items.len() as u64).collect::<Vec<_>>());
    let said: Vec<_> = items.into_iter().map(Streamed::Item).chain([Streamed::End(end)]).collect();
    assert_eq!(read, said);
}

/// A reply's value survives the line inside it, and reads back as its own type.
fn reply_round_trip<T: Serialize + DeserializeOwned + PartialEq + Debug>(value: T) {
    let raw = serde_json::value::to_raw_value(&value).expect("encodes");
    let at = At::of(Source::Thread(ThreadId(7)), 4).and(At::of(Source::Workspace, 9)).and(At::of(Source::Schedules, 2));
    round_trip(&DaemonLine::Reply(Replied { request: RequestId(1), result: Ok(raw.clone()), at }));
    let line = DaemonLine::Reply(Replied { request: RequestId(1), result: Ok(raw), at: At::default() });
    round_trip(&line);
    let Ok(DaemonLine::Reply(replied)) = decode(std::str::from_utf8(&encode(&line)).unwrap().trim_end()) else {
        panic!("not a reply")
    };
    assert_eq!(replied.read::<T>(), Ok(value));
}

#[test]
fn every_message_survives_a_line_and_back_even_with_line_breaks_in_its_text() {
    let text = "two\nlines, a \"quote\", and a tab\t".to_owned();
    let thread = ThreadId(7);
    let item = ItemId(3);
    let attachments = vec![
        Attachment::Inline { media_type: "text/plain".to_owned(), text: text.clone() },
        Attachment::Stored {
            media_type: "text/plain".to_owned(),
            sha256: ContentHash([0xab; 32]),
            size: 40_000,
            preview: Some(text.clone()),
        },
        Attachment::Stored { media_type: "image/png".to_owned(), sha256: ContentHash([7; 32]), size: 9, preview: None },
    ];
    let choice = Choice { label: text.clone(), description: text.clone() };
    let questions = vec![
        Question {
            header: text.clone(),
            text: text.clone(),
            choices: vec![choice.clone(), choice.clone()],
            several: false,
        },
        Question { header: String::new(), text: text.clone(), choices: vec![choice.clone(), choice], several: true },
    ];
    let replies = vec![Reply::Wrote(text.clone()), Reply::Chose(vec![0, 1])];
    let todos = [TodoState::Pending, TodoState::InProgress, TodoState::Done, TodoState::Failed]
        .map(|state| Todo { text: text.clone(), state })
        .to_vec();
    let send_id = SendId::new().unwrap();
    let settings = Settings {
        model: Setting::new(text.clone()),
        mode: Setting::new(text.clone()),
        runtime_mode: Some(RuntimeMode::AutoAcceptEdits),
        plan: true,
    };
    let window = |minutes, models| Window { minutes: NonZeroU32::new(minutes).unwrap(), models };
    let heard = |window, used: Option<u8>, resets| LimitReading {
        limit: Limit::new(window, used.map(|used| UsedPercent::try_from(used).unwrap()), resets).unwrap(),
        heard: 1_767_225_600,
    };
    let limits = Limits::Heard {
        windows: vec![
            heard(window(300, None), Some(77), Some(1_767_744_000)),
            heard(window(10_080, Some(Models::Opus)), None, Some(1_767_744_000)),
            heard(window(10_080, Some(Models::Sonnet)), Some(100), None),
        ],
    };

    let model = Model { id: text.clone(), name: text.clone(), description: text.clone(), project: None };
    let selections: Vec<_> = RuntimeMode::ALL
        .into_iter()
        .map(|mode| Selection { mode, ..Selection::default() })
        .chain([Selection {
            model: Some(text.clone()),
            mode: RuntimeMode::Auto,
            plan: true,
            options: Options::from([(
                text.clone(),
                OptionValue { id: text.clone(), label: text.clone(), description: String::new(), default: true },
            )]),
        }])
        .collect();
    let task = Task {
        id: 1,
        child: ThreadId(9),
        child_message: None,
        machine: None,
        member: None,
        title: text.clone(),
        agent: text.clone(),
        selection: selections.last().cloned(),
        request: Some(text.clone()),
        after: Some(ItemId(2)),
        ended: None,
        delivered: None,
        native: None,
        progress: None,
        started: None,
    };
    let ended =
        Some(TaskEnd { status: TaskStatus::Interrupted, result: attachments[0].clone(), at: None, unmade: false });
    let link = PullRequestLink {
        host: "github.com".to_owned(),
        repository: "owner/name".to_owned(),
        number: 7,
        url: "https://github.com/Owner/Name/pull/7".to_owned(),
        source: LinkSource::Created,
        snapshot: None,
        watch: None,
        linked: None,
    };
    let read = PullRequestSnapshot {
        state: PullRequestState::Merged,
        title: text.clone(),
        head_branch: "feat/x".to_owned(),
        base_branch: "main".to_owned(),
        is_draft: true,
        lines: Some(Lines { added: 13, removed: 2 }),
        ended: Some(1_795_858_260_000),
    };
    let watch = PullRequestWatch {
        started: 1_795_858_200_000,
        until_merged: true,
        since: Some(ItemId(2)),
        head: Some("abc123".to_owned()),
        failed_checks: vec![text.clone()],
        checks_pending: Some(false),
        checks_awaited_since: Some(1),
        ..PullRequestWatch::default()
    };
    let watched = PullRequestLink {
        source: LinkSource::Agent,
        snapshot: Some(read.clone()),
        watch: Some(Box::new(watch.clone())),
        linked: Some(1_795_858_200_000),
        ..link.clone()
    };
    let found = PullRequestLink { source: LinkSource::Branch, snapshot: Some(read.clone()), ..link.clone() };
    let snapshot = Thread {
        switching: None,
        pull_requests: vec![link.clone(), watched],
        branch_pull_request: Some(found.clone()),
        watch_wakes: vec![WatchWake { item: ItemId(7), summary: text.clone() }],
        question_wakes: vec![QuestionWake { item: ItemId(8), task: 1 }],
        rewinds: true,
        id: thread,
        started_by: Some(SendId::new().unwrap()),
        agent: "Test agent".to_owned(),
        project: ProjectId(3),
        folder: "/home/someone/a \"quoted\" folder".to_owned(),
        items: [
            ItemKind::UserMessage,
            ItemKind::AssistantText,
            ItemKind::Thinking,
            ItemKind::ToolCall,
            ItemKind::Failure,
            ItemKind::Interruption,
            ItemKind::PermissionRequest,
            ItemKind::Wake,
            ItemKind::Question,
            ItemKind::Notice,
            ItemKind::Compaction,
            ItemKind::Todos,
            ItemKind::Setup,
            ItemKind::Cleared,
            ItemKind::Switched,
        ]
        .into_iter()
        .zip(0..)
        .map(|(kind, id)| {
            ItemData {
                switch: (kind == ItemKind::Switched)
                    .then(|| lithium_protocol::Switch { from: "one".to_owned(), to: "another".to_owned() }),
                id: ItemId(id),
                kind,
                text: text.clone(),
                attachments: if id == 3 { attachments.clone() } else { Vec::new() },
                input: (kind == ItemKind::ToolCall).then(|| Input::Command { command: attachments[0].clone() }),
                state: [ItemState::Open, ItemState::Complete, ItemState::Failed][id as usize % 3],
                request: (kind == ItemKind::PermissionRequest).then(|| Request {
                    call: Some(ItemId(3)),
                    answer: Some(Answer::DenyWith(text.clone())),
                    takes: AcceptedAnswers { session: true, words: true },
                }),
                questions: (kind == ItemKind::Question)
                    .then(|| Questions { asked: questions.clone(), replies: replies.clone() }),
                todos: if kind == ItemKind::Todos { todos.clone() } else { Vec::new() },
                send_id: (kind == ItemKind::UserMessage).then_some(send_id),
                scheduled_task: (kind == ItemKind::UserMessage).then(|| "Morning check".to_owned()),
                started: Some(1_764_547_200_000 + id),
                ended: (id % 3 != 0).then_some(1_764_547_260_000 + id),
            }
            .into()
        })
        .collect(),
        waiting: vec![
            WaitingMessage {
                agent: None,
                id: ItemId(5),
                text: text.clone(),
                send_id: Some(send_id),
                selection: selections.last().cloned(),
                attachments: Vec::new(),
                held: false,
                unattended: false,
                scheduled_task: None,
                steering: false,
            },
            WaitingMessage {
                agent: None,
                id: ItemId(6),
                text: text.clone(),
                send_id: None,
                selection: None,
                attachments: Vec::new(),
                held: false,
                unattended: false,
                scheduled_task: None,
                steering: false,
            },
        ],
        running_turn: Some(ItemId(0)),
        private_request: None,
        head: Some(Head::Branch("feat/two-words".to_owned())),
        worktree: true,
        terminals: vec![TerminalNumber(1), TerminalNumber(4)],
        terminal_activity: Default::default(),
        settings: settings.clone(),
        limits: limits.clone(),
        context: Some(ContextUsage { used: 45_000, size: Some(200_000) }),
        usage: usage(),
        goal: Some(Goal { objective: text.clone(), status: GoalStatus::UsageLimited }),
        starting: Some(text.clone()),
        commands: vec![
            BackgroundCommand { id: None, text: text.clone(), awaited: false },
            BackgroundCommand { id: Some(text.clone()), text: text.clone(), awaited: true },
        ],
        setup_printed: vec![text.clone()],
        selection: selections.last().cloned(),
        tasks: vec![
            task.clone(),
            Task {
                child_message: Some(send_id),
                ended: ended.clone(),
                delivered: Some(Delivery::Wake(ItemId(6))),
                ..task.clone()
            },
            Task { native: Some(text.clone()), progress: Some(text.clone()), ..task.clone() },
            Task {
                started: Some(1_700_000_000_000),
                ended: Some(TaskEnd { at: Some(1_700_000_004_000), ..ended.clone().unwrap() }),
                ..task.clone()
            },
        ],
        delegated_from: Some(DelegatedFrom { thread: ThreadId(3), task: 2, title: text.clone(), native: true }),
        forked_from: Some(ForkedFrom {
            thread: ThreadId(3),
            turn: Some(ItemId(1)),
            title: text.clone(),
            side_chat: true,
        }),
        turns: vec![ItemId(0), ItemId(7)],
        inherited_turns: vec![ItemId(8)],
        turn_ends: vec![TurnEnd { turn: ItemId(0), at: 1_764_547_260_000 }],
        issues: vec![IssueLink {
            project: ProjectId(3),
            team: "ENG".to_owned(),
            key: "ENG-7".to_owned(),
            url: "https://linear.app/someone/issue/ENG-7".to_owned(),
            source: IssueLinkSource::Agent,
            linked_at: 1_700_000_000_000,
            display_key: "ENG-7".to_owned(),
            title: text.clone(),
        }],
        ended: Some(ItemId(7)),
        seen: Some(ItemId(5)),
        renamed: Some(text.clone()),
        titled: Some(text.clone()),
        titling: true,
        place: ThreadPlace { pinned: None, settled: Some(5), archived: Some(6) },
    };

    round_trip(&Hello::current());
    let folder = snapshot.folder.clone();
    let agent = Some("test".to_owned());
    round_trip(&ClientMessage::Start(request::Start {
        agent,
        selection: None,
        folder: folder.clone(),
        worktree: None,
        first: None,
        send_id,
    }));
    round_trip(&ClientMessage::Start(request::Start {
        agent: None,
        selection: None,
        folder: folder.clone(),
        worktree: None,
        first: None,
        send_id,
    }));
    let first = Some(text.clone());
    round_trip(&ClientMessage::Start(request::Start {
        agent: None,
        selection: None,
        folder: folder.clone(),
        worktree: None,
        first,
        send_id,
    }));
    for branch in [None, Some("feat/login".to_owned())] {
        round_trip(&ClientMessage::Start(request::Start {
            agent: None,
            selection: None,
            folder: folder.clone(),
            worktree: Some(NewWorktree { current: false, branch, base: None }),
            first: None,
            send_id,
        }));
    }
    round_trip(&ClientMessage::Send(request::Send {
        agent: Some("another".to_owned()),
        thread,
        text: text.clone(),
        send_id,
        selection: None,
        steer: Some(item),
        attachments: Vec::new(),
    }));
    for selection in &selections {
        let selection = Some(selection.clone());
        round_trip(&ClientMessage::Send(request::Send {
            agent: None,
            thread,
            text: text.clone(),
            send_id,
            selection,
            steer: None,
            attachments: Vec::new(),
        }));
    }
    round_trip(&ClientMessage::SendNow(request::SendNow { thread, item, turn: item }));
    round_trip(&ClientMessage::EditWaiting(request::EditWaiting { thread, item, text: text.clone() }));
    round_trip(&ClientMessage::RemoveWaiting(request::RemoveWaiting { thread, item }));
    round_trip(&ClientMessage::Open(request::Open { thread, held: None }));
    round_trip(&ClientMessage::Fork(request::Fork { thread, reply: ItemId(2), send_id: SendId::new().unwrap() }));
    round_trip(&ClientMessage::SideChat(request::SideChat {
        agent: None,
        selection: None,
        thread,
        send_id: SendId::new().unwrap(),
    }));
    round_trip(&ClientMessage::Interrupt(request::Interrupt { thread, turn: item }));
    round_trip(&ClientMessage::Stop(request::Stop { thread }));
    round_trip(&ClientMessage::StopSubagent(request::StopSubagent { thread, task: 2 }));
    round_trip(&ClientMessage::Answer(request::Answer { thread, item, answer: Answer::Allow }));
    round_trip(&ClientMessage::Answer(request::Answer { thread, item, answer: Answer::Deny }));
    round_trip(&ClientMessage::Answer(request::Answer { thread, item, answer: Answer::AllowForSession }));
    round_trip(&ClientMessage::Answer(request::Answer { thread, item, answer: Answer::DenyWith(text.clone()) }));
    round_trip(&ClientMessage::Reply(request::Reply { thread, item, first: 1, replies: replies.clone() }));
    round_trip(&ClientMessage::Look(request::Look { thread }));
    round_trip(&ClientMessage::Diff(request::Diff { thread, turn: None }));
    round_trip(&ClientMessage::Diff(request::Diff { thread, turn: Some(item) }));
    round_trip(&ClientMessage::Models(request::Models { agent: text.clone() }));
    let models = vec![model, Model { id: text.clone(), name: text.clone(), description: String::new(), project: None }];
    let value = |default| OptionValue { id: text.clone(), label: text.clone(), description: text.clone(), default };
    let option = ModelOption { id: text.clone(), label: text.clone(), values: vec![value(true), value(false)] };
    let options = BTreeMap::from([(text.clone(), vec![option])]);
    let default = Some(text.clone());
    let resolved = BTreeMap::from([(text.clone(), vec![text.clone()])]);
    let listed = ModelList::Listed { models, options, default, resolved };
    reply_round_trip(listed);
    reply_round_trip(ModelList::Unavailable { reason: text.clone() });
    round_trip(&ClientMessage::Commands(request::Commands { agent: text.clone(), folder: text.clone() }));
    let (commands, skills) = (
        vec![Command { name: text.clone(), description: Some(text.clone()), hint: Some(text.clone()) }],
        vec![Skill { name: text.clone(), description: None }],
    );
    let listed = CommandList::Listed { commands, skills };
    for commands in [listed, CommandList::Unavailable { reason: text.clone() }] {
        round_trip(&WorkspaceUpdate::Commands { agent: text.clone(), folder: text.clone(), commands });
    }
    round_trip(&ClientMessage::Files(request::Files { folder: text.clone(), query: text.clone() }));
    let entries = vec![FileEntry { path: text.clone(), folder: true }];
    reply_round_trip(FileMatches { entries, truncated: true });
    round_trip(&ClientMessage::Search(request::Search { query: text.clone() }));
    round_trip(&ClientMessage::Usage(request::Usage { starts: vec![1, u64::MAX] }));
    let cost = Cost { input: 1, cache_read: 2, cache_write: 3, output: 4, unsplit: 5, saved: u64::MAX };
    let used = [Some(cost), None].map(|cost| PeriodUsage {
        period: 1,
        provider: text.clone(),
        model: text.clone(),
        tokens: Tokens::NONE,
        cost,
    });
    let threads = vec![PeriodThreads { period: 1, provider: text.clone(), threads: 2 }];
    reply_round_trip(UsageReport { used: used.to_vec(), threads, cached: Vec::new() });
    let marks = vec![MarkedSpan { start: 0, end: u32::MAX }];
    let threads = [HintField::Branch, HintField::Project]
        .map(|field| FoundThread { thread, hint: Some(Hint { field, text: text.clone(), marks: marks.clone() }) });
    let messages = vec![FoundMessage {
        thread,
        item,
        user: true,
        snippet: text.clone(),
        marks: marks.clone(),
        find: text.clone(),
    }];
    reply_round_trip(Found { threads: threads.to_vec(), messages });
    let changes = every(Change::Added, |change| match change {
        Change::Added => Some(Change::Deleted),
        Change::Deleted => Some(Change::Modified),
        Change::Modified => Some(Change::Renamed),
        Change::Renamed => Some(Change::Copied),
        Change::Copied => Some(Change::TypeChanged),
        Change::TypeChanged => Some(Change::Unmerged),
        Change::Unmerged => Some(Change::Untracked),
        Change::Untracked => None,
    });
    let contents = every(Contents::Hunks(format!("@@ -1 +1 @@\n-{text}\n+{text}\n")), |contents| match contents {
        Contents::Hunks(_) => Some(Contents::Binary),
        Contents::Binary => Some(Contents::TooLarge),
        Contents::TooLarge => Some(Contents::Repository),
        Contents::Repository => Some(Contents::Unread),
        Contents::Unread => Some(Contents::Unreadable),
        Contents::Unreadable => Some(Contents::Withheld),
        Contents::Withheld => None,
    });
    let cuts = every(Cut::Long { bytes: 4 << 20, every_file: false }, |cut| match cut {
        Cut::Long { every_file: false, .. } => Some(Cut::Long { bytes: 4 << 20, every_file: true }),
        Cut::Long { every_file: true, .. } => Some(Cut::Untracked { listed: 1000 }),
        Cut::Untracked { .. } => None,
    });
    assert_eq!((changes.len(), contents.len(), cuts.len()), (8, 7, 3));
    let files = changes
        .into_iter()
        .zip(contents.iter().cycle().cloned())
        .chain(contents.iter().cloned().map(|contents| (Change::Untracked, contents)))
        .zip(0..)
        .map(|((change, contents), n)| FileDiff {
            path: format!("{text}{n}"),
            from: (change == Change::Renamed).then(|| text.clone()),
            change,
            lines: (n % 2 == 0).then_some(Lines { added: n, removed: 1 }),
            contents,
        })
        .collect();
    let sinces = [Since::Started("a1b2c3d".to_owned()), Since::Now("e4f5a6b".to_owned()), Since::Turn(item)];
    for since in sinces.into_iter().chain([Since::PullRequest]) {
        let diff = Diff { since, files: Vec::new(), cut: cuts.clone() };
        reply_round_trip(diff);
    }
    let diff = Diff { since: Since::Started("a1b2c3d".to_owned()), files, cut: Vec::new() };
    reply_round_trip(diff.clone());
    reply_round_trip(DiffPage { diff: diff.clone(), more: None });
    reply_round_trip(DiffPage { diff, more: Some(2) });
    let (host, repository) = (text.clone(), text.clone());
    round_trip(&ClientMessage::PullRequest(request::PullRequest {
        thread,
        host: host.clone(),
        repository: repository.clone(),
        number: u64::MAX,
    }));
    round_trip(&ClientMessage::PullRequestDiff(request::PullRequestDiff {
        thread,
        host: host.clone(),
        repository: repository.clone(),
        number: 1,
        page: None,
    }));
    round_trip(&ClientMessage::PullRequestDiff(request::PullRequestDiff {
        thread,
        host,
        repository,
        number: 1,
        page: Some(2),
    }));
    let remark = |review: Option<String>| Remark {
        author: Some(text.clone()),
        bot: true,
        body: text.clone(),
        at: Some(1),
        review,
    };
    let pull_request = PullRequestDetail {
        url: text.clone(),
        title: text.clone(),
        state: PullRequestState::Open,
        is_draft: true,
        author: Some(text.clone()),
        head_branch: text.clone(),
        base_branch: text.clone(),
        head: Some(text.clone()),
        merge_methods: vec![MergeMethod::Merge, MergeMethod::Squash, MergeMethod::Rebase],
        access: PullRequestAccess { writes: true, updates: false, authored: true },
        updated: Some(u64::MAX),
        changed_files: 1,
        additions: 2,
        deletions: 3,
        labels: vec![text.clone()],
        body: text.clone(),
        checks: [CheckStatus::Pending, CheckStatus::ActionRequired, CheckStatus::Success, CheckStatus::Failure]
            .into_iter()
            .chain([CheckStatus::Cancelled, CheckStatus::Skipped, CheckStatus::Neutral])
            .map(|status| PullRequestCheck { name: text.clone(), status })
            .collect(),
        reviewers: vec![
            Reviewer { name: text.clone(), verdict: Some(Verdict::Approved), stale: true },
            Reviewer { name: text.clone(), verdict: Some(Verdict::ChangesRequested), stale: false },
            Reviewer { name: text.clone(), verdict: None, stale: false },
        ],
        discussions: vec![
            Discussion {
                id: None,
                path: None,
                line: None,
                finished: false,
                remarks: vec![remark(Some(text.clone()))],
                more: false,
            },
            Discussion {
                id: Some(text.clone()),
                path: Some(text.clone()),
                line: Some(9),
                finished: true,
                remarks: vec![remark(None)],
                more: true,
            },
        ],
        discussions_cut: true,
    };
    reply_round_trip(pull_request);
    let (body, discussion) = (text.clone(), text.clone());
    for act in [
        PullRequestAct::Merge { method: MergeMethod::Squash, head: text.clone() },
        PullRequestAct::Comment { body: body.clone() },
        PullRequestAct::Reply { discussion: discussion.clone(), body },
        PullRequestAct::Resolve { discussion, resolved: true },
        PullRequestAct::Ready { ready: false },
        PullRequestAct::Open { open: true },
        PullRequestAct::Rerun,
        PullRequestAct::Watch { watching: true },
    ] {
        let (host, repository) = (text.clone(), text.clone());
        round_trip(&ClientMessage::PullRequestAct(request::PullRequestAct {
            thread,
            host,
            repository,
            number: 1,
            act,
        }));
    }
    let reran = vec![
        CheckRerun { name: text.clone(), refused: None },
        CheckRerun { name: text.clone(), refused: Some(text.clone()) },
    ];
    for acted in [
        PullRequestActOutcome::Done,
        PullRequestActOutcome::Merged { state: PullRequestState::Merged },
        PullRequestActOutcome::Reran { checks: reran },
    ] {
        reply_round_trip(acted);
    }
    let status = GitStatus {
        branch: Some(text.clone()),
        default_branch: true,
        upstream: Some(text.clone()),
        ahead: 2,
        behind: u64::MAX,
        ahead_of_default: Some(0),
        primary_remote: true,
        files: vec![ChangedFile { path: text.clone(), insertions: 1, deletions: 0 }],
        pull_request: Some(PullRequestState::Merged),
    };
    let reading = request::GitStatus { thread };
    round_trip(&ClientMessage::GitStatus(reading.clone()));
    stream_round_trip(&reading, vec![status, GitStatus::default()], Ended::Completed(()));
    stream_round_trip(&reading, Vec::new(), Ended::Failed(Failure::failed(text.clone())));
    for action in
        [GitAction::Commit, GitAction::Push, GitAction::CreatePr, GitAction::CommitPush, GitAction::CommitPushPr]
    {
        let files = Some(vec![text.clone()]);
        let act = GitAct::Run { action, message: Some(text.clone()), feature_branch: true, files };
        round_trip(&ClientMessage::GitAct(request::GitAct { thread, act }));
        let act = GitAct::Run { action, message: None, feature_branch: false, files: None };
        round_trip(&ClientMessage::GitAct(request::GitAct { thread, act }));
    }
    let pulling = request::GitAct { thread, act: GitAct::Pull };
    round_trip(&ClientMessage::GitAct(pulling.clone()));
    let done = GitDone {
        title: text.clone(),
        description: Some(text.clone()),
        branch: Some(text.clone()),
        pull_request: Some(text.clone()),
    };
    stream_round_trip(&pulling, vec![text.clone(), String::new()], Ended::Completed(done));
    stream_round_trip(&pulling, Vec::new(), Ended::Completed(GitDone::default()));
    stream_round_trip(&pulling, vec![text.clone()], Ended::Failed(Failure::failed(text.clone())));
    let sha256 = ContentHash([0xcd; 32]);
    round_trip(&ClientMessage::Content(request::Content { sha256 }));
    reply_round_trip(text.clone());
    round_trip(&ClientMessage::File(request::File { thread, path: text.clone() }));
    // Every byte there is, as a terminal's programs may write any.
    let bytes = Bytes((0..=255).collect());
    let size = TerminalSize { cols: 100, rows: 29 };
    let number = TerminalNumber(2);
    let opening = request::OpenTerminal { thread, number, size };
    round_trip(&ClientMessage::OpenTerminal(opening.clone()));
    round_trip(&ClientMessage::FollowTerminal(request::FollowTerminal {
        thread,
        number,
        terminal: TerminalId(u64::MAX),
        size,
    }));
    round_trip(&ClientMessage::LeaveStream(request::LeaveStream { stream: RequestId(u64::MAX) }));
    round_trip(&ClientMessage::CloseTerminal(request::CloseTerminal { thread, number }));
    round_trip(&ClientMessage::TerminalInput(request::TerminalInput {
        thread,
        number,
        bytes: bytes.clone(),
        reply: false,
    }));
    round_trip(&ClientMessage::TerminalInput(request::TerminalInput {
        thread,
        number,
        bytes: Bytes(b"\x1b[?62c".to_vec()),
        reply: true,
    }));
    round_trip(&ClientMessage::ResizeTerminal(request::ResizeTerminal { thread, number, size }));
    let events = vec![
        TerminalEvent::Screen { terminal: TerminalId(9), size, screen: bytes.clone() },
        TerminalEvent::Output { bytes },
        TerminalEvent::Output { bytes: Bytes::default() },
        TerminalEvent::Resized { size },
    ];
    for end in [Ended::Completed(()), Ended::Left, Ended::Deleted, Ended::Failed(Failure::refused(text.clone()))] {
        stream_round_trip(&opening, events.clone(), end);
    }
    reply_round_trip(snapshot.clone());
    for kind in [FailureKind::NotFound, FailureKind::Refused, FailureKind::Failed, FailureKind::Overtaken] {
        let line = DaemonLine::Reply(Replied {
            request: RequestId(1),
            result: Err(Failure { kind, message: text.clone() }),
            at: At::default(),
        });
        round_trip(&line);
    }
    round_trip(&ClientMessage::Workspace(request::Workspace { proxy_addresses: true, ..Default::default() }));
    round_trip(&ClientMessage::Group(request::Group { changes: true, ..Default::default() }));
    round_trip(&ClientMessage::Schedules(request::Schedules {}));
    let states =
        [ThreadState::Idle, ThreadState::Working, ThreadState::Asking, ThreadState::Failed, ThreadState::Waiting];
    let summaries = states.map(|state| ThreadSummary {
        state,
        title: text.clone(),
        unseen: state == ThreadState::Idle,
        allowed: Action::LISTED.to_vec(),
        ..snapshot.summary()
    });
    let agents = vec!["claude".to_owned(), "test".to_owned()];
    let choosing = vec!["claude".to_owned()];
    let folder = "/work/naïve".to_owned();
    let project = Project {
        identity: None,
        linked: false,
        id: ProjectId(3),
        title: text.clone(),
        folder,
        added: Some(1),
        active: Some(u64::MAX),
        defaults: Defaults::default(),
        actions: Vec::new(),
        checkout: false,
        missing: false,
    };
    let setup = ProjectAction {
        id: "setup".to_owned(),
        name: text.clone(),
        command: text.clone(),
        run_on_worktree_create: true,
        agent_waits: true,
    };
    let model = selections.last().unwrap().model.clone().unwrap();
    let model = DefaultModel { agent: text.clone(), model, options: selections.last().unwrap().options.clone() };
    let own = Defaults { model: Some(model), mode: Some(RuntimeMode::ApprovalRequired) };
    let actions = vec![setup.clone()];
    let projects =
        vec![project.clone(), Project { id: ProjectId(4), defaults: own.clone(), actions, ..project.clone() }];
    let remembered = RememberedChoice { model: selections.last().unwrap().model.clone(), options: BTreeMap::new() };
    let remembered = BTreeMap::from([(text.clone(), remembered)]);
    let threads = summaries.to_vec();
    let account = Account {
        id: "claude_work".to_owned(),
        provider: "claude".to_owned(),
        enabled: true,
        isolated: false,
        preferences: Vec::new(),
        missing_programs: Vec::new(),
        name: text.clone(),
        arguments: Some("--add-dir \"/a b\"".to_owned()),
        through: None,
        pooled: None,
        limits: Limits::NotYetKnown,
    };
    let other =
        Account { enabled: false, missing_programs: vec!["claude".to_owned()], arguments: None, ..account.clone() };
    let through = Account { arguments: None, through: Some(text.clone()), ..account.clone() };
    let accounts = vec![account, other, through];
    let id = SendId::new().unwrap();
    let pooled = |limits, failed| lithium_protocol::PooledAccount {
        id,
        provider: "claude".to_owned(),
        number: 2,
        name: Some(text.clone()),
        limits,
        failed,
    };
    let status = lithium_protocol::ProxyFailure::Status { status: 401 };
    let proxy = |address: Option<&str>, reading| lithium_protocol::ProxyConnection {
        id: "connection".to_owned(),
        name: text.clone(),
        enabled: true,
        routing: lithium_protocol::ProxyRouting::Required,
        address: address.map(str::to_owned),
        reading,
    };
    let proxies = vec![
        proxy(None, lithium_protocol::ProxyReading::NotYetRead),
        proxy(Some("http://proxy.example:8317"), lithium_protocol::ProxyReading::Failed { why: status }),
        proxy(
            None,
            lithium_protocol::ProxyReading::Read {
                accounts: vec![
                    pooled(Limits::Heard { windows: Vec::new() }, None),
                    pooled(Limits::Unavailable, Some(lithium_protocol::PooledFailure::Proxy { why: status })),
                    pooled(Limits::Unavailable, Some(lithium_protocol::PooledFailure::Refused { status: 403 })),
                    pooled(Limits::Unavailable, Some(lithium_protocol::PooledFailure::RateLimited)),
                ],
            },
        ),
    ];
    round_trip(&WorkspaceUpdate::Accounts {
        agents: agents.clone(),
        choosing: choosing.clone(),
        accounts: accounts.clone(),
        proxies: proxies.clone(),
    });
    let writer = Some(Writer { agent: text.clone(), model: None, options: Options::new() });
    let whole = |workspace| WorkspaceUpdate::Snapshot { workspace: Box::new(workspace) };
    round_trip(&whole(Workspace {
        favorites: Default::default(),
        agents,
        choosing,
        accounts,
        proxies,
        projects,
        remembered: remembered.clone(),
        threads,
        default_mode: RuntimeMode::Auto,
        agents_start_fast: true,
        keep_awake: Some(false),
        remove_worktrees_on_archive: Some(true),
        last_agent: Some(text.clone()),
        writer: writer.clone(),
        writers: vec![text.clone()],
        scratch: Some("/home/someone/.lithium/scratch".to_owned()),
        not_loaded: Vec::new(),
    }));
    let empty = whole(Workspace {
        favorites: Default::default(),
        agents: Vec::new(),
        choosing: Vec::new(),
        accounts: Vec::new(),
        proxies: Vec::new(),
        projects: Vec::new(),
        remembered: BTreeMap::new(),
        threads: Vec::new(),
        default_mode: RuntimeMode::FullAccess,
        agents_start_fast: false,
        keep_awake: None,
        remove_worktrees_on_archive: None,
        last_agent: None,
        writer: None,
        writers: Vec::new(),
        scratch: None,
        not_loaded: Vec::new(),
    });
    round_trip(&empty);
    let mut streamer = request::Workspace::default().streamer(RequestId(8));
    round_trip(&streamer.at(41, &empty));
    round_trip(&streamer.at(42, &WorkspaceUpdate::Unlisted { thread: ThreadId(1) }));
    round_trip(&WorkspaceUpdate::Writer { writer, writers: vec![text.clone()] });
    let (account, name) = ("codex".to_owned(), text.clone());
    for change in [
        AccountChange::SetProviderEnabled { provider: account.clone(), enabled: true },
        AccountChange::Add { provider: account.clone(), name: name.clone() },
        AccountChange::AddProfile { provider: account.clone(), name: name.clone() },
        AccountChange::SetPreference {
            account: account.clone(),
            before: lithium_protocol::AccountPreference {
                key: lithium_protocol::ProviderSetting::Model,
                source: lithium_protocol::PreferenceSource::Shared,
                value: None,
                default: None,
            },
            edit: lithium_protocol::PreferenceEdit::Set(Some(name.clone())),
        },
        AccountChange::Rename { account: account.clone(), name: name.clone() },
        AccountChange::Remove { account: account.clone() },
        AccountChange::SetArguments { account: account.clone(), arguments: text.clone() },
    ] {
        round_trip(&ClientMessage::ChangeAccount(request::ChangeAccount { change }));
    }
    let key = || lithium_protocol::SecretValue(text.clone());
    let connection = account.clone();
    for change in [
        lithium_protocol::ProxyChange::Add { address: text.clone(), management_key: key() },
        lithium_protocol::ProxyChange::SetAddress {
            connection: connection.clone(),
            address: text.clone(),
            management_key: key(),
        },
        lithium_protocol::ProxyChange::SetManagementKey { connection: connection.clone(), management_key: key() },
        lithium_protocol::ProxyChange::Rename { connection: connection.clone(), name: name.clone() },
        lithium_protocol::ProxyChange::SetEnabled { connection: connection.clone(), enabled: false },
        lithium_protocol::ProxyChange::SetRouting {
            connection: connection.clone(),
            routing: lithium_protocol::ProxyRouting::Preferred,
        },
        lithium_protocol::ProxyChange::Remove { connection: connection.clone() },
    ] {
        round_trip(&ClientMessage::ChangeProxy(request::ChangeProxy { change }));
    }
    round_trip(&ClientMessage::PooledAccounts(request::PooledAccounts { connection }));
    let remembered =
        RememberedChoice { options: BTreeMap::from([(text.clone(), Options::new())]), ..RememberedChoice::default() };
    round_trip(&WorkspaceUpdate::Remembered { agent: text.clone(), remembered });
    round_trip(&WorkspaceUpdate::Listed { thread: summaries[2].clone() });
    round_trip(&ClientMessage::AddProject(request::AddProject { folder: "~/work".to_owned() }));
    round_trip(&ClientMessage::NoProject(request::NoProject {}));
    round_trip(&ClientMessage::ProjectFromThread(request::ProjectFromThread { thread: ThreadId(1) }));
    round_trip(&ClientMessage::RemoveProject(request::RemoveProject { project: project.id }));
    round_trip(&ClientMessage::LocateProject(request::LocateProject { project: project.id, folder: text.clone() }));
    for change in [
        request::ProjectChange::Rename(text.clone()),
        request::ProjectChange::Defaults(own),
        request::ProjectChange::Defaults(Defaults::default()),
        request::ProjectChange::Actions(vec![setup]),
        request::ProjectChange::Prefer,
    ] {
        round_trip(&ClientMessage::EditProject(request::EditProject {
            machine: Some("desk".to_owned()),
            project: project.id,
            change,
        }));
    }
    round_trip(&ClientMessage::SetDefaultMode(request::SetDefaultMode { mode: RuntimeMode::AutoAcceptEdits }));
    round_trip(&WorkspaceUpdate::NewThreads { mode: RuntimeMode::Auto, agent: Some(text.clone()) });
    round_trip(&WorkspaceUpdate::NewThreads { mode: RuntimeMode::FullAccess, agent: None });
    round_trip(&ClientMessage::LetAgentsStartFast(request::LetAgentsStartFast { allowed: true }));
    round_trip(&ClientMessage::SetKeepAwake(request::SetKeepAwake { enabled: false }));
    round_trip(&ClientMessage::SetRemoveWorktreesOnArchive(request::SetRemoveWorktreesOnArchive { enabled: true }));
    round_trip(&WorkspaceUpdate::AgentSettings {
        agents_start_fast: true,
        keep_awake: Some(true),
        remove_worktrees_on_archive: Some(false),
    });
    round_trip(&ClientMessage::Seen(request::Seen { thread, turn: item }));
    round_trip(&ClientMessage::MarkUnread(request::MarkUnread { thread }));
    reply_round_trip(project.clone());
    round_trip(&WorkspaceUpdate::ProjectListed { project: project.clone() });
    round_trip(&WorkspaceUpdate::ProjectUnlisted { project: project.id });
    let organized =
        [OrganizeAction::Rename(text.clone()), OrganizeAction::Pin, OrganizeAction::Unpin, OrganizeAction::Settle];
    for change in
        organized.into_iter().chain([OrganizeAction::Unsettle, OrganizeAction::Archive, OrganizeAction::Unarchive])
    {
        round_trip(&ClientMessage::Organize(request::Organize { thread, change }));
    }
    reply_round_trip(());
    let place = ThreadPlace { pinned: Some(1), settled: None, archived: Some(u64::MAX) };
    round_trip(&WorkspaceUpdate::Listed { thread: ThreadSummary { place, ..summaries[0].clone() } });
    round_trip(&ClientMessage::Delete(request::Delete { thread, remove_worktree: false }));
    round_trip(&ClientMessage::Delete(request::Delete { thread, remove_worktree: true }));
    round_trip(&ClientMessage::Rewind(request::Rewind { thread, message: item, files: false }));
    round_trip(&ClientMessage::Rewind(request::Rewind { thread, message: item, files: true }));
    reply_round_trip(Deleted { not_removed: None });
    reply_round_trip(Deleted { not_removed: Some(text.clone()) });
    round_trip(&ClientMessage::Worktree(request::Worktree { thread }));
    reply_round_trip(None::<RemovableWorktree>);
    for uncommitted in [None, Some(UncommittedCounts::default()), Some(UncommittedCounts { changed: 2, untracked: 1 })]
    {
        reply_round_trip(Some(RemovableWorktree { folder: text.clone(), uncommitted }));
    }
    round_trip(&WorkspaceUpdate::Unlisted { thread });
    let whole = |thread: Thread| ThreadUpdate::Snapshot { thread: Box::new(thread) };
    let snapshots = vec![
        whole(Thread { started_by: None, ..snapshot.clone() }),
        whole(Thread { selection: None, ..snapshot.clone() }),
        whole(snapshot),
    ];
    stream_round_trip(&request::Open { thread, held: None }, snapshots, Ended::Deleted);
    let events = [
        ThreadEvent::MessageWaiting {
            agent: Some("another".to_owned()),
            item,
            text: text.clone(),
            send_id: Some(send_id),
            selection: None,
            attachments: Vec::new(),
            held: false,
            unattended: false,
            scheduled_task: None,
        },
        ThreadEvent::MessageWaiting {
            agent: None,
            item,
            text: text.clone(),
            send_id: None,
            selection: Some(selections[0].clone()),
            attachments: Vec::new(),
            held: false,
            unattended: false,
            scheduled_task: None,
        },
        ThreadEvent::TurnStarted { message: item, at: None },
        ThreadEvent::Steering { message: item },
        ThreadEvent::Steered { message: item, at: None },
        ThreadEvent::WaitingEdited { item, text: text.clone() },
        ThreadEvent::WaitingRemoved { item },
        ThreadEvent::Rewound { message: item },
        ThreadEvent::Cleared { item, at: None },
        ThreadEvent::Switched {
            item,
            agent: "another".to_owned(),
            selection: Some(selections[0].clone()),
            rewinds: true,
            at: None,
        },
        ThreadEvent::WaitingMoved { item, before: Some(ItemId(2)) },
        ThreadEvent::WaitingMoved { item, before: None },
        ThreadEvent::Seen { turn: Some(item) },
        ThreadEvent::Seen { turn: None },
        ThreadEvent::Renamed { title: text.clone() },
        ThreadEvent::Titled { title: text.clone() },
        ThreadEvent::Titling { running: true },
        ThreadEvent::Pinned { at: 1 },
        ThreadEvent::Unpinned,
        ThreadEvent::Settled { at: u64::MAX },
        ThreadEvent::Unsettled,
        ThreadEvent::Archived { at: 2 },
        ThreadEvent::Unarchived,
        ThreadEvent::ProjectChanged { project: ProjectId(2) },
        ThreadEvent::FolderChanged { folder: text.clone() },
        ThreadEvent::Woke { item, text: text.clone(), at: None },
        ThreadEvent::ItemStarted { item, kind: ItemKind::AssistantText, text: text.clone(), at: None },
        ThreadEvent::TextAppended { item, text: text.clone() },
        ThreadEvent::TodosChanged { item, length: 3, changed: vec![(0, todos[0].clone()), (2, todos[2].clone())] },
        ThreadEvent::AttachmentAdded { item, attachment: attachments[0].clone() },
        ThreadEvent::AttachmentAdded { item, attachment: attachments[1].clone() },
        ThreadEvent::AttachmentAdded { item, attachment: attachments[2].clone() },
        ThreadEvent::InputGiven { item, input: Input::Command { command: attachments[0].clone() } },
        ThreadEvent::InputGiven { item, input: Input::Edit { paths: vec![text.clone(), "/b".to_owned()] } },
        ThreadEvent::InputGiven { item, input: Input::Tool { input: attachments[1].clone() } },
        ThreadEvent::ItemCompleted { item, at: None },
        ThreadEvent::ItemFailed { item, at: None },
        ThreadEvent::Asked {
            item,
            text: text.clone(),
            call: Some(ItemId(2)),
            input: Some(attachments[0].clone()),
            takes: AcceptedAnswers { session: true, words: false },
            at: None,
        },
        ThreadEvent::Asked {
            item,
            text: text.clone(),
            call: None,
            input: None,
            takes: AcceptedAnswers::default(),
            at: None,
        },
        ThreadEvent::Answered { item, answer: Answer::Allow, at: None },
        ThreadEvent::Questioned { item, questions: questions.clone(), at: None },
        ThreadEvent::Replied { item, reply: replies[1].clone(), at: None },
        ThreadEvent::TurnCompleted { at: None },
        ThreadEvent::HeadChanged { head: Some(Head::Branch(text.clone())) },
        ThreadEvent::HeadChanged { head: Some(Head::Detached("a1b2c3d".to_owned())) },
        ThreadEvent::HeadChanged { head: None },
        ThreadEvent::Terminal { number: TerminalNumber(1), running: true, activity: None },
        ThreadEvent::Terminal { number: TerminalNumber(3), running: false, activity: None },
        ThreadEvent::SettingsChanged { settings },
        ThreadEvent::SettingsChanged { settings: Settings::default() },
        ThreadEvent::LimitsChanged { limits },
        ThreadEvent::LimitsChanged { limits: Limits::NotYetKnown },
        ThreadEvent::LimitsChanged { limits: Limits::NoSource { pool: None } },
        ThreadEvent::LimitsChanged { limits: Limits::NoSource { pool: Some(Pool::of("proxy-1")) } },
        ThreadEvent::LimitsChanged {
            limits: Limits::NoSource {
                pool: Some(Pool { account: Some(SendId::new().unwrap()), ..Pool::of("proxy-1") }),
            },
        },
        ThreadEvent::Selected { selection: selections[0].clone() },
        ThreadEvent::ContextChanged { context: ContextUsage { used: 999, size: None } },
        ThreadEvent::UsageChanged { usage: usage() },
        ThreadEvent::GoalChanged { goal: Some(Goal { objective: text.clone(), status: GoalStatus::Paused }) },
        ThreadEvent::GoalChanged { goal: None },
        ThreadEvent::Starting { starting: Some(text.clone()) },
        ThreadEvent::Starting { starting: None },
        ThreadEvent::Commands { commands: vec![BackgroundCommand { id: None, text: text.clone(), awaited: false }] },
        ThreadEvent::Commands { commands: Vec::new() },
        ThreadEvent::SetupPrinted { lines: vec![text.clone()] },
        ThreadEvent::TaskStarted { task: Box::new(task.clone()) },
        ThreadEvent::TaskEnded {
            task: 1,
            status: TaskStatus::Failed,
            result: attachments[0].clone(),
            at: None,
            unmade: true,
        },
        ThreadEvent::TaskEnded {
            task: 1,
            status: TaskStatus::Failed,
            result: attachments[0].clone(),
            at: Some(9),
            unmade: false,
        },
        ThreadEvent::TaskSelected { task: 1, selection: selections[0].clone() },
        ThreadEvent::TaskProgressed { task: 1, progress: text.clone() },
        ThreadEvent::TaskDelivered { task: 1 },
        ThreadEvent::WakeWaiting {
            item,
            text: text.clone(),
            tasks: vec![1, 2],
            news: None,
            question: None,
            held: false,
        },
        ThreadEvent::WakeWaiting {
            item,
            text: text.clone(),
            tasks: Vec::new(),
            news: Some(text.clone()),
            question: None,
            held: false,
        },
        ThreadEvent::WakeWaiting {
            item,
            text: text.clone(),
            tasks: Vec::new(),
            news: None,
            question: Some(1),
            held: false,
        },
        ThreadEvent::PullRequestSynced {
            host: link.host.clone(),
            repository: link.repository.clone(),
            number: 7,
            snapshot: read,
        },
        ThreadEvent::PullRequestWatched {
            host: link.host.clone(),
            repository: link.repository.clone(),
            number: 7,
            watch: Box::new(watch),
        },
        ThreadEvent::PullRequestLinked { link: Box::new(link.clone()) },
        ThreadEvent::PullRequestUnlinked { host: link.host.clone(), repository: link.repository.clone(), number: 7 },
        ThreadEvent::PullRequestFound { found: Some(Box::new(found)) },
        ThreadEvent::PullRequestFound { found: None },
    ];
    let events = events.into_iter().map(|event| ThreadUpdate::Event { event }).collect();
    stream_round_trip(&request::Open { thread, held: None }, events, Ended::Left);
}

#[test]
fn a_limit_is_read_only_when_it_says_a_use_or_a_reset_and_only_by_a_window_of_lithiums_own() {
    let read = |limit: serde_json::Value| serde_json::from_value::<Limit>(limit).map(|limit| limit.used());
    let window = serde_json::json!({"minutes": 300});

    let said = [
        read(serde_json::json!({"window": window, "used": 40, "resets": null})).ok(),
        read(serde_json::json!({"window": window, "resets": 1_767_744_000})).ok(),
        read(serde_json::json!({"window": window, "used": null, "resets": null})).ok(),
        read(serde_json::json!({"window": window})).ok(),
        read(serde_json::json!({"window": window, "used": 101})).ok(),
        read(serde_json::json!({"window": {"minutes": 0}, "used": 40})).ok(),
        read(serde_json::json!({"window": "Acme workspace 5h", "used": 40})).ok(),
    ];

    assert_eq!(said, [Some(Some(UsedPercent::try_from(40).unwrap())), Some(None), None, None, None, None, None]);
}

#[test]
fn a_blank_setting_is_read_as_one_not_said() {
    let read = |line: &str| decode::<Settings>(line).unwrap();

    assert_eq!(
        read(r#"{"model":" \n\t","mode":"plan"}"#),
        Settings { mode: Setting::new("plan"), ..Settings::default() }
    );
    assert_eq!(
        read(r#"{"model":"model one","mode":""}"#),
        Settings { model: Setting::new("model one"), ..Settings::default() }
    );
}

#[test]
fn a_use_is_a_whole_percentage_that_is_all_of_the_window_only_once_it_is() {
    let said: Vec<Option<u8>> = [0.0, 0.4, 76.5, 99.4, 99.6, 100.0, 140.0, -1.0, f64::NAN, f64::INFINITY]
        .into_iter()
        .map(|percent| UsedPercent::of_percent(percent).map(UsedPercent::percent))
        .collect();

    assert_eq!(said, [Some(0), Some(0), Some(77), Some(99), Some(99), Some(100), Some(100), None, None, Some(100)]);
}

#[test]
fn an_item_that_fails_stands_failed_and_the_others_are_untouched() {
    let mut thread = Thread::new(ThreadId(1), "Test agent", "/");
    for event in [
        ThreadEvent::ItemStarted { item: ItemId(0), kind: ItemKind::ToolCall, text: "Read a.txt".to_owned(), at: None },
        ThreadEvent::ItemStarted { item: ItemId(1), kind: ItemKind::ToolCall, text: "Read b.txt".to_owned(), at: None },
        ThreadEvent::ItemFailed { item: ItemId(0), at: None },
    ] {
        thread.apply(&event);
    }

    let states: Vec<_> = thread.items.iter().map(|item| item.state).collect();
    assert_eq!(states, [ItemState::Failed, ItemState::Open]);
}

#[test]
fn a_waiting_message_joins_the_conversation_when_its_turn_starts_after_the_items_before_it() {
    let mut thread = Thread::new(ThreadId(1), "Test agent", "/");
    let waiting = |item: u64, text: &str| ThreadEvent::MessageWaiting {
        agent: None,
        item: ItemId(item),
        text: text.to_owned(),
        send_id: None,
        selection: None,
        attachments: Vec::new(),
        held: false,
        unattended: false,
        scheduled_task: None,
    };
    for event in [
        waiting(0, "First"),
        ThreadEvent::TurnStarted { message: ItemId(0), at: None },
        waiting(1, "Second"),
        ThreadEvent::ItemStarted { item: ItemId(2), kind: ItemKind::AssistantText, text: "One".to_owned(), at: None },
    ] {
        thread.apply(&event);
    }
    let while_first_runs = thread.clone();
    for event in [
        ThreadEvent::ItemCompleted { item: ItemId(2), at: None },
        ThreadEvent::TurnCompleted { at: None },
        ThreadEvent::TurnStarted { message: ItemId(1), at: None },
    ] {
        thread.apply(&event);
    }

    let conversation = |thread: &Thread| -> Vec<(u64, ItemKind, String, ItemState)> {
        thread.items.iter().map(|item| (item.id.0, item.kind, item.text.clone(), item.state)).collect()
    };
    assert_eq!(
        while_first_runs.waiting,
        [WaitingMessage {
            agent: None,
            id: ItemId(1),
            text: "Second".to_owned(),
            send_id: None,
            selection: None,
            attachments: Vec::new(),
            held: false,
            unattended: false,
            scheduled_task: None,
            steering: false,
        }]
    );
    assert_eq!(while_first_runs.running_turn, Some(ItemId(0)));
    assert_eq!(
        conversation(&thread),
        [
            (0, ItemKind::UserMessage, "First".to_owned(), ItemState::Complete),
            (2, ItemKind::AssistantText, "One".to_owned(), ItemState::Complete),
            (1, ItemKind::UserMessage, "Second".to_owned(), ItemState::Complete),
        ]
    );
    assert_eq!((thread.waiting.len(), thread.running_turn), (0, Some(ItemId(1))));
}

#[test]
fn a_turn_the_agent_starts_by_itself_opens_with_its_reason_which_names_it() {
    let mut thread = Thread::new(ThreadId(1), "Test agent", "/");
    let woke = ThreadEvent::Woke { item: ItemId(0), text: "A background task finished.".to_owned(), at: None };
    for event in [
        woke,
        ThreadEvent::MessageWaiting {
            agent: None,
            item: ItemId(1),
            text: "Second".to_owned(),
            send_id: None,
            selection: None,
            attachments: Vec::new(),
            held: false,
            unattended: false,
            scheduled_task: None,
        },
        ThreadEvent::ItemStarted {
            item: ItemId(2),
            kind: ItemKind::AssistantText,
            text: "It passed.".to_owned(),
            at: None,
        },
    ] {
        thread.apply(&event);
    }
    let while_woken = thread.clone();
    for event in [ThreadEvent::TurnCompleted { at: None }, ThreadEvent::TurnStarted { message: ItemId(1), at: None }] {
        thread.apply(&event);
    }

    let conversation = |thread: &Thread| -> Vec<(u64, ItemKind, String, ItemState)> {
        thread.items.iter().map(|item| (item.id.0, item.kind, item.text.clone(), item.state)).collect()
    };
    assert_eq!(while_woken.running_turn, Some(ItemId(0)));
    assert_eq!(
        while_woken.waiting,
        [WaitingMessage {
            agent: None,
            id: ItemId(1),
            text: "Second".to_owned(),
            send_id: None,
            selection: None,
            attachments: Vec::new(),
            held: false,
            unattended: false,
            scheduled_task: None,
            steering: false,
        }]
    );
    assert_eq!(
        conversation(&thread),
        [
            (0, ItemKind::Wake, "A background task finished.".to_owned(), ItemState::Complete),
            (2, ItemKind::AssistantText, "It passed.".to_owned(), ItemState::Open),
            (1, ItemKind::UserMessage, "Second".to_owned(), ItemState::Complete),
        ]
    );
}

/// A thread that came out other than it went in would be shown as the conversation it is not.
#[test]
fn a_whole_thread_reads_back_as_it_was_sent_and_is_compressed_only_for_a_reader_that_offered() {
    let mut thread = Thread::new(ThreadId(1), "Test agent", "/");
    for item in 0..200 {
        let text = format!("Step {item}: \"naïve\" \\ 🏁\nline {}", item * 7919);
        thread.apply(&ThreadEvent::ItemStarted { item: ItemId(item), kind: ItemKind::ToolCall, text, at: None });
    }
    let whole = ThreadUpdate::Snapshot { thread: Box::new(thread) };
    let asked = request::Open { thread: ThreadId(1), held: None };
    let sent = |reader: &Hello| {
        let line = encode(&asked.streamer(RequestId(7)).packing_for(reader).at(3, &whole));
        let Ok(DaemonLine::Stream { line: read, .. }) = decode(std::str::from_utf8(&line).unwrap()) else {
            panic!("not a line of the stream")
        };
        assert_eq!(read.number(), Some(3));
        assert_eq!(read.read::<ThreadUpdate, ()>(), Ok(Streamed::Item(whole.clone())));
        line.len()
    };
    let (plain, compressed) = (sent(&Hello::current()), sent(&Hello::over_network()));
    assert!(plain > serde_json::to_string(&whole).unwrap().len(), "compressed for a reader that did not offer");
    assert!(compressed * 2 < plain, "{compressed} of {plain} bytes");
}

/// Peers of different versions must still read each other's hello, so its wire form is fixed.
#[test]
fn the_hello_is_the_same_line_in_every_version() {
    assert_eq!(
        String::from_utf8(encode(&Hello { protocol: 1, capabilities: Vec::new() })).unwrap(),
        "{\"protocol\":1}\n"
    );
    assert_eq!(
        decode::<Hello>("{\"protocol\":9,\"added_later\":true}").unwrap(),
        Hello { protocol: 9, capabilities: Vec::new() }
    );
}

#[test]
fn a_content_hash_is_written_as_64_lowercase_hex_digits_and_read_only_in_that_form() {
    let hash = ContentHash(std::array::from_fn(|n| n as u8 * 8));
    let written = "0008101820283038404850586068707880889098a0a8b0b8c0c8d0d8e0e8f0f8";

    assert_eq!(String::from_utf8(encode(&hash)).unwrap(), format!("\"{written}\"\n"));
    assert_eq!(decode::<ContentHash>(&format!("\"{written}\"")).unwrap(), hash);
    for malformed in [&written[..62], &written.to_uppercase(), &format!("{}/.", &written[..62]), "../../etc/passwd"] {
        assert!(decode::<ContentHash>(&format!("{malformed:?}")).is_err(), "{malformed:?} was read as a hash");
    }
}

#[test]
fn a_send_id_is_32_lowercase_hex_digits_each_made_new_and_read_only_in_that_form() {
    let made: Vec<SendId> = (0..1000).map(|_| SendId::new().unwrap()).collect();
    let written: Vec<String> = made.iter().map(|id| String::from_utf8(encode(id)).unwrap()).collect();

    let distinct: std::collections::HashSet<&SendId> = made.iter().collect();
    assert_eq!(distinct.len(), made.len(), "an identifier was made twice");
    for (id, line) in made.iter().zip(&written) {
        let digits = line.trim_end().trim_matches('"');
        assert!(digits.len() == 32 && digits.bytes().all(|digit| matches!(digit, b'0'..=b'9' | b'a'..=b'f')), "{line}");
        assert_eq!(&decode::<SendId>(line).unwrap(), id);
    }
    let digits = written[0].trim_end().trim_matches('"').to_owned();
    for malformed in [&digits[..31], &format!("{digits}0"), &digits.to_uppercase(), &format!(" {}", &digits[1..])] {
        assert!(decode::<SendId>(&format!("{malformed:?}")).is_err(), "{malformed:?} was read as an identifier");
    }
    assert!(decode::<SendId>("7").is_err(), "a number was read as an identifier");
}

#[test]
fn a_thread_holds_a_message_by_its_send_id_waiting_and_in_the_conversation() {
    let (first, second, never) = (SendId::new().unwrap(), SendId::new().unwrap(), SendId::new().unwrap());
    let mut thread = Thread::new(ThreadId(1), "Test agent", "/");
    for event in [
        ThreadEvent::MessageWaiting {
            agent: None,
            item: ItemId(0),
            text: "Same".to_owned(),
            send_id: Some(first),
            selection: None,
            attachments: Vec::new(),
            held: false,
            unattended: false,
            scheduled_task: None,
        },
        ThreadEvent::MessageWaiting {
            agent: None,
            item: ItemId(1),
            text: "Same".to_owned(),
            send_id: Some(second),
            selection: None,
            attachments: Vec::new(),
            held: false,
            unattended: false,
            scheduled_task: None,
        },
        ThreadEvent::MessageWaiting {
            agent: None,
            item: ItemId(2),
            text: "Kept before identifiers".to_owned(),
            send_id: None,
            selection: None,
            attachments: Vec::new(),
            held: false,
            unattended: false,
            scheduled_task: None,
        },
    ] {
        thread.apply(&event);
    }
    let waiting = thread.clone();
    thread.apply(&ThreadEvent::TurnStarted { message: ItemId(0), at: None });

    assert!(waiting.holds(first) && waiting.holds(second) && !waiting.holds(never));
    assert!(thread.holds(first) && thread.holds(second) && !thread.holds(never));
    assert_eq!((thread.items[0].text.as_str(), thread.items[0].send_id), ("Same", Some(first)));
}

#[test]
fn a_line_that_does_not_decode_is_described_by_how_and_where_it_failed_never_by_what_it_held() {
    for (line, how) in [
        (r#"{"type":"send","thread":1,"text":"MARKER-7Q"#, "cut short at column 43"),
        (
            r#"{"type":"send","thread":1,"text":"x","send_id":"0123456789abcdef0123456789abcdef"} MARKER-7Q"#,
            "not JSON at column 84",
        ),
        (r#"{"type":"MARKER-7Q"}"#, "not of the expected shape at column 19"),
        (r#"{"type":"send","thread":"MARKER-7Q","text":"x"}"#, "not of the expected shape"),
    ] {
        let error = decode::<ClientMessage>(line).expect_err("the line decoded");

        let (shown, debugged) = (error.to_string(), format!("{error:?}"));
        assert!(!shown.contains("MARKER") && !debugged.contains("MARKER"), "the error quotes the line: {debugged}");
        assert!(shown.ends_with(how), "the error does not say {how:?}: {shown}");
    }
}

#[test]
fn a_request_holds_the_call_it_is_about_and_then_its_answer() {
    let mut thread = Thread::new(ThreadId(1), "Test agent", "/");
    let asked = |item: u64, call| ThreadEvent::Asked {
        item: ItemId(item),
        text: "Write notes.txt".to_owned(),
        call,
        input: None,
        takes: AcceptedAnswers::default(),
        at: None,
    };
    for event in [
        asked(1, Some(ItemId(0))),
        asked(2, None),
        ThreadEvent::Answered { item: ItemId(1), answer: Answer::Deny, at: None },
    ] {
        thread.apply(&event);
    }

    let requests: Vec<_> = thread.items.iter().map(|item| (item.kind, item.state, item.request.clone())).collect();
    assert_eq!(
        requests,
        [
            (
                ItemKind::PermissionRequest,
                ItemState::Complete,
                Some(Request { call: Some(ItemId(0)), answer: Some(Answer::Deny), takes: AcceptedAnswers::default() })
            ),
            (
                ItemKind::PermissionRequest,
                ItemState::Open,
                Some(Request { call: None, answer: None, takes: AcceptedAnswers::default() })
            ),
        ]
    );
}

/// Each `next` matches every variant, so that a variant added to the protocol cannot be left out of the round trip.
fn usage() -> Vec<ModelUsage> {
    let tokens = Tokens { input: 1, cache_read: 2, cache_write: 3, output: 4, thinking: Some(2) };
    let priced = ModelUsage { model: "model one".to_owned(), tokens, cost: Some(5) };
    let tokens = Tokens { thinking: None, ..tokens };
    vec![priced, ModelUsage { model: "model two".to_owned(), tokens, cost: None }]
}

fn every<T>(first: T, next: impl Fn(&T) -> Option<T>) -> Vec<T> {
    let mut all = vec![first];
    while let Some(after) = next(all.last().expect("never empty")) {
        all.push(after);
    }
    all
}
