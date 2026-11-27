//! What has changed in a thread's folder, served over a real Unix socket: what differs in the folder's repository now
//! from the commit the folder was at when the thread started, as the user's own `git` says, read when the client
//! asks. Each repository is made for its test, with settings of its own, and the daemon's `git` reads no one's.

mod client;
mod repository;

use client::{Client, Run, SocketPath, start_daemon};
use nullcode_protocol::encode;
use nullcode_protocol::{
    Change, ClientMessage, Contents, Cut, DaemonMessage, Diff, FileDiff, Lines, NewWorktree, SendId, Since, Thread,
    ThreadId,
};
use nullcoded::{Agent, Agents, Start, Turn, TurnFuture};
use repository::{empty_repository, folder_beside, git, repository, text};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

/// An agent that answers nothing, which the tests never ask anything of.
struct Quiet;

impl Agent for Quiet {
    fn run_turn<'a>(&'a mut self, _start: Start<'a>, _turn: &'a mut Turn) -> TurnFuture<'a> {
        Box::pin(async { Ok(()) })
    }
}

fn agents() -> Agents {
    Agents::new().register("quiet", |_, _| Box::new(Quiet))
}

/// Starts a thread on `quiet` in `folder`, or with `worktree` in a new worktree of its repository.
async fn start(client: &mut Client, folder: &Path, worktree: Option<NewWorktree>) -> Thread {
    let folder = text(folder).to_owned();
    let send_id = SendId::new().unwrap();
    client.send(ClientMessage::Start { agent: Some("quiet".to_owned()), folder, worktree, send_id }).await;
    loop {
        match client.message().await.expect("the daemon answers") {
            DaemonMessage::Event { .. } => {}
            DaemonMessage::Opened { thread } => return thread,
            other => panic!("the daemon did not start the thread: {other:?}"),
        }
    }
}

/// What the daemon says has changed in `thread`'s folder, or why it cannot say, passing over the events of the threads
/// the client follows.
async fn diff(client: &mut Client, thread: ThreadId) -> Result<Diff, String> {
    client.send(ClientMessage::Diff { thread, request: 1 }).await;
    let (of, request, said) = answer(client).await;
    assert_eq!((of, request), (thread, 1), "the answer is not to the request");
    said
}

/// The next answer to a diff the connection asked for: its thread, the request it answers, and what it says.
async fn answer(client: &mut Client) -> (ThreadId, u64, Result<Diff, String>) {
    loop {
        match client.message().await.expect("the daemon answers") {
            DaemonMessage::Event { .. } => {}
            DaemonMessage::Diff { thread, request, diff } => return (thread, request, Ok(diff)),
            DaemonMessage::NoDiff { thread, request, reason } => return (thread, request, Err(reason)),
            other => panic!("the daemon answered otherwise: {other:?}"),
        }
    }
}

/// A thread the daemon does not have, as one another client has just deleted, is answered with a `NoDiff` for the
/// request, and the connection goes on.
#[tokio::test]
async fn a_thread_the_daemon_does_not_have_is_answered_and_the_connection_kept() {
    let path = SocketPath::new();
    start_daemon(&path, agents());
    let mut client = Client::join(&path.0).await;

    client.send(ClientMessage::Diff { thread: ThreadId(4242), request: 7 }).await;
    let (thread, request, said) = answer(&mut client).await;

    assert_eq!((thread, request, said), (ThreadId(4242), 7, Err("this daemon has no thread 4242".to_owned())));
    assert!(client.list().await.is_empty(), "the connection did not go on");
}

/// A request for a diff ends the one the connection asked before, if it has not been answered, which then never is:
/// only the latest is answered, each answer naming its request.
#[tokio::test]
async fn a_request_ends_the_one_before_it_which_goes_unanswered() {
    let path = SocketPath::new();
    start_daemon(&path, agents());
    let mut client = Client::join(&path.0).await;
    let folder = repository(&path, "asked");
    let thread = start(&mut client, &folder, None).await.id;

    let both = [ClientMessage::Diff { thread, request: 1 }, ClientMessage::Diff { thread, request: 2 }];
    client.write(&both.iter().flat_map(encode).collect::<Vec<u8>>()).await;
    let first = answer(&mut client).await;
    client.send(ClientMessage::Diff { thread, request: 3 }).await;
    let next = answer(&mut client).await;

    assert_eq!((first.0, first.1), (thread, 2), "the first answer was not to the latest request");
    assert!(first.2.is_ok(), "{:?}", first.2);
    assert_eq!((next.0, next.1), (thread, 3), "an answer came to a request ended before it");
}

