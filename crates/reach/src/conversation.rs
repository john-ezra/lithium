//! The check: a conversation through the interface with the daemon's built-in test agent, in a thread started in a
//! new worktree of a repository, whose terminal is opened, with a stand-in for the user's shell, and come back to, and
//! whose changes it then shows; and, where the Agent SDK is installed, another with Claude, through its adapter and
//! the SDK, with a stand-in for `claude`; every program in them observed, the `git` the daemon runs among them, and
//! everything they reached judged.

use crate::terminal::Terminal;
use lithium_protocol::{
    Answer, Delivery, Hello, Home, ItemKind, ItemState, TaskStatus, Thread, ThreadId, Writer, decode,
    temporary_path_for_sockets,
};
use lithium_reach::shell_stand_in::{EXIT, HEARD, PROMPT};
use lithium_reach::stand_in::{
    ASK_WHAT_TO_DELEGATE_TO, CALL_A_TOOL, DELEGATE, DELEGATED, RAN, REFUSED, RESUMED, STOPPED, TOLD,
    WAIT as WAIT_TO_BE_INTERRUPTED, WAITING,
};
use lithium_reach::{Address, Allowed, Observation, Observed, Places, Reach, Reached};
use std::cell::{OnceCell, RefCell};
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

/// The longest any step may take: far more than any takes, so a slow machine never fails the check.
const WAIT: Duration = Duration::from_secs(10);

/// The message the conversation sends.
const MESSAGE: &str = "Hello";

/// What the bar says of a thread yet to start in the project of the thread's folder, which the daemon titles by the
/// folder's name.
const NEW_THREAD: &str = "new thread · folder";

/// One program's part in the conversation.
struct Run {
    name: &'static str,
    observation: Observation,
    /// What it must have been seen to do.
    expected: Vec<Expected>,
}

/// Something a program must be seen to do in the conversation, so that an observer that sees nothing cannot pass.
#[derive(Debug, PartialEq, Eq)]
enum Expected {
    Connect(PathBuf),
    /// Open the file at this path.
    Open(PathBuf),
    /// Start the program by this name.
    Start(PathBuf),
}

impl Expected {
    fn seen_in(&self, reaches: &[Reached]) -> bool {
        reaches.iter().any(|reached| match (self, &reached.reach) {
            (Self::Connect(name), Reach::Address { call: "connect", address: Address::Unix(path) })
            | (Self::Start(name), Reach::Exec { path }) => path.written == *name,
            (Self::Open(file), Reach::Open { path }) => path.leads_to == *file,
            _ => false,
        })
    }
}

impl fmt::Display for Expected {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Connect(socket) => write!(formatter, "connect to the socket at {}", socket.display()),
            Self::Open(file) => write!(formatter, "open {}", file.display()),
            Self::Start(program) => write!(formatter, "start {}", program.display()),
        }
    }
}

/// What `run` was not seen to do that it must have done.
fn missing(run: &Run) -> Vec<&Expected> {
    run.expected.iter().filter(|expected| !expected.seen_in(&run.observation.reaches)).collect()
}

pub fn check(daemon: &Path, interface: &Path, stand_in: &Path, shell: &Path) -> ExitCode {
    let scratch = match Scratch::new() {
        Ok(scratch) => scratch,
        Err(error) => return failed(format!("cannot make a directory to run in: {error}")),
    };
    let places = match places(&scratch, daemon, interface) {
        Ok(places) => places,
        Err(error) => return failed(error),
    };
    let daemon_runs = match DaemonRuns::new(&scratch, &places, shell) {
        Ok(daemon_runs) => daemon_runs,
        Err(error) => return failed(error),
    };
    let claude = match Claude::installed(&daemon_runs, stand_in) {
        Ok(claude) => claude,
        Err(error) => return failed(error),
    };
    let allowed = match allowed(&places, &daemon_runs, claude.as_ref()) {
        Ok(allowed) => allowed,
        Err(error) => return failed(error),
    };
    let log = scratch.0.join("daemon.log");
    let runs = RefCell::new(Vec::new());
    let mut conversation = converse_with_the_test_agent(&places, &daemon_runs, &log, &runs);
    if let (Ok(others), Some(claude)) = (&conversation, &claude) {
        conversation =
            converse_with_claude(&places, &daemon_runs, claude, others, &log, &runs).map(|()| others.clone());
    }

    println!("lithium-reach: what each program reached in the conversations, in the order first reached:");
    let mut breaches = Vec::new();
    let mut unseen = Vec::new();
    let runs = runs.into_inner();
    for run in &runs {
        println!("  {}", run.name);
        if let Some(Reached { by, reach }) = &run.observation.ended_at {
            println!("    ended by the observer, before the kernel ran it, at: {}: {reach}", program(by.as_deref()));
        }
        for (by, reaches) in by_program(&run.observation.reaches) {
            println!("    {}", program(by));
            for reach in reaches {
                println!("      {reach}");
            }
        }
        breaches.extend(allowed.breaches(&run.observation.reaches).into_iter().map(|breach| (run.name, breach)));
        // What a conversation that did not happen did not do proves nothing.
        if conversation.is_ok() {
            unseen.extend(missing(run).into_iter().map(|expected| (run.name, expected)));
        }
    }
    if let Err(error) = &conversation {
        let log = std::fs::read_to_string(&log).unwrap_or_default();
        eprintln!("lithium-reach: FAILED: the conversation failed: {error}\nthe daemon's log:\n{log}");
    }
    if conversation.is_ok() && breaches.is_empty() && unseen.is_empty() {
        println!("lithium-reach: every file opened, every socket made, and every address reached is allowed");
        if claude.is_none() {
            println!(
                "lithium-reach: NOT OBSERVED: what Claude's adapter reaches, since the Agent SDK is not installed \
                 in {}; `(cd adapters/claude && npm ci)` installs it",
                adapter_directory().display()
            );
            return ExitCode::from(3);
        }
        return ExitCode::SUCCESS;
    }
    if !unseen.is_empty() {
        eprintln!("lithium-reach: FAILED: the observer did not see what the programs must have done:");
        for (name, expected) in unseen {
            eprintln!("  {name}: {expected}");
        }
    }
    if !breaches.is_empty() {
        eprintln!("lithium-reach: FAILED: the programs reached what they are not allowed to:");
        for (name, breach) in breaches {
            eprintln!("  {name}: {}: {breach}", program(breach.by.as_deref()));
        }
        eprintln!("The rules are in crates/reach/src/allowed.rs.");
    }
    ExitCode::FAILURE
}

