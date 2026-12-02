//! Threads in Git repositories, served over a real Unix socket: started in a new worktree the daemon makes with the
//! user's own `git`, from the branch the user chose, and showing the branch their folder is on; and the folder of a
//! thread yet to start moved to another branch. Each repository is made for its test, with settings of
//! its own, and the daemon's `git` reads no one's; and every program a test starts, the daemon and its `git` among
//! them, starts from an environment of the test's own, so no test reads or depends on the user's Git settings, nor on
//! what the shell that runs it sets.

mod client;
mod repository;

use client::{Client, HUNG, Run, SocketPath, limited_git, start_daemon, start_daemon_with};
use lithium_protocol::{
    ClientMessage, DaemonMessage, Head, ItemKind, NewWorktree, Removable, SendId, Thread, ThreadId, ThreadSummary,
    Uncommitted, Writer,
};
use lithiumd::{Agent, Agents, Start, Turn, TurnFuture, Write, Writing};
use repository::{empty_repository, folder_beside, git, git_in, known, repository, text};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

/// An agent that answers every message with the folder it was made for.
struct Where(PathBuf);

impl Agent for Where {
    fn run_turn<'a>(&'a mut self, _start: Start<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
        Box::pin(async move {
            let reply = turn.start_item(ItemKind::AssistantText, &format!("Working in {}", self.0.display()));
            turn.complete(reply);
            Ok(())
        })
    }
}

fn agents() -> Agents {
    Agents::new().register("where", |folder, _| Box::new(Where(folder.to_owned())))
}

/// Where the daemon serving at `path` makes worktrees of the repository named `name`, its links resolved.
fn worktrees(path: &SocketPath, name: &str) -> PathBuf {
    std::fs::canonicalize(path.home()).unwrap().join("worktrees").join(name)
}

/// Starts a thread on `where` in `folder` with `worktree`, and returns what the daemon answers, passing over the events
/// of the threads the client follows, which may come first.
async fn start(client: &mut Client, folder: &Path, worktree: Option<NewWorktree>) -> DaemonMessage {
    let folder = text(folder).to_owned();
    client
        .send(ClientMessage::Start {
            agent: Some("where".to_owned()),
            folder,
            worktree,
            first: None,
            send_id: SendId::new().unwrap(),
        })
        .await;
    loop {
        match client.message().await.expect("the daemon answers") {
            DaemonMessage::Event { .. } => {}
            answer => return answer,
        }
    }
}

/// Starts a thread on `where` in a new worktree of `folder`'s repository, on `branch` if it names one, and returns
/// it as the daemon started it.
async fn start_in_worktree(client: &mut Client, folder: &Path, branch: Option<&str>) -> Thread {
    let worktree = NewWorktree { branch: branch.map(str::to_owned), base: None };
    match start(client, folder, Some(worktree)).await {
        DaemonMessage::Opened { thread } => thread,
        other => panic!("the daemon did not start the thread: {other:?}"),
    }
}

/// Why the daemon would not start a thread on `where` in a new worktree of `folder`'s repository, on `branch`.
async fn refused(client: &mut Client, folder: &Path, branch: Option<&str>) -> String {
    let worktree = NewWorktree { branch: branch.map(str::to_owned), base: None };
    match start(client, folder, Some(worktree)).await {
        DaemonMessage::Refused { reason } => reason,
        other => panic!("the daemon started the thread: {other:?}"),
    }
}

fn branch(name: &str) -> Option<Head> {
    Some(Head::Branch(name.to_owned()))
}

/// Reads `thread`'s events, applying each, until Git's word on its folder is `head`.
async fn until_on(client: &mut Client, thread: &mut Thread, head: Option<Head>) {
    client.follow_until(thread, |thread| thread.head == head).await;
}

/// Reads `thread`'s events as [`until_on`] does, for a daemon that holds a read of where a folder stands to its own
/// limit, which a slow machine can pass: the read is then given up on, the folder stands nowhere, and there is
/// nothing more to tell, so the client looks at the thread again whenever a second passes with no event.
async fn until_on_asking(client: &mut Client, thread: &mut Thread, head: Option<Head>) {
    let hung = std::time::Instant::now() + HUNG;
    while thread.head != head {
        assert!(std::time::Instant::now() < hung, "the folder of thread {:?} never stood at {head:?}", thread.id);
        match tokio::time::timeout(Duration::from_secs(1), client.message()).await {
            Ok(Some(DaemonMessage::Event { thread: id, event })) if id == thread.id => thread.apply(&event),
            Ok(other) => panic!("expected an event of thread {:?}, got {other:?}", thread.id),
            Err(_) => client.send(ClientMessage::Look { thread: thread.id }).await,
        }
    }
}

/// What each part of the daemon's state holds: its threads' files, and the folders made for worktrees, each named by
/// its repository's folder and its own.
fn kept(path: &SocketPath) -> (Vec<String>, Vec<String>) {
    let names = |folder: PathBuf| -> Vec<String> {
        let mut names: Vec<String> = match std::fs::read_dir(folder) {
            Ok(entries) => entries.map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect(),
            Err(_) => Vec::new(),
        };
        names.sort();
        names
    };
    let worktrees = path.home().join("worktrees");
    let made = names(worktrees.clone()).into_iter().flat_map(|repository| {
        names(worktrees.join(&repository)).into_iter().map(move |name| format!("{repository}/{name}"))
    });
    (names(path.state().join("threads")), made.collect())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_started_in_a_worktree_works_there_on_a_new_branch_from_the_repositorys_commit() {
    let path = SocketPath::new();
    start_daemon(&path, agents());
    let project = repository(&path, "project");
    let commit = git(&project, &["rev-parse", "HEAD"]);
    let mut client = Client::join(&path.0).await;

    let mut first = start_in_worktree(&mut client, &project, None).await;
    client.exchange(&mut first, "Hi").await;
    until_on(&mut client, &mut first, branch("lithium-1")).await;
    let second = start_in_worktree(&mut client, &project, None).await;

    let made = worktrees(&path, "project");
    assert_eq!((first.folder.as_str(), first.worktree), (text(&made.join("lithium-1")), true));
    assert_eq!(second.folder, text(&made.join("lithium-2")), "a second worktree took the first's place");
    assert_eq!(first.items.last().unwrap().text, format!("Working in {}", first.folder), "the agent works elsewhere");
    let worktree = Path::new(&first.folder);
    assert_eq!(git(worktree, &["rev-parse", "HEAD"]), commit);
    assert_eq!(git(worktree, &["symbolic-ref", "--short", "HEAD"]), "lithium-1");
    assert_eq!(git(&project, &["symbolic-ref", "--short", "HEAD"]), "main", "the repository's own folder moved");
    let listed = git(&project, &["worktree", "list", "--porcelain"]);
    assert!(listed.contains(&format!("worktree {}\n", first.folder)), "Git does not know the worktree:\n{listed}");
}

/// The branch the daemon names for a new worktree is named again by the user's provider from the thread's first
/// message before the agent is given it, under `lithium/`, as T3 Code names it under `t3/`; where the provider names
/// none, the branch keeps the daemon's name, which the turn says first, and the agent is given the message all the
/// same.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_worktrees_branch_is_named_from_the_first_message_and_keeps_its_name_where_none_is_written() {
    let path = SocketPath::new();
    let written = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let writing = written.clone();
    let write: Write = std::sync::Arc::new(move |asked: Writing| {
        // Each thread is titled too, which is answered at once, so that only the names written count.
        let naming = asked.prompt.starts_with("You generate concise git branch names.");
        let first = naming && writing.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0;
        Box::pin(async move {
            match (naming, first) {
                (false, _) => Ok(serde_json::json!({ "title": "Titled" })),
                (true, true) => Err("The model did not answer.".to_owned()),
                (true, false) => Ok(serde_json::json!({ "branch": "Fix the Flaky Test!" })),
            }
        })
    });
    start_daemon(&path, agents().writing("where", write));
    let project = repository(&path, "project");
    let mut client = Client::join(&path.0).await;
    let writer = Writer { agent: "where".to_owned(), model: None, options: Default::default() };
    client.send(ClientMessage::SetWriter { writer }).await;

    let mut kept = start_in_worktree(&mut client, &project, None).await;
    client.exchange(&mut kept, "Hi").await;
    // Its title is written beside its turn, and told of before the next thread's events are read.
    client.follow_until(&mut kept, |thread| thread.titled.is_some() && !thread.titling).await;
    let mut named = start_in_worktree(&mut client, &project, None).await;
    client.exchange(&mut named, "Fix the flaky test").await;
    until_on(&mut client, &mut named, branch("lithium/fix-the-flaky-test")).await;

    let said: Vec<_> = kept.items.iter().map(|item| (item.kind, item.text.as_str())).collect();
    let stays = "Could not rename the worktree branch, so it stays lithium-1. The model did not answer.";
    let reply = format!("Working in {}", kept.folder);
    assert_eq!(said, [(ItemKind::UserMessage, "Hi"), (ItemKind::Notice, stays), (ItemKind::AssistantText, &reply)]);
    assert_eq!(git(Path::new(&kept.folder), &["symbolic-ref", "--short", "HEAD"]), "lithium-1");
    assert_eq!(named.items.last().unwrap().text, format!("Working in {}", named.folder));
    let branches = git(&project, &["branch", "--format=%(refname:short)"]);
    assert_eq!(branches, "lithium-1\nlithium/fix-the-flaky-test\nmain");
}

