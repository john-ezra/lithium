//! Threads in Git repositories, served over a real Unix socket: started in a new worktree the daemon makes with the
//! user's own `git`, and showing the branch their folder is on. Each repository is made for its test, with settings of
//! its own, and the daemon's `git` reads no one's, so no test reads or depends on the user's Git settings.

mod client;

use client::{Client, Run, SocketPath, start_daemon};
use nullcode_protocol::{ClientMessage, DaemonMessage, Head, ItemKind, NewWorktree, Thread, ThreadSummary};
use nullcoded::{Agent, Agents, Start, Turn, TurnFuture};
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

/// Runs `git` in `folder` with `args`, reading no one's settings, and returns what it printed, without the line break
/// at its end. It must succeed.
fn git(folder: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(folder)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .output()
        .expect("git runs");
    assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap().trim_end().to_owned()
}

/// A folder of its own beside the daemon's socket, removed with it, as the daemon names it.
fn folder_beside(path: &SocketPath, name: &str) -> PathBuf {
    let folder = path.0.parent().unwrap().join(name);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::canonicalize(folder).unwrap()
}

/// A repository beside the daemon's socket named `name`, on the branch `main`, with no commit.
fn empty_repository(path: &SocketPath, name: &str) -> PathBuf {
    let folder = folder_beside(path, name);
    git(&folder, &["init", "--quiet", "--initial-branch=main"]);
    git(&folder, &["config", "user.name", "Test"]);
    git(&folder, &["config", "user.email", "test@example.com"]);
    folder
}

/// A repository beside the daemon's socket named `name`, on the branch `main`, whose one commit holds a file at the
/// top and one in `crates/daemon`.
fn repository(path: &SocketPath, name: &str) -> PathBuf {
    let folder = empty_repository(path, name);
    std::fs::create_dir_all(folder.join("crates/daemon")).unwrap();
    std::fs::write(folder.join("README.md"), "A project\n").unwrap();
    std::fs::write(folder.join("crates/daemon/lib.rs"), "fn main() {}\n").unwrap();
    git(&folder, &["add", "."]);
    git(&folder, &["commit", "--quiet", "--message", "First"]);
    folder
}

fn text(path: &Path) -> &str {
    path.to_str().unwrap()
}

/// Where the daemon serving at `path` makes worktrees of the repository named `name`, its links resolved.
fn worktrees(path: &SocketPath, name: &str) -> PathBuf {
    std::fs::canonicalize(path.state()).unwrap().join("worktrees").join(name)
}

/// Starts a thread on `where` in `folder` with `worktree`, and returns what the daemon answers.
async fn start(client: &mut Client, folder: &Path, worktree: Option<NewWorktree>) -> DaemonMessage {
    let folder = text(folder).to_owned();
    client.send(ClientMessage::Start { agent: Some("where".to_owned()), folder, worktree }).await;
    client.message().await.expect("the daemon answers")
}

/// Starts a thread on `where` in a new worktree of `folder`'s repository, on `branch` if it names one, and returns
/// it as the daemon started it.
async fn start_in_worktree(client: &mut Client, folder: &Path, branch: Option<&str>) -> Thread {
    let worktree = NewWorktree { branch: branch.map(str::to_owned) };
    match start(client, folder, Some(worktree)).await {
        DaemonMessage::Opened { thread } => thread,
        other => panic!("the daemon did not start the thread: {other:?}"),
    }
}