/// What the programs may reach, run where `places` says: the rules, with every program the conversations run besides
/// the daemon and the interface, as the daemon finds each, and the daemon's `git`, which they do not fence.
fn allowed(places: &Places, daemon_runs: &DaemonRuns, claude: Option<&Claude>) -> Result<Allowed, String> {
    let canonical = |path: &Path| std::fs::canonicalize(path).map_err(|error| format!("{}: {error}", path.display()));
    let mut programs = places.programs.clone();
    programs.extend([canonical(&daemon_runs.shell)?, canonical(&daemon_runs.silent)?]);
    if let Some(claude) = claude {
        programs.extend([canonical(&claude.node)?, canonical(&claude.claude)?, adapter_directory()]);
    }
    let git = vec![canonical(&daemon_runs.git)?, daemon_runs.git_programs.clone()];
    Ok(Allowed::new(Places { programs, git, ..places.clone() }))
}

/// Each program that made any of `reaches`, and what it reached, each once, in the order first reached.
fn by_program(reaches: &[Reached]) -> Vec<(Option<&Path>, Vec<&Reach>)> {
    let mut programs: Vec<(Option<&Path>, Vec<&Reach>)> = Vec::new();
    for Reached { by, reach } in reaches {
        let by = by.as_deref();
        let at = match programs.iter().position(|(program, _)| *program == by) {
            Some(at) => at,
            None => {
                programs.push((by, Vec::new()));
                programs.len() - 1
            }
        };
        if !programs[at].1.contains(&reach) {
            programs[at].1.push(reach);
        }
    }
    programs
}

/// How the report names the program `by`.
fn program(by: Option<&Path>) -> String {
    by.map_or_else(|| "a program the observer could not name".to_owned(), |by| by.display().to_string())
}

fn failed(error: String) -> ExitCode {
    eprintln!("lithium-reach: FAILED: {error}");
    ExitCode::FAILURE
}

fn places(scratch: &Scratch, daemon: &Path, interface: &Path) -> Result<Places, String> {
    let home = std::env::var_os("HOME").ok_or("HOME is not set, so the home directory is unknown")?;
    let canonical = |path: &Path| std::fs::canonicalize(path).map_err(|error| format!("{}: {error}", path.display()));
    let folder = scratch.0.join("folder");
    std::fs::create_dir(&folder).map_err(|error| format!("cannot make the thread's folder: {error}"))?;
    let socket = scratch.0.join(SOCKET);
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(socket.parent().expect("the socket is in a directory of its own"))
        .map_err(|error| format!("cannot make the socket's directory: {error}"))?;
    Ok(Places {
        home: canonical(Path::new(&home))?,
        lithium: Home::at(scratch.0.join("lithium")),
        socket,
        folder,
        programs: vec![canonical(daemon)?, canonical(interface)?],
        libraries: vec![opentui_library(interface)?],
        git: Vec::new(),
    })
}

/// The folder the `interface` finds OpenTUI's library in, as its build names it, a relative folder taken from the
/// interface's own, with every link in its path resolved, as the loader takes it.
fn opentui_library(interface: &Path) -> Result<PathBuf, String> {
    let folder = Path::new(env!("LITHIUM_OPENTUI_LIBRARY_DIR"));
    let interface = std::fs::canonicalize(interface).map_err(|error| format!("{}: {error}", interface.display()))?;
    // An absolute folder takes the place of the interface's in the join.
    let folder = interface.parent().expect("a program is a file in a folder").join(folder);
    std::fs::canonicalize(&folder).map_err(|error| format!("{}: {error}", folder.display()))
}