fn short(folder: &Path, commit: &str) -> String {
    git(folder, &["rev-parse", "--short", commit])
}

fn file(path: &str, change: Change, lines: Option<(u64, u64)>, contents: Contents) -> FileDiff {
    let lines = lines.map(|(added, removed)| Lines { added, removed });
    FileDiff { path: path.to_owned(), from: None, change, lines, contents }
}

fn hunks(text: &str) -> Contents {
    Contents::Hunks(text.to_owned())
}

/// What is committed since the thread started, what is changed and not committed, and the files Git does not track
/// and does not ignore are all in the diff, each once, from the commit the folder was at when the thread started; a
/// file Git ignores is not.
#[tokio::test]
async fn a_diff_holds_what_is_committed_changed_and_new_since_the_thread_started() {
    let path = SocketPath::new();
    start_daemon(&path, agents());
    let project = repository(&path, "project");
    std::fs::write(project.join(".gitignore"), "*.log\n").unwrap();
    std::fs::write(project.join("old.txt"), "kept\nas it was\n").unwrap();
    git(&project, &["add", "."]);
    git(&project, &["commit", "--quiet", "--message", "Ignore logs"]);
    let started_at = git(&project, &["rev-parse", "HEAD"]);
    let mut client = Client::join(&path.0).await;
    let thread = start(&mut client, &project, None).await;

    std::fs::write(project.join("crates/daemon/lib.rs"), "fn main() {\n    run();\n}\n").unwrap();
    git(&project, &["mv", "old.txt", "renamed.txt"]);
    git(&project, &["commit", "--quiet", "--all", "--message", "Run"]);
    std::fs::write(project.join("README.md"), "A changed project\n").unwrap();
    std::fs::write(project.join("new.txt"), "one\ntwo").unwrap();
    std::fs::write(project.join("picture.bin"), [0, 159, 146, 150]).unwrap();
    std::fs::write(project.join("debug.log"), "ignored\n").unwrap();
    let diff = diff(&mut client, thread.id).await.unwrap();

    let renamed =
        FileDiff { from: Some("old.txt".to_owned()), ..file("renamed.txt", Change::Renamed, Some((0, 0)), hunks("")) };
    let expected = Diff {
        since: Since::Started(short(&project, &started_at)),
        files: vec![
            file("README.md", Change::Modified, Some((1, 1)), hunks("@@ -1 +1 @@\n-A project\n+A changed project\n")),
            file(
                "crates/daemon/lib.rs",
                Change::Modified,
                Some((3, 1)),
                hunks("@@ -1 +1,3 @@\n-fn main() {}\n+fn main() {\n+    run();\n+}\n"),
            ),
            renamed,
            file(
                "new.txt",
                Change::Untracked,
                Some((2, 0)),
                hunks("@@ -0,0 +1,2 @@\n+one\n+two\n\\ No newline at end of file\n"),
            ),
            file("picture.bin", Change::Untracked, None, Contents::Binary),
        ],
        cut: vec![],
    };
    assert_eq!(diff, expected);
}

/// A file Git tracked at the commit and no longer does, kept on the disk, is one file Git does not track, whose change
/// takes away what it held at the commit and adds what it holds now, though Git tells it as deleted and lists it as
/// one it does not track.
#[tokio::test]
async fn a_file_taken_out_of_the_index_and_kept_is_one_file_whose_change_is_told_against_the_commit() {
    let path = SocketPath::new();
    start_daemon(&path, agents());
    let project = repository(&path, "project");
    std::fs::write(project.join("notes.txt"), "first\nsecond\n").unwrap();
    git(&project, &["add", "."]);
    git(&project, &["commit", "--quiet", "--message", "Notes"]);
    let mut client = Client::join(&path.0).await;
    let thread = start(&mut client, &project, None).await;
    git(&project, &["rm", "--quiet", "--cached", "notes.txt"]);
    std::fs::write(project.join("notes.txt"), "first\nchanged\n").unwrap();

    let diff = diff(&mut client, thread.id).await.unwrap();

    let both = "@@ -1,2 +0,0 @@\n-first\n-second\n@@ -0,0 +1,2 @@\n+first\n+changed\n";
    assert_eq!(diff.files, [file("notes.txt", Change::Untracked, Some((2, 2)), hunks(both))]);
}

