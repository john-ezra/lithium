use crate::terminal::Terminal;
use lithium_protocol::{
    AccountChange, Answer, Call, ClientLine, DaemonLine, Delivery, Hello, Home, ItemKind, ItemState, RequestId,
    TaskStatus, Thread, ThreadId, Writer, decode, encode, request, temporary_path_for_sockets,
};
use lithium_reach::shell_stand_in::{EXIT, HEARD, PROMPT};
use lithium_reach::stand_in::{
    ASK_WHAT_TO_DELEGATE_TO, CALL_A_TOOL, DELEGATE, DELEGATED, RAN, REFUSED, RESUMED, STOPPED, TOLD,
    WAIT as WAIT_TO_BE_INTERRUPTED, WAITING,
};
use lithium_reach::{Address, Observation, ObservedProcess, Places, ProgramReach, Reach, ReachPolicy};
use std::cell::{OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

pub(crate) const WAIT: Duration = Duration::from_secs(10);

pub(crate) const MESSAGE: &str = "Hello";

/// The daemon titles the project by the folder's name.
const NEW_THREAD: &str = "new thread · folder";

pub(crate) struct Run {
    pub(crate) name: &'static str,
    pub(crate) observation: Observation,
    pub(crate) expected: Vec<Expected>,
}

/// So that an observer that sees nothing cannot pass.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Expected {
    Connect(PathBuf),
    Open(PathBuf),
    Start(PathBuf),
}