/// Holds the conversation with the daemon's built-in test agent, recording each program's run in `runs` as it ends, or,
/// if the conversation fails, once it has been ended, so that what each reached is judged either way. It starts a
/// thread in a new worktree of the folder's repository, from the branch the daemon lists as the folder's, on the branch
/// the daemon names, sends a message, and waits for the turn that answers it to end; opens the thread's terminal, types a line into its shell, and goes back to the thread, leaving the shell running as the interface quits; starts the interface again,
/// comes back to the terminal, which shows the line the shell heard, and ends the shell. Then it changes a file of the
/// worktree and adds two Git does not track, a file and a link, starts the daemon again, opens the thread, which the
/// daemon reads back, shows what changed in its folder, which the daemon reads with `git` and by reading the files Git
/// does not track, and deletes the thread from the list, which leaves the worktree as it was. Its result is the
/// thread's id.
fn converse_with_the_test_agent(
    places: &Places,
    daemon_runs: &DaemonRuns,
    log: &Path,
    runs: &RefCell<Vec<Run>>,
) -> Result<String, String> {
    let [daemon, interface] = places.programs.as_slice() else { unreachable!("the places name both programs") };
    let reply_ends = lithiumd::REPLY.split_whitespace().last().expect("the reply has words");
    let connects = || vec![Expected::Connect(places.socket.clone())];

    let first = Running::new("lithiumd, first run", start_daemon(places, daemon, daemon_runs, log)?, runs);
    first.until_it_answers(&places.socket)?;
    let (starting, mut terminal) =
        start_interface(places, interface, &["--agent".as_ref(), "test".as_ref(), places.folder.as_os_str()])?;
    let starting = Running::new("lithium, starting a thread and sending a message", starting, runs);
    // The bar names the project of the new thread, and says it is idle after it, once the interface has connected.
    terminal.wait_for(NEW_THREAD, WAIT)?;
    terminal.wait_for("idle", WAIT)?;
    let file = ThreadFile::new(&places.lithium.userdata(), &[]);
    // The thread starts in a new worktree, on a branch the daemon names, as the branch is left empty, from the branch
    // the folder is on, as the strip names it once the daemon has read it, chosen among the branches the daemon lists,
    // which the first message waits for. Choosing gives the message box the keyboard.
    terminal.wait_for("main", WAIT)?;
    terminal.type_keys(CONTROL_G).map_err(|error| format!("cannot type into the interface: {error}"))?;
    terminal.wait_for("worktree on branch", WAIT)?;
    terminal.type_keys(ALT_G).map_err(|error| format!("cannot type into the interface: {error}"))?;
    terminal.wait_for("current", WAIT)?;
    terminal.type_keys(b"\r").map_err(|error| format!("cannot type into the interface: {error}"))?;
    send(&mut terminal, MESSAGE)?;
    terminal.wait_for(reply_ends, WAIT)?;
    file.wait_until("the end of its turn", |thread| turns_ended(thread) == 1)?;
    // The thread's terminal, whose shell prompts and hears a line, and goes on running once the interface is back on
    // the thread, which says it does. What the terminal shows is read from the screen, as the interface redraws only
    // what changed.
    let heard = format!("{HEARD}{TYPED}");
    terminal.type_keys(CONTROL_BRACKET).map_err(|error| format!("cannot type into the interface: {error}"))?;
    terminal.wait_until_shown(PROMPT.trim_end(), WAIT)?;
    send(&mut terminal, TYPED)?;
    terminal.wait_until_shown(&heard, WAIT)?;
    terminal.type_keys(CONTROL_BRACKET).map_err(|error| format!("cannot type into the interface: {error}"))?;
    terminal.wait_until_shown("terminal open", WAIT)?;
    terminal.type_keys(CONTROL_C).map_err(|error| format!("cannot type into the interface: {error}"))?;
    starting.finish(connects())?;
    let (thread, kept) = file.found()?;

    // The interface again, which finds the terminal running, and shows what it showed before the interface quit.
    let (coming_back, mut terminal) = start_interface(places, interface, &["--thread".as_ref(), thread.as_ref()])?;
    let coming_back =
        Running::new("lithium, coming back to the thread's terminal and ending its shell", coming_back, runs);
    terminal.wait_until_shown("terminal open", WAIT)?;
    terminal.type_keys(CONTROL_BRACKET).map_err(|error| format!("cannot type into the interface: {error}"))?;
    terminal.wait_until_shown(&heard, WAIT)?;
    send(&mut terminal, EXIT)?;
    terminal.wait_until_shown("shell exited", WAIT)?;
    // The shell has exited, so the terminal takes no more keys, and the interface quits on this one.
    terminal.type_keys(CONTROL_C).map_err(|error| format!("cannot type into the interface: {error}"))?;
    coming_back.finish(connects())?;
    first.signal(libc::SIGTERM)?;
    // Each run starts `git`: the first to make the worktree, and each to read where the thread's folder stands.
    let keeps = || vec![Expected::Open(kept.clone()), Expected::Start(daemon_runs.git.clone())];
    let terminal_runs = [Expected::Open("/dev/ptmx".into()), Expected::Start(daemon_runs.shell.clone())];
    first.finish(keeps().into_iter().chain(terminal_runs).collect())?;
    let exchange = [Turn { message: MESSAGE, items: vec![said(lithiumd::REPLY)] }];
    file.holds(&exchange)?;
    let worktree = places.lithium.worktrees().join("folder").join(BRANCH);
    if !worktree.join(README).is_file() {
        return Err(format!("the thread's worktree is not at {}, with the repository's commit", worktree.display()));
    }
    let changing = |error: std::io::Error| format!("cannot change the thread's worktree: {error}");
    std::fs::write(worktree.join(README), CHANGED).map_err(changing)?;
    std::fs::write(worktree.join(NOTES), "Notes\n").map_err(changing)?;
    std::os::unix::fs::symlink(NOTES, worktree.join(LINK)).map_err(changing)?;

    let second = Running::new("lithiumd, second run", start_daemon(places, daemon, daemon_runs, log)?, runs);
    second.until_it_answers(&places.socket)?;
    let (opening, mut terminal) = start_interface(places, interface, &["--thread".as_ref(), thread.as_ref()])?;
    let opening =
        Running::new("lithium, opening the thread again, showing what changed, and deleting it", opening, runs);
    // Each word of the reply, in order, as the interface draws it from the thread the daemon read back.
    for word in drawn_words(lithiumd::REPLY) {
        terminal.wait_for(&word, WAIT)?;
    }
    // The list of files, then the change of the first, the one Git tracks. Each is drawn where the view, as it says
    // the changes are being read, left the screen empty, so it is drawn whole, where text drawn over other text is
    // drawn only where it differs.
    terminal.type_keys(CONTROL_O).map_err(|error| format!("cannot type into the interface: {error}"))?;
    terminal.wait_for(LINK, WAIT)?;
    terminal.wait_for(CHANGED.trim_end(), WAIT)?;
    // The list, from the changes, as ctrl+t shows it from there.
    terminal.type_keys(CONTROL_T).map_err(|error| format!("cannot type into the interface: {error}"))?;
    // The thread's row, chosen, which shows only once the daemon has listed its threads, as it may after the thread
    // has opened, the list being asked for after the thread is.
    terminal.wait_for("› idle", WAIT)?;
    terminal.type_keys(b"d").map_err(|error| format!("cannot type into the interface: {error}"))?;
    // Drawn only once the key that confirms acts.
    terminal.wait_for("ctrl+y delete", WAIT)?;
    terminal.type_keys(CONTROL_Y).map_err(|error| format!("cannot type into the interface: {error}"))?;
    // Drawn only once the daemon has answered that the thread is deleted, which it does once its file is gone.
    terminal.wait_for("Deleted “", WAIT)?;
    if std::fs::symlink_metadata(&kept).is_ok() {
        return Err(format!("{} was still there once the daemon said its thread was deleted", kept.display()));
    }
    if !worktree.join(README).is_file() {
        return Err(format!("the thread's worktree at {} went with the thread", worktree.display()));
    }
    terminal.type_keys(CONTROL_C).map_err(|error| format!("cannot type into the interface: {error}"))?;
    opening.finish(connects())?;
    second.signal(libc::SIGTERM)?;
    second.finish(keeps())?;
    Ok(thread)
}

