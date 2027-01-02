//! Every program a test starts, the daemon and its `git` among them, starts from an environment of the test's own, so
//! no test depends on the user's Git settings or on what the shell that runs it sets.

use crate::client::{Client, HUNG, Heard, Run, SocketPath, start_daemon};
#[cfg(unix)]
use crate::client::{limited_git, start_daemon_with};
use crate::repository::{empty_repository, folder_beside, git, git_in, known, repository, text};
use lithium_protocol::{
    ArchiveWorktree, Head, ItemKind, NewWorktree, OrganizeAction, RemovableWorktree, SendId, Thread, ThreadId,
    ThreadSummary, UncommittedCounts, request,
};
use lithiumd::{Agent, Agents, Turn, TurnFuture, TurnStart, WriteFn, WriteInput};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

struct Where(PathBuf);

impl Agent for Where {
    fn run_turn<'a>(&'a mut self, _start: TurnStart<'a>, turn: &'a mut Turn) -> TurnFuture<'a> {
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

fn worktrees(path: &SocketPath, name: &str) -> PathBuf {
    lithium_protocol::canonical(path.home()).unwrap().join("worktrees").join(name)
}

/// Why the daemon did not start it, if it did not.
async fn start(client: &mut Client, folder: &Path, worktree: Option<NewWorktree>) -> Result<Thread, String> {
    let folder = text(folder).to_owned();
    let asked = request::Start {
        agent: Some("where".to_owned()),
        selection: None,
        folder,
        worktree,
        first: None,
        send_id: SendId::new().unwrap(),
    };
    client.opened(asked).await.map_err(|failure| failure.message)
}

async fn start_in_worktree(client: &mut Client, folder: &Path, branch: Option<&str>) -> Thread {
    let worktree = NewWorktree { current: false, branch: branch.map(str::to_owned), base: None };
    start(client, folder, Some(worktree)).await.expect("the daemon did not start the thread")
}

async fn refused(client: &mut Client, folder: &Path, branch: Option<&str>) -> String {
    let worktree = NewWorktree { current: false, branch: branch.map(str::to_owned), base: None };
    start(client, folder, Some(worktree)).await.expect_err("the daemon started the thread")
}

fn branch(name: &str) -> Option<Head> {
    Some(Head::Branch(name.to_owned()))
}

async fn until_on(client: &mut Client, thread: &mut Thread, head: Option<Head>) {
    client.follow_until(thread, |thread| thread.head == head).await;
}