impl Expected {
    fn seen_in(&self, reaches: &[ProgramReach]) -> bool {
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

fn missing(run: &Run) -> Vec<&Expected> {
    run.expected.iter().filter(|expected| !expected.seen_in(&run.observation.reaches)).collect()
}

pub(crate) struct SessionReport {
    pub(crate) conversation: Result<(), String>,
    pub(crate) log: String,
    pub(crate) runs: Vec<Run>,
    pub(crate) allowed: ReachPolicy,
}

fn run_session(
    daemon: &Path,
    interface: &Path,
    shell: &Path,
    stand_in: Option<&Path>,
) -> Result<SessionReport, String> {
    let suffix = if stand_in.is_some() { "claude" } else { "test" };
    let scratch = Scratch::new(suffix).map_err(|error| format!("cannot make a directory to run in: {error}"))?;
    let places = places(&scratch, daemon, interface)?;
    let daemon_runs = DaemonRuns::new(&scratch, &places, shell)?;
    let claude = stand_in.map(|program| Claude::new(&daemon_runs, program)).transpose()?;
    let allowed = allowed(&places, &daemon_runs, claude.as_ref())?;
    let log_path = scratch.0.join("daemon.log");
    let runs = RefCell::new(Vec::new());
    let conversation = match &claude {
        Some(claude) => converse_with_claude(&places, &daemon_runs, claude, &log_path, &runs),
        None => {
            // A launch before opt-in must be seen without ever running the user's programs.
            for name in ["node", "claude"] {
                daemon_runs.put(&daemon_runs.silent, name)?;
            }
            converse_with_the_test_agent(&places, &daemon_runs, &log_path, &runs)
        }
    };
    let conversation = conversation.and_then(|()| daemon_runs.require_idle(&runs.borrow(), &DISABLED));
    let log =
        if conversation.is_err() { std::fs::read_to_string(&log_path).unwrap_or_default() } else { String::new() };
    Ok(SessionReport { conversation, log, runs: runs.into_inner(), allowed })
}

pub fn check(daemon: &Path, interface: &Path, stand_in: &Path, shell: &Path) -> ExitCode {
    let sdk_installed = match pinned_sdk(&adapter_directory()) {
        Ok(installed) => installed.is_some(),
        Err(error) => return failed(error),
    };
    let (test_result, claude_result) = std::thread::scope(|scope| {
        let test_handle = scope.spawn(|| run_session(daemon, interface, shell, None));
        let claude_handle =
            sdk_installed.then(|| scope.spawn(|| run_session(daemon, interface, shell, Some(stand_in))));
        let test_result = test_handle.join().expect("test conversation thread panicked");
        let claude_result = claude_handle.map(|h| h.join().expect("claude conversation thread panicked"));
        (test_result, claude_result)
    });

    let mut reports = Vec::new();
    match test_result {
        Ok(report) => reports.push(report),
        Err(error) => return failed(error),
    }
    if let Some(claude_result) = claude_result {
        match claude_result {
            Ok(report) => reports.push(report),
            Err(error) => return failed(error),
        }
    }

    if !judged(&reports) {
        return ExitCode::FAILURE;
    }
    if !sdk_installed {
        println!(
            "lithium-reach: NOT OBSERVED: what Claude's adapter reaches, since the Agent SDK is not installed \
             in {}; `(cd adapters/claude && npm ci)` installs it",
            adapter_directory().display()
        );
        return ExitCode::from(3);
    }
    ExitCode::SUCCESS
}

/// Prints what each program reached, and says what was not allowed or not seen; true where nothing was.
pub(crate) fn judged(reports: &[SessionReport]) -> bool {
    println!("lithium-reach: what each program reached in the conversations, in the order first reached:");
    let mut all_ok = true;
    let mut breaches = Vec::new();
    let mut unseen = Vec::new();
    for report in reports {
        if report.conversation.is_err() {
            all_ok = false;
        }
        for run in &report.runs {
            println!("  {}", run.name);
            if let Some(ProgramReach { by, reach }) = &run.observation.ended_at {
                println!(
                    "    ended by the observer, before the kernel ran it, at: {}: {reach}",
                    program(by.as_deref())
                );
            }
            for (by, reaches) in by_program(&run.observation.reaches) {
                println!("    {}", program(by));
                for reach in reaches {
                    println!("      {reach}");
                }
            }
            breaches
                .extend(report.allowed.breaches(&run.observation.reaches).into_iter().map(|breach| (run.name, breach)));
            // What a conversation that did not happen did not do proves nothing.
            if report.conversation.is_ok() {
                unseen.extend(missing(run).into_iter().map(|expected| (run.name, expected)));
            }
        }
        if let Err(error) = &report.conversation {
            eprintln!("lithium-reach: FAILED: the conversation failed: {error}\nthe daemon's log:\n{}", report.log);
        }
    }
    if all_ok && breaches.is_empty() && unseen.is_empty() {
        println!("lithium-reach: every file opened, every socket made, and every address reached is allowed");
        return true;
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
    false
}

pub(crate) fn allowed(
    places: &Places,
    daemon_runs: &DaemonRuns,
    claude: Option<&Claude>,
) -> Result<ReachPolicy, String> {
    let canonical = |path: &Path| std::fs::canonicalize(path).map_err(|error| format!("{}: {error}", path.display()));
    let mut programs = places.programs.clone();
    programs.extend([canonical(&daemon_runs.shell)?, canonical(&daemon_runs.silent)?]);
    if let Some(claude) = claude {
        programs.extend([canonical(&claude.node)?, canonical(&claude.claude)?, adapter_directory()]);
    }
    let git = vec![canonical(&daemon_runs.git)?, daemon_runs.git_programs.clone()];
    Ok(ReachPolicy::new(Places { programs, git, ..places.clone() }))
}

pub(crate) fn by_program(reaches: &[ProgramReach]) -> Vec<(Option<&Path>, Vec<&Reach>)> {
    let mut index: HashMap<Option<&Path>, usize> = HashMap::new();
    let mut programs: Vec<(Option<&Path>, Vec<&Reach>, HashSet<&Reach>)> = Vec::new();
    for ProgramReach { by, reach } in reaches {
        let by = by.as_deref();
        let at = *index.entry(by).or_insert_with(|| {
            let at = programs.len();
            programs.push((by, Vec::new(), HashSet::new()));
            at
        });
        if programs[at].2.insert(reach) {
            programs[at].1.push(reach);
        }
    }
    programs.into_iter().map(|(by, reaches, _)| (by, reaches)).collect()
}

pub(crate) fn program(by: Option<&Path>) -> String {
    by.map_or_else(|| "a program the observer could not name".to_owned(), |by| by.display().to_string())
}

pub(crate) fn failed(error: String) -> ExitCode {
    eprintln!("lithium-reach: FAILED: {error}");
    ExitCode::FAILURE
}

pub(crate) fn places(scratch: &Scratch, daemon: &Path, interface: &Path) -> Result<Places, String> {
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
        desktop: None,
    })
}

/// Relative to the interface's own folder, with every link resolved, as the loader takes it.
fn opentui_library(interface: &Path) -> Result<PathBuf, String> {
    let folder = Path::new(env!("LITHIUM_OPENTUI_LIBRARY_DIR"));
    let interface = std::fs::canonicalize(interface).map_err(|error| format!("{}: {error}", interface.display()))?;
    // An absolute folder takes the place of the interface's in the join.
    let folder = interface.parent().expect("a program is a file in a folder").join(folder);
    std::fs::canonicalize(&folder).map_err(|error| format!("{}: {error}", folder.display()))
}

/// Records each program's run as it ends or, if the conversation fails, once it has been ended, so that what each
/// reached is judged either way.
fn converse_with_the_test_agent(
    places: &Places,
    daemon_runs: &DaemonRuns,
    log: &Path,
    runs: &RefCell<Vec<Run>>,
) -> Result<(), String> {
    let [daemon, interface] = places.programs.as_slice() else { unreachable!("the places name both programs") };
    let reply_ends = lithiumd::REPLY.split_whitespace().last().expect("the reply has words");
    let connects = || vec![Expected::Connect(places.socket.clone())];

    let first = RunRecorder::new("lithiumd, first run", start_daemon(places, daemon, daemon_runs, log)?, runs);
    let folder = places.folder.to_str().ok_or("the project path is not UTF-8")?.to_owned();
    call(first.until_it_answers(&places.socket)?, request::AddProject { folder })
        .map_err(|error| format!("cannot add the project: {error}"))?;
    let (starting, mut terminal) = start_interface(places, interface, &["--agent".as_ref(), "test".as_ref()])?;
    let starting = RunRecorder::new("lithium, starting a thread and sending a message", starting, runs);
    // Idle shows only once the interface has connected.
    terminal.wait_for(NEW_THREAD, WAIT)?;
    terminal.wait_for("idle", WAIT)?;
    let file = ThreadFile::new(&places.lithium.userdata(), &[]);
    // The folder's branch shows once the daemon has listed the branches, which the first message waits for. Choosing
    // gives the message box the keyboard.
    terminal.wait_for("main", WAIT)?;
    terminal.type_keys(ALT_W).map_err(|error| format!("cannot type into the interface: {error}"))?;
    terminal.wait_for("worktree on branch", WAIT)?;
    terminal.type_keys(ALT_J).map_err(|error| format!("cannot type into the interface: {error}"))?;
    terminal.wait_for("current", WAIT)?;
    terminal.type_keys(b"\r").map_err(|error| format!("cannot type into the interface: {error}"))?;
    send(&mut terminal, MESSAGE)?;
    terminal.wait_for(reply_ends, WAIT)?;
    file.wait_until("the end of its turn", |thread| turns_ended(thread) == 1)?;
    let heard = format!("{HEARD}{TYPED}");
    terminal.type_keys(ALT_T).map_err(|error| format!("cannot type into the interface: {error}"))?;
    terminal.wait_for(PROMPT.trim_end(), WAIT)?;
    send(&mut terminal, TYPED)?;
    terminal.wait_for(&heard, WAIT)?;
    terminal.type_keys(ALT_T).map_err(|error| format!("cannot type into the interface: {error}"))?;
    terminal.wait_for("terminal open", WAIT)?;
    terminal.type_keys(CONTROL_C).map_err(|error| format!("cannot type into the interface: {error}"))?;
    starting.finish(connects())?;
    let (thread, kept) = file.found()?;

    let (coming_back, mut terminal) = start_interface(places, interface, &["--thread".as_ref(), thread.as_ref()])?;
    let coming_back =
        RunRecorder::new("lithium, coming back to the thread's terminal and ending its shell", coming_back, runs);
    terminal.wait_for("terminal open", WAIT)?;
    terminal.type_keys(ALT_T).map_err(|error| format!("cannot type into the interface: {error}"))?;
    terminal.wait_for(&heard, WAIT)?;
    send(&mut terminal, EXIT)?;
    terminal.wait_for("shell exited", WAIT)?;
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

    let second = RunRecorder::new("lithiumd, second run", start_daemon(places, daemon, daemon_runs, log)?, runs);
    second.until_it_answers(&places.socket)?;
    let (opening, mut terminal) = start_interface(places, interface, &["--thread".as_ref(), thread.as_ref()])?;
    let opening =
        RunRecorder::new("lithium, opening the thread again, showing what changed, and deleting it", opening, runs);
    for word in drawn_words(lithiumd::REPLY) {
        terminal.wait_for(&word, WAIT)?;
    }
    terminal.type_keys(ALT_C).map_err(|error| format!("cannot type into the interface: {error}"))?;
    terminal.wait_for(LINK, WAIT)?;
    terminal.wait_for(CHANGED.trim_end(), WAIT)?;
    terminal.type_keys(ALT_L).map_err(|error| format!("cannot type into the interface: {error}"))?;
    // Shows only once the daemon has listed its threads, which may come after the thread has opened.
    terminal.wait_for("› idle", WAIT)?;
    terminal.type_keys(b"d").map_err(|error| format!("cannot type into the interface: {error}"))?;
    terminal.wait_for("enter choose", WAIT)?;
    terminal.type_keys(b"\x1b[C\r").map_err(|error| format!("cannot type into the interface: {error}"))?;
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
    daemon_runs.require_idle(&runs.borrow(), &["node", "claude"])
}

fn converse_with_claude(
    places: &Places,
    daemon_runs: &DaemonRuns,
    claude: &Claude,
    log: &Path,
    runs: &RefCell<Vec<Run>>,
) -> Result<(), String> {
    let [daemon, interface] = places.programs.as_slice() else { unreachable!("the places name both programs") };
    let connects = || vec![Expected::Connect(places.socket.clone())];

    let started = RunRecorder::new("lithiumd, with Claude", start_daemon(places, daemon, daemon_runs, log)?, runs);
    let folder = places.folder.to_str().ok_or("the project path is not UTF-8")?.to_owned();
    call(started.until_it_answers(&places.socket)?, request::AddProject { folder })
        .map_err(|error| format!("cannot add the project: {error}"))?;
    let change = AccountChange::SetProviderEnabled { provider: "claude".to_owned(), enabled: true };
    call(started.until_it_answers(&places.socket)?, request::ChangeAccount { change })
        .map_err(|error| format!("cannot enable Claude: {error}"))?;
    let (starting, mut terminal) = start_interface(places, interface, &["--agent".as_ref(), "claude".as_ref()])?;
    let starting =
        RunRecorder::new("lithium, holding turns with Claude: answered, denied, and interrupted", starting, runs);
    terminal.wait_for(NEW_THREAD, WAIT)?;
    terminal.wait_for("idle", WAIT)?;
    let file = ThreadFile::new(&places.lithium.userdata(), &[]);
    for (turn, answer) in [(1, b"\x1b[C\r".as_slice()), (2, b"\x1b[C\x1b[C\r")] {
        send(&mut terminal, CALL_A_TOOL)?;
        file.wait_until("a request for permission", |thread| answered(thread) == turn - 1 && asks(thread))?;
        terminal.wait_for("tab review", WAIT)?;
        terminal.type_keys(b"\t").map_err(|error| format!("cannot open review: {error}"))?;
        terminal.wait_for("Allow once", WAIT)?;
        terminal.type_keys(answer).map_err(|error| format!("cannot answer: {error}"))?;
        file.wait_until("the request answered", |thread| answered(thread) == turn)?;
        file.wait_until("the end of its turn", |thread| turns_ended(thread) == turn)?;
    }
    send(&mut terminal, WAIT_TO_BE_INTERRUPTED)?;
    let began = |thread: &Thread| thread.items.iter().any(|item| item.text == WAITING);
    file.wait_until("the stand-in's reply begun", |thread| turns_ended(thread) == 2 && began(thread))?;
    file.press_until(&mut terminal, STOP, "the end of its turn, interrupted", |thread| turns_ended(thread) == 3)?;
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
        RunRecorder::new("lithiumd, with Claude, second run", start_daemon(places, daemon, daemon_runs, log)?, runs);
    resumed.until_it_answers(&places.socket)?;
    let (opening, mut terminal) = start_interface(places, interface, &["--thread".as_ref(), thread.as_ref()])?;
    let opening = RunRecorder::new("lithium, opening the thread on Claude again and sending a message", opening, runs);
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

fn woken(thread: &Thread) -> Result<String, String> {
    let task = thread.task(1).ok_or("the thread holds no delegated task")?;
    let Some(Delivery::Wake(message)) = task.delivered else { return Err("the task's end woke no turn".into()) };
    if task.ended.as_ref().map(|ended| ended.status) != Some(TaskStatus::Completed) {
        return Err(format!("the delegated task did not complete, but ended as {:?}", task.ended));
    }
    let message = thread.items.iter().find(|item| item.id == message).ok_or("the wake is not in the thread")?;
    Ok(message.text.clone())
}

/// Only Claude is enabled, even though all the programs are on PATH.
const DELEGATES_TO: &str = "This thread can delegate to: claude";

const CONTROL_C: &[u8] = b"\x03";
/// Ctrl+Alt+X, the key that stops a thread.
const STOP: &[u8] = b"\x1b\x18";
const ALT_C: &[u8] = b"\x1bc";
const ALT_J: &[u8] = b"\x1bj";
const ALT_L: &[u8] = b"\x1bl";
const ALT_T: &[u8] = b"\x1bt";
const ALT_W: &[u8] = b"\x1bw";

fn send(terminal: &mut Terminal, message: &str) -> Result<(), String> {
    terminal.type_keys(format!("{message}\r").as_bytes()).map_err(|error| format!("cannot type: {error}"))
}

pub(crate) fn turns_ended(thread: &Thread) -> usize {
    let opened = thread.items.iter().filter(|item| item.kind == ItemKind::UserMessage).count();
    opened.saturating_sub(usize::from(thread.running_turn.is_some()))
}

fn asks(thread: &Thread) -> bool {
    thread
        .items
        .iter()
        .any(|item| item.state == ItemState::Open && item.request.as_ref().is_some_and(|asked| asked.answer.is_none()))
}

fn answered(thread: &Thread) -> usize {
    thread.items.iter().filter(|item| item.request.as_ref().is_some_and(|asked| asked.answer.is_some())).count()
}

const TYPED: &str = "hello";

const BRANCH: &str = "lithium-1";

const README: &str = "README.md";

const CHANGED: &str = "Changed in the worktree\n";

const NOTES: &str = "notes.txt";
const LINK: &str = "notes-link";

/// Installed throughout both conversations but never enabled, even for background requests.
pub(crate) const DISABLED: [&str; 2] = ["codex", "agy"];

/// `git` is given the check's own settings in place of the user's and the system's, so that what it reaches, and so the
/// check, is the same whatever the user's settings are. `false` stands in for disabled programs to keep the user's
/// own programs out of reach even if the daemon starts one by mistake.
pub(crate) struct DaemonRuns {
    bin: PathBuf,
    path: OsString,
    git: PathBuf,
    git_programs: PathBuf,
    pub(crate) silent: PathBuf,
    settings: PathBuf,
    pub(crate) shell: PathBuf,
}

impl DaemonRuns {
    pub(crate) fn new(scratch: &Scratch, places: &Places, shell: &Path) -> Result<Self, String> {
        let here = std::env::current_dir().map_err(|error| format!("cannot learn the working directory: {error}"))?;
        let found = std::env::var_os("PATH").and_then(|path| first_on(&path, "git", &here));
        let found = found.ok_or("no `git` is on PATH, and the daemon runs it")?;
        let silent = std::env::var_os("PATH").and_then(|path| first_on(&path, "false", &here));
        let silent = silent.ok_or("no `false` is on PATH to stand in for disabled programs")?;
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
        for provider in DISABLED {
            runs.put(&silent, provider)?;
        }
        runs.git_programs = PathBuf::from(runs.git_says(&places.folder, &["--exec-path"])?.trim_end());
        repository(&runs, &places.folder)?;
        Ok(runs)
    }

    pub(crate) fn require_idle(&self, runs: &[Run], names: &[&str]) -> Result<(), String> {
        for name in names {
            let start = Expected::Start(self.bin.join(name));
            if let Some(run) = runs.iter().find(|run| start.seen_in(&run.observation.reaches)) {
                return Err(format!("{}: attempted to start `{name}` while its provider was disabled", run.name));
            }
        }
        Ok(())
    }

    pub(crate) fn put(&self, program: &Path, name: &str) -> Result<PathBuf, String> {
        std::os::unix::fs::symlink(program, self.bin.join(name))
            .map(|()| self.bin.join(name))
            .map_err(|error| format!("cannot put {name} on the daemon's PATH: {error}"))
    }

    fn git_settings(&self) -> [(&'static str, OsString); 3] {
        [
            ("GIT_CONFIG_GLOBAL", self.settings.join("config").into_os_string()),
            ("GIT_CONFIG_NOSYSTEM", "1".into()),
            ("GIT_ATTR_NOSYSTEM", "1".into()),
        ]
    }

    /// Run unobserved, with nothing of the check's environment but its `PATH`.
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

fn repository(runs: &DaemonRuns, folder: &Path) -> Result<(), String> {
    runs.git_says(folder, &["init", "--quiet", "--initial-branch=main"])?;
    std::fs::write(folder.join(README), "A project.\n").map_err(|error| format!("cannot write {README}: {error}"))?;
    runs.git_says(folder, &["add", README])?;
    runs.git_says(folder, &["commit", "--quiet", "--message", "Begin"]).map(drop)
}

pub(crate) struct Claude {
    node: PathBuf,
    claude: PathBuf,
    /// Node must be seen to open it.
    sdk: PathBuf,
}

const SDK: &str = "node_modules/@anthropic-ai/claude-agent-sdk";

fn adapter_directory() -> PathBuf {
    let adapter = lithiumd::claude_adapter().expect("the check can learn where its own program is");
    let directory = adapter.parent().expect("the adapter is a file in a directory");
    std::fs::canonicalize(directory).unwrap_or_else(|_| directory.to_owned())
}

impl Claude {
    fn new(runs: &DaemonRuns, stand_in: &Path) -> Result<Self, String> {
        let directory = adapter_directory();
        let here = std::env::current_dir().map_err(|error| format!("cannot learn the working directory: {error}"))?;
        let found = std::env::var_os("PATH").and_then(|path| first_on(&path, "node", &here));
        let node = found.ok_or("the Agent SDK is installed, but no `node` is on PATH to run its adapter")?;
        let canonical =
            |path: &Path| std::fs::canonicalize(path).map_err(|error| format!("{}: {error}", path.display()));
        let (node, claude) = (runs.put(&node, "node")?, runs.put(&canonical(stand_in)?, "claude")?);
        Ok(Self { node, claude, sdk: canonical(&directory.join(SDK))?.join("sdk.mjs") })
    }
}

/// Without the lockfile, which installing the SDK needs, the check fails whatever is installed.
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

fn version(text: &str, at: &[&str]) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    at.iter().try_fold(&value, |value, key| value.get(key))?.as_str().map(str::to_owned)
}

/// A relative folder on `path` is taken from `here`.
pub(crate) fn first_on(path: &OsStr, name: &str, here: &Path) -> Option<PathBuf> {
    std::env::split_paths(path).map(|folder| here.join(folder).join(name)).find(|program| is_executable(program))
}

fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|file| file.is_file() && file.permissions().mode() & 0o111 != 0)
}

/// Without the marks that make words bold or begin a point of a list, which are drawn otherwise.
fn drawn_words(text: &str) -> Vec<String> {
    text.split_whitespace().map(|word| word.replace('*', "")).filter(|word| word != "-").collect()
}

/// Items in any order, since a tool's call and the request to use it may come either way round.
#[derive(Debug)]
pub(crate) struct Turn<'a> {
    pub(crate) message: &'a str,
    pub(crate) items: Vec<Expect>,
}