/// Holds a conversation with Claude, in a thread of its own beside `others`, through `claude`'s adapter and the SDK,
/// with the stand-in for `claude`, in which each turn takes a path the daemon takes with Claude: a tool call the user
/// allows, one the user denies, and a turn the user interrupts. Then the daemon is started again, and a message sent
/// in the thread is answered by a new adapter in the session it resumes.
fn converse_with_claude(
    places: &Places,
    daemon_runs: &DaemonRuns,
    claude: &Claude,
    others: &str,
    log: &Path,
    runs: &RefCell<Vec<Run>>,
) -> Result<(), String> {
    let [daemon, interface] = places.programs.as_slice() else { unreachable!("the places name both programs") };
    let connects = || vec![Expected::Connect(places.socket.clone())];

    let started = Running::new("lithiumd, with Claude", start_daemon(places, daemon, daemon_runs, log)?, runs);
    started.until_it_answers(&places.socket)?;
    let (starting, mut terminal) =
        start_interface(places, interface, &["--agent".as_ref(), "claude".as_ref(), places.folder.as_os_str()])?;
    let starting =
        Running::new("lithium, holding turns with Claude: answered, denied, and interrupted", starting, runs);
    terminal.wait_for(NEW_THREAD, WAIT)?;
    terminal.wait_for("idle", WAIT)?;
    let file = ThreadFile::new(&places.lithium.userdata(), &[others]);
    for (turn, answer) in [(1, CONTROL_Y), (2, CONTROL_N)] {
        send(&mut terminal, CALL_A_TOOL)?;
        file.wait_until("a request for permission", |thread| answered(thread) == turn - 1 && asks(thread))?;
        file.answer(&mut terminal, answer, |thread| answered(thread) == turn)?;
        file.wait_until("the end of its turn", |thread| turns_ended(thread) == turn)?;
    }
    send(&mut terminal, WAIT_TO_BE_INTERRUPTED)?;
    let began = |thread: &Thread| thread.items.iter().any(|item| item.text == WAITING);
    file.wait_until("the stand-in's reply begun", |thread| turns_ended(thread) == 2 && began(thread))?;
    file.press_until(&mut terminal, ESCAPE, "the end of its turn, interrupted", |thread| turns_ended(thread) == 3)?;
    send(&mut terminal, ASK_WHAT_TO_DELEGATE_TO)?;
    file.wait_until("the end of its turn", |thread| turns_ended(thread) == 4)?;
    send(&mut terminal, DELEGATE)?;
    file.wait_until("the end of its turn, and of the turn the task's end woke", |thread| turns_ended(thread) == 6)?;
    terminal.type_keys(CONTROL_C).map_err(|error| format!("cannot type into the interface: {error}"))?;
    starting.finish(connects())?;
    started.signal(libc::SIGTERM)?;
    let (thread, kept) = file.found()?;
    let adapter = || {
        vec![
            Expected::Start(claude.node.clone()),
            Expected::Open(claude.sdk.clone()),
            Expected::Start(claude.claude.clone()),
            Expected::Open(kept.clone()),
        ]
    };
    started.finish(adapter())?;

    let resumed =
        Running::new("lithiumd, with Claude, second run", start_daemon(places, daemon, daemon_runs, log)?, runs);
    resumed.until_it_answers(&places.socket)?;
    let (opening, mut terminal) = start_interface(places, interface, &["--thread".as_ref(), thread.as_ref()])?;
    let opening = Running::new("lithium, opening the thread on Claude again and sending a message", opening, runs);
    terminal.wait_for("idle", WAIT)?;
    send(&mut terminal, MESSAGE)?;
    file.wait_until("the end of its turn", |thread| turns_ended(thread) == 7)?;
    terminal.type_keys(CONTROL_C).map_err(|error| format!("cannot type into the interface: {error}"))?;
    opening.finish(connects())?;
    resumed.signal(libc::SIGTERM)?;
    resumed.finish(adapter())?;
    let woken = woken(&file.read()?)?;
    file.holds(&[
        Turn { message: CALL_A_TOOL, items: vec![called(ItemState::Complete), asked(Answer::Allow), said(RAN)] },
        Turn { message: CALL_A_TOOL, items: vec![called(ItemState::Failed), asked(Answer::Deny), said(REFUSED)] },
        // The stand-in says it stopped only once the SDK's request to stop reaches it, which an interrupt the daemon
        // gave up waiting on never does.
        Turn { message: WAIT_TO_BE_INTERRUPTED, items: vec![said(WAITING), said(STOPPED), interrupted()] },
        Turn { message: ASK_WHAT_TO_DELEGATE_TO, items: vec![called(ItemState::Complete), said(DELEGATES_TO)] },
        Turn { message: DELEGATE, items: vec![called(ItemState::Complete), said(DELEGATED)] },
        Turn { message: &woken, items: vec![said(TOLD)] },
        Turn { message: MESSAGE, items: vec![said(RESUMED)] },
    ])
}

/// The message the daemon woke `thread` with once the task it delegated ended, which must have completed.
fn woken(thread: &Thread) -> Result<String, String> {
    let task = thread.task(1).ok_or("the thread holds no delegated task")?;
    let Some(Delivery::Wake(message)) = task.delivered else { return Err("the task's end woke no turn".into()) };
    if task.ended.as_ref().map(|ended| ended.status) != Some(TaskStatus::Completed) {
        return Err(format!("the delegated task did not complete, but ended as {:?}", task.ended));
    }
    let message = thread.items.iter().find(|item| item.id == message).ok_or("the wake is not in the thread")?;
    Ok(message.text.clone())
}

/// What the stand-in for `claude` replies once the daemon's tool, which it calls through the bridge, has named the
/// agents of the user's accounts with the daemon in the check, which are its own, and not its built-in test agent.
const DELEGATES_TO: &str = "This thread can delegate to: claude, antigravity, codex";

/// What the interface quits on and shows the list by, and the keys that allow a request, deny it, and interrupt a
/// turn, that show, on a new thread's page, the branches, and choose to start it in a new worktree, that open a
/// thread's terminal and go back from it, and that show what changed in a thread's folder.
const CONTROL_C: &[u8] = b"\x03";
const CONTROL_BRACKET: &[u8] = b"\x1d";
const CONTROL_G: &[u8] = b"\x07";
const CONTROL_O: &[u8] = b"\x0f";
const CONTROL_T: &[u8] = b"\x14";
const CONTROL_Y: &[u8] = b"\x19";
const CONTROL_N: &[u8] = b"\x0e";
const ESCAPE: &[u8] = b"\x1b";
const ALT_G: &[u8] = b"\x1bg";

/// Types `message` into the interface's message box, and sends it.
fn send(terminal: &mut Terminal, message: &str) -> Result<(), String> {
    terminal.type_keys(format!("{message}\r").as_bytes()).map_err(|error| format!("cannot type: {error}"))
}

/// How many turns of `thread` have ended: each a message opened, but the one that runs.
fn turns_ended(thread: &Thread) -> usize {
    let opened = thread.items.iter().filter(|item| item.kind == ItemKind::UserMessage).count();
    opened.saturating_sub(usize::from(thread.running_turn.is_some()))
}

/// Whether a request for permission in `thread` asks, unanswered.
fn asks(thread: &Thread) -> bool {
    thread
        .items
        .iter()
        .any(|item| item.state == ItemState::Open && item.request.as_ref().is_some_and(|asked| asked.answer.is_none()))
}

/// How many requests for permission in `thread` the user has answered.
fn answered(thread: &Thread) -> usize {
    thread.items.iter().filter(|item| item.request.as_ref().is_some_and(|asked| asked.answer.is_some())).count()
}

/// What the conversation types into the shell of its thread's terminal.
const TYPED: &str = "hello";

/// The branch the daemon names the worktree of the conversation's thread.
const BRANCH: &str = "lithium-1";

/// The one file of the repository the conversation's thread works in.
const README: &str = "README.md";

/// What the thread's worktree's README holds once changed.
const CHANGED: &str = "Changed in the worktree\n";

/// The files the conversation adds to the thread's worktree, which Git does not track: a file, and a link to it.
const NOTES: &str = "notes.txt";
const LINK: &str = "notes-link";