/// A slow machine can pass the daemon's limit on a read of where a folder stands, after which there is nothing more to
/// tell, so the client looks again whenever a second passes with no event.
async fn until_on_asking(client: &mut Client, thread: &mut Thread, head: Option<Head>) {
    let hung = std::time::Instant::now() + HUNG;
    while thread.head != head {
        assert!(std::time::Instant::now() < hung, "the folder of thread {:?} never stood at {head:?}", thread.id);
        match tokio::time::timeout(Duration::from_secs(1), client.message()).await {
            Ok(Some(Heard::Event { thread: id, event })) if id == thread.id => thread.apply(&event),
            Ok(other) => panic!("expected an event of thread {:?}, got {other:?}", thread.id),
            Err(_) => _ = client.send(request::Look { thread: thread.id }).await,
        }
    }
}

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

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn isolated_threads_take_the_current_files_of_a_folder_and_its_independent_repositories() {
    let path = SocketPath::new();
    start_daemon(&path, agents());
    let project = folder_beside(&path, "project");
    let mut client = Client::join(&path.0).await;
    let copy = || Some(NewWorktree { current: true, ..NewWorktree::default() });
    std::fs::write(project.join("notes"), "original").unwrap();
    let mut first = start(&mut client, &project, copy()).await.unwrap();
    client.exchange(&mut first, "Hi").await;
    let plain = Path::new(&first.folder);
    assert_eq!(first.items.last().unwrap().text, format!("Working in {}", first.folder));
    assert_ne!(plain, project);
    assert_eq!(std::fs::read_to_string(plain.join("notes")).unwrap(), "original");
    std::fs::write(plain.join("notes"), "first").unwrap();

    let core = repository(&path, "project/core");
    let ios = repository(&path, "project/ios");
    std::fs::write(core.join("README.md"), "modified").unwrap();
    std::fs::write(ios.join("new"), "untracked").unwrap();
    std::fs::remove_file(ios.join("README.md")).unwrap();
    let second = start(&mut client, &project, copy()).await.unwrap();
    let workspace = Path::new(&second.folder);
    assert_eq!(first.project, second.project);
    assert_ne!(workspace, plain);
    assert_eq!(std::fs::read_to_string(workspace.join("notes")).unwrap(), "original");
    for source in [core, ios] {
        let child = workspace.join(source.file_name().unwrap());
        assert_eq!(git(&child, &["rev-parse", "HEAD"]), git(&source, &["rev-parse", "HEAD"]));
        assert_eq!(git(&child, &["branch", "--show-current"]), "");
        assert_eq!(git(&source, &["branch", "--show-current"]), "main");
        let status = ["status", "--porcelain", "--untracked-files=all"];
        assert_eq!(git(&child, &status), git(&source, &status));
    }
    assert_eq!(std::fs::read_to_string(workspace.join("core/README.md")).unwrap(), "modified");
    assert_eq!(std::fs::read_to_string(workspace.join("ios/new")).unwrap(), "untracked");
    std::fs::write(workspace.join("ios/new"), "second").unwrap();
    assert_eq!(std::fs::read_to_string(project.join("ios/new")).unwrap(), "untracked");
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
    assert!(
        listed.contains(&format!("worktree {}\n", lithium_testing::slashed(&first.folder))),
        "Git does not know the worktree:\n{listed}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_worktrees_branch_is_named_from_the_first_message_and_keeps_its_name_where_none_is_written() {
    let path = SocketPath::new();
    let written = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let writing = written.clone();
    let write: WriteFn = std::sync::Arc::new(move |asked: WriteInput| {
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

    let deleted = client.call(request::Delete { thread: thread.id, remove_worktree: false }).await;
    deleted.unwrap_or_else(|failure| panic!("the deletion was refused: {}", failure.message));

    assert_eq!(kept(&path).0, Vec::<String>::new(), "the thread's file is still there");
    assert_eq!(as_it_was(), before, "deleting the thread changed its worktree");
    assert_eq!(before.0, ["project/lithium-1"]);
    assert_eq!(before.1, "?? notes.md");
    assert!(before.2.contains("refs/heads/lithium-1 "), "the branch was never made: {}", before.2);
    assert!(
        before.3.contains(&format!("worktree {}\n", lithium_testing::slashed(&thread.folder))),
        "Git never knew the worktree: {}",
        before.3
    );
    assert_eq!(std::fs::read_to_string(worktree.join("notes.md")).unwrap(), "Work in progress\n");
}

async fn archive(client: &mut Client, thread: ThreadId) -> Option<ArchiveWorktree> {
    client.call(request::Organize { thread, change: OrganizeAction::Archive }).await.unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn archiving_removes_a_clean_worktree_only_when_enabled_and_keeps_the_unpushed_branch() {
    let path = SocketPath::new();
    start_daemon(&path, agents());
    let project = repository(&path, "project");
    let mut client = Client::join(&path.0).await;
    let thread = start_in_worktree(&mut client, &project, None).await;
    let folder = Path::new(&thread.folder);
    git(folder, &["branch", "-m", "feature"]);
    git(folder, &["commit", "--quiet", "--allow-empty", "-m", "Local work"]);
    let commit = git(folder, &["rev-parse", "HEAD"]);

    assert_eq!(archive(&mut client, thread.id).await, None);
    assert!(folder.is_dir());
    client.call(request::Organize { thread: thread.id, change: OrganizeAction::Unarchive }).await.unwrap();
    client.call(request::SetRemoveWorktreesOnArchive { enabled: true }).await.unwrap();

    assert_eq!(archive(&mut client, thread.id).await, Some(ArchiveWorktree::Removed));
    assert!(!folder.exists());
    assert_eq!(git(&project, &["rev-parse", "refs/heads/feature"]), commit);
    // The original branch name is free again. A new thread must not take over the archived thread's folder.
    let next = start_in_worktree(&mut client, &project, None).await;
    assert_ne!(next.folder, thread.folder);
    assert!(removable(&mut client, thread.id).await.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn archiving_preserves_untracked_work_even_when_git_status_hides_it() {
    let path = SocketPath::new();
    start_daemon(&path, agents());
    let project = repository(&path, "project");
    git(&project, &["config", "status.showUntrackedFiles", "no"]);
    let mut client = Client::join(&path.0).await;
    client.call(request::SetRemoveWorktreesOnArchive { enabled: true }).await.unwrap();
    let thread = start_in_worktree(&mut client, &project, None).await;
    let notes = Path::new(&thread.folder).join("notes.md");
    std::fs::write(&notes, "Draft").unwrap();

    assert_eq!(archive(&mut client, thread.id).await, Some(ArchiveWorktree::Uncommitted));
    assert_eq!(std::fs::read_to_string(notes).unwrap(), "Draft");
    assert!(client.open(thread.id).await.place.archived.is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn archiving_keeps_edits_git_was_told_to_assume_unchanged() {
    let path = SocketPath::new();
    start_daemon(&path, agents());
    let project = repository(&path, "project");
    let mut client = Client::join(&path.0).await;
    client.call(request::SetRemoveWorktreesOnArchive { enabled: true }).await.unwrap();
    let thread = start_in_worktree(&mut client, &project, None).await;
    let folder = Path::new(&thread.folder);
    git(folder, &["update-index", "--assume-unchanged", "README.md"]);
    std::fs::write(folder.join("README.md"), "Local edits").unwrap();

    archive(&mut client, thread.id).await;
    assert_eq!(std::fs::read_to_string(folder.join("README.md")).unwrap(), "Local edits");
}

#[tokio::test(flavor = "multi_thread")]
async fn archiving_leaves_a_manual_worktree_moved_into_the_originals_place() {
    let path = SocketPath::new();
    start_daemon(&path, agents());
    let project = repository(&path, "project");
    let manual = project.with_file_name("manual");
    git(&project, &["worktree", "add", "-b", "manual", text(&manual)]);
    let mut client = Client::join(&path.0).await;
    client.call(request::SetRemoveWorktreesOnArchive { enabled: true }).await.unwrap();
    let thread = start_in_worktree(&mut client, &project, None).await;
    git(&project, &["worktree", "remove", &thread.folder]);
    git(&project, &["worktree", "move", text(&manual), &thread.folder]);

    archive(&mut client, thread.id).await;
    assert!(Path::new(&thread.folder).is_dir());
    assert!(removable(&mut client, thread.id).await.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn archiving_preserves_another_checkout_in_an_ignored_folder() {
    let path = SocketPath::new();
    start_daemon(&path, agents());
    let project = repository(&path, "project");
    git(&project, &["config", "core.excludesFile", text(&project.join(".git/ignored"))]);
    std::fs::write(project.join(".git/ignored"), ".worktrees/\n").unwrap();
    let mut client = Client::join(&path.0).await;
    client.call(request::SetRemoveWorktreesOnArchive { enabled: true }).await.unwrap();
    let thread = start_in_worktree(&mut client, &project, None).await;
    let nested = Path::new(&thread.folder).join(".worktrees/manual");
    git(&project, &["worktree", "add", "-b", "manual", text(&nested)]);
    std::fs::write(nested.join("README.md"), "Work in progress").unwrap();

    archive(&mut client, thread.id).await;
    assert_eq!(std::fs::read_to_string(nested.join("README.md")).unwrap(), "Work in progress");
}

#[tokio::test(flavor = "multi_thread")]
async fn archiving_keeps_a_worktree_used_by_a_thread_in_a_subfolder() {
    let path = SocketPath::new();
    start_daemon(&path, agents());
    let project = repository(&path, "project");
    let mut client = Client::join(&path.0).await;
    client.call(request::SetRemoveWorktreesOnArchive { enabled: true }).await.unwrap();
    let thread = start_in_worktree(&mut client, &project, None).await;
    let other = start(&mut client, &Path::new(&thread.folder).join("crates"), None).await.unwrap();

    assert_eq!(archive(&mut client, thread.id).await, Some(ArchiveWorktree::InUse));
    assert!(Path::new(&other.folder).is_dir());
}

async fn removable(client: &mut Client, thread: ThreadId) -> Option<RemovableWorktree> {
    client.call(request::Worktree { thread }).await.expect("the daemon answers the question")
}

async fn delete(client: &mut Client, thread: ThreadId, remove_worktree: bool) -> Option<String> {
    let deleted = client.call(request::Delete { thread, remove_worktree }).await;
    deleted.unwrap_or_else(|failure| panic!("the deletion was refused: {}", failure.message)).not_removed
}

#[tokio::test(flavor = "multi_thread")]
async fn a_delete_could_remove_only_a_worktree_no_other_thread_works_in_and_says_what_it_would_lose() {
    let path = SocketPath::new();
    start_daemon(&path, agents());
    let project = repository(&path, "project");
    let mut client = Client::join(&path.0).await;
    let plain = start(&mut client, &project, None).await.expect("the daemon did not start the thread");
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
    let beside = start(&mut client, &worktree.join("crates"), None).await.expect("the daemon did not start the thread");
    let shared = removable(&mut client, made.id).await;
    let of_beside = removable(&mut client, beside.id).await;
    let unknown = removable(&mut client, ThreadId(99)).await;

    let folder = made.folder.clone();
    assert_eq!(in_plain, None);
    assert_eq!(
        clean,
        Some(RemovableWorktree { folder: folder.clone(), uncommitted: Some(UncommittedCounts::default()) })
    );
    let uncommitted = Some(UncommittedCounts { changed: 1, untracked: 2 });
    assert_eq!(changed, Some(RemovableWorktree { folder, uncommitted }));
    assert_eq!(shared, None, "offered a worktree another thread works in");
    assert_eq!(of_beside, None, "offered a worktree the daemon made for another thread");
    assert_eq!(unknown, None);
}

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
    assert!(!listed.contains(&lithium_testing::slashed(&thread.folder)), "Git still knows the worktree:\n{listed}");
    assert_eq!(git(&project, &["rev-parse", "refs/heads/lithium-1"]), commit, "the branch went");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_worktree_already_gone_counts_as_removed_and_git_forgets_it() {
    let path = SocketPath::new();
    start_daemon(&path, agents());
    let project = repository(&path, "project");
    let mut client = Client::join(&path.0).await;
    let thread = start_in_worktree(&mut client, &project, None).await;
    let worktree = PathBuf::from(&thread.folder);
    // Windows keeps a folder while a program the daemon started still has a file in it open.
    let hung = std::time::Instant::now() + HUNG;
    while let Err(error) = std::fs::remove_dir_all(&worktree) {
        assert!(std::time::Instant::now() < hung, "the worktree stayed: {error}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    let not_removed = delete(&mut client, thread.id, true).await;

    assert_eq!(not_removed, None);
    let listed = git(&project, &["worktree", "list", "--porcelain"]);
    assert!(!listed.contains(&lithium_testing::slashed(&thread.folder)), "Git still knows the worktree:\n{listed}");
    assert!(git(&project, &["branch", "--list", "lithium-1"]).contains("lithium-1"), "the branch went");
}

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

    let worktree =
        NewWorktree { current: false, branch: Some("feat/login".to_owned()), base: Some("feature".to_owned()) };
    let thread = start(&mut client, &project, Some(worktree)).await.expect("the daemon did not start the thread");

    assert_eq!(git(Path::new(&thread.folder), &["rev-parse", "HEAD"]), feature);
    assert_eq!(git(Path::new(&thread.folder), &["symbolic-ref", "--short", "HEAD"]), "feat/login");
    assert_eq!(git(&project, &["symbolic-ref", "--short", "HEAD"]), "main", "the repository's own folder moved");
}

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
    let switched = client.call(request::Switch { folder, branch: "other".to_owned(), create: false }).await;

    let refused = switched.expect_err("the switch went ahead").message;
    assert!(refused.contains("README.md"), "the refusal does not say what is in the way: {refused}");
    assert_eq!(std::fs::read_to_string(project.join("README.md")).unwrap(), "Unsaved work\n");
    assert_eq!(git(&project, &["symbolic-ref", "--short", "HEAD"]), "main");
}

#[tokio::test(flavor = "multi_thread")]
async fn switching_a_checkout_updates_every_thread_in_it_and_leaves_other_worktrees_alone() {
    let path = SocketPath::new();
    start_daemon(&path, agents());
    let project = repository(&path, "project");
    let mut client = Client::join(&path.0).await;
    let mut other = start_in_worktree(&mut client, &project, Some("separate")).await;
    until_on(&mut client, &mut other, branch("separate")).await;
    for _ in 0..2 {
        let mut thread = start(&mut client, &project, None).await.unwrap();
        until_on(&mut client, &mut thread, branch("main")).await;
    }

    let mut picker = Client::join(&path.0).await;
    picker
        .call(request::Switch { folder: text(&project).to_owned(), branch: "new".to_owned(), create: true })
        .await
        .unwrap();
    let listed = picker.list().await;
    assert_eq!(listed.len(), 3);
    for thread in listed {
        assert_eq!(thread.head, branch(if thread.id == other.id { "separate" } else { "new" }));
    }
}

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

#[cfg(unix)]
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

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_started_from_a_folder_below_the_top_works_in_the_same_folder_of_its_worktree() {
    let path = SocketPath::new();
    start_daemon(&path, agents());
    let project = repository(&path, "project");
    let mut client = Client::join(&path.0).await;

    let mut thread = start_in_worktree(&mut client, &project.join("crates/daemon"), None).await;
    client.exchange(&mut thread, "Hi").await;

    let folder = worktrees(&path, "project").join("lithium-1").join("crates").join("daemon");
    assert_eq!(thread.folder, text(&folder));
    assert_eq!(thread.items.last().unwrap().text, format!("Working in {}", text(&folder)));
    assert!(folder.join("lib.rs").is_file(), "the worktree does not hold the folder's files");
}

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
    assert!(listed.contains(&format!("worktree {}\n", lithium_testing::slashed(&second.folder))), "{listed}");
}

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

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_shows_the_branch_git_says_its_folder_is_on_as_each_turn_ends() {
    let path = SocketPath::new();
    start_daemon(&path, agents());
    let project = repository(&path, "project");
    let mut client = Client::join(&path.0).await;
    let mut thread = start(&mut client, &project, None).await.expect("the daemon did not start the thread");
    until_on(&mut client, &mut thread, branch("main")).await;
    let mut lister = Client::join(&path.0).await;
    let listed = lister.list().await;
    let expected = ThreadSummary { head: branch("main"), active: listed[0].active, ..thread.summary() };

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
    let repository = lithium_testing::slashed(text(&lithium_protocol::canonical(project.join(".git")).unwrap()));
    let expected = serde_json::json!({"path": started.folder, "branch": "feat/login", "repository": repository});
    assert_eq!(recorded["worktree"], expected);
    assert!(!contents.contains("head_changed"), "where the folder stood in Git was kept in the thread's file");
}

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

fn lithiumd(path: &SocketPath) -> Command {
    let mut command = known(env!("CARGO_BIN_EXE_lithiumd"));
    path.set_daemon_paths(&mut command);
    command.env("PATH", path.without_providers());
    command
}

struct Daemon(std::process::Child);

impl Daemon {
    fn start(path: &SocketPath, environment: &[(&str, &Path)]) -> Self {
        let mut command = lithiumd(path);
        command.envs(environment.iter().copied());
        let daemon = command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        let listening = std::time::Instant::now();
        #[cfg(unix)]
        let listens = || std::os::unix::net::UnixStream::connect(&path.0).is_ok();
        #[cfg(windows)]
        let listens = || std::fs::OpenOptions::new().read(true).write(true).open(&path.0).is_ok();
        while !listens() {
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

#[tokio::test(flavor = "multi_thread")]
async fn a_daemon_whose_environment_names_another_repository_still_makes_the_worktree_in_the_folders_own() {
    let path = SocketPath::new();
    let (project, other) = (repository(&path, "project"), repository(&path, "other"));
    let _daemon = Daemon::start(&path, &[("GIT_DIR", &other.join(".git"))]);
    let mut client = Client::join(&path.0).await;

    let worktree = Some(NewWorktree { current: false, branch: Some("feat/here".to_owned()), base: None });
    let folder = text(&project).to_owned();
    let started = client
        .send(request::Start {
            agent: Some("test".to_owned()),
            selection: None,
            folder,
            worktree,
            first: None,
            send_id: SendId::new().unwrap(),
        })
        .await;
    let mut thread = client.first_of(started).await.expect("the daemon did not start the thread");

    assert_eq!(thread.folder, text(&worktrees(&path, "project").join("feat-here")));
    let repository = git(Path::new(&thread.folder), &["rev-parse", "--path-format=absolute", "--git-common-dir"]);
    assert_eq!(repository, lithium_testing::slashed(text(&project.join(".git"))));
    let branches = |repository: &Path| git(repository, &["branch", "--format=%(refname:short)"]);
    assert_eq!(branches(&project), "feat/here\nmain");
    assert_eq!(branches(&other), "main", "the other repository was given the branch");
    until_on_asking(&mut client, &mut thread, branch("feat/here")).await;
}

fn marks(path: &SocketPath) -> PathBuf {
    path.folder().join("ran")
}

fn ran(path: &SocketPath) -> Vec<String> {
    std::fs::read_to_string(marks(path)).unwrap_or_default().lines().map(str::to_owned).collect()
}

fn script(path: &SocketPath, name: &str, then: &str) -> PathBuf {
    let file = path.folder().join(format!("{name}.sh"));
    let marks = marks(path);
    std::fs::write(&file, format!("#!/bin/sh\necho {name} >> '{}'\n{then}\n", marks.display())).unwrap();
    lithium_testing::runnable(&file);
    PathBuf::from(lithium_testing::slashed(text(&file)))
}

fn hook(path: &SocketPath, repository: &Path, name: &str, then: &str) {
    let script = script(path, name, then);
    let hooks = PathBuf::from(git(repository, &["rev-parse", "--path-format=absolute", "--git-common-dir"]));
    std::fs::create_dir_all(hooks.join("hooks")).unwrap();
    std::fs::copy(script, hooks.join("hooks").join(name)).unwrap();
}

fn origin(path: &SocketPath, name: &str) -> PathBuf {
    let origin = repository(path, name);
    git(&origin, &["config", "uploadpack.allowFilter", "true"]);
    origin
}

/// No files are checked out, so that a checkout has Git fetch what the filter left out from the clone's remote. The
/// remote answers by running `answers`, which first marks that it was asked, as `asked`.
fn partial_clone_of(path: &SocketPath, origin: &Path, name: &str, filter: &str, asked: &str, answers: &str) -> PathBuf {
    let beside = path.folder();
    let url = format!("file://{}", origin.display());
    git(beside, &["clone", "--quiet", &format!("--filter={filter}"), "--no-checkout", &url, name]);
    let clone = lithium_protocol::canonical(beside.join(name)).unwrap();
    let remote = script(path, asked, answers);
    git(&clone, &["config", "remote.origin.uploadpack", text(&remote)]);
    clone
}

fn partial_clone(path: &SocketPath) -> PathBuf {
    let origin = origin(path, "origin");
    partial_clone_of(path, &origin, "partial", "blob:none", "remote", r#"exec git-upload-pack "$@""#)
}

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
    other.send(request::Look { thread: below.id }).await;
    until_on(&mut other, &mut below, branch("lithium-1")).await;

    let worktree = worktrees(&path, "partial").join("feat-login");
    assert_eq!(top.folder, text(&worktree));
    assert_eq!(std::fs::read_to_string(worktree.join("README.md")).unwrap(), "A project\n");
    assert_eq!(below.folder, text(&worktrees(&path, "treeless").join("lithium-1").join("crates").join("daemon")));
    assert_eq!(std::fs::read_to_string(Path::new(&below.folder).join("lib.rs")).unwrap(), "fn main() {}\n");
    assert!(asked >= 2 && ran(&path).iter().all(|asked| asked == "remote"), "{:?}", ran(&path));
    assert_eq!(ran(&path).len(), asked, "reading where a worktree stands asked its remote");
}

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

    let watching = git_in(Path::new(&other.folder)).args(["fsmonitor--daemon", "status"]).output().unwrap();
    let _ = git_in(Path::new(&other.folder)).args(["fsmonitor--daemon", "stop"]).output();
    assert_eq!(ran(&path), ["filter", "post-checkout"], "what ran for {}", thread.folder);
    let said = String::from_utf8_lossy(&watching.stdout);
    assert!(!watching.status.success(), "Git's fsmonitor was left watching the worktree: {said}");
}

/// A checkpoint stages the folder in an index of its own, which runs the clean filter as the user's own `git add` does,
/// so the filter marks only where it runs outside one.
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
    let mut thread = start(&mut client, &partial, None).await.expect("the daemon did not start the thread");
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

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_whose_settings_cannot_be_read_stands_nowhere_and_its_thread_is_no_less_served() {
    let path = SocketPath::new();
    start_daemon(&path, agents());
    let project = repository(&path, "project");
    let mut client = Client::join(&path.0).await;
    let mut thread = start(&mut client, &project, None).await.expect("the daemon did not start the thread");
    until_on(&mut client, &mut thread, branch("main")).await;
    let broken = path.folder().join("broken.config");
    std::fs::write(&broken, "[this is not\n").unwrap();
    git(&project, &["config", "include.path", text(&broken)]);

    client.exchange(&mut thread, "Hi").await;
    until_on(&mut client, &mut thread, None).await;

    assert_eq!(thread.items.last().unwrap().text, format!("Working in {}", text(&project)));
}

/// Git itself will not remove a worktree that holds a repository of its own.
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

#[tokio::test(flavor = "multi_thread")]
async fn a_slow_start_holds_up_nothing_else_its_client_follows() {
    let path = SocketPath::new();
    start_daemon(&path, agents());
    let slow = repository(&path, "slow");
    let release = path.folder().join("release");
    // Ends too once the test's folder is gone, as when the test fails before it releases the hook.
    let beside = path.folder().display();
    let waits = format!("while [ ! -e '{}' ] && [ -d '{beside}' ]; do sleep 0.05; done", release.display());
    hook(&path, &slow, "post-checkout", &waits);
    let plain = folder_beside(&path, "plain");
    let mut client = Client::join(&path.0).await;
    let followed = start(&mut client, &plain, None).await.expect("the daemon did not start the thread");
    let worktree = Some(NewWorktree::default());
    let started = client
        .send(request::Start {
            agent: Some("where".to_owned()),
            selection: None,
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
        .send(request::Send {
            agent: None,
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
    let thread = client.first_of(started).await.expect("the start was not answered");
    assert!(thread.worktree);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_worktree_gets_a_folder_of_its_own_under_its_repository_whatever_the_names_hold() {
    let path = SocketPath::new();
    start_daemon(&path, agents());
    let dotted = repository(&path, "...git");
    let project = repository(&path, "project");
    #[cfg(unix)]
    let broken = empty_repository(&path, "line\nbreak");
    #[cfg(unix)]
    {
        std::fs::create_dir_all(broken.join("sub\nfolder")).unwrap();
        std::fs::write(broken.join("sub\nfolder/notes.md"), "Notes\n").unwrap();
        git(&broken, &["add", "."]);
        git(&broken, &["commit", "--quiet", "--message", "First"]);
    }
    // Git for Windows takes no longer branch, past the 64 letters a folder's name is cut to all the same.
    let letters = if cfg!(windows) { 70 } else { 130 };
    let long = format!("{}/{}", "a".repeat(letters), "b".repeat(letters));
    let mut client = Client::join(&path.0).await;

    let in_dotted = start_in_worktree(&mut client, &dotted, None).await;
    let first_long = start_in_worktree(&mut client, &project, Some(&long)).await;
    let second_long = start_in_worktree(&mut client, &project, Some(&format!("{long}c"))).await;
    #[cfg(unix)]
    let in_broken = start_in_worktree(&mut client, &broken.join("sub\nfolder"), None).await;

    let all = lithium_protocol::canonical(path.home()).unwrap().join("worktrees");
    let short = "a".repeat(64);
    assert_eq!(in_dotted.folder, text(&all.join("repository").join("lithium-1")));
    assert_eq!(first_long.folder, text(&all.join("project").join(&short)));
    assert_eq!(second_long.folder, text(&all.join("project").join(format!("{short}-2"))));
    #[cfg(unix)]
    {
        assert_eq!(in_broken.folder, text(&all.join("line-break/lithium-1/sub\nfolder")));
        assert!(Path::new(&in_broken.folder).join("notes.md").is_file());
    }
    let branch = git(Path::new(&second_long.folder), &["symbolic-ref", "--short", "HEAD"]);
    assert_eq!(branch, format!("{long}c"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_that_looks_at_a_thread_again_is_told_where_its_folder_stands_now() {
    let path = SocketPath::new();
    start_daemon(&path, agents());
    let project = repository(&path, "project");
    let mut client = Client::join(&path.0).await;
    let mut thread = start(&mut client, &project, None).await.expect("the daemon did not start the thread");
    until_on(&mut client, &mut thread, branch("main")).await;
    git(&project, &["branch", "--move", "main", "renamed"]);

    client.send(request::Look { thread: thread.id }).await;

    until_on(&mut client, &mut thread, branch("renamed")).await;
}

/// A process killed a moment ago may not yet be gone.
fn still_there(pid: u32) -> bool {
    let deadline = std::time::Instant::now() + HUNG;
    while lithium_testing::running(pid) {
        if std::time::Instant::now() > deadline {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    false
}

#[test]
fn a_start_cut_off_by_the_daemon_stopping_takes_away_all_it_made_and_leaves_nothing_of_git_running() {
    let path = SocketPath::new();
    let project = repository(&path, "project");
    let beside = path.folder().to_owned();
    let pids = beside.join("pids");
    // Both end too once the test's folder is gone, as when the test fails.
    let waits = format!("while [ -d '{}' ]; do sleep 0.05; done", beside.display());
    hook(
        &path,
        &project,
        "post-checkout",
        &format!(
            "{1}({waits}) & echo $(pid $!) $(pid $$) > '{0}.part' && mv '{0}.part' '{0}'; {waits}",
            pids.display(),
            lithium_testing::NAMING
        ),
    );
    let run = Run::start(&path, agents());
    let (_client, pids) = run.block_on(async {
        let mut client = Client::join(&path.0).await;
        let worktree = Some(NewWorktree::default());
        let folder = text(&project).to_owned();
        client
            .send(request::Start {
                agent: Some("where".to_owned()),
                selection: None,
                folder,
                worktree,
                first: None,
                send_id: SendId::new().unwrap(),
            })
            .await;
        loop {
            let pids = std::fs::read_to_string(&pids).unwrap_or_default();
            if let [left, hook] = pids.split_whitespace().collect::<Vec<_>>()[..] {
                break (client, [left.parse::<u32>().unwrap(), hook.parse().unwrap()]);
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    });

    assert!(pids.iter().all(|&pid| lithium_testing::running(pid)), "the ids named are not running");
    run.stop();

    assert_eq!(kept(&path), (Vec::new(), Vec::new()), "the worktree's folder is left");
    assert_eq!(git(&project, &["for-each-ref", "--format=%(refname)"]), "refs/heads/main", "its branch is left");
    let records = std::fs::read_dir(project.join(".git/worktrees")).map_or(0, Iterator::count);
    assert_eq!(records, 0, "Git's record of the worktree is left");
    assert!(!still_there(pids[1]), "the hook outlived the daemon");
    assert!(!still_there(pids[0]), "what the hook left running outlived the daemon");
}

/// Runs the daemon itself, in a terminal of its own, since a test's process has none to give it.
#[cfg(unix)]
#[test]
fn git_has_no_terminal_to_ask_on_even_when_the_daemon_runs_in_one() {
    use std::os::fd::{FromRawFd, OwnedFd};
    use std::os::unix::process::CommandExt;
    let path = SocketPath::new();
    let project = repository(&path, "project");
    let asked = path.folder().join("asked");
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

    let answer = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
        while lithium_local::connect(&path.0).await.is_err() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let mut client = Client::join(&path.0).await;
        let (folder, worktree) = (text(&project).to_owned(), Some(NewWorktree::default()));
        let started = client
            .send(request::Start {
                agent: Some("test".to_owned()),
                selection: None,
                folder,
                worktree,
                first: None,
                send_id: SendId::new().unwrap(),
            })
            .await;
        client.first_of(started).await
    });

    // SAFETY: kill takes integers, and the daemon is this test's child, unreaped.
    unsafe { libc::kill(daemon.id() as libc::pid_t, libc::SIGTERM) };
    daemon.wait().unwrap();
    assert!(answer.is_ok(), "the daemon did not start the thread: {answer:?}");
    assert_eq!(std::fs::read_to_string(&asked).unwrap(), "none\n", "the hook could open the daemon's terminal");
}

#[cfg(unix)]
fn installed_git() -> PathBuf {
    let path = std::env::var_os("PATH").expect("the tests are given a PATH");
    let found = std::env::split_paths(&path).map(|folder| folder.join("git")).find(|git| git.is_file());
    found.expect("git is on the PATH")
}

/// A stand-in for `git`, first on the daemon's `PATH`, records what each `git` the daemon runs is told it may reach.
/// Windows starts `git.exe` before any stand-in of another kind.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn the_transports_the_user_allows_git_are_honoured_for_a_making_and_overridden_for_every_other_git() {
    let path = SocketPath::new();
    let partial = partial_clone(&path);
    let (stand_in, seen) = (path.folder().join("stand-in"), path.folder().join("seen"));
    std::fs::create_dir(&stand_in).unwrap();
    // Each line is what the `git` was told of what it may reach, `-` for nothing, then all it was given to run.
    let script = format!(
        "#!/bin/sh\nprintf '%s\\t%s\\t%s\\n' \"${{GIT_ALLOW_PROTOCOL--}}\" \"${{GIT_NO_LAZY_FETCH--}}\" \"$*\" >> '{}'\n\
         exec '{}' \"$@\"\n",
        seen.display(),
        installed_git().display()
    );
    lithium_testing::program(&stand_in, "git", &script);
    let path_given =
        std::env::join_paths(std::iter::once(stand_in.clone()).chain(std::env::split_paths(&path.without_providers())))
            .unwrap();
    let environment = [("GIT_ALLOW_PROTOCOL", Path::new("ssh")), ("PATH", Path::new(&path_given))];
    let _daemon = Daemon::start(&path, &environment);
    // Listing has the daemon ask Git, as a read, whether its home is inside a repository, once, before any making.
    Client::join(&path.0).await.list().await;
    let of_the_home = std::fs::read_to_string(&seen).unwrap().lines().count();
    let mut client = Client::join(&path.0).await;

    let worktree = Some(NewWorktree::default());
    let folder = text(&partial).to_owned();
    let started = client
        .send(request::Start {
            agent: Some("test".to_owned()),
            selection: None,
            folder: folder.clone(),
            worktree,
            first: None,
            send_id: SendId::new().unwrap(),
        })
        .await;
    let reason = client.first_of(started).await.expect_err("the daemon started the thread").message;
    // Every `git` of the refused start, which took away what it made before it was refused, ran by now.
    let of_the_making = std::fs::read_to_string(&seen).unwrap().lines().count();
    let started = client
        .send(request::Start {
            agent: Some("test".to_owned()),
            selection: None,
            folder,
            worktree: None,
            first: None,
            send_id: SendId::new().unwrap(),
        })
        .await;
    let mut thread = client.first_of(started).await.expect("the daemon did not start the thread");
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

/// No hook runs as the branch is taken away, so a `reference-transaction` hook that refuses it changes nothing.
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

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn reads_that_never_end_hold_up_no_other_threads_branch_and_their_git_is_ended() {
    let path = SocketPath::new();
    start_daemon_with(&path, agents(), limited_git().with_limit(Duration::from_millis(300)));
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