#[derive(Debug)]
pub(crate) struct Expect {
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

pub(crate) fn said(text: &'static str) -> Expect {
    Expect { kind: ItemKind::AssistantText, text: Some(text), state: ItemState::Complete, answer: None }
}

fn called(state: ItemState) -> Expect {
    Expect { kind: ItemKind::ToolCall, text: None, state, answer: None }
}

fn asked(answer: Answer) -> Expect {
    Expect { kind: ItemKind::PermissionRequest, text: None, state: ItemState::Complete, answer: Some(answer) }
}

fn interrupted() -> Expect {
    Expect { kind: ItemKind::Interruption, text: None, state: ItemState::Complete, answer: None }
}

pub(crate) struct ThreadFile {
    state: PathBuf,
    others: Vec<String>,
    /// Stays the one as the threads it delegates to are made.
    found: OnceCell<(String, PathBuf)>,
}

/// Esc is pressed again after this, should the interface not yet have known the turn ran. It acts as soon as it is
/// pressed, so pressing it again cannot hold it up.
const PRESS_AGAIN: Duration = Duration::from_millis(600);

impl ThreadFile {
    pub(crate) fn new(state: &Path, others: &[&str]) -> Self {
        let others = others.iter().map(|other| (*other).to_owned()).collect();
        Self { state: state.to_owned(), others, found: OnceCell::new() }
    }