/// Why the daemon would not start a thread on `where` in a new worktree of `folder`'s repository, on `branch`.
async fn refused(client: &mut Client, folder: &Path, branch: Option<&str>) -> String {
    let worktree = NewWorktree { branch: branch.map(str::to_owned) };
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

/// What each part of the daemon's state holds: its threads' files, and the folders made for worktrees.
fn kept(path: &SocketPath) -> (Vec<String>, Vec<String>) {
    let names = |folder: PathBuf| -> Vec<String> {
        let mut names: Vec<String> = match std::fs::read_dir(folder) {
            Ok(entries) => entries.map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect(),
            Err(_) => Vec::new(),
        };
        names.sort();
        names
    };
    let worktrees = path.state().join("worktrees");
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
    until_on(&mut client, &mut first, branch("nullcode-1")).await;
    let second = start_in_worktree(&mut client, &project, None).await;

    let made = worktrees(&path, "project");
    assert_eq!((first.folder.as_str(), first.worktree), (text(&made.join("nullcode-1")), true));
    assert_eq!(second.folder, text(&made.join("nullcode-2")), "a second worktree took the first's place");
    assert_eq!(first.items.last().unwrap().text, format!("Working in {}", first.folder), "the agent works elsewhere");
    let worktree = Path::new(&first.folder);
    assert_eq!(git(worktree, &["rev-parse", "HEAD"]), commit);
    assert_eq!(git(worktree, &["symbolic-ref", "--short", "HEAD"]), "nullcode-1");
    assert_eq!(git(&project, &["symbolic-ref", "--short", "HEAD"]), "main", "the repository's own folder moved");
    let listed = git(&project, &["worktree", "list", "--porcelain"]);
    assert!(listed.contains(&format!("worktree {}\n", first.folder)), "Git does not know the worktree:\n{listed}");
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
        refused(&mut client, &project.join("untracked"), None).await,
        refused(&mut client, &empty, None).await,
        refused(&mut client, &plain, None).await,
        refused(&mut client, &blocked, None).await,
    ];

    let expected = [
        "Git would not name a branch bad..name: 'bad..name' is not a valid branch name",
        "Git would not name a branch -b: '-b' is not a valid branch name",
        "the repository has a branch named taken already",
        "the repository has a branch named main already",
        "Git reads @{-1} as the name of another branch",
        "untracked is not in the commit the worktree would start from, so it would not have it",
        "the repository has no commit yet, so a worktree would have nothing to start from",
    ];
    assert_eq!(reasons[..7], expected);
    assert!(reasons[7].starts_with("Git cannot find the folder's repository: "), "{}", reasons[7]);
    assert!(reasons[8].starts_with("Git would not make the worktree: "), "{}", reasons[8]);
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

    let folder = worktrees(&path, "project").join("nullcode-1/crates/daemon");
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
    until_on(&mut client, &mut first, branch("nullcode-1")).await;
    let worktree = Path::new(&first.folder);
    std::fs::write(worktree.join("notes.md"), "Notes\n").unwrap();
    git(worktree, &["add", "notes.md"]);
    git(worktree, &["commit", "--quiet", "--message", "Notes"]);

    let second = start_in_worktree(&mut client, worktree, None).await;

    assert_eq!(second.folder, text(&worktrees(&path, "project").join("nullcode-2")));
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
    assert_eq!(folders, [made.join("nullcode-1"), made.join("nullcode-2")].map(|folder| text(&folder).to_owned()));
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

/// A thread started in a worktree reopens there after the daemon restarts, still knowing the daemon made the
/// worktree, and its file records what was made: the worktree, its branch, and its repository.
#[test]
fn a_thread_in_a_worktree_reopens_there_after_a_restart_and_still_knows_the_daemon_made_it() {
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
    let file = std::fs::read_to_string(path.state().join(format!("threads/{}.jsonl", started.id.0))).unwrap();
    let header: serde_json::Value = serde_json::from_str(file.lines().next().unwrap()).unwrap();
    let repository = std::fs::canonicalize(project.join(".git")).unwrap();
    let expected = serde_json::json!({"path": started.folder, "branch": "feat/login", "repository": repository});
    assert_eq!(header["worktree"], expected);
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
    until_on(&mut client, &mut thread, branch("nullcode-1")).await;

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

/// The daemon itself, `nullcoded`, serving at `path` with its state beside the socket, in this test's environment and
/// `environment` besides, reading no one's Git settings; ended when dropped.
struct Daemon(std::process::Child);

impl Daemon {
    fn start(path: &SocketPath, environment: &[(&str, &Path)]) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_nullcoded"));
        command.env("NULLCODE_STATE_DIR", path.state()).env("NULLCODE_SOCKET", &path.0);
        command.env("GIT_CONFIG_GLOBAL", "/dev/null").env("GIT_CONFIG_SYSTEM", "/dev/null");
        command.envs(environment.iter().copied());
        let daemon = command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        let listening = std::time::Instant::now();
        while std::os::unix::net::UnixStream::connect(&path.0).is_err() {
            assert!(listening.elapsed() < Duration::from_secs(10), "the daemon did not listen");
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

    let worktree = Some(NewWorktree { branch: Some("feat/here".to_owned()) });
    let folder = text(&project).to_owned();
    client.send(ClientMessage::Start { agent: Some("test".to_owned()), folder, worktree }).await;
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
    until_on(&mut client, &mut thread, branch("feat/here")).await;
}