/// A worktree is the user's work, not the thread's record, so deleting the thread leaves it exactly as it was: its
/// folder and all in it, its branch, and Git's record of it.
#[tokio::test(flavor = "multi_thread")]
async fn deleting_a_thread_started_in_a_worktree_leaves_the_worktree_its_branch_and_gits_record_of_it() {
    let path = SocketPath::new();
    start_daemon(&path, agents());
    let project = repository(&path, "project");
    let mut client = Client::join(&path.0).await;
    let mut thread = start_in_worktree(&mut client, &project, None).await;
    client.exchange(&mut thread, "Hi").await;
    let worktree = PathBuf::from(&thread.folder);
    std::fs::write(worktree.join("notes.md"), "Work in progress\n").unwrap();
    let as_it_was = || {
        (
            kept(&path).1,
            git(&worktree, &["status", "--porcelain", "--untracked-files=all"]),
            git(&project, &["for-each-ref", "--format=%(refname) %(objectname)", "refs/heads"]),
            git(&project, &["worktree", "list", "--porcelain"]),
        )
    };
    let before = as_it_was();

    client.send(ClientMessage::Delete { thread: thread.id, remove_worktree: false }).await;
    loop {
        match client.message().await.expect("the daemon answers the deletion") {
            DaemonMessage::Deleted { .. } => break,
            DaemonMessage::Refused { reason } => panic!("the deletion was refused: {reason}"),
            _ => {}
        }
    }

    assert_eq!(kept(&path).0, Vec::<String>::new(), "the thread's file is still there");
    assert_eq!(as_it_was(), before, "deleting the thread changed its worktree");
    assert_eq!(before.0, ["project/lithium-1"]);
    assert_eq!(before.1, "?? notes.md");
    assert!(before.2.contains("refs/heads/lithium-1 "), "the branch was never made: {}", before.2);
    assert!(before.3.contains(&format!("worktree {}\n", thread.folder)), "Git never knew the worktree: {}", before.3);
    assert_eq!(std::fs::read_to_string(worktree.join("notes.md")).unwrap(), "Work in progress\n");
}

/// What the daemon answers when asked whether deleting `thread` could remove its worktree, passing over the events of
/// the threads the client follows, which may come first.
async fn removable(client: &mut Client, thread: ThreadId) -> Option<Removable> {
    client.send(ClientMessage::Worktree { thread }).await;
    loop {
        match client.message().await.expect("the daemon answers the question") {
            DaemonMessage::Worktree { thread: asked, removable } if asked == thread => return removable,
            DaemonMessage::Event { .. } => {}
            other => panic!("expected the answer to the question, got {other:?}"),
        }
    }
}

/// Deletes `thread`, removing its worktree if `remove_worktree`, and returns why the worktree was not removed, if it
/// was not, once the daemon has answered that the thread is deleted.
async fn delete(client: &mut Client, thread: ThreadId, remove_worktree: bool) -> Option<String> {
    client.send(ClientMessage::Delete { thread, remove_worktree }).await;
    loop {
        match client.message().await.expect("the daemon answers the deletion") {
            DaemonMessage::Deleted { thread: deleted, not_removed, .. } if deleted == thread => return not_removed,
            DaemonMessage::Refused { reason } => panic!("the deletion was refused: {reason}"),
            _ => {}
        }
    }
}

/// Deleting a thread could remove only a worktree the daemon made for it that no other thread works in, and the
/// daemon says what removing it would lose, as `git status` counts it: changed paths, and paths Git does not track,
/// a folder of them as one. A thread in a plain folder, one in a worktree another thread works in, and one the
/// daemon does not have, have none.
#[tokio::test(flavor = "multi_thread")]
async fn a_delete_could_remove_only_a_worktree_no_other_thread_works_in_and_says_what_it_would_lose() {
    let path = SocketPath::new();
    start_daemon(&path, agents());
    let project = repository(&path, "project");
    let mut client = Client::join(&path.0).await;
    let plain = match start(&mut client, &project, None).await {
        DaemonMessage::Opened { thread } => thread,
        other => panic!("the daemon did not start the thread: {other:?}"),
    };
    let made = start_in_worktree(&mut client, &project, None).await;
    let worktree = PathBuf::from(&made.folder);

    let in_plain = removable(&mut client, plain.id).await;
    let clean = removable(&mut client, made.id).await;
    std::fs::write(worktree.join("README.md"), "Changed\n").unwrap();
    std::fs::write(worktree.join("notes.md"), "Notes\n").unwrap();
    std::fs::create_dir(worktree.join("drafts")).unwrap();
    std::fs::write(worktree.join("drafts/one.md"), "One\n").unwrap();
    std::fs::write(worktree.join("drafts/two.md"), "Two\n").unwrap();
    let changed = removable(&mut client, made.id).await;
    let beside = match start(&mut client, &worktree.join("crates"), None).await {
        DaemonMessage::Opened { thread } => thread,
        other => panic!("the daemon did not start the thread: {other:?}"),
    };
    let shared = removable(&mut client, made.id).await;
    let of_beside = removable(&mut client, beside.id).await;
    let unknown = removable(&mut client, ThreadId(99)).await;

    let folder = made.folder.clone();
    assert_eq!(in_plain, None);
    assert_eq!(clean, Some(Removable { folder: folder.clone(), uncommitted: Some(Uncommitted::default()) }));
    let uncommitted = Some(Uncommitted { changed: 1, untracked: 2 });
    assert_eq!(changed, Some(Removable { folder, uncommitted }));
    assert_eq!(shared, None, "offered a worktree another thread works in");
    assert_eq!(of_beside, None, "offered a worktree the daemon made for another thread");
    assert_eq!(unknown, None);
}

/// Deleting a thread with its worktree removes the worktree's folder, whatever it holds, and Git's record of it, and
/// keeps its branch.
#[tokio::test(flavor = "multi_thread")]
async fn deleting_a_thread_with_its_worktree_removes_the_folder_and_gits_record_and_keeps_the_branch() {
    let path = SocketPath::new();
    start_daemon(&path, agents());
    let project = repository(&path, "project");
    let mut client = Client::join(&path.0).await;
    let mut thread = start_in_worktree(&mut client, &project, None).await;
    client.exchange(&mut thread, "Hi").await;
    let worktree = PathBuf::from(&thread.folder);
    std::fs::write(worktree.join("README.md"), "Changed\n").unwrap();
    std::fs::write(worktree.join("notes.md"), "Notes\n").unwrap();
    let commit = git(&project, &["rev-parse", "HEAD"]);

    let not_removed = delete(&mut client, thread.id, true).await;

    assert_eq!(not_removed, None);
    assert_eq!(kept(&path).0, Vec::<String>::new(), "the thread's file is still there");
    assert!(!worktree.exists(), "the worktree's folder is still there");
    let listed = git(&project, &["worktree", "list", "--porcelain"]);
    assert!(!listed.contains(&thread.folder), "Git still knows the worktree:\n{listed}");
    assert_eq!(git(&project, &["rev-parse", "refs/heads/lithium-1"]), commit, "the branch went");
}

/// A worktree already gone, its folder removed by hand, is removed all the same: Git forgets it, and the deletion
/// says nothing of it.
#[tokio::test(flavor = "multi_thread")]
async fn a_worktree_already_gone_counts_as_removed_and_git_forgets_it() {
    let path = SocketPath::new();
    start_daemon(&path, agents());
    let project = repository(&path, "project");
    let mut client = Client::join(&path.0).await;
    let thread = start_in_worktree(&mut client, &project, None).await;
    let worktree = PathBuf::from(&thread.folder);
    std::fs::remove_dir_all(&worktree).unwrap();

    let not_removed = delete(&mut client, thread.id, true).await;

    assert_eq!(not_removed, None);
    let listed = git(&project, &["worktree", "list", "--porcelain"]);
    assert!(!listed.contains(&thread.folder), "Git still knows the worktree:\n{listed}");
    assert!(git(&project, &["branch", "--list", "lithium-1"]).contains("lithium-1"), "the branch went");
}