    pub(crate) fn found(&self) -> Result<(String, PathBuf), String> {
        if let Some(found) = self.found.get() {
            return Ok(found.clone());
        }
        let found = stored_thread(&self.state, &self.others)?;
        Ok(self.found.get_or_init(|| found).clone())
    }

    pub(crate) fn read(&self) -> Result<Thread, String> {
        let (id, file) = self.found()?;
        let id = id.parse().map(ThreadId).map_err(|_| format!("{} is named for no thread id", file.display()))?;
        let contents = std::fs::read(&file).map_err(|error| format!("cannot read {}: {error}", file.display()))?;
        lithiumd::read_thread(id, &contents).map_err(|error| format!("{}: {error}", file.display()))
    }

    pub(crate) fn holds(&self, turns: &[Turn]) -> Result<(), String> {
        holds(&self.read()?, turns).map_err(|error| format!("the thread: {error}"))
    }

    pub(crate) fn wait_until(&self, what: &str, holds: impl Fn(&Thread) -> bool) -> Result<(), String> {
        self.until(what, || Ok(()), holds)
    }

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

    pub(crate) fn until(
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

fn held(thread: &Thread) -> Vec<(ItemKind, &str, ItemState, Option<Answer>)> {
    let answer = |item: &lithium_protocol::Item| item.request.as_ref().and_then(|request| request.answer.clone());
    thread.items.iter().map(|item| (item.kind, item.text.as_str(), item.state, answer(item))).collect()
}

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

/// Ended, and its run recorded with nothing expected of it, if the conversation fails before it is finished.
pub(crate) struct RunRecorder<'r> {
    name: &'static str,
    program: Option<ObservedProcess>,
    runs: &'r RefCell<Vec<Run>>,
}

impl<'r> RunRecorder<'r> {
    pub(crate) fn new(name: &'static str, program: ObservedProcess, runs: &'r RefCell<Vec<Run>>) -> Self {
        Self { name, program: Some(program), runs }
    }