/// A thread's starting commit is kept with it, so that a daemon started again tells what changed from the same
/// commit, though the folder has moved on since; and for a thread in a worktree the daemon made, it is the commit the
/// worktree was made at.
#[test]
fn a_thread_tells_what_changed_from_where_it_started_after_the_daemon_starts_again() {
    let path = SocketPath::new();
    let project = repository(&path, "project");
    let started_at = git(&project, &["rev-parse", "HEAD"]);
    let run = Run::start(&path, agents());
    let thread = run.block_on(async {
        let mut client = Client::join(&path.0).await;
        start(&mut client, &project, Some(NewWorktree { branch: None })).await
    });
    run.stop();
    let folder = Path::new(&thread.folder);
    std::fs::write(folder.join("README.md"), "A project, moved on\n").unwrap();
    git(folder, &["commit", "--quiet", "--all", "--message", "Move on"]);

    let run = Run::start(&path, agents());
    let diff = run.block_on(async {
        let mut client = Client::join(&path.0).await;
        diff(&mut client, thread.id).await
    });
    run.stop();

    let diff = diff.unwrap();
    assert_eq!(diff.since, Since::Started(short(&project, &started_at)));
    let changed: Vec<&str> = diff.files.iter().map(|file| file.path.as_str()).collect();
    assert_eq!(changed, ["README.md"]);
}

/// A thread with no record of where it started, here one started before its repository had a commit, tells what
/// changed from the commit its folder is at now, and says so.
#[tokio::test]
async fn a_thread_with_no_starting_commit_tells_what_changed_from_the_commit_its_folder_is_at_now() {
    let path = SocketPath::new();
    start_daemon(&path, agents());
    let project = empty_repository(&path, "project");
    let mut client = Client::join(&path.0).await;
    let thread = start(&mut client, &project, None).await;
    std::fs::write(project.join("README.md"), "A project\n").unwrap();
    git(&project, &["add", "."]);
    git(&project, &["commit", "--quiet", "--message", "First"]);
    std::fs::write(project.join("README.md"), "A changed project\n").unwrap();

    let diff = diff(&mut client, thread.id).await.unwrap();

    assert_eq!(diff.since, Since::Now(short(&project, "HEAD")));
    let changed: Vec<&str> = diff.files.iter().map(|file| file.path.as_str()).collect();
    assert_eq!(changed, ["README.md"]);
}

/// A folder in no repository, a repository with no commit to tell from, a starting commit the repository no longer
/// has, and a repository Git cannot read each have the daemon say why there is no diff, in Git's own words where Git
/// refused.
#[tokio::test]
async fn the_daemon_says_why_it_cannot_tell_what_changed() {
    let path = SocketPath::new();
    start_daemon(&path, agents());
    let mut client = Client::join(&path.0).await;
    let plain = folder_beside(&path, "plain");
    let empty = empty_repository(&path, "empty");
    let gone = repository(&path, "gone");
    git(&gone, &["switch", "--quiet", "--create", "work"]);
    std::fs::write(gone.join("README.md"), "Soon gone\n").unwrap();
    git(&gone, &["commit", "--quiet", "--all", "--message", "Soon gone"]);
    let broken = repository(&path, "broken");
    let threads = [
        start(&mut client, &plain, None).await,
        start(&mut client, &empty, None).await,
        start(&mut client, &gone, None).await,
        start(&mut client, &broken, None).await,
    ];
    git(&gone, &["switch", "--quiet", "main"]);
    git(&gone, &["branch", "--quiet", "-D", "work"]);
    git(&gone, &["reflog", "expire", "--expire=now", "--all"]);
    git(&gone, &["gc", "--quiet", "--prune=now"]);
    std::fs::write(broken.join(".git/index"), "not an index").unwrap();

    let mut reasons = Vec::new();
    for thread in &threads {
        reasons.push(diff(&mut client, thread.id).await.unwrap_err());
    }

    assert!(reasons[0].starts_with("Git finds no repository for the thread's folder: "), "{}", reasons[0]);
    assert_eq!(reasons[1], "the repository has no commit yet, so there is nothing to tell what changed from");
    assert_eq!(
        reasons[2],
        "the commit the thread started at is no longer in the repository, so there is nothing to tell what changed from"
    );
    assert!(reasons[3].starts_with("Git cannot tell what changed: "), "{}", reasons[3]);
}