/// How the daemon runs in both conversations: with a `PATH` on which every program it starts is found first where the
/// check put it, `git` among them; with settings for `git` of the check's own in place of the user's and the
/// system's, so that what `git` reaches, and so the check, is the same whatever the user's settings are; and with the
/// check's stand-in for the user's shell as its `SHELL`, so that a thread's terminal runs none of the user's; with
/// the test agent chosen to write what the user's provider would, a thread's title and a worktree's branch's name,
/// which it cannot; and with `false` in place of `codex` and `agy`, which the daemon starts to ask for the user's
/// usage limits once a client follows its list, and of `node` where the Agent SDK is not installed, so that no
/// provider's program runs but the stand-in for `claude`.
struct DaemonRuns {
    /// The directory first on the daemon's `PATH`, where the check puts the programs the daemon starts.
    bin: PathBuf,
    path: OsString,
    /// `git`, by the name the daemon starts it by, the first on its `PATH`.
    git: PathBuf,
    /// Where `git` keeps the programs it starts itself.
    git_programs: PathBuf,
    /// What the daemon starts as `codex` and as `agy`, and as `node` where the Agent SDK is not installed, which ends
    /// at once, saying nothing.
    silent: PathBuf,
    /// The directory of the settings `git` is given in place of the user's, and of the files they name.
    settings: PathBuf,
    /// The stand-in for the user's shell, as the daemon's `SHELL` names it.
    shell: PathBuf,
}

impl DaemonRuns {
    /// How the daemon runs, with the first `git` on `PATH` put first on its own, `shell` as its `SHELL`, and the
    /// thread's folder at `places` made a repository.
    fn new(scratch: &Scratch, places: &Places, shell: &Path) -> Result<Self, String> {
        let here = std::env::current_dir().map_err(|error| format!("cannot learn the working directory: {error}"))?;
        let found = std::env::var_os("PATH").and_then(|path| first_on(&path, "git", &here));
        let found = found.ok_or("no `git` is on PATH, and the daemon runs it")?;
        let silent = std::env::var_os("PATH").and_then(|path| first_on(&path, "false", &here));
        let silent = silent.ok_or("no `false` is on PATH, which the daemon is to run as `codex` and `agy`")?;
        let bin = scratch.0.join("bin");
        std::fs::create_dir(&bin).map_err(|error| format!("cannot make a directory for PATH: {error}"))?;
        let path = std::env::var_os("PATH").unwrap_or_default();
        let path = std::env::join_paths(std::iter::once(bin.clone()).chain(std::env::split_paths(&path)))
            .map_err(|error| format!("cannot make the daemon's PATH: {error}"))?;
        let settings = scratch.0.join("git");
        let made = std::fs::create_dir(&settings).and_then(|()| {
            for empty in ["ignore", "attributes"] {
                std::fs::write(settings.join(empty), "")?;
            }
            let named = |file: &str| settings.join(file).display().to_string();
            let config = format!(
                "[user]\n\tname = Lithium\n\temail = check@lithium.invalid\n\
                 [core]\n\texcludesFile = {}\n\tattributesFile = {}\n",
                named("ignore"),
                named("attributes"),
            );
            std::fs::write(settings.join("config"), config)
        });
        made.map_err(|error| format!("cannot write the settings for git: {error}"))?;
        let writer = Writer { agent: "test".to_owned(), model: None, options: Default::default() };
        let state = places.lithium.userdata();
        let chosen = std::fs::create_dir(places.lithium.path())
            .and_then(|()| std::fs::DirBuilder::new().mode(0o700).create(&state))
            .and_then(|()| std::fs::write(state.join("writer.json"), serde_json::to_vec(&writer)?));
        chosen.map_err(|error| format!("cannot choose who writes for the daemon: {error}"))?;
        let shell = std::fs::canonicalize(shell).map_err(|error| format!("{}: {error}", shell.display()))?;
        let (git, git_programs) = (PathBuf::new(), PathBuf::new());
        let mut runs = Self { bin, path, git, git_programs, silent: silent.clone(), settings, shell };
        runs.git = runs.put(&found, "git")?;
        for provider in ["codex", "agy"] {
            runs.put(&silent, provider)?;
        }
        runs.git_programs = PathBuf::from(runs.git_says(&places.folder, &["--exec-path"])?.trim_end());
        repository(&runs, &places.folder)?;
        Ok(runs)
    }

    /// Puts `program` first on the daemon's `PATH` as `name`, and returns its path there.
    fn put(&self, program: &Path, name: &str) -> Result<PathBuf, String> {
        std::os::unix::fs::symlink(program, self.bin.join(name))
            .map(|()| self.bin.join(name))
            .map_err(|error| format!("cannot put {name} on the daemon's PATH: {error}"))
    }

    /// The environment that gives `git` the check's own settings in place of the user's and the system's.
    fn git_settings(&self) -> [(&'static str, OsString); 3] {
        [
            ("GIT_CONFIG_GLOBAL", self.settings.join("config").into_os_string()),
            ("GIT_CONFIG_NOSYSTEM", "1".into()),
            ("GIT_ATTR_NOSYSTEM", "1".into()),
        ]
    }

    /// What `git` prints, run unobserved in `folder` with `args`, with the check's settings and nothing else of the
    /// check's environment but its `PATH`; it must succeed.
    fn git_says(&self, folder: &Path, args: &[&str]) -> Result<String, String> {
        let mut git = Command::new(&self.git);
        git.env_clear().envs(std::env::var_os("PATH").map(|path| ("PATH", path))).envs(self.git_settings());
        git.arg("-C").arg(folder).args(args).stdin(Stdio::null()).stderr(Stdio::null());
        let output = git.output().map_err(|error| format!("cannot run git: {error}"))?;
        let said = String::from_utf8(output.stdout).map_err(|_| "git printed what is not UTF-8")?;
        match output.status.success() {
            true => Ok(said),
            false => Err(format!("git {} ended with {}", args.join(" "), output.status)),
        }
    }
}

/// Makes `folder` a repository on `main` with one commit, holding [`README`], as a project is.
fn repository(runs: &DaemonRuns, folder: &Path) -> Result<(), String> {
    runs.git_says(folder, &["init", "--quiet", "--initial-branch=main"])?;
    std::fs::write(folder.join(README), "A project.\n").map_err(|error| format!("cannot write {README}: {error}"))?;
    runs.git_says(folder, &["add", README])?;
    runs.git_says(folder, &["commit", "--quiet", "--message", "Begin"]).map(drop)
}

/// The conversation with Claude, where the Agent SDK is installed at the version its lockfile pins.
struct Claude {
    /// Node, by the name the daemon starts it by, the first `node` on its `PATH`.
    node: PathBuf,
    /// The stand-in for `claude`, by the name the daemon finds it by, the first on its `PATH`.
    claude: PathBuf,
    /// The SDK's entry, which Node must be seen to open.
    sdk: PathBuf,
}

/// The Agent SDK's package, in the adapter's directory.
const SDK: &str = "node_modules/@anthropic-ai/claude-agent-sdk";

/// The directory of the daemon's adapter, without any `..` or link in its path where it can be followed.
fn adapter_directory() -> PathBuf {
    let adapter = lithiumd::claude_adapter().expect("the check can learn where its own program is");
    let directory = adapter.parent().expect("the adapter is a file in a directory");
    std::fs::canonicalize(directory).unwrap_or_else(|_| directory.to_owned())
}

impl Claude {
    /// The conversation with Claude, with `stand_in` for `claude` and the first `node` on `PATH`, put first on the
    /// `PATH` the daemon `runs` with, or `None` where the SDK is not installed, with `false` put there as `node`
    /// instead, since the daemon starts the adapter to ask for the user's usage limits in any conversation. Installed
    /// at another version than its lockfile pins, it is not the SDK to observe.
    fn installed(runs: &DaemonRuns, stand_in: &Path) -> Result<Option<Self>, String> {
        let directory = adapter_directory();
        if pinned_sdk(&directory)?.is_none() {
            runs.put(&runs.silent, "node")?;
            return Ok(None);
        }
        let here = std::env::current_dir().map_err(|error| format!("cannot learn the working directory: {error}"))?;
        let found = std::env::var_os("PATH").and_then(|path| first_on(&path, "node", &here));
        let node = found.ok_or("the Agent SDK is installed, but no `node` is on PATH to run its adapter")?;
        let canonical =
            |path: &Path| std::fs::canonicalize(path).map_err(|error| format!("{}: {error}", path.display()));
        let (node, claude) = (runs.put(&node, "node")?, runs.put(&canonical(stand_in)?, "claude")?);
        Ok(Some(Self { node, claude, sdk: canonical(&directory.join(SDK))?.join("sdk.mjs") }))
    }
}

/// The version of the Agent SDK installed in the adapter's `directory`, or `None` if none is. Installed at another
/// version than its lockfile pins, it is not the SDK to observe; and without the lockfile, which installing it needs,
/// whatever is installed, the check fails.
fn pinned_sdk(directory: &Path) -> Result<Option<String>, String> {
    let lock = directory.join("package-lock.json");
    let locked = std::fs::read_to_string(&lock).map_err(|error| format!("cannot read {}: {error}", lock.display()))?;
    let locked = version(&locked, &["packages", SDK, "version"])
        .ok_or_else(|| format!("{} pins no version of the Agent SDK", lock.display()))?;
    let package = directory.join(SDK).join("package.json");
    let installed = match std::fs::read_to_string(&package) {
        Ok(text) => version(&text, &["version"]),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("cannot read {}: {error}", package.display())),
    };
    if installed.as_ref() != Some(&locked) {
        return Err(format!(
            "the Agent SDK installed in {} is not the version its lockfile pins, {locked}; \
             `(cd adapters/claude && npm ci)` installs that",
            directory.display(),
        ));
    }
    Ok(installed)
}