    pub(crate) fn signal(&self, signal: libc::c_int) -> Result<(), String> {
        let program = self.program.as_ref().expect("a program is running until it is finished");
        program.signal(signal).map_err(|error| format!("{}: cannot signal it: {error}", self.name))
    }

    /// The daemon sends its hello first on every connection, once it is listening.
    pub(crate) fn until_it_answers(&self, socket: &Path) -> Result<BufReader<UnixStream>, String> {
        let deadline = Instant::now() + WAIT;
        loop {
            if let Some(connection) = answers(socket, deadline) {
                return Ok(connection);
            }
            if Instant::now() > deadline {
                return Err(format!("{}: did not answer on its socket within {WAIT:?}", self.name));
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Waits, as the program runs, until it reaches what `sought` looks for.
    pub(crate) fn wait_until(&self, what: &str, sought: impl Fn(&Reach) -> bool) -> Result<(), String> {
        let program = self.program.as_ref().expect("a program is running until it is finished");
        match program.wait_until(WAIT, |reached| sought(&reached.reach)) {
            true => Ok(()),
            false => Err(format!("{}: did not {what} within {WAIT:?}", self.name)),
        }
    }

    pub(crate) fn finish(mut self, expected: Vec<Expected>) -> Result<(), String> {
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

impl Drop for RunRecorder<'_> {
    fn drop(&mut self) {
        if let Some(program) = self.program.take()
            && let Ok(observation) = program.finish(Duration::ZERO)
        {
            self.runs.borrow_mut().push(Run { name: self.name, observation, expected: Vec::new() });
        }
    }
}

/// With the user's own home directory, so that whatever a program would read there is reached for where it really is.
pub(crate) fn command(places: &Places, program: &Path, path: Option<&OsStr>) -> Command {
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

pub(crate) fn start_daemon(
    places: &Places,
    program: &Path,
    runs: &DaemonRuns,
    log: &Path,
) -> Result<ObservedProcess, String> {
    let log = File::options().create(true).append(true).open(log).map_err(|error| format!("cannot log: {error}"))?;
    let mut daemon = command(places, program, Some(&runs.path));
    daemon.envs(runs.git_settings()).env("SHELL", &runs.shell);
    daemon.stdin(Stdio::null()).stdout(log.try_clone().map_err(|error| error.to_string())?).stderr(log);
    ObservedProcess::start(daemon).map_err(|error| format!("cannot start the daemon: {error}"))
}

/// Closing before sending a hello back ends the connection without the daemon doing anything more.
fn answers(socket: &Path, deadline: Instant) -> Option<BufReader<UnixStream>> {
    let left = deadline.saturating_duration_since(Instant::now());
    let stream = UnixStream::connect(socket).ok()?;
    stream.set_read_timeout(Some(left)).ok()?;
    let mut connection = BufReader::new(stream);
    let mut hello = String::new();
    connection.read_line(&mut hello).ok()?;
    decode::<Hello>(&hello).ok()?.is_compatible().then_some(connection)
}

pub(crate) fn call<C: Call>(mut connection: BufReader<UnixStream>, request: C) -> Result<(), String> {
    let ask = ClientLine { id: RequestId(1), message: request.into() };
    let mut line = String::new();
    let stream = connection.get_mut();
    stream
        .write_all(&encode(&Hello::current()))
        .and_then(|()| stream.write_all(&encode(&ask)))
        .and_then(|()| connection.read_line(&mut line))
        .map_err(|error| error.to_string())?;
    let Ok(DaemonLine::Reply(reply)) = decode(&line) else {
        return Err("the daemon gave no reply".to_owned());
    };
    reply.read::<C::Reply>().map(|_| ()).map_err(|failure| failure.message)
}

fn start_interface(places: &Places, program: &Path, args: &[&OsStr]) -> Result<(ObservedProcess, Terminal), String> {
    let mut terminal = Terminal::open(100, 30).map_err(|error| format!("cannot open a terminal: {error}"))?;
    let mut interface = command(places, program, None);
    interface.args(args);
    terminal.attach(&mut interface).map_err(|error| format!("cannot open a terminal: {error}"))?;
    let interface =
        ObservedProcess::start(interface).map_err(|error| format!("cannot start the interface: {error}"))?;
    Ok((interface, terminal))
}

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

const SOCKET: &str = "run/lithiumd.sock";

/// Where the daemon's [`SOCKET`] fits.
pub(crate) struct Scratch(pub(crate) PathBuf);

impl Scratch {
    pub(crate) fn new(suffix: &str) -> std::io::Result<Self> {
        let name = format!("lithium-reach-{suffix}-{}", std::process::id());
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
    use lithium_reach::NamedPath;
    use std::os::unix::process::ExitStatusExt;

    fn run(reaches: Vec<Reach>) -> Run {
        let reaches = reaches.into_iter().map(|reach| ProgramReach { by: None, reach }).collect();
        let observation = Observation { reaches, status: std::process::ExitStatus::from_raw(0), ended_at: None };
        let expected = vec![Expected::Connect("/run/d.sock".into()), Expected::Open("/state/threads/1.jsonl".into())];
        Run { name: "lithiumd", observation, expected }
    }

    fn named(path: &str) -> NamedPath {
        NamedPath { written: path.into(), leads_to: path.into() }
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