/// A worktree Git will not remove, as one locked, is left as it was, the thread deleted all the same, and the answer
/// says it was not removed.
#[tokio::test(flavor = "multi_thread")]
async fn a_worktree_git_will_not_remove_is_left_and_the_thread_is_deleted_all_the_same() {
    let path = SocketPath::new();
    start_daemon(&path, agents());
    let project = repository(&path, "project");
    let mut client = Client::join(&path.0).await;
    let thread = start_in_worktree(&mut client, &project, None).await;
    let worktree = PathBuf::from(&thread.folder);
    git(&project, &["worktree", "lock", "--reason", "kept by hand", &thread.folder]);

    let not_removed = delete(&mut client, thread.id, true).await;

    assert!(not_removed.is_some(), "the answer did not say the worktree was not removed");
    assert_eq!(kept(&path), (Vec::<String>::new(), vec!["project/lithium-1".to_owned()]));
    assert!(worktree.join("README.md").is_file(), "the worktree's files went");
    assert!(client.list().await.is_empty(), "the thread is still listed");
}

/// A worktree starts from the branch the user chose for it, not from the commit the repository's own folder is at,
/// which stays where it was.
#[tokio::test(flavor = "multi_thread")]
async fn a_worktree_starts_from_the_branch_chosen_for_it() {
    let path = SocketPath::new();
    start_daemon(&path, agents());
    let project = repository(&path, "project");
    git(&project, &["switch", "--quiet", "-c", "feature"]);
    std::fs::write(project.join("README.md"), "A feature\n").unwrap();
    git(&project, &["commit", "--quiet", "-am", "Feature"]);
    let feature = git(&project, &["rev-parse", "HEAD"]);
    git(&project, &["switch", "--quiet", "main"]);
    let mut client = Client::join(&path.0).await;

    let worktree = NewWorktree { branch: Some("feat/login".to_owned()), base: Some("feature".to_owned()) };
    let thread = match start(&mut client, &project, Some(worktree)).await {
        DaemonMessage::Opened { thread } => thread,
        other => panic!("the daemon did not start the thread: {other:?}"),
    };

    assert_eq!(git(Path::new(&thread.folder), &["rev-parse", "HEAD"]), feature);
    assert_eq!(git(Path::new(&thread.folder), &["symbolic-ref", "--short", "HEAD"]), "feat/login");
    assert_eq!(git(&project, &["symbolic-ref", "--short", "HEAD"]), "main", "the repository's own folder moved");
}

/// A move of a folder to another branch that would overwrite what the user has not committed is refused in Git's
/// words, and the folder keeps its changes and its branch.
#[tokio::test(flavor = "multi_thread")]
async fn a_switch_git_refuses_keeps_the_folders_changes_and_says_why() {
    let path = SocketPath::new();
    start_daemon(&path, agents());
    let project = repository(&path, "project");
    git(&project, &["switch", "--quiet", "-c", "other"]);
    std::fs::write(project.join("README.md"), "Another\n").unwrap();
    git(&project, &["commit", "--quiet", "-am", "Other"]);
    git(&project, &["switch", "--quiet", "main"]);
    std::fs::write(project.join("README.md"), "Unsaved work\n").unwrap();
    let mut client = Client::join(&path.0).await;

    let folder = text(&project).to_owned();
    client.send(ClientMessage::Switch { folder, branch: "other".to_owned(), create: false }).await;
    let refused = loop {
        if let DaemonMessage::Switched { refused, .. } = client.message().await.expect("the daemon answers") {
            break refused;
        }
    };

    let refused = refused.expect("the switch went ahead");
    assert!(refused.contains("README.md"), "the refusal does not say what is in the way: {refused}");
    assert_eq!(std::fs::read_to_string(project.join("README.md")).unwrap(), "Unsaved work\n");
    assert_eq!(git(&project, &["symbolic-ref", "--short", "HEAD"]), "main");
}

/// A branch the user names is made as named, and its folder takes the name with each slash a hyphen, or that and a
/// number where a folder of that name is there already.
#[tokio::test(flavor = "multi_thread")]
async fn a_worktree_takes_the_branch_the_user_names_and_a_folder_named_for_it_that_no_folder_has() {
    let path = SocketPath::new();
    start_daemon(&path, agents());
    let project = repository(&path, "project");
    let mut client = Client::join(&path.0).await;

    let mut login = start_in_worktree(&mut client, &project, Some("feat/login")).await;
    until_on(&mut client, &mut login, branch("feat/login")).await;
    let mut flat = start_in_worktree(&mut client, &project, Some("feat-login")).await;
    until_on(&mut client, &mut flat, branch("feat-login")).await;

    let made = worktrees(&path, "project");
    assert_eq!(login.folder, text(&made.join("feat-login")));
    assert_eq!(flat.folder, text(&made.join("feat-login-2")));
}

/// A start Git refuses, or that has nothing to start from, says why, and leaves nothing it made: no thread, no
/// folder for the worktree, no worktree, and no branch.
#[tokio::test(flavor = "multi_thread")]
async fn a_start_that_cannot_make_its_worktree_says_why_and_leaves_nothing_behind() {
    let path = SocketPath::new();
    start_daemon(&path, agents());
    let project = repository(&path, "project");
    git(&project, &["branch", "taken"]);
    // So that `@{-1}` names `taken`, the branch the folder was on before.
    git(&project, &["switch", "--quiet", "taken"]);
    git(&project, &["switch", "--quiet", "main"]);
    let empty = empty_repository(&path, "empty");
    let plain = folder_beside(&path, "plain");
    std::fs::create_dir(project.join("untracked")).unwrap();
    // Where Git keeps what it knows of each worktree, a file, so that Git fails to make one once it has the branch.
    let blocked = repository(&path, "blocked");
    std::fs::write(blocked.join(".git/worktrees"), "").unwrap();
    let branches = || [&project, &blocked].map(|folder| git(folder, &["for-each-ref", "--format=%(refname)"]));
    let before = branches();
    let mut client = Client::join(&path.0).await;

    let reasons = [
        refused(&mut client, &project, Some("bad..name")).await,
        refused(&mut client, &project, Some("-b")).await,
        refused(&mut client, &project, Some("taken")).await,
        refused(&mut client, &project, Some("main")).await,
        refused(&mut client, &project, Some("@{-1}")).await,
        refused(&mut client, &project, Some("@")).await,
        refused(&mut client, &project.join("untracked"), None).await,
        refused(&mut client, &empty, None).await,
        refused(&mut client, &plain, None).await,
        refused(&mut client, &blocked, None).await,
    ];

    let expected = [
        "Git would not make the branch: 'bad..name' is not a valid branch name",
        "a branch's name cannot start with -",
        "Git would not make the branch: a branch named 'taken' already exists",
        "Git would not make the branch: a branch named 'main' already exists",
        "Git would not make the branch: a branch named 'taken' already exists",
    ];
    assert_eq!(reasons[..5], expected);
    // Git makes a branch named `@`, and then reads `@` as the commit the folder is at.
    assert!(reasons[5].starts_with("Git would not make the worktree: "), "{}", reasons[5]);
    assert_eq!(
        reasons[6],
        "untracked is not a folder in the commit the worktree would start from, so it would not have it"
    );
    assert_eq!(reasons[7], "the repository has no commit yet, so a worktree would have nothing to start from");
    assert!(reasons[8].starts_with("Git cannot find the folder's repository: "), "{}", reasons[8]);
    assert!(reasons[9].starts_with("Git would not make the worktree: "), "{}", reasons[9]);
    assert_eq!(kept(&path), (Vec::new(), Vec::new()), "a start that failed left what it made");
    assert_eq!(branches(), before, "a start that failed left a branch");
    assert_eq!(git(&project, &["worktree", "list", "--porcelain"]).matches("worktree ").count(), 1);
}