/// The string at `at` in the JSON `text`, if it is one.
fn version(text: &str, at: &[&str]) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    at.iter().try_fold(&value, |value, key| value.get(key))?.as_str().map(str::to_owned)
}

/// The first executable file called `name` in a folder on `path`, a folder named relatively taken from `here`.
fn first_on(path: &OsStr, name: &str, here: &Path) -> Option<PathBuf> {
    std::env::split_paths(path).map(|folder| here.join(folder).join(name)).find(|program| is_executable(program))
}

fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|file| file.is_file() && file.permissions().mode() & 0o111 != 0)
}

/// The words of the Markdown `text` as they are drawn: without the marks that make them bold, and without the
/// marks that begin each point of a list, which are drawn otherwise.
fn drawn_words(text: &str) -> Vec<String> {
    text.split_whitespace().map(|word| word.replace('*', "")).filter(|word| word != "-").collect()
}

/// A turn a thread must hold: the message that opened it, and the items that answered it, in any order, since a tool's
/// call and the request to use it may come either way round.
#[derive(Debug)]
struct Turn<'a> {
    message: &'a str,
    items: Vec<Expect>,
}

/// An item a turn must hold: its kind, its text where the check knows it, how it ended, and, for a request for
/// permission, the user's answer.
#[derive(Debug)]
struct Expect {
    kind: ItemKind,
    text: Option<&'static str>,
    state: ItemState,
    answer: Option<Answer>,
}

impl Expect {
    fn is(&self, item: &lithium_protocol::Item) -> bool {
        let answer = item.request.as_ref().and_then(|request| request.answer.as_ref());
        (self.kind, self.state, self.answer.as_ref()) == (item.kind, item.state, answer)
            && self.text.is_none_or(|text| text == item.text)
    }
}

/// The agent's reply, `text`, whole.
fn said(text: &'static str) -> Expect {
    Expect { kind: ItemKind::AssistantText, text: Some(text), state: ItemState::Complete, answer: None }
}

/// A tool's call, ended as `state` says.
fn called(state: ItemState) -> Expect {
    Expect { kind: ItemKind::ToolCall, text: None, state, answer: None }
}

/// A request for permission, answered with `answer`.
fn asked(answer: Answer) -> Expect {
    Expect { kind: ItemKind::PermissionRequest, text: None, state: ItemState::Complete, answer: Some(answer) }
}

fn interrupted() -> Expect {
    Expect { kind: ItemKind::Interruption, text: None, state: ItemState::Complete, answer: None }
}

/// The file of the one thread the daemon keeps in `state` besides those whose ids are `others`, which it writes as
/// the thread changes, from the thread's first message on.
struct ThreadFile {
    state: PathBuf,
    others: Vec<String>,
    /// The thread once found, which stays the one as the threads it delegates to are made.
    found: OnceCell<(String, PathBuf)>,
}

/// How long Esc is given to interrupt a turn before it is pressed again, should the interface not yet have known the
/// turn ran. It acts as soon as it is pressed, so pressing it again cannot hold it up.
const PRESS_AGAIN: Duration = Duration::from_millis(600);

/// The last of the keys the interface draws for a request that asks, which it draws only once they act: a key pressed
/// sooner only starts its wait for them over.
const ANSWER_KEYS: &str = "ctrl+n deny";

impl ThreadFile {
    fn new(state: &Path, others: &[&str]) -> Self {
        let others = others.iter().map(|other| (*other).to_owned()).collect();
        Self { state: state.to_owned(), others, found: OnceCell::new() }
    }

    /// The thread's id and its file, once the daemon keeps it.
    fn found(&self) -> Result<(String, PathBuf), String> {
        if let Some(found) = self.found.get() {
            return Ok(found.clone());
        }
        let found = stored_thread(&self.state, &self.others)?;
        Ok(self.found.get_or_init(|| found).clone())
    }

    /// The thread, as the file holds it, read as the daemon reads it back.
    fn read(&self) -> Result<Thread, String> {
        let (id, file) = self.found()?;
        let id = id.parse().map(ThreadId).map_err(|_| format!("{} is named for no thread id", file.display()))?;
        let contents = std::fs::read(&file).map_err(|error| format!("cannot read {}: {error}", file.display()))?;
        lithiumd::read_thread(id, &contents).map_err(|error| format!("{}: {error}", file.display()))
    }