/// The change of a file longer than the daemon shows of one, 256 KiB, is not shown, whether Git tracks the file or
/// not; what Git counts of its lines still is.
#[tokio::test]
async fn the_change_of_a_file_too_long_to_show_is_listed_and_not_shown() {
    let path = SocketPath::new();
    start_daemon(&path, agents());
    let project = repository(&path, "project");
    let mut client = Client::join(&path.0).await;
    let thread = start(&mut client, &project, None).await;
    let long = "a line of text that is long enough\n".repeat(300 * 1024 / 35);
    std::fs::write(project.join("README.md"), &long).unwrap();
    std::fs::write(project.join("untracked.txt"), &long).unwrap();

    let diff = diff(&mut client, thread.id).await.unwrap();

    let lines = long.lines().count() as u64;
    let expected = [
        file("README.md", Change::Modified, Some((lines, 1)), Contents::TooLarge),
        file("untracked.txt", Change::Untracked, None, Contents::TooLarge),
    ];
    assert_eq!(diff.files, expected);
    assert_eq!(diff.cut, []);
}

/// A partial clone that lacks what the comparison needs, here one with no file checked out, so that each shows as
/// deleted, is told so in words of the daemon's own, and fetches nothing.
#[tokio::test]
async fn a_partial_clone_that_lacks_what_the_comparison_needs_says_so_and_fetches_nothing() {
    let path = SocketPath::new();
    start_daemon(&path, agents());
    let origin = repository(&path, "origin");
    git(&origin, &["config", "uploadpack.allowFilter", "true"]);
    let url = format!("file://{}", origin.display());
    let beside = path.0.parent().unwrap();
    git(beside, &["clone", "--quiet", "--filter=blob:none", "--no-checkout", &url, "partial"]);
    let partial = std::fs::canonicalize(beside.join("partial")).unwrap();
    let held = git(&partial, &["count-objects", "-v"]);
    let mut client = Client::join(&path.0).await;
    let thread = start(&mut client, &partial, None).await;

    let reason = diff(&mut client, thread.id).await.unwrap_err();

    assert!(reason.starts_with("Git cannot tell what changed: "), "{reason}");
    assert!(reason.ends_with(PARTIAL), "{reason}");
    assert_eq!(git(&partial, &["count-objects", "-v"]), held, "the clone fetched");
}

/// What a diff that cannot be told in a partial clone says of it, after what Git said.
const PARTIAL: &str = "; the repository is a partial clone, or borrows objects from one, so it may lack what the \
                       comparison needs, and the daemon fetches nothing for a diff";

/// A diff of a partial clone that Git cannot tell for another reason than what the clone lacks says that reason, as
/// Git said it, and that the clone may lack what the comparison needs, rather than only that.
#[tokio::test]
async fn a_partial_clone_whose_diff_fails_for_another_reason_says_what_git_said() {
    let path = SocketPath::new();
    start_daemon(&path, agents());
    let origin = repository(&path, "origin");
    git(&origin, &["config", "uploadpack.allowFilter", "true"]);
    let url = format!("file://{}", origin.display());
    let beside = path.0.parent().unwrap();
    git(beside, &["clone", "--quiet", "--filter=blob:none", &url, "partial"]);
    let partial = std::fs::canonicalize(beside.join("partial")).unwrap();
    let mut client = Client::join(&path.0).await;
    let thread = start(&mut client, &partial, None).await;
    std::fs::write(partial.join(".git/index"), "not an index").unwrap();

    let reason = diff(&mut client, thread.id).await.unwrap_err();

    let said = "Git cannot tell what changed: .git/index: index file smaller than expected";
    assert!(reason.starts_with(said), "{reason}");
    assert!(reason.ends_with(PARTIAL), "{reason}");
}