/// A thread the daemon cannot keep, once it has made the worktree, takes the worktree and its branch away again.
#[tokio::test(flavor = "multi_thread")]
async fn a_start_whose_thread_cannot_be_kept_takes_away_the_worktree_it_made() {
    use std::os::unix::fs::PermissionsExt;
    let path = SocketPath::new();
    start_daemon(&path, agents());
    let project = repository(&path, "project");
    let mut client = Client::join(&path.0).await;
    let threads = path.state().join("threads");
    let writable = std::fs::metadata(&threads).unwrap().permissions();
    std::fs::set_permissions(&threads, std::fs::Permissions::from_mode(0o500)).unwrap();

    let reason = refused(&mut client, &project, Some("feat/login")).await;
    std::fs::set_permissions(&threads, writable).unwrap();

    assert!(reason.starts_with("the daemon cannot keep a new thread: "), "{reason}");
    assert!(!reason.contains(", and "), "it says something is left: {reason}");
    assert_eq!(kept(&path), (Vec::new(), Vec::new()), "the worktree's folder is left");
    assert_eq!(git(&project, &["for-each-ref", "--format=%(refname)"]), "refs/heads/main", "its branch is left");
    assert_eq!(git(&project, &["worktree", "list", "--porcelain"]).matches("worktree ").count(), 1);
}

/// A folder below the repository's top is where the user means to work, so the agent works in the same folder of the
/// new worktree.
#[tokio::test(flavor = "multi_thread")]
async fn a_thread_started_from_a_folder_below_the_top_works_in_the_same_folder_of_its_worktree() {
    let path = SocketPath::new();
    start_daemon(&path, agents());
    let project = repository(&path, "project");
    let mut client = Client::join(&path.0).await;

    let mut thread = start_in_worktree(&mut client, &project.join("crates/daemon"), None).await;
    client.exchange(&mut thread, "Hi").await;

    let folder = worktrees(&path, "project").join("lithium-1/crates/daemon");
    assert_eq!(thread.folder, text(&folder));
    assert_eq!(thread.items.last().unwrap().text, format!("Working in {}", text(&folder)));
    assert!(folder.join("lib.rs").is_file(), "the worktree does not hold the folder's files");
}

/// A worktree is one of its repository's, so a worktree started from another is another of the same repository, from
/// the commit the folder it was started from is at.
#[tokio::test(flavor = "multi_thread")]
async fn a_worktree_started_from_a_worktree_is_another_of_the_same_repository() {
    let path = SocketPath::new();
    start_daemon(&path, agents());
    let project = repository(&path, "project");
    let mut client = Client::join(&path.0).await;
    let mut first = start_in_worktree(&mut client, &project, None).await;
    until_on(&mut client, &mut first, branch("lithium-1")).await;
    let worktree = Path::new(&first.folder);
    std::fs::write(worktree.join("notes.md"), "Notes\n").unwrap();
    git(worktree, &["add", "notes.md"]);
    git(worktree, &["commit", "--quiet", "--message", "Notes"]);

    let second = start_in_worktree(&mut client, worktree, None).await;

    assert_eq!(second.folder, text(&worktrees(&path, "project").join("lithium-2")));
    assert_eq!(git(Path::new(&second.folder), &["rev-parse", "HEAD"]), git(worktree, &["rev-parse", "HEAD"]));
    let listed = git(&project, &["worktree", "list", "--porcelain"]);
    assert!(listed.contains(&format!("worktree {}\n", second.folder)), "{listed}");
}

/// Two starts that each leave the branch to the daemon at once get a branch each.
#[tokio::test(flavor = "multi_thread")]
async fn starts_at_once_that_leave_the_branch_to_the_daemon_each_get_one_of_their_own() {
    let path = SocketPath::new();
    start_daemon(&path, agents());
    let project = repository(&path, "project");
    let (mut one, mut other) = (Client::join(&path.0).await, Client::join(&path.0).await);

    let (one, other) =
        tokio::join!(start_in_worktree(&mut one, &project, None), start_in_worktree(&mut other, &project, None));

    let mut folders = [one.folder, other.folder];
    folders.sort();
    let made = worktrees(&path, "project");
    assert_eq!(folders, [made.join("lithium-1"), made.join("lithium-2")].map(|folder| text(&folder).to_owned()));
}

/// The branch a thread shows is what Git says now, not what it said when the thread started: the agent, or the user,
/// may switch it. It is read again when a turn ends, and shows in the thread and in the list; a folder on no branch
/// shows the commit it is at, and a folder in no repository shows nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_thread_shows_the_branch_git_says_its_folder_is_on_as_each_turn_ends() {
    let path = SocketPath::new();
    start_daemon(&path, agents());
    let project = repository(&path, "project");
    let mut client = Client::join(&path.0).await;
    let mut thread = match start(&mut client, &project, None).await {
        DaemonMessage::Opened { thread } => thread,
        other => panic!("the daemon did not start the thread: {other:?}"),
    };
    until_on(&mut client, &mut thread, branch("main")).await;
    let mut lister = Client::join(&path.0).await;
    let listed = lister.list().await;
    let expected = ThreadSummary { head: branch("main"), ..thread.summary() };

    git(&project, &["switch", "--quiet", "--create", "by-hand"]);
    client.exchange(&mut thread, "Hi").await;
    until_on(&mut client, &mut thread, branch("by-hand")).await;
    while lister.listed().await.head != branch("by-hand") {}
    git(&project, &["switch", "--quiet", "--detach"]);
    client.exchange(&mut thread, "Again").await;
    let commit = git(&project, &["rev-parse", "--short", "HEAD"]);
    until_on(&mut client, &mut thread, Some(Head::Detached(commit))).await;

    assert_eq!(listed, [expected]);
    assert!(!thread.worktree, "a thread in the repository's own folder is in no worktree the daemon made");
}

/// A thread started in a worktree reopens there after the daemon restarts, still marked as in a worktree the daemon
/// made, from the record its file keeps of what was made: the worktree, its branch, and its repository, which
/// reopening leaves as it was.
#[test]
fn a_thread_in_a_worktree_reopens_there_after_a_restart_marked_by_the_record_its_file_keeps() {
    let path = SocketPath::new();
    let project = repository(&path, "project");
    let run = Run::start(&path, agents());
    let started = run.block_on(async {
        let mut client = Client::join(&path.0).await;
        let mut thread = start_in_worktree(&mut client, &project, Some("feat/login")).await;
        client.exchange(&mut thread, "Hi").await;
        thread
    });
    run.stop();
    let file = path.state().join(format!("threads/{}.jsonl", started.id.0));
    let header = |file: &str| file.lines().next().unwrap().to_owned();
    let recorded = header(&std::fs::read_to_string(&file).unwrap());

    let run = Run::start(&path, agents());
    let reopened = run.block_on(async {
        let mut client = Client::join(&path.0).await;
        let mut thread = client.open(started.id).await;
        until_on(&mut client, &mut thread, branch("feat/login")).await;
        client.exchange(&mut thread, "Again").await;
        thread
    });
    run.stop();

    assert_eq!((reopened.folder.as_str(), reopened.worktree), (started.folder.as_str(), true));
    assert_eq!(reopened.items.last().unwrap().text, format!("Working in {}", started.folder));
    let contents = std::fs::read_to_string(&file).unwrap();
    assert_eq!(header(&contents), recorded, "reopening changed the record");
    let recorded: serde_json::Value = serde_json::from_str(&recorded).unwrap();
    let repository = std::fs::canonicalize(project.join(".git")).unwrap();
    let expected = serde_json::json!({"path": started.folder, "branch": "feat/login", "repository": repository});
    assert_eq!(recorded["worktree"], expected);
    assert!(!contents.contains("head_changed"), "where the folder stood in Git was kept in the thread's file");
}

/// A worktree deleted by hand leaves its thread, which shows no branch once Git can say none, and answers a message by
/// saying its folder is not there, without sending it to the agent.
#[tokio::test(flavor = "multi_thread")]
async fn a_thread_whose_worktree_was_deleted_by_hand_says_so_and_sends_the_agent_nothing() {
    let path = SocketPath::new();
    start_daemon(&path, agents());
    let project = repository(&path, "project");
    let mut client = Client::join(&path.0).await;
    let mut thread = start_in_worktree(&mut client, &project, None).await;
    until_on(&mut client, &mut thread, branch("lithium-1")).await;

    std::fs::remove_dir_all(&thread.folder).unwrap();
    client.exchange(&mut thread, "Hi").await;
    until_on(&mut client, &mut thread, None).await;

    let said: Vec<_> = thread.items.iter().map(|item| (item.kind, item.text.as_str())).collect();
    let why = format!(
        "The folder this thread works in, {}, is not there, so the message was not sent to the agent. Messages are \
         answered again once it is back.",
        thread.folder
    );
    assert_eq!(said, [(ItemKind::UserMessage, "Hi"), (ItemKind::Failure, why.as_str())]);
    assert!(thread.worktree, "the thread forgot the daemon made its worktree");
}