    /// Whether the thread holds just `turns`, each ended.
    fn holds(&self, turns: &[Turn]) -> Result<(), String> {
        holds(&self.read()?, turns).map_err(|error| format!("the thread: {error}"))
    }

    /// Waits until the thread, as the file holds it, is as `holds` asks: `what`.
    fn wait_until(&self, what: &str, holds: impl Fn(&Thread) -> bool) -> Result<(), String> {
        self.until(what, || Ok(()), holds)
    }

    /// Answers the request that asks with `key`, pressed in the interface's `terminal` each time it draws the keys
    /// that answer it, until the thread, as the file holds it, is as `answered` asks. A drawing of them that was not
    /// the request's last, and a press that came too soon for it, only bring another.
    fn answer(&self, terminal: &mut Terminal, key: &[u8], answered: impl Fn(&Thread) -> bool) -> Result<(), String> {
        let press = || {
            if !terminal.take(ANSWER_KEYS) {
                return Ok(());
            }
            terminal.type_keys(key).map_err(|error| format!("cannot type into the interface: {error}"))
        };
        self.until("the request answered", press, answered)
    }

    /// Presses `keys` in the interface's `terminal`, again each [`PRESS_AGAIN`], until the thread, as the file holds
    /// it, is as `holds` asks: `what`.
    fn press_until(
        &self,
        terminal: &mut Terminal,
        keys: &[u8],
        what: &str,
        holds: impl Fn(&Thread) -> bool,
    ) -> Result<(), String> {
        let mut pressed: Option<Instant> = None;
        let press = || {
            if pressed.is_some_and(|at| at.elapsed() < PRESS_AGAIN) {
                return Ok(());
            }
            pressed = Some(Instant::now());
            terminal.type_keys(keys).map_err(|error| format!("cannot type into the interface: {error}"))
        };
        self.until(what, press, holds)
    }