/// The change of a file that would be longer than the daemon sends of one, 256 KiB, as sent, is not shown, though the
/// file is shorter than that: each line added gains a `+`, and each byte that is not UTF-8 is sent as three.
#[tokio::test]
async fn the_change_of_a_file_too_long_to_send_is_not_shown_though_the_file_is_short() {
    let path = SocketPath::new();
    start_daemon(&path, agents());
    let project = repository(&path, "project");
    let mut client = Client::join(&path.0).await;
    let thread = start(&mut client, &project, None).await;
    let unreadable = [[0xff; 50].as_slice(), b"\n"].concat().repeat(2000);
    std::fs::write(project.join("README.md"), &unreadable).unwrap();
    std::fs::write(project.join("lines.txt"), "x\n".repeat(100_000)).unwrap();
    assert!(unreadable.len() < 256 * 1024 && 2 * 100_000 < 256 * 1024);

    let diff = diff(&mut client, thread.id).await.unwrap();

    let expected = [
        file("README.md", Change::Modified, Some((2000, 1)), Contents::TooLarge),
        file("lines.txt", Change::Untracked, Some((100_000, 0)), Contents::TooLarge),
    ];
    assert_eq!(diff.files, expected);
    assert_eq!(diff.cut, []);
}

/// Each file Git does not track that is binary is read only as far as tells it is, and that is counted in what the
/// daemon reads of a diff, 4 MiB, past which no more is read.
#[tokio::test]
async fn binary_files_are_read_only_as_far_as_tells_they_are_and_that_counts() {
    let path = SocketPath::new();
    start_daemon(&path, agents());
    let project = repository(&path, "project");
    let mut client = Client::join(&path.0).await;
    let thread = start(&mut client, &project, None).await;
    std::fs::create_dir(project.join("pictures")).unwrap();
    for number in 0..600 {
        std::fs::write(project.join(format!("pictures/{number:03}.bin")), [0; 8192]).unwrap();
    }

    let diff = diff(&mut client, thread.id).await.unwrap();

    assert_eq!(diff.cut, [Cut::Long { bytes: 4 * 1024 * 1024, every_file: true }]);
    let binary = diff.files.iter().take_while(|file| file.contents == Contents::Binary).count();
    assert_eq!(binary, 4 * 1024 * 1024 / 8000, "as many files were read as 4 MiB holds of 8,000 bytes");
    assert!(diff.files[binary..].iter().all(|file| file.contents == Contents::Unread));
    assert_eq!(diff.files.len(), 600);
}

/// A diff longer than the daemon reads, 4 MiB, still lists every file Git tracks that changed, with Git's count of its
/// lines, but shows the contents of only those it reached, and says so; and no file Git does not track is read past
/// it.
#[tokio::test]
async fn a_diff_longer_than_the_daemon_reads_lists_every_file_and_says_it_was_cut() {
    let path = SocketPath::new();
    start_daemon(&path, agents());
    let project = repository(&path, "project");
    let before = "the line as it was before\n".repeat(4000);
    for number in 0..30 {
        std::fs::write(project.join(format!("file-{number:02}.txt")), &before).unwrap();
    }
    git(&project, &["add", "."]);
    git(&project, &["commit", "--quiet", "--message", "Files"]);
    let mut client = Client::join(&path.0).await;
    let thread = start(&mut client, &project, None).await;
    let after = "the line as it is now\n".repeat(4000);
    for number in 0..30 {
        std::fs::write(project.join(format!("file-{number:02}.txt")), &after).unwrap();
    }
    std::fs::write(project.join("untracked.txt"), "new\n").unwrap();
    std::fs::write(project.join("untracked.bin"), [0, 1, 2]).unwrap();
    std::fs::write(project.join("untracked-empty.txt"), "").unwrap();

    let diff = diff(&mut client, thread.id).await.unwrap();

    assert_eq!(diff.cut, [Cut::Long { bytes: 4 * 1024 * 1024, every_file: true }]);
    assert_eq!(diff.files.len(), 33);
    assert!(diff.files.iter().take(30).all(|file| file.lines == Some(Lines { added: 4000, removed: 4000 })));
    let shown = diff.files.iter().take_while(|file| matches!(file.contents, Contents::Hunks(_))).count();
    assert!((10..30).contains(&shown), "{shown} files were shown");
    assert!(diff.files[shown..].iter().all(|file| file.contents == Contents::Unread));
    let untracked: Vec<_> = diff.files[30..].iter().map(|file| (file.path.as_str(), &file.contents)).collect();
    let unread = &Contents::Unread;
    assert_eq!(untracked, [("untracked-empty.txt", unread), ("untracked.bin", unread), ("untracked.txt", unread)]);
}