/// The daemon itself, `lithiumd`, to serve at `path` with its home beside the socket, as [`known`] runs it, but with
/// no provider's program on its `PATH`.
fn lithiumd(path: &SocketPath) -> Command {
    let mut command = known(env!("CARGO_BIN_EXE_lithiumd"));
    command.env("LITHIUM_HOME", path.home()).env("LITHIUM_SOCKET", &path.0).env("PATH", path.without_providers());
    command
}

/// The daemon itself, serving at `path`, as [`lithiumd`] runs it with `environment` besides; ended when dropped.
struct Daemon(std::process::Child);

impl Daemon {
    fn start(path: &SocketPath, environment: &[(&str, &Path)]) -> Self {
        let mut command = lithiumd(path);
        command.envs(environment.iter().copied());
        let daemon = command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        let listening = std::time::Instant::now();
        while std::os::unix::net::UnixStream::connect(&path.0).is_err() {
            assert!(listening.elapsed() < HUNG, "the daemon did not listen");
            std::thread::sleep(Duration::from_millis(5));
        }
        Self(daemon)
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The repository `git` acts on is the one the thread's folder is in, whatever the daemon's environment says: a
/// daemon started where `GIT_DIR` names another, as from inside a Git hook, still makes the worktree, and reads the
/// branch, of the folder's own.
#[tokio::test(flavor = "multi_thread")]
async fn a_daemon_whose_environment_names_another_repository_still_makes_the_worktree_in_the_folders_own() {
    let path = SocketPath::new();
    let (project, other) = (repository(&path, "project"), repository(&path, "other"));
    let _daemon = Daemon::start(&path, &[("GIT_DIR", &other.join(".git"))]);
    let mut client = Client::join(&path.0).await;

    let worktree = Some(NewWorktree { branch: Some("feat/here".to_owned()), base: None });
    let folder = text(&project).to_owned();
    client
        .send(ClientMessage::Start {
            agent: Some("test".to_owned()),
            folder,
            worktree,
            first: None,
            send_id: SendId::new().unwrap(),
        })
        .await;
    let mut thread = match client.message().await {
        Some(DaemonMessage::Opened { thread }) => thread,
        other => panic!("the daemon did not start the thread: {other:?}"),
    };

    assert_eq!(thread.folder, text(&worktrees(&path, "project").join("feat-here")));
    let repository = git(Path::new(&thread.folder), &["rev-parse", "--path-format=absolute", "--git-common-dir"]);
    assert_eq!(repository, text(&project.join(".git")));
    let branches = |repository: &Path| git(repository, &["branch", "--format=%(refname:short)"]);
    assert_eq!(branches(&project), "feat/here\nmain");
    assert_eq!(branches(&other), "main", "the other repository was given the branch");
    until_on_asking(&mut client, &mut thread, branch("feat/here")).await;
}

/// The file the scripts of a test write a line to each time one runs, beside the daemon's socket.
fn marks(path: &SocketPath) -> PathBuf {
    path.0.parent().unwrap().join("ran")
}

/// What ran of the scripts [`script`] wrote for the daemon at `path`, a line each time one ran, in order.
fn ran(path: &SocketPath) -> Vec<String> {
    std::fs::read_to_string(marks(path)).unwrap_or_default().lines().map(str::to_owned).collect()
}

/// An executable script beside the daemon's socket named `name`, which writes `name` to [`marks`] when it runs, and
/// then runs `then`.
fn script(path: &SocketPath, name: &str, then: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let file = path.0.parent().unwrap().join(format!("{name}.sh"));
    let marks = marks(path);
    std::fs::write(&file, format!("#!/bin/sh\necho {name} >> '{}'\n{then}\n", marks.display())).unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
    file
}

/// Gives `repository` the hook `name`, which marks that it ran, and then runs `then`.
fn hook(path: &SocketPath, repository: &Path, name: &str, then: &str) {
    let script = script(path, name, then);
    let hooks = PathBuf::from(git(repository, &["rev-parse", "--path-format=absolute", "--git-common-dir"]));
    std::fs::create_dir_all(hooks.join("hooks")).unwrap();
    std::fs::copy(script, hooks.join("hooks").join(name)).unwrap();
}

/// A repository beside the daemon's socket named `name`, as [`repository`] makes one, that serves partial clones.
fn origin(path: &SocketPath, name: &str) -> PathBuf {
    let origin = repository(path, name);
    git(&origin, &["config", "uploadpack.allowFilter", "true"]);
    origin
}

/// A clone named `name`, beside the daemon's socket, of `origin`, made with `filter`, as a partial clone is, and with
/// no files checked out, so that a checkout has Git fetch what the filter left out from the clone's remote. The remote
/// answers by running `answers`, which marks first that it was asked, as `asked`.
fn partial_clone_of(path: &SocketPath, origin: &Path, name: &str, filter: &str, asked: &str, answers: &str) -> PathBuf {
    let beside = path.0.parent().unwrap();
    let url = format!("file://{}", origin.display());
    git(beside, &["clone", "--quiet", &format!("--filter={filter}"), "--no-checkout", &url, name]);
    let clone = std::fs::canonicalize(beside.join(name)).unwrap();
    let remote = script(path, asked, answers);
    git(&clone, &["config", "remote.origin.uploadpack", text(&remote)]);
    clone
}

/// A clone, beside the daemon's socket, of a repository with one commit, made without the contents of any file, as
/// a partial clone is, and with no files checked out, so that a checkout has Git fetch them from the clone's remote.
/// Asking the remote for anything marks that it was asked, as `remote`.
fn partial_clone(path: &SocketPath) -> PathBuf {
    let origin = origin(path, "origin");
    partial_clone_of(path, &origin, "partial", "blob:none", "remote", r#"exec git-upload-pack "$@""#)
}

/// A worktree the user asks for is made as the user's own `git worktree add` would make it, remote and all: of a
/// partial clone, with the contents it lacks fetched from the clone's remote, from the repository's top, or from a
/// folder below it in a clone that lacks even the folder. Reading where the worktree stands afterwards asks the
/// remote for nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_worktree_of_a_partial_clone_is_made_with_what_it_lacks_fetched_from_its_remote() {
    let path = SocketPath::new();
    start_daemon(&path, agents());
    let partial = partial_clone(&path);
    let origin = origin(&path, "treeless-origin");
    let treeless = partial_clone_of(&path, &origin, "treeless", "tree:0", "remote", r#"exec git-upload-pack "$@""#);
    std::fs::create_dir_all(treeless.join("crates/daemon")).unwrap();
    let (mut client, mut other) = (Client::join(&path.0).await, Client::join(&path.0).await);

    let mut top = start_in_worktree(&mut client, &partial, Some("feat/login")).await;
    let mut below = start_in_worktree(&mut other, &treeless.join("crates/daemon"), None).await;
    let asked = ran(&path).len();
    client.exchange(&mut top, "Hi").await;
    until_on(&mut client, &mut top, branch("feat/login")).await;
    other.send(ClientMessage::Look { thread: below.id }).await;
    until_on(&mut other, &mut below, branch("lithium-1")).await;

    let worktree = worktrees(&path, "partial").join("feat-login");
    assert_eq!(top.folder, text(&worktree));
    assert_eq!(std::fs::read_to_string(worktree.join("README.md")).unwrap(), "A project\n");
    assert_eq!(below.folder, text(&worktrees(&path, "treeless").join("lithium-1/crates/daemon")));
    assert_eq!(std::fs::read_to_string(Path::new(&below.folder).join("lib.rs")).unwrap(), "fn main() {}\n");
    assert!(asked >= 2 && ran(&path).iter().all(|asked| asked == "remote"), "{:?}", ran(&path));
    assert_eq!(ran(&path).len(), asked, "reading where a worktree stands asked its remote");
}

/// Making a worktree is a checkout, which runs what the repository sets up for one, as the user's own `git worktree
/// add` does: its checkout hook and its filters, programs Git starts. Git's fsmonitor, which only speeds up later
/// commands, is neither asked nor started.
#[tokio::test(flavor = "multi_thread")]
async fn making_a_worktree_runs_the_repositorys_checkout_hook_and_filters_but_no_fsmonitor() {
    let path = SocketPath::new();
    start_daemon(&path, agents());
    let project = repository(&path, "project");
    std::fs::write(project.join(".gitattributes"), "README.md filter=mark\n").unwrap();
    git(&project, &["add", ".gitattributes"]);
    git(&project, &["commit", "--quiet", "--message", "Filtered"]);
    let filter = script(&path, "filter", "cat");
    git(&project, &["config", "filter.mark.smudge", text(&filter)]);
    git(&project, &["config", "filter.mark.clean", "cat"]);
    let fsmonitor = script(&path, "fsmonitor", "exit 1");
    git(&project, &["config", "core.fsmonitor", text(&fsmonitor)]);
    hook(&path, &project, "post-checkout", "");
    let monitored = repository(&path, "monitored");
    git(&monitored, &["config", "core.fsmonitor", "true"]);
    let mut client = Client::join(&path.0).await;

    let thread = start_in_worktree(&mut client, &project, None).await;
    let other = start_in_worktree(&mut client, &monitored, None).await;

    // Git says it is watching only by its status, as its words for it may change.
    let watching = git_in(Path::new(&other.folder)).args(["fsmonitor--daemon", "status"]).output().unwrap();
    // Stopped before anything is asserted, so that a failure leaves nothing watching.
    let _ = git_in(Path::new(&other.folder)).args(["fsmonitor--daemon", "stop"]).output();
    assert_eq!(ran(&path), ["filter", "post-checkout"], "what ran for {}", thread.folder);
    let said = String::from_utf8_lossy(&watching.stdout);
    assert!(!watching.status.success(), "Git's fsmonitor was left watching the worktree: {said}");
}

/// Reading where a folder stands, which the daemon does by itself as a thread opens, as the threads are listed, and
/// as a turn ends, runs nothing the user or the repository set up, and fetches nothing: no hook, no filter, no
/// fsmonitor, no pager, and no remote, whatever the repository asks for. The checkpoint each turn makes is no read: it
/// stages the folder, in an index of its own, which runs the clean filter as the user's own `git add` does, as in T3
/// Code, so the filter marks only where it runs outside one.
#[tokio::test(flavor = "multi_thread")]
async fn reading_where_a_folder_stands_runs_nothing_and_fetches_nothing() {
    let path = SocketPath::new();
    start_daemon(&path, agents());
    let partial = partial_clone(&path);
    std::fs::write(partial.join(".gitattributes"), "* filter=mark\n").unwrap();
    // A checkpoint names its own index to Git, and so to the filters it runs.
    let filter = script(&path, "filter", "cat");
    let marks =
        std::fs::read_to_string(&filter).unwrap().replace("echo filter", "[ -n \"$GIT_INDEX_FILE\" ] || echo filter");
    std::fs::write(&filter, marks).unwrap();
    for (key, value) in [
        ("filter.mark.smudge", text(&filter)),
        ("filter.mark.clean", text(&filter)),
        ("filter.mark.process", text(&filter)),
        ("core.fsmonitor", text(&script(&path, "fsmonitor", "exit 1"))),
        ("core.pager", text(&script(&path, "pager", "cat"))),
    ] {
        git(&partial, &["config", key, value]);
    }
    let commit = git(&partial, &["rev-parse", "HEAD"]);
    for name in ["post-checkout", "reference-transaction", "post-index-change", "pre-auto-gc", "post-rewrite"] {
        hook(&path, &partial, name, "");
    }
    let mut client = Client::join(&path.0).await;
    let mut thread = match start(&mut client, &partial, None).await {
        DaemonMessage::Opened { thread } => thread,
        other => panic!("the daemon did not start the thread: {other:?}"),
    };
    until_on(&mut client, &mut thread, branch("main")).await;
    std::fs::write(partial.join(".git/HEAD"), format!("{commit}\n")).unwrap();

    client.exchange(&mut thread, "Hi").await;
    until_on(&mut client, &mut thread, Some(Head::Detached(commit[..7].to_owned()))).await;
    let mut other = Client::join(&path.0).await;
    other.list().await;
    other.open(thread.id).await;
    // Read one at a time, so once this is read, so is all asked before.
    std::fs::write(partial.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    client.exchange(&mut thread, "Again").await;
    until_on(&mut client, &mut thread, branch("main")).await;

    assert_eq!(ran(&path), Vec::<String>::new(), "a read of where the folder stands ran something, or fetched");
}

/// Git's settings that cannot be read, as when a file they include is malformed, leave Git unable to say where the
/// folder stands, so the thread shows nothing there, which is no failure: the thread is served as before.
#[tokio::test(flavor = "multi_thread")]
async fn a_folder_whose_settings_cannot_be_read_stands_nowhere_and_its_thread_is_no_less_served() {
    let path = SocketPath::new();
    start_daemon(&path, agents());
    let project = repository(&path, "project");
    let mut client = Client::join(&path.0).await;
    let mut thread = match start(&mut client, &project, None).await {
        DaemonMessage::Opened { thread } => thread,
        other => panic!("the daemon did not start the thread: {other:?}"),
    };
    until_on(&mut client, &mut thread, branch("main")).await;
    let broken = path.0.parent().unwrap().join("broken.config");
    std::fs::write(&broken, "[this is not\n").unwrap();
    git(&project, &["config", "include.path", text(&broken)]);

    client.exchange(&mut thread, "Hi").await;
    until_on(&mut client, &mut thread, None).await;

    assert_eq!(thread.items.last().unwrap().text, format!("Working in {}", text(&project)));
}

/// A checkout hook that fails leaves Git's worktree made, its files checked out and its branch checked out in it.
/// The start is refused with what the hook said, and takes all of it away, even when the hook left in the worktree
/// a repository of its own, which Git itself will not remove a worktree holding.
#[tokio::test(flavor = "multi_thread")]
async fn a_start_whose_checkout_hook_fails_is_refused_and_takes_away_all_it_made() {
    let path = SocketPath::new();
    start_daemon(&path, agents());
    let project = repository(&path, "project");
    let nested = "unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE; git init -q inner; \
                  git -C inner -c user.name=Test -c user.email=test@example.com commit -q --allow-empty -m Inner; \
                  git add inner 2>/dev/null; echo 'the hook says no' >&2; exit 1";
    hook(&path, &project, "post-checkout", nested);
    let mut client = Client::join(&path.0).await;

    let reason = refused(&mut client, &project, Some("feat/login")).await;

    assert!(reason.starts_with("Git would not make the worktree: "), "{reason}");
    assert!(reason.contains("the hook says no") && !reason.contains(", and "), "{reason}");
    assert_eq!(ran(&path), ["post-checkout"]);
    assert_eq!(kept(&path), (Vec::new(), Vec::new()), "the worktree's folder is left");
    assert_eq!(git(&project, &["for-each-ref", "--format=%(refname)"]), "refs/heads/main", "its branch is left");
    assert_eq!(git(&project, &["worktree", "list", "--porcelain"]).matches("worktree ").count(), 1);
    let records = std::fs::read_dir(project.join(".git/worktrees")).map_or(0, Iterator::count);
    assert_eq!(records, 0, "Git's record of the worktree is left");
}

/// A slow start holds up nothing else its client follows: the events of a thread it follows go on arriving while the
/// start waits, and the start's answer comes once it is done.
#[tokio::test(flavor = "multi_thread")]
async fn a_slow_start_holds_up_nothing_else_its_client_follows() {
    let path = SocketPath::new();
    start_daemon(&path, agents());
    let slow = repository(&path, "slow");
    let release = path.0.parent().unwrap().join("release");
    // Ends too once the test's folder is gone, as when the test fails before it releases the hook.
    let beside = path.0.parent().unwrap().display();
    let waits = format!("while [ ! -e '{}' ] && [ -d '{beside}' ]; do sleep 0.05; done", release.display());
    hook(&path, &slow, "post-checkout", &waits);
    let plain = folder_beside(&path, "plain");
    let mut client = Client::join(&path.0).await;
    let followed = match start(&mut client, &plain, None).await {
        DaemonMessage::Opened { thread } => thread,
        other => panic!("the daemon did not start the thread: {other:?}"),
    };
    let worktree = Some(NewWorktree::default());
    client
        .send(ClientMessage::Start {
            agent: Some("where".to_owned()),
            folder: text(&slow).to_owned(),
            worktree,
            first: None,
            send_id: SendId::new().unwrap(),
        })
        .await;
    while ran(&path).is_empty() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    let mut other = Client::join(&path.0).await;
    other
        .send(ClientMessage::Send {
            steer: None,
            thread: followed.id,
            text: "Hi".to_owned(),
            send_id: SendId::new().unwrap(),
            selection: None,
            attachments: Vec::new(),
        })
        .await;
    // Were they to wait for the start, they would wait for ever, as the start is released only after them.
    client.events_until_turn_completes(followed.id).await;

    std::fs::write(&release, "").unwrap();
    loop {
        match client.message().await {
            Some(DaemonMessage::Opened { thread }) => break assert!(thread.worktree),
            Some(DaemonMessage::Event { thread, .. }) if thread == followed.id => {}
            other => panic!("the start was not answered: {other:?}"),
        }
    }
}

/// The folder a worktree gets is named for its repository and its branch, readable and short, but always a folder of
/// its own in `worktrees/<repository>/`, whatever the names hold; and a start works however its folder is spelled.
#[tokio::test(flavor = "multi_thread")]
async fn a_worktree_gets_a_folder_of_its_own_under_its_repository_whatever_the_names_hold() {
    let path = SocketPath::new();
    start_daemon(&path, agents());
    let dotted = repository(&path, "...git");
    let project = repository(&path, "project");
    let broken = empty_repository(&path, "line\nbreak");
    std::fs::create_dir_all(broken.join("sub\nfolder")).unwrap();
    std::fs::write(broken.join("sub\nfolder/notes.md"), "Notes\n").unwrap();
    git(&broken, &["add", "."]);
    git(&broken, &["commit", "--quiet", "--message", "First"]);
    let long = format!("{}/{}", "a".repeat(130), "b".repeat(130));
    let mut client = Client::join(&path.0).await;

    let in_dotted = start_in_worktree(&mut client, &dotted, None).await;
    let first_long = start_in_worktree(&mut client, &project, Some(&long)).await;
    let second_long = start_in_worktree(&mut client, &project, Some(&format!("{long}c"))).await;
    let in_broken = start_in_worktree(&mut client, &broken.join("sub\nfolder"), None).await;

    let all = std::fs::canonicalize(path.home()).unwrap().join("worktrees");
    let short = "a".repeat(64);
    assert_eq!(in_dotted.folder, text(&all.join("repository/lithium-1")));
    assert_eq!(first_long.folder, text(&all.join("project").join(&short)));
    assert_eq!(second_long.folder, text(&all.join("project").join(format!("{short}-2"))));
    assert_eq!(in_broken.folder, text(&all.join("line-break/lithium-1/sub\nfolder")));
    assert!(Path::new(&in_broken.folder).join("notes.md").is_file());
    let branch = git(Path::new(&second_long.folder), &["symbolic-ref", "--short", "HEAD"]);
    assert_eq!(branch, format!("{long}c"));
}

/// A client that shows a thread it follows again asks where its folder stands now, as opening it does, and is told.
#[tokio::test(flavor = "multi_thread")]
async fn a_client_that_looks_at_a_thread_again_is_told_where_its_folder_stands_now() {
    let path = SocketPath::new();
    start_daemon(&path, agents());
    let project = repository(&path, "project");
    let mut client = Client::join(&path.0).await;
    let mut thread = match start(&mut client, &project, None).await {
        DaemonMessage::Opened { thread } => thread,
        other => panic!("the daemon did not start the thread: {other:?}"),
    };
    until_on(&mut client, &mut thread, branch("main")).await;
    git(&project, &["branch", "--move", "main", "renamed"]);

    client.send(ClientMessage::Look { thread: thread.id }).await;

    until_on(&mut client, &mut thread, branch("renamed")).await;
}

/// Whether the process `pid` is still there, waiting for it to go as long as a hung test is given, as a process killed
/// a moment ago may not yet have.
fn still_there(pid: libc::pid_t) -> bool {
    let deadline = std::time::Instant::now() + HUNG;
    // SAFETY: a signal of 0 is never sent; kill only checks that the process is there to take one.
    while unsafe { libc::kill(pid, 0) } == 0 {
        if std::time::Instant::now() > deadline {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    false
}

/// A start the daemon's stopping cuts off takes away all it made, and nothing Git started outlives the daemon: the
/// checkout hook still running, and what the hook left running beside it, are ended.
#[test]
fn a_start_cut_off_by_the_daemon_stopping_takes_away_all_it_made_and_leaves_nothing_of_git_running() {
    let path = SocketPath::new();
    let project = repository(&path, "project");
    let beside = path.0.parent().unwrap().to_owned();
    let pids = beside.join("pids");
    // Both end too once the test's folder is gone, as when the test fails.
    let waits = format!("while [ -d '{}' ]; do sleep 0.05; done", beside.display());
    hook(
        &path,
        &project,
        "post-checkout",
        &format!("({waits}) & echo $! $$ > '{0}.part' && mv '{0}.part' '{0}'; {waits}", pids.display()),
    );
    let run = Run::start(&path, agents());
    let (_client, pids) = run.block_on(async {
        let mut client = Client::join(&path.0).await;
        let worktree = Some(NewWorktree::default());
        let folder = text(&project).to_owned();
        client
            .send(ClientMessage::Start {
                agent: Some("where".to_owned()),
                folder,
                worktree,
                first: None,
                send_id: SendId::new().unwrap(),
            })
            .await;
        loop {
            let pids = std::fs::read_to_string(&pids).unwrap_or_default();
            if let [left, hook] = pids.split_whitespace().collect::<Vec<_>>()[..] {
                break (client, [left.parse::<libc::pid_t>().unwrap(), hook.parse().unwrap()]);
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    });

    run.stop();

    assert_eq!(kept(&path), (Vec::new(), Vec::new()), "the worktree's folder is left");
    assert_eq!(git(&project, &["for-each-ref", "--format=%(refname)"]), "refs/heads/main", "its branch is left");
    let records = std::fs::read_dir(project.join(".git/worktrees")).map_or(0, Iterator::count);
    assert_eq!(records, 0, "Git's record of the worktree is left");
    assert!(!still_there(pids[1]), "the hook outlived the daemon");
    assert!(!still_there(pids[0]), "what the hook left running outlived the daemon");
}

/// Git never has a terminal to ask on: even a daemon started in one, as by hand, runs each `git` with no controlling
/// terminal, so neither Git nor a hook it runs can open `/dev/tty`. This runs the daemon itself, in a terminal of its
/// own, since a test's process has none to give it.
#[test]
fn git_has_no_terminal_to_ask_on_even_when_the_daemon_runs_in_one() {
    use std::os::fd::{FromRawFd, OwnedFd};
    use std::os::unix::process::CommandExt;
    let path = SocketPath::new();
    let project = repository(&path, "project");
    let asked = path.0.parent().unwrap().join("asked");
    let opens = format!("if (: < /dev/tty) 2>/dev/null; then echo opened; else echo none; fi > '{}'", asked.display());
    hook(&path, &project, "post-checkout", &opens);
    let (mut ours, mut theirs) = (0, 0);
    use std::ptr::null_mut;
    // SAFETY: both descriptors are written by the call, and no name, settings, or size is given. The settings and the
    // size are read only, though Apple's declaration does not say so, so a pointer that may write fits either.
    let opened = unsafe { libc::openpty(&mut ours, &mut theirs, null_mut(), null_mut(), null_mut()) };
    assert_eq!(opened, 0, "{}", std::io::Error::last_os_error());
    // SAFETY: openpty made both, and nothing else owns them.
    let (ours, theirs) = unsafe { (OwnedFd::from_raw_fd(ours), OwnedFd::from_raw_fd(theirs)) };
    let mut daemon = lithiumd(&path);
    daemon
        .stdin(Stdio::from(theirs.try_clone().unwrap()))
        .stdout(Stdio::from(theirs.try_clone().unwrap()))
        .stderr(Stdio::from(theirs));
    // SAFETY: the closure runs in the forked child, and login_tty only makes system calls: it leads a new session,
    // makes the terminal on the descriptor its controlling terminal, and duplicates it onto the standard three.
    unsafe {
        daemon.pre_exec(|| {
            if libc::login_tty(0) == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut daemon = daemon.spawn().unwrap();
    // The daemon's log is read as it is written, so that a full terminal never holds the daemon up.
    std::thread::spawn(move || std::io::copy(&mut std::fs::File::from(ours), &mut std::io::sink()));

    let answer = tokio::runtime::Runtime::new().unwrap().block_on(async {
        while tokio::net::UnixStream::connect(&path.0).await.is_err() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let mut client = Client::join(&path.0).await;
        let (folder, worktree) = (text(&project).to_owned(), Some(NewWorktree::default()));
        client
            .send(ClientMessage::Start {
                agent: Some("test".to_owned()),
                folder,
                worktree,
                first: None,
                send_id: SendId::new().unwrap(),
            })
            .await;
        loop {
            match client.message().await.expect("the daemon answers") {
                DaemonMessage::Event { .. } => {}
                answer => break answer,
            }
        }
    });

    // SAFETY: kill takes integers, and the daemon is this test's child, unreaped.
    unsafe { libc::kill(daemon.id() as libc::pid_t, libc::SIGTERM) };
    daemon.wait().unwrap();
    assert!(matches!(answer, DaemonMessage::Opened { .. }), "the daemon did not start the thread: {answer:?}");
    assert_eq!(std::fs::read_to_string(&asked).unwrap(), "none\n", "the hook could open the daemon's terminal");
}

/// The first `git` on the test's `PATH`, which [`known`] gives every program it starts.
fn installed_git() -> PathBuf {
    let path = std::env::var_os("PATH").expect("the tests are given a PATH");
    let found = std::env::split_paths(&path).map(|folder| folder.join("git")).find(|git| git.is_file());
    found.expect("git is on the PATH")
}

/// What Git may reach is the user's to say for the making of a worktree the user asked for, and the daemon's for every
/// other `git`. A daemon started where the user allows Git only `ssh` has a making honour that, so a partial clone
/// whose remote is reached by `file` gets no worktree, in Git's words, and its remote is never asked; while taking away
/// what that start made, and reading where a folder stands, are still told to reach no remote at all, as a stand-in
/// for `git`, first on the daemon's `PATH`, sees of each `git` the daemon ran.
#[tokio::test(flavor = "multi_thread")]
async fn the_transports_the_user_allows_git_are_honoured_for_a_making_and_overridden_for_every_other_git() {
    use std::os::unix::fs::PermissionsExt;
    let path = SocketPath::new();
    let partial = partial_clone(&path);
    let (stand_in, seen) = (path.0.parent().unwrap().join("stand-in"), path.0.parent().unwrap().join("seen"));
    std::fs::create_dir(&stand_in).unwrap();
    // Each line is what the `git` was told of what it may reach, `-` for nothing, then all it was given to run.
    let script = format!(
        "#!/bin/sh\nprintf '%s\\t%s\\t%s\\n' \"${{GIT_ALLOW_PROTOCOL--}}\" \"${{GIT_NO_LAZY_FETCH--}}\" \"$*\" >> '{}'\n\
         exec '{}' \"$@\"\n",
        seen.display(),
        installed_git().display()
    );
    std::fs::write(stand_in.join("git"), script).unwrap();
    std::fs::set_permissions(stand_in.join("git"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let path_given =
        std::env::join_paths(std::iter::once(stand_in.clone()).chain(std::env::split_paths(&path.without_providers())))
            .unwrap();
    let environment = [("GIT_ALLOW_PROTOCOL", Path::new("ssh")), ("PATH", Path::new(&path_given))];
    let _daemon = Daemon::start(&path, &environment);
    // Listing has the daemon ask Git, as a read, whether its home is inside a repository, once, before any making.
    Client::join(&path.0).await.list().await;
    let of_the_home = std::fs::read_to_string(&seen).unwrap().lines().count();
    let mut client = Client::join(&path.0).await;
    let answer = |message: Option<DaemonMessage>| match message.expect("the daemon answers") {
        DaemonMessage::Event { .. } => None,
        answer => Some(answer),
    };

    let worktree = Some(NewWorktree::default());
    let folder = text(&partial).to_owned();
    client
        .send(ClientMessage::Start {
            agent: Some("test".to_owned()),
            folder: folder.clone(),
            worktree,
            first: None,
            send_id: SendId::new().unwrap(),
        })
        .await;
    let reason = loop {
        match answer(client.message().await) {
            Some(DaemonMessage::Refused { reason }) => break reason,
            Some(other) => panic!("the daemon started the thread: {other:?}"),
            None => {}
        }
    };
    // Every `git` of the refused start, which took away what it made before it was refused, ran by now.
    let of_the_making = std::fs::read_to_string(&seen).unwrap().lines().count();
    client
        .send(ClientMessage::Start {
            agent: Some("test".to_owned()),
            folder,
            worktree: None,
            first: None,
            send_id: SendId::new().unwrap(),
        })
        .await;
    let mut thread = loop {
        match answer(client.message().await) {
            Some(DaemonMessage::Opened { thread }) => break thread,
            Some(other) => panic!("the daemon did not start the thread: {other:?}"),
            None => {}
        }
    };
    until_on_asking(&mut client, &mut thread, branch("main")).await;

    assert!(reason.starts_with("Git would not make the worktree: "), "{reason}");
    assert!(reason.contains("transport 'file' not allowed"), "{reason}");
    assert_eq!(ran(&path), Vec::<String>::new(), "the remote was asked");
    assert_eq!(kept(&path).1, Vec::<String>::new());
    let mut each = std::collections::BTreeSet::new();
    for (number, line) in std::fs::read_to_string(&seen).unwrap().lines().enumerate() {
        let [allowed, lazy, given] = line.splitn(3, '\t').collect::<Vec<_>>()[..] else { panic!("{line}") };
        // The command is the first word given that is neither an option nor a setting's.
        let mut words = given.split(' ');
        let mut name = None;
        while let Some(word) = words.next() {
            match word {
                "-c" => drop(words.next()),
                option if option.starts_with('-') => {}
                command => {
                    name = Some(command);
                    break;
                }
            }
        }
        let name = name.unwrap_or_else(|| panic!("the daemon ran git with no command: {given}"));
        let told = match ((of_the_home..of_the_making).contains(&number), name, words.next()) {
            (true, "worktree", Some("remove")) | (true, "branch", Some("-D")) => ("", "1"),
            (true, "rev-parse" | "for-each-ref" | "branch" | "worktree", _) => ("ssh", "-"),
            (false, "rev-parse" | "symbolic-ref", _) => ("", "1"),
            (_, other, _) => panic!("the daemon ran git {other}"),
        };
        assert_eq!((allowed, lazy), told, "git {name}");
        each.insert(name.to_owned());
    }
    let all = ["branch", "for-each-ref", "rev-parse", "symbolic-ref", "worktree"];
    assert_eq!(each.into_iter().collect::<Vec<_>>(), all);
}

/// The branch a start made is taken away with the rest when the start does not finish, whatever a hook says of taking
/// it away, as no hook runs for that.
#[tokio::test(flavor = "multi_thread")]
async fn a_start_takes_away_the_branch_it_made_whatever_a_hook_says() {
    let path = SocketPath::new();
    start_daemon(&path, agents());
    let guarded = repository(&path, "guarded");
    let deleting = r#"if [ "$1" = prepared ] && grep -q ' 0\{40\} refs/heads/'; then exit 1; fi"#;
    hook(&path, &guarded, "reference-transaction", deleting);
    hook(&path, &guarded, "post-checkout", "exit 1");
    let mut client = Client::join(&path.0).await;

    let reason = refused(&mut client, &guarded, None).await;

    assert_eq!(reason, "Git would not make the worktree");
    assert_eq!(kept(&path), (Vec::new(), Vec::new()), "a start left its worktree's folder");
    assert_eq!(git(&guarded, &["for-each-ref", "--format=%(refname)"]), "refs/heads/main", "a branch is left");
    assert_eq!(git(&guarded, &["worktree", "list", "--porcelain"]).matches("worktree ").count(), 1);
}

/// A read of where a folder stands that never ends, as of a repository whose `HEAD` is a pipe no one writes, is given
/// up after a while, its Git ended, and its thread shows no branch; so however many there are, every other thread's
/// read is done all the same.
#[tokio::test(flavor = "multi_thread")]
async fn reads_that_never_end_hold_up_no_other_threads_branch_and_their_git_is_ended() {
    let path = SocketPath::new();
    start_daemon_with(&path, agents(), limited_git());
    let stuck = repository(&path, "stuck");
    let head = std::ffi::CString::new(text(&stuck.join(".git/HEAD"))).unwrap();
    std::fs::remove_file(stuck.join(".git/HEAD")).unwrap();
    // SAFETY: the name is a string ending in a nul, which mkfifo only reads.
    assert_eq!(unsafe { libc::mkfifo(head.as_ptr(), 0o600) }, 0, "{}", std::io::Error::last_os_error());
    let project = repository(&path, "project");
    let mut client = Client::join(&path.0).await;
    for _ in 0..6 {
        client.start("where", text(&stuck)).await;
    }
    let mut thread = client.start("where", text(&project)).await;

    // Were the reads that never end to hold this one up, it would wait for ever.
    until_on_asking(&mut client, &mut thread, branch("main")).await;

    #[cfg(target_os = "linux")]
    {
        let in_stuck = || {
            std::fs::read_dir("/proc")
                .unwrap()
                .filter_map(|entry| std::fs::read_link(entry.ok()?.path().join("cwd")).ok())
                .filter(|cwd| cwd == &stuck)
                .count()
        };
        let deadline = std::time::Instant::now() + HUNG;
        while in_stuck() > 0 && std::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(in_stuck(), 0, "a git given up on is still running");
    }
}