    /// Waits until the thread, as the file holds it, is as `holds` asks: `what`, calling `press` each time it looks.
    fn until(
        &self,
        what: &str,
        mut press: impl FnMut() -> Result<(), String>,
        holds: impl Fn(&Thread) -> bool,
    ) -> Result<(), String> {
        let deadline = Instant::now() + WAIT;
        loop {
            if self.read().is_ok_and(|thread| holds(&thread)) {
                return Ok(());
            }
            if Instant::now() > deadline {
                let now = self.read().map(|thread| format!("{:?}", held(&thread))).unwrap_or_else(|error| error);
                return Err(format!("the thread did not come to {what} within {WAIT:?}, but holds {now}"));
            }
            press()?;
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

/// Each item of `thread`, as the check reads it.
fn held(thread: &Thread) -> Vec<(ItemKind, &str, ItemState, Option<Answer>)> {
    let answer = |item: &lithium_protocol::Item| item.request.as_ref().and_then(|request| request.answer.clone());
    thread.items.iter().map(|item| (item.kind, item.text.as_str(), item.state, answer(item))).collect()
}

/// Whether `thread` holds just `turns`, each ended.
fn holds(thread: &Thread, turns: &[Turn]) -> Result<(), String> {
    let not = || format!("it holds {:?}, running {:?}, not the turns {turns:?}", held(thread), thread.running_turn);
    if thread.running_turn.is_some() || !thread.waiting.is_empty() {
        return Err(not());
    }
    let mut opened: Vec<Vec<&lithium_protocol::Item>> = Vec::new();
    for item in &thread.items {
        match opened.last_mut() {
            Some(turn) if item.kind != ItemKind::UserMessage => turn.push(item),
            None if item.kind != ItemKind::UserMessage => return Err(not()),
            _ => opened.push(vec![item]),
        }
    }
    let matches = |turn: &Turn, items: &[&lithium_protocol::Item]| {
        let [message, answer @ ..] = items else { return false };
        let mut left: Vec<&Expect> = turn.items.iter().collect();
        let all = answer.iter().all(|item| match left.iter().position(|expect| expect.is(item)) {
            Some(at) => {
                left.remove(at);
                true
            }
            None => false,
        });
        message.text == turn.message && message.state == ItemState::Complete && all && left.is_empty()
    };
    if opened.len() != turns.len() || !turns.iter().zip(&opened).all(|(turn, items)| matches(turn, items)) {
        return Err(not());
    }
    Ok(())
}

/// A program of the conversation while it runs, which is ended, and its run recorded with nothing expected of it,
/// if the conversation fails before it is finished.
struct Running<'r> {
    name: &'static str,
    program: Option<Observed>,
    runs: &'r RefCell<Vec<Run>>,
}

impl<'r> Running<'r> {
    fn new(name: &'static str, program: Observed, runs: &'r RefCell<Vec<Run>>) -> Self {
        Self { name, program: Some(program), runs }
    }

    fn signal(&self, signal: libc::c_int) -> Result<(), String> {
        let program = self.program.as_ref().expect("a program is running until it is finished");
        program.signal(signal).map_err(|error| format!("{}: cannot signal it: {error}", self.name))
    }

    /// Waits for the daemon's hello on `socket`, which it sends first on every connection, once it is listening.
    fn until_it_answers(&self, socket: &Path) -> Result<(), String> {
        let deadline = Instant::now() + WAIT;
        while !answers(socket, deadline) {
            if Instant::now() > deadline {
                return Err(format!("{}: did not answer on its socket within {WAIT:?}", self.name));
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(())
    }

    /// Waits for the program to end, and records its run, which must have done `expected`. A program that ended
    /// otherwise than well fails the conversation.
    fn finish(mut self, expected: Vec<Expected>) -> Result<(), String> {
        let program = self.program.take().expect("a program is finished once");
        let observation =
            program.finish(WAIT).map_err(|error| format!("{}: cannot observe its end: {error}", self.name))?;
        let status = observation.status;
        self.runs.borrow_mut().push(Run { name: self.name, observation, expected });
        if !status.success() {
            return Err(format!("{}: ended with {status}", self.name));
        }
        Ok(())
    }
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        if let Some(program) = self.program.take()
            && let Ok(observation) = program.finish(Duration::ZERO)
        {
            self.runs.borrow_mut().push(Run { name: self.name, observation, expected: Vec::new() });
        }
    }
}

/// `program` set to run in an environment of only what the conversation needs, with the user's own home directory,
/// so that whatever a program would read there is reached for where it really is, and with `path` as its `PATH`, or
/// else the check's own.
fn command(places: &Places, program: &Path, path: Option<&OsStr>) -> Command {
    let mut command = Command::new(program);
    command
        .env_clear()
        .env("HOME", &places.home)
        .env("TERM", "xterm-256color")
        .env("LITHIUM_HOME", places.lithium.path())
        .env("LITHIUM_SOCKET", &places.socket);
    if let Some(path) = path.map(OsStr::to_owned).or_else(|| std::env::var_os("PATH")) {
        command.env("PATH", path);
    }
    command
}

/// The daemon at `program`, observed, as it `runs`.
fn start_daemon(places: &Places, program: &Path, runs: &DaemonRuns, log: &Path) -> Result<Observed, String> {
    let log = File::options().create(true).append(true).open(log).map_err(|error| format!("cannot log: {error}"))?;
    let mut daemon = command(places, program, Some(&runs.path));
    daemon.envs(runs.git_settings()).env("SHELL", &runs.shell);
    daemon.stdin(Stdio::null()).stdout(log.try_clone().map_err(|error| error.to_string())?).stderr(log);
    Observed::start(daemon).map_err(|error| format!("cannot start the daemon: {error}"))
}

/// Whether a daemon listening at `socket` sends this build's hello before `deadline`. Closing then, before sending
/// one back, ends the connection without the daemon doing anything more.
fn answers(socket: &Path, deadline: Instant) -> bool {
    let left = deadline.saturating_duration_since(Instant::now());
    let Ok(stream) = UnixStream::connect(socket) else { return false };
    // A read timeout of zero would mean none.
    if stream.set_read_timeout(Some(left.max(Duration::from_millis(1)))).is_err() {
        return false;
    }
    let mut hello = String::new();
    BufReader::new(stream).read_line(&mut hello).is_ok()
        && decode::<Hello>(&hello).is_ok_and(|hello| hello.is_compatible())
}

/// The interface at `program`, observed, in a terminal of its own.
fn start_interface(places: &Places, program: &Path, args: &[&OsStr]) -> Result<(Observed, Terminal), String> {
    let mut terminal = Terminal::open(100, 30).map_err(|error| format!("cannot open a terminal: {error}"))?;
    let mut interface = command(places, program, None);
    interface.args(args);
    terminal.attach(&mut interface).map_err(|error| format!("cannot open a terminal: {error}"))?;
    let interface = Observed::start(interface).map_err(|error| format!("cannot start the interface: {error}"))?;
    Ok((interface, terminal))
}

/// The id of the one thread the daemon keeps in `state` besides those whose ids are `others`, and the file it keeps
/// it in.
fn stored_thread(state: &Path, others: &[String]) -> Result<(String, PathBuf), String> {
    let threads = state.join("threads");
    let listed = std::fs::read_dir(&threads).map_err(|error| format!("cannot list the threads: {error}"))?;
    let names: Vec<String> = listed
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|name| !others.iter().any(|other| name.strip_suffix(".jsonl") == Some(other.as_str())))
        .collect();
    match names.as_slice() {
        [name] => match name.strip_suffix(".jsonl") {
            Some(id) => Ok((id.to_owned(), threads.join(name))),
            None => Err(format!("{name} is not a thread")),
        },
        _ => Err(format!("the daemon keeps {} threads, not one", names.len())),
    }
}

/// The daemon's socket, in the scratch directory.
const SOCKET: &str = "run/lithiumd.sock";

/// A directory private to this run, removed with everything in it when dropped, where the daemon's [`SOCKET`] fits.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> std::io::Result<Self> {
        let name = format!("lithium-reach-{}", std::process::id());
        let path = temporary_path_for_sockets(&name, "/".len() + SOCKET.len())?;
        std::fs::DirBuilder::new().mode(0o700).create(&path)?;
        Ok(Self(path))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lithium_reach::Named;
    use std::os::unix::process::ExitStatusExt;

    fn run(reaches: Vec<Reach>) -> Run {
        let reaches = reaches.into_iter().map(|reach| Reached { by: None, reach }).collect();
        let observation = Observation { reaches, status: std::process::ExitStatus::from_raw(0), ended_at: None };
        let expected = vec![Expected::Connect("/run/d.sock".into()), Expected::Open("/state/threads/1.jsonl".into())];
        Run { name: "lithiumd", observation, expected }
    }

    fn named(path: &str) -> Named {
        Named { written: path.into(), leads_to: path.into() }
    }

    #[test]
    fn a_run_not_seen_doing_what_it_must_have_done_is_missing_it() {
        let connected = Reach::Address { call: "connect", address: Address::Unix(named("/run/d.sock")) };
        let opened = Reach::Open { path: named("/state/threads/1.jsonl") };

        assert_eq!(missing(&run(Vec::new())).len(), 2);
        let open = [&Expected::Open("/state/threads/1.jsonl".into())];
        assert_eq!(missing(&run(vec![connected.clone()])), open);
        assert!(missing(&run(vec![connected, opened])).is_empty());
    }

    /// An adapter's directory of the test's own, removed with everything in it when dropped.
    struct AdapterDirectory(PathBuf);

    impl AdapterDirectory {
        fn new(test: &str) -> Self {
            let directory = std::env::temp_dir().join(format!("lithium-reach-sdk-{test}-{}", std::process::id()));
            std::fs::create_dir_all(&directory).unwrap();
            Self(directory)
        }

        fn lock(&self, version: &str) {
            let lock = serde_json::json!({"packages": {SDK: {"version": version}}});
            std::fs::write(self.0.join("package-lock.json"), lock.to_string()).unwrap();
        }

        fn install(&self, version: &str) {
            std::fs::create_dir_all(self.0.join(SDK)).unwrap();
            let package = serde_json::json!({"version": version});
            std::fs::write(self.0.join(SDK).join("package.json"), package.to_string()).unwrap();
        }
    }

    impl Drop for AdapterDirectory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn the_sdk_is_observed_only_at_the_version_its_lockfile_pins_and_without_a_lockfile_the_check_fails() {
        let (pinned, absent, other, unlocked, bare) = (
            AdapterDirectory::new("pinned"),
            AdapterDirectory::new("absent"),
            AdapterDirectory::new("other"),
            AdapterDirectory::new("unlocked"),
            AdapterDirectory::new("bare"),
        );
        let unpinned = AdapterDirectory::new("unpinned");
        std::fs::write(unpinned.0.join("package-lock.json"), "{\"packages\": {}}").unwrap();
        pinned.lock("0.3.332");
        pinned.install("0.3.332");
        absent.lock("0.3.332");
        other.lock("0.3.332");
        other.install("0.3.331");
        unlocked.install("0.3.332");

        assert_eq!(pinned_sdk(&pinned.0), Ok(Some("0.3.332".to_owned())));
        assert_eq!(pinned_sdk(&absent.0), Ok(None), "an SDK not installed");
        assert!(pinned_sdk(&other.0).is_err(), "an SDK of another version");
        assert!(pinned_sdk(&unlocked.0).is_err(), "an SDK installed with no lockfile");
        assert!(pinned_sdk(&bare.0).is_err(), "no SDK and no lockfile, which `npm ci` needs");
        assert!(pinned_sdk(&unpinned.0).is_err(), "no SDK and a lockfile that pins none");
    }
}