/// No more than 1,000 files Git does not track are listed, and the diff says so.
#[tokio::test]
async fn no_more_than_a_thousand_files_git_does_not_track_are_listed() {
    let path = SocketPath::new();
    start_daemon(&path, agents());
    let project = repository(&path, "project");
    let mut client = Client::join(&path.0).await;
    let thread = start(&mut client, &project, None).await;
    std::fs::create_dir(project.join("many")).unwrap();
    for number in 0..1010 {
        std::fs::write(project.join(format!("many/{number:04}.txt")), "x\n").unwrap();
    }

    let diff = diff(&mut client, thread.id).await.unwrap();

    assert_eq!(diff.cut, [Cut::Untracked { listed: 1000 }]);
    assert_eq!(diff.files.len(), 1000);
    assert_eq!(diff.files[999].path, "many/0999.txt");
}

/// Reading what changed runs nothing the user or the repository set up for Git, not a filter, a program to turn a file
/// into text, a program to show a diff, nor a pager, and it writes nothing of the repository: not its index, and no
/// lock.
#[tokio::test]
async fn reading_what_changed_runs_nothing_the_repository_sets_up_and_writes_nothing() {
    let path = SocketPath::new();
    start_daemon(&path, agents());
    let project = repository(&path, "project");
    std::fs::write(project.join(".gitattributes"), "* filter=mark diff=mark\n").unwrap();
    git(&project, &["add", "."]);
    git(&project, &["commit", "--quiet", "--message", "Attributes"]);
    let ran = folder_beside(&path, "ran");
    let program = |name: &str| format!("touch {}; cat", text(&ran.join(name)));
    for (setting, name) in [
        ("filter.mark.clean", "clean"),
        ("filter.mark.smudge", "smudge"),
        ("filter.mark.process", "process"),
        ("diff.mark.textconv", "textconv"),
        ("diff.mark.command", "command"),
        ("diff.external", "external"),
        ("core.pager", "pager"),
        ("pager.diff", "pager-diff"),
    ] {
        git(&project, &["config", setting, &program(name)]);
    }
    git(&project, &["config", "filter.mark.required", "true"]);
    let mut client = Client::join(&path.0).await;
    let thread = start(&mut client, &project, None).await;
    std::fs::write(project.join("README.md"), "A project, changed\n").unwrap();
    let index = std::fs::read(project.join(".git/index")).unwrap();
    let modified = std::fs::metadata(project.join(".git/index")).unwrap().modified().unwrap();

    let diff = diff(&mut client, thread.id).await.unwrap();

    let changed: Vec<&str> = diff.files.iter().map(|file| file.path.as_str()).collect();
    assert_eq!(changed, ["README.md"]);
    let started: Vec<_> = std::fs::read_dir(&ran).unwrap().map(|entry| entry.unwrap().file_name()).collect();
    assert!(started.is_empty(), "these ran: {started:?}");
    assert_eq!(std::fs::read(project.join(".git/index")).unwrap(), index);
    assert_eq!(std::fs::metadata(project.join(".git/index")).unwrap().modified().unwrap(), modified);
    assert!(!project.join(".git/index.lock").exists());
}

/// A filter the settings name only once the daemon has listed the filters to give no command, and the attributes give
/// every file, never runs, since Git can start nothing while it compares: the file compares as it is on the disk. Here
/// both are named while Git compares the files, which Git holds up to read the attributes of the repository's top, a
/// pipe the test answers.
#[tokio::test]
async fn a_filter_named_in_the_settings_while_git_read_them_never_runs() {
    use std::os::unix::fs::OpenOptionsExt;
    let path = SocketPath::new();
    start_daemon(&path, agents());
    let project = repository(&path, "project");
    let mut client = Client::join(&path.0).await;
    let thread = start(&mut client, &project, None).await;
    std::fs::write(project.join("README.md"), "A project, changed\n").unwrap();
    let attributes = std::ffi::CString::new(project.join(".gitattributes").as_os_str().as_bytes()).unwrap();
    // SAFETY: the path is a C string.
    assert_eq!(unsafe { libc::mkfifo(attributes.as_ptr(), 0o600) }, 0);
    let mark = project.parent().unwrap().join("mark");
    let answered = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let answering = {
        let (project, answered, mark) = (project.clone(), answered.clone(), mark.clone());
        std::thread::spawn(move || {
            let mut named = false;
            while !answered.load(std::sync::atomic::Ordering::Relaxed) {
                let opened = std::fs::OpenOptions::new()
                    .write(true)
                    .custom_flags(libc::O_NONBLOCK)
                    .open(project.join(".gitattributes"));
                match opened {
                    Ok(mut held) if !named => {
                        git(&project, &["config", "filter.late.clean", &format!("touch '{}'; cat", mark.display())]);
                        std::io::Write::write_all(&mut held, b"* filter=late\n").unwrap();
                        named = true;
                    }
                    Ok(_) => {}
                    Err(_) => std::thread::sleep(std::time::Duration::from_millis(5)),
                }
            }
            named
        })
    };

    let said = diff(&mut client, thread.id).await;
    answered.store(true, std::sync::atomic::Ordering::Relaxed);

    assert!(answering.join().unwrap(), "Git never read the attributes");
    let changed: Vec<String> = said.unwrap().files.into_iter().map(|file| file.path).collect();
    assert_eq!(changed, ["README.md"]);
    assert!(!mark.exists(), "the filter ran");
}

/// A file is told by its own name whatever it holds: a quote, a tab, a line break, or bytes that are not UTF-8, which
/// are shown as UTF-8 shows what it cannot read; and its contents are the ones Git gave for that name. A file system
/// that holds names only in UTF-8, as macOS's does, refuses the name that is not, and the others are told apart there.
#[tokio::test]
async fn files_with_any_name_are_told_apart_and_shown_with_their_own_contents() {
    let path = SocketPath::new();
    start_daemon(&path, agents());
    let project = repository(&path, "project");
    let name = |bytes: &[u8]| project.join(std::ffi::OsStr::from_bytes(bytes));
    let mut names: Vec<&[u8]> = Vec::new();
    for bytes in [&b"we\"ird\tna b"[..], b"line\nbreak", b"caf\xe9.txt", b"back\\slash"] {
        match std::fs::write(name(bytes), format!("{} before\n", names.len())) {
            Ok(()) => names.push(bytes),
            Err(error) if error.raw_os_error() == Some(libc::EILSEQ) => {
                eprintln!("not told: this file system holds no file named {bytes:?}: {error}");
            }
            Err(error) => panic!("{bytes:?} could not be made: {error}"),
        }
    }
    assert!(names.len() >= 3, "only {} names were made", names.len());
    git(&project, &["add", "."]);
    git(&project, &["commit", "--quiet", "--message", "Names"]);
    let mut client = Client::join(&path.0).await;
    let thread = start(&mut client, &project, None).await;
    for (number, bytes) in names.iter().enumerate() {
        std::fs::write(name(bytes), format!("{number} after\n")).unwrap();
        std::fs::write(name(&[*bytes, b" new"].concat()), format!("{number} new\n")).unwrap();
    }

    let diff = diff(&mut client, thread.id).await.unwrap();

    let mut expected = Vec::new();
    for (number, bytes) in names.iter().enumerate() {
        let shown = String::from_utf8_lossy(bytes).into_owned();
        let changed = format!("@@ -1 +1 @@\n-{number} before\n+{number} after\n");
        expected.push((shown.clone(), Change::Modified, hunks(&changed)));
        expected.push((format!("{shown} new"), Change::Untracked, hunks(&format!("@@ -0,0 +1 @@\n+{number} new\n"))));
    }
    let mut told: Vec<_> = diff.files.into_iter().map(|file| (file.path, file.change, file.contents)).collect();
    told.sort_by(|a, b| (a.1 == Change::Untracked, &a.0).cmp(&(b.1 == Change::Untracked, &b.0)));
    expected.sort_by(|a, b| (a.1 == Change::Untracked, &a.0).cmp(&(b.1 == Change::Untracked, &b.0)));
    assert_eq!(told, expected);
}

/// A link Git does not track shows where it points, as Git shows a link, never what it points at, which may be outside
/// the repository; a repository of its own in a folder Git does not track is named and not read.
#[tokio::test]
async fn a_link_shows_where_it_points_and_a_repository_within_is_not_read() {
    let path = SocketPath::new();
    start_daemon(&path, agents());
    let project = repository(&path, "project");
    let outside = folder_beside(&path, "outside");
    std::fs::write(outside.join("secret.txt"), "not to be read\n").unwrap();
    let mut client = Client::join(&path.0).await;
    let thread = start(&mut client, &project, None).await;
    std::os::unix::fs::symlink(outside.join("secret.txt"), project.join("link")).unwrap();
    std::os::unix::fs::symlink(&outside, project.join("folder-link")).unwrap();
    let nested = project.join("nested");
    std::fs::create_dir(&nested).unwrap();
    git(&nested, &["init", "--quiet"]);
    std::fs::write(nested.join("inside.txt"), "not to be read either\n").unwrap();

    let diff = diff(&mut client, thread.id).await.unwrap();

    let pointing = |to: &Path| hunks(&format!("@@ -0,0 +1 @@\n+{}\n\\ No newline at end of file\n", text(to)));
    let expected = [
        file("folder-link", Change::Untracked, Some((1, 0)), pointing(&outside)),
        file("link", Change::Untracked, Some((1, 0)), pointing(&outside.join("secret.txt"))),
        file("nested/", Change::Untracked, None, Contents::Repository),
    ];
    assert_eq!(diff.files, expected);
}

/// Measures, rather than checks, how long the daemon takes to read what changed, from the client's asking to its
/// answer, for 5,000 lines changed across 50 files and in one, each line removed beside one added in its place.
/// `bin/measure` runs it, in release.
#[tokio::test]
#[ignore = "a measurement, which bin/measure runs"]
async fn measure_the_time_to_read_what_changed() {
    for files in [50, 1] {
        let path = SocketPath::new();
        start_daemon(&path, agents());
        let project = repository(&path, "project");
        let each = 5000 / files / 2;
        let written = |what: &str| -> String {
            (0..each).map(|line| format!("    let value_{line} = {what}(argument_{line}, \"text\");\n")).collect()
        };
        for number in 0..files {
            std::fs::write(project.join(format!("file-{number:02}.rs")), written("old_function")).unwrap();
        }
        git(&project, &["add", "."]);
        git(&project, &["commit", "--quiet", "--message", "Files"]);
        let mut client = Client::join(&path.0).await;
        let thread = start(&mut client, &project, None).await;
        for number in 0..files {
            std::fs::write(project.join(format!("file-{number:02}.rs")), written("new_function")).unwrap();
        }
        let mut times = Vec::new();
        for _ in 0..20 {
            let asked = std::time::Instant::now();
            let diff = diff(&mut client, thread.id).await.unwrap();
            times.push(asked.elapsed());
            assert_eq!(diff.files.len(), files);
        }
        times.sort();
        let across = if files == 1 { "in one file".to_owned() } else { format!("across {files} files") };
        println!("The daemon, for 5,000 lines changed {across}:");
        println!(
            "  asked to answered                          20 times, median {:>10.2?}, worst {:>10.2?}",
            times[10], times[19]
        );
    }
}
