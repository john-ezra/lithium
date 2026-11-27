//! The check: a conversation through the interface with the daemon's built-in test agent, in a thread started in a
//! new worktree of a repository, whose terminal is opened, with a stand-in for the user's shell, and come back to, and
//! whose changes it then shows; and, where the Agent SDK is installed, another with Claude, through its adapter and
//! the SDK, with a stand-in for `claude`; every program in them observed, the `git` the daemon runs among them, and
//! everything they reached judged, each conversation's by the rules of what it runs.

use crate::terminal::Terminal;
use nullcode_protocol::{Answer, Hello, ItemKind, ItemState, Stands, Thread, ThreadId, decode};
use nullcode_reach::shell_stand_in::{EXIT, HEARD, PROMPT};
use nullcode_reach::stand_in::{
    CALL_A_TOOL, MARK, MODELS, RAN, REFUSED, RESUMED, STOPPED, WAIT as WAIT_TO_BE_INTERRUPTED, WAITING,
};
use nullcode_reach::{
    Address, Allowed, ClaudeAdapter, Git, Observation, Observed, Opened, Places, Reach, Reached, SDK, Shell,
};
use std::cell::RefCell;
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
    Bind(PathBuf),
    Connect(PathBuf),
    Open(PathBuf),
    /// Remove the file at this path.
    Remove(PathBuf),
    /// Start the program by this name.
    Start(PathBuf),
}

impl Expected {
    fn seen_in(&self, reaches: &[Reached]) -> bool {
        reaches.iter().any(|reached| match (self, &reached.reach) {
            (Self::Bind(name), Reach::Address { call: "bind", address: Address::Unix(path) })
            | (Self::Connect(name), Reach::Address { call: "connect", address: Address::Unix(path) })
            | (Self::Start(name), Reach::Exec { path }) => path.written == *name,
            (Self::Open(file), Reach::Open { opened: Opened::File(opened), .. }) => opened == file,
            (Self::Remove(file), Reach::Path { call: "unlink" | "unlinkat", path, .. }) => path.leads_to == *file,
            _ => false,
        })
    }
}

impl fmt::Display for Expected {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bind(socket) => write!(formatter, "bind its socket at {}", socket.display()),
            Self::Connect(socket) => write!(formatter, "connect to the socket at {}", socket.display()),
            Self::Open(file) => write!(formatter, "open {}", file.display()),
            Self::Remove(file) => write!(formatter, "remove {}", file.display()),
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
    let claude = match Claude::installed(&daemon_runs, &places, stand_in) {
        Ok(claude) => claude,
        Err(error) => return failed(error),
    };
    let with_the_test_agent = match allowed(&places, &daemon_runs, None) {
        Ok(allowed) => allowed,
        Err(error) => return failed(error),
    };
    let with_claude = match claude.as_ref().map(|claude| allowed(&places, &daemon_runs, Some(claude))).transpose() {
        Ok(allowed) => allowed,
        Err(error) => return failed(error),
    };
    let reading = match Allowed::new(&places).and_then(|allowed| allowed.with_git_starting_nothing(&daemon_runs.git)) {
        Ok(allowed) => allowed,
        Err(error) => return failed(format!("cannot work out what the programs are allowed: {error}")),
    };
    let log = scratch.0.join("daemon.log");
    let (runs, reads) = (RefCell::new(Vec::new()), RefCell::new(Vec::new()));
    let mut conversation = converse_with_the_test_agent(&places, &daemon_runs, &log, &runs, &reads);
    let mut conversations = vec![(&with_the_test_agent, runs.into_inner()), (&reading, reads.into_inner())];
    if let (Ok(others), Some(claude), Some(with_claude)) = (&conversation, &claude, &with_claude) {
        let runs = RefCell::new(Vec::new());
        conversation =
            converse_with_claude(&places, &daemon_runs, claude, others, &log, &runs).map(|()| others.clone());
        conversations.push((with_claude, runs.into_inner()));
    }

    println!("nullcode-reach: what each program reached in the conversations, in the order first reached:");
    let mut breaches = Vec::new();
    let mut unseen = Vec::new();
    for (allowed, runs) in &conversations {
        for run in runs {
            println!("  {}", run.name);
            if let Some(Reached { by, reach }) = &run.observation.ended_at {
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
            breaches.extend(allowed.breaches(&run.observation.reaches).into_iter().map(|breach| (run.name, breach)));
            // What a conversation that did not happen did not do proves nothing.
            if conversation.is_ok() {
                unseen.extend(missing(run).into_iter().map(|expected| (run.name, expected)));
            }
        }
    }
    if let Err(error) = &conversation {
        let log = std::fs::read_to_string(&log).unwrap_or_default();
        eprintln!("nullcode-reach: FAILED: the conversation failed: {error}\nthe daemon's log:\n{log}");
    }
    if conversation.is_ok() && breaches.is_empty() && unseen.is_empty() {
        println!("nullcode-reach: every system call made, every path named, and every address reached is allowed");
        if claude.is_none() {
            println!(
                "nullcode-reach: NOT OBSERVED: what Claude's adapter reaches, since the Agent SDK is not installed \
                 in {}; `(cd adapters/claude && npm ci)` installs it",
                adapter_directory().display()
            );
            return ExitCode::from(3);
        }
        return ExitCode::SUCCESS;
    }
    if !unseen.is_empty() {
        eprintln!("nullcode-reach: FAILED: the observer did not see what the programs must have done:");
        for (name, expected) in unseen {
            eprintln!("  {name}: {expected}");
        }
    }
    if !breaches.is_empty() {
        eprintln!("nullcode-reach: FAILED: the programs reached what they are not allowed to:");
        for (name, breach) in breaches {
            eprintln!("  {name}: {}: {breach}", program(breach.by.as_deref()));
        }
        eprintln!(
            "The rules are in crates/reach/src/allowed.rs, those of Claude's adapter in crates/reach/src/adapter.rs, \
             those of the daemon's git in crates/reach/src/git.rs, those of a thread's terminal in \
             crates/reach/src/shell.rs, and the call table in crates/reach/src/calls.rs."
        );
    }
    ExitCode::FAILURE
}

/// What the programs of a conversation may reach: every program's rules, and the rules of each program the
/// conversation runs besides the daemon and the interface, and of what the daemon does to run it: the daemon's `git`,
/// in both, since both threads work in the repository; the shell of a thread's terminal, in the conversation with the
/// test agent, the one that opens it; and Claude's adapter, in the conversation with `claude`. Neither conversation
/// is judged by rules only the other needs.
fn allowed(places: &Places, daemon_runs: &DaemonRuns, claude: Option<&Claude>) -> Result<Allowed, String> {
    let allowed = Allowed::new(places).and_then(|allowed| allowed.with_git(&daemon_runs.git));
    let allowed = match claude {
        Some(claude) => allowed.and_then(|allowed| allowed.with_adapter(&claude.adapter)),
        None => allowed.and_then(|allowed| allowed.with_shell(&daemon_runs.shell)),
    };
    allowed.map_err(|error| format!("cannot work out what the programs are allowed: {error}"))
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
    eprintln!("nullcode-reach: FAILED: {error}");
    ExitCode::FAILURE
}

/// The longest path a Unix socket's address holds, leaving room for the NUL the kernel's structure ends it with.
const LONGEST_SOCKET_PATH: usize = 107;

/// Whether `socket` is short enough to be a Unix socket's path.
fn fits(socket: &Path) -> Result<(), String> {
    match socket.as_os_str().len() {
        ..=LONGEST_SOCKET_PATH => Ok(()),
        length => Err(format!(
            "the socket's path {} is {length} bytes, longer than the {LONGEST_SOCKET_PATH} a Unix socket's may be",
            socket.display()
        )),
    }
}

fn places(scratch: &Scratch, daemon: &Path, interface: &Path) -> Result<Places, String> {
    let home = std::env::var_os("HOME").ok_or("HOME is not set, so the home directory is unknown")?;
    let canonical = |path: &Path| std::fs::canonicalize(path).map_err(|error| format!("{}: {error}", path.display()));
    let folder = scratch.0.join("folder");
    std::fs::create_dir(&folder).map_err(|error| format!("cannot make the thread's folder: {error}"))?;
    let run = scratch.0.join("run");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&run)
        .map_err(|error| format!("cannot make the socket's directory: {error}"))?;
    let socket = run.join("nullcoded.sock");
    fits(&socket)?;
    Ok(Places {
        home: canonical(Path::new(&home))?,
        state: scratch.0.join("state"),
        socket,
        folder,
        programs: vec![canonical(daemon)?, canonical(interface)?],
    })
}

/// Holds the conversation with the daemon's built-in test agent, recording each program's run in `runs` as it ends, or,
/// if the conversation fails, once it has been ended, so that what each reached is judged either way, but for the
/// daemon's second run and the interface it serves then, which go in `reads`, to be judged by rules under which `git`
/// starts nothing: a `git` of a diff can start nothing, and those of the run that read where a folder stands need to
/// start nothing. It starts a thread in a new worktree of the folder's repository, on the branch the daemon names,
/// sends a message, and waits for the turn that answers it to end; opens the thread's terminal, types a line into its
/// shell, and goes back to the thread, leaving the shell running as the interface quits; starts the interface again,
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
    reads: &RefCell<Vec<Run>>,
) -> Result<String, String> {
    let [daemon, interface] = places.programs.as_slice() else { unreachable!("the places name both programs") };
    let reply_ends = nullcoded::REPLY.split_whitespace().last().expect("the reply has words");
    let connects = || vec![Expected::Connect(places.socket.clone())];

    let first = Running::new("nullcoded, first run", start_daemon(places, daemon, daemon_runs, log)?, runs);
    first.until_it_answers(&places.socket)?;
    let (starting, mut terminal) =
        start_interface(places, interface, &["--agent".as_ref(), "test".as_ref(), places.folder.as_os_str()])?;
    let starting = Running::new("nullcode, starting a thread and sending a message", starting, runs);
    // The bar names the folder of the new thread, and says it is idle after it, once the interface has connected.
    terminal.wait_for(&places.folder.to_string_lossy(), WAIT)?;
    terminal.wait_for("idle", WAIT)?;
    let file = ThreadFile::new(&places.state, &[]);
    // The thread starts in a new worktree, on a branch the daemon names, as Enter leaves the branch empty.
    terminal.type_keys(CONTROL_G).map_err(|error| format!("cannot type into the interface: {error}"))?;
    terminal.wait_for("worktree on branch", WAIT)?;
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
        Running::new("nullcode, coming back to the thread's terminal and ending its shell", coming_back, runs);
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
    let keeps = || {
        vec![
            Expected::Bind(places.socket.clone()),
            Expected::Open(kept.clone()),
            Expected::Start(daemon_runs.git.git.clone()),
        ]
    };
    let terminal_runs = [Expected::Open("/dev/ptmx".into()), Expected::Start(daemon_runs.shell.shell.clone())];
    first.finish(keeps().into_iter().chain(terminal_runs).collect())?;
    let exchange = [Turn { message: MESSAGE, items: vec![said(nullcoded::REPLY)] }];
    file.holds(&exchange)?;
    let worktree = places.state.join("worktrees/folder").join(BRANCH);
    if !worktree.join(README).is_file() {
        return Err(format!("the thread's worktree is not at {}, with the repository's commit", worktree.display()));
    }
    let changing = |error: std::io::Error| format!("cannot change the thread's worktree: {error}");
    std::fs::write(worktree.join(README), CHANGED).map_err(changing)?;
    std::fs::write(worktree.join(NOTES), "Notes\n").map_err(changing)?;
    std::os::unix::fs::symlink(NOTES, worktree.join(LINK)).map_err(changing)?;

    let second = Running::new("nullcoded, second run", start_daemon(places, daemon, daemon_runs, log)?, reads);
    second.until_it_answers(&places.socket)?;
    let (opening, mut terminal) = start_interface(places, interface, &["--thread".as_ref(), thread.as_ref()])?;
    let opening =
        Running::new("nullcode, opening the thread again, showing what changed, and deleting it", opening, reads);
    // Each word of the reply, in order, as the interface draws it from the thread the daemon read back.
    for word in drawn_words(nullcoded::REPLY) {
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
    let mut deletes = keeps();
    deletes.push(Expected::Remove(kept));
    second.finish(deletes)?;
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

    let started = Running::new("nullcoded, with Claude", start_daemon(places, daemon, daemon_runs, log)?, runs);
    started.until_it_answers(&places.socket)?;
    let (starting, mut terminal) =
        start_interface(places, interface, &["--agent".as_ref(), "claude".as_ref(), places.folder.as_os_str()])?;
    let starting =
        Running::new("nullcode, holding turns with Claude: answered, denied, and interrupted", starting, runs);
    terminal.wait_for(&places.folder.to_string_lossy(), WAIT)?;
    terminal.wait_for("idle", WAIT)?;
    let file = ThreadFile::new(&places.state, &[others]);
    for (turn, answer) in [(1, CONTROL_Y), (2, CONTROL_N)] {
        send(&mut terminal, CALL_A_TOOL)?;
        file.wait_until("a request for permission", |thread| answered(thread) == turn - 1 && asks(thread))?;
        file.answer(&mut terminal, answer, |thread| answered(thread) == turn)?;
        file.wait_until("the end of its turn", |thread| turns_ended(thread) == turn)?;
    }
    // The stand-in's own model, the first it lists and the one under the cursor, which it refuses to be set to, and
    // then its other model, the second, chosen as the user chooses it, for the next turn.
    let (other, other_said) = (MODELS[1].0, MODELS[1].3);
    // The interface draws only what changed since the last frame it drew, and may never draw a page it showed only
    // between two frames, so the chooser shown again may draw nothing of its choices: it is waited for as it shows.
    terminal.type_keys(CONTROL_P).map_err(|error| format!("cannot type into the interface: {error}"))?;
    terminal.wait_until_shown(MODELS[1].2, WAIT)?;
    terminal.type_keys(ENTER).map_err(|error| format!("cannot type into the interface: {error}"))?;
    file.wait_until("the model refused", |thread| refused(thread, MODELS[0].0))?;
    terminal.type_keys(CONTROL_P).map_err(|error| format!("cannot type into the interface: {error}"))?;
    let refusal = format!("{} refused: Claude Code refused the change", MODELS[0].1);
    terminal.wait_until_shown(&refusal, WAIT)?;
    terminal.wait_until_shown(MODELS[1].2, WAIT)?;
    terminal.type_keys(DOWN_ENTER).map_err(|error| format!("cannot type into the interface: {error}"))?;
    file.wait_until("the model chosen", |thread| picked(thread, other, Stands::Waiting))?;
    send(&mut terminal, WAIT_TO_BE_INTERRUPTED)?;
    let began = |thread: &Thread| thread.items.iter().any(|item| item.text == WAITING);
    file.wait_until("the stand-in's reply begun", |thread| turns_ended(thread) == 2 && began(thread))?;
    file.press_until(&mut terminal, ESCAPE, "the end of its turn, interrupted", |thread| turns_ended(thread) == 3)?;
    let drew_mark = terminal.drew(MARK);
    terminal.type_keys(CONTROL_C).map_err(|error| format!("cannot type into the interface: {error}"))?;
    starting.finish(connects())?;
    started.signal(libc::SIGTERM)?;
    let (thread, kept) = file.found()?;
    let on_other = |thread: &Thread| picked(thread, other, Stands::Taken) && runs_on(thread, other_said);
    if !file.read().is_ok_and(|thread| on_other(&thread)) {
        return Err(format!("the thread does not run on the model chosen, {other_said}"));
    }
    let adapter = || {
        vec![
            Expected::Start(claude.adapter.node.clone()),
            Expected::Open(claude.sdk.clone()),
            Expected::Start(claude.adapter.claude.clone()),
            Expected::Open(kept.clone()),
        ]
    };
    started.finish(adapter())?;

    let resumed =
        Running::new("nullcoded, with Claude, second run", start_daemon(places, daemon, daemon_runs, log)?, runs);
    resumed.until_it_answers(&places.socket)?;
    let (opening, mut terminal) = start_interface(places, interface, &["--thread".as_ref(), thread.as_ref()])?;
    let opening = Running::new("nullcode, opening the thread on Claude again and sending a message", opening, runs);
    terminal.wait_for("idle", WAIT)?;
    send(&mut terminal, MESSAGE)?;
    file.wait_until("the end of its turn", |thread| turns_ended(thread) == 4)?;
    let drew_mark = drew_mark || terminal.drew(MARK);
    terminal.type_keys(CONTROL_C).map_err(|error| format!("cannot type into the interface: {error}"))?;
    opening.finish(connects())?;
    resumed.signal(libc::SIGTERM)?;
    resumed.finish(adapter())?;
    if !file.read().is_ok_and(|thread| on_other(&thread)) {
        return Err(format!("the daemon started again does not run the thread on the model chosen, {other_said}"));
    }
    // What the stand-in says of its account, in its answer to `initialize`, beside the model chosen, and in refusing
    // its own, reaches neither the thread's file, nor the daemon's output, nor what either interface drew.
    let held = std::fs::read(&kept).map_err(|error| format!("cannot read {}: {error}", kept.display()))?;
    let logged = std::fs::read(log).map_err(|error| format!("cannot read the daemon's log: {error}"))?;
    let marked = |bytes: &[u8]| bytes.windows(MARK.len()).any(|window| window == MARK.as_bytes());
    let reached = [("the thread's file", marked(&held)), ("the daemon's output", marked(&logged))];
    let reached = reached.into_iter().chain([("the interface", drew_mark)]).find(|(_, reached)| *reached);
    if let Some((what, _)) = reached {
        return Err(format!("what the stand-in said of its account reached {what}"));
    }
    file.holds(&[
        Turn { message: CALL_A_TOOL, items: vec![called(ItemState::Complete), asked(Answer::Allow), said(RAN)] },
        Turn { message: CALL_A_TOOL, items: vec![called(ItemState::Failed), asked(Answer::Deny), said(REFUSED)] },
        // The stand-in says it stopped only once the SDK's request to stop reaches it, which an interrupt the daemon
        // gave up waiting on never does.
        Turn { message: WAIT_TO_BE_INTERRUPTED, items: vec![said(WAITING), said(STOPPED), interrupted()] },
        Turn { message: MESSAGE, items: vec![said(RESUMED)] },
    ])
}

/// What the interface quits on and shows the list by, and the keys that allow a request, deny it, and interrupt a
/// turn, that choose, on a new thread's page, to start it in a new worktree, that open a thread's terminal and go
/// back from it, that show what changed in a thread's folder, and that show what a thread may run on, and there
/// choose the model under the cursor or the second model listed.
const CONTROL_C: &[u8] = b"\x03";
const CONTROL_BRACKET: &[u8] = b"\x1d";
const CONTROL_P: &[u8] = b"\x10";
const DOWN_ENTER: &[u8] = b"\x1b[B\r";
const ENTER: &[u8] = b"\r";
const CONTROL_G: &[u8] = b"\x07";
const CONTROL_O: &[u8] = b"\x0f";
const CONTROL_T: &[u8] = b"\x14";
const CONTROL_Y: &[u8] = b"\x19";
const CONTROL_N: &[u8] = b"\x0e";
const ESCAPE: &[u8] = b"\x1b";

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
        .any(|item| item.state == ItemState::Open && item.request.is_some_and(|asked| asked.answer.is_none()))
}

/// Whether the user's last choice of a model for `thread` is `model`, by the name the SDK sets it by, and stands as
/// `stands`.
fn picked(thread: &Thread, model: &str, stands: Stands) -> bool {
    thread.chosen.model.as_ref().is_some_and(|pick| pick.choice.id == model && pick.stands == stands)
}

/// Whether the user's last choice of a model for `thread` is `model`, which was refused.
fn refused(thread: &Thread, model: &str) -> bool {
    thread
        .chosen
        .model
        .as_ref()
        .is_some_and(|pick| pick.choice.id == model && matches!(pick.stands, Stands::Refused { .. }))
}

/// Whether the agent's program says `thread` runs on `model`.
fn runs_on(thread: &Thread, model: &str) -> bool {
    thread.settings.model.as_deref() == Some(model)
}

/// How many requests for permission in `thread` the user has answered.
fn answered(thread: &Thread) -> usize {
    thread.items.iter().filter(|item| item.request.is_some_and(|asked| asked.answer.is_some())).count()
}

/// What the conversation types into the shell of its thread's terminal.
const TYPED: &str = "hello";

/// The branch the daemon names the worktree of the conversation's thread.
const BRANCH: &str = "nullcode-1";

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
/// check's stand-in for the user's shell as its `SHELL`, so that a thread's terminal runs none of the user's.
struct DaemonRuns {
    /// The directory first on the daemon's `PATH`, where the check puts the programs the daemon starts.
    bin: PathBuf,
    path: OsString,
    git: Git,
    shell: Shell,
}

impl DaemonRuns {
    /// How the daemon runs, with the first `git` on `PATH` put first on its own, `shell` as its `SHELL`, and the
    /// thread's folder at `places` made a repository.
    fn new(scratch: &Scratch, places: &Places, shell: &Path) -> Result<Self, String> {
        let here = std::env::current_dir().map_err(|error| format!("cannot learn the working directory: {error}"))?;
        let found = std::env::var_os("PATH").and_then(|path| first_on(&path, "git", &here));
        let found = found.ok_or("no `git` is on PATH, and the daemon runs it")?;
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
                "[user]\n\tname = Null Code\n\temail = check@nullcode.invalid\n\
                 [core]\n\texcludesFile = {}\n\tattributesFile = {}\n",
                named("ignore"),
                named("attributes"),
            );
            std::fs::write(settings.join("config"), config)
        });
        made.map_err(|error| format!("cannot write the settings for git: {error}"))?;
        let shell = std::fs::canonicalize(shell).map_err(|error| format!("{}: {error}", shell.display()))?;
        let mut runs = Self {
            bin,
            path,
            git: Git { daemon: places.programs[0].clone(), git: PathBuf::new(), programs: PathBuf::new(), settings },
            shell: Shell { daemon: places.programs[0].clone(), shell },
        };
        runs.git.git = runs.put(&found, "git")?;
        runs.git.programs = PathBuf::from(runs.git_says(&places.folder, &["--exec-path"])?.trim_end());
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
            ("GIT_CONFIG_GLOBAL", self.git.settings.join("config").into_os_string()),
            ("GIT_CONFIG_NOSYSTEM", "1".into()),
            ("GIT_ATTR_NOSYSTEM", "1".into()),
        ]
    }

    /// What `git` prints, run unobserved in `folder` with `args`, with the check's settings and nothing else of the
    /// check's environment but its `PATH`; it must succeed.
    fn git_says(&self, folder: &Path, args: &[&str]) -> Result<String, String> {
        let mut git = Command::new(&self.git.git);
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
    adapter: ClaudeAdapter,
    /// The SDK's entry, which Node must be seen to open.
    sdk: PathBuf,
}

/// The directory of the daemon's adapter, without the `..` the daemon names it by where it can be followed.
fn adapter_directory() -> PathBuf {
    let directory = Path::new(nullcoded::CLAUDE_ADAPTER).parent().expect("the adapter is a file in a directory");
    std::fs::canonicalize(directory).unwrap_or_else(|_| directory.to_owned())
}

impl Claude {
    /// The conversation with Claude, with `stand_in` for `claude` and the first `node` on `PATH`, put first on the
    /// `PATH` the daemon `runs` with, or `None` where the SDK is not installed. Installed at another version than its
    /// lockfile pins, it is not the SDK to observe.
    fn installed(runs: &DaemonRuns, places: &Places, stand_in: &Path) -> Result<Option<Self>, String> {
        let directory = adapter_directory();
        if pinned_sdk(&directory)?.is_none() {
            return Ok(None);
        }
        let here = std::env::current_dir().map_err(|error| format!("cannot learn the working directory: {error}"))?;
        let found = std::env::var_os("PATH").and_then(|path| first_on(&path, "node", &here));
        let node = found.ok_or("the Agent SDK is installed, but no `node` is on PATH to run its adapter")?;
        let canonical =
            |path: &Path| std::fs::canonicalize(path).map_err(|error| format!("{}: {error}", path.display()));
        let (node, claude) = (runs.put(&node, "node")?, runs.put(&canonical(stand_in)?, "claude")?);
        Ok(Some(Self {
            adapter: ClaudeAdapter {
                daemon: places.programs[0].clone(),
                node,
                program: nullcoded::CLAUDE_ADAPTER.into(),
                claude,
            },
            sdk: canonical(&directory.join(SDK))?.join("sdk.mjs"),
        }))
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
struct Turn {
    message: &'static str,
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
    fn is(&self, item: &nullcode_protocol::Item) -> bool {
        let answer = item.request.and_then(|request| request.answer);
        (self.kind, self.state, self.answer) == (item.kind, item.state, answer)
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
}

/// How long Esc is given to interrupt a turn before it is pressed again, should the interface not yet have known the
/// turn ran. It acts as soon as it is pressed, so pressing it again cannot hold it up.
const PRESS_AGAIN: Duration = Duration::from_millis(600);

/// The last of the keys the interface draws for a request that asks, which it draws only once they act: a key pressed
/// sooner only starts its wait for them over.
const ANSWER_KEYS: &str = "ctrl+n deny";

impl ThreadFile {
    fn new(state: &Path, others: &[&str]) -> Self {
        Self { state: state.to_owned(), others: others.iter().map(|other| (*other).to_owned()).collect() }
    }

    /// The thread's id and its file, once the daemon keeps it.
    fn found(&self) -> Result<(String, PathBuf), String> {
        stored_thread(&self.state, &self.others)
    }

    /// The thread, as the file holds it, read as the daemon reads it back.
    fn read(&self) -> Result<Thread, String> {
        let (id, file) = self.found()?;
        let id = id.parse().map(ThreadId).map_err(|_| format!("{} is named for no thread id", file.display()))?;
        let contents = std::fs::read(&file).map_err(|error| format!("cannot read {}: {error}", file.display()))?;
        nullcoded::read_thread(id, &contents).map_err(|error| format!("{}: {error}", file.display()))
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
    let answer = |item: &nullcode_protocol::Item| item.request.and_then(|request| request.answer);
    thread.items.iter().map(|item| (item.kind, item.text.as_str(), item.state, answer(item))).collect()
}

/// Whether `thread` holds just `turns`, each ended.
fn holds(thread: &Thread, turns: &[Turn]) -> Result<(), String> {
    let not = || format!("it holds {:?}, running {:?}, not the turns {turns:?}", held(thread), thread.running_turn);
    if thread.running_turn.is_some() || !thread.waiting.is_empty() {
        return Err(not());
    }
    let mut opened: Vec<Vec<&nullcode_protocol::Item>> = Vec::new();
    for item in &thread.items {
        match opened.last_mut() {
            Some(turn) if item.kind != ItemKind::UserMessage => turn.push(item),
            None if item.kind != ItemKind::UserMessage => return Err(not()),
            _ => opened.push(vec![item]),
        }
    }
    let matches = |turn: &Turn, items: &[&nullcode_protocol::Item]| {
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
        .env("NULLCODE_STATE_DIR", &places.state)
        .env("NULLCODE_SOCKET", &places.socket);
    if let Some(path) = path.map(OsStr::to_owned).or_else(|| std::env::var_os("PATH")) {
        command.env("PATH", path);
    }
    command
}

/// The daemon at `program`, observed, as it `runs`.
fn start_daemon(places: &Places, program: &Path, runs: &DaemonRuns, log: &Path) -> Result<Observed, String> {
    let log = File::options().create(true).append(true).open(log).map_err(|error| format!("cannot log: {error}"))?;
    let mut daemon = command(places, program, Some(&runs.path));
    daemon.envs(runs.git_settings()).env("SHELL", &runs.shell.shell);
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

/// A directory private to this run, removed with everything in it when dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> std::io::Result<Self> {
        let path = std::fs::canonicalize(std::env::temp_dir())?.join(format!("nullcode-reach-{}", std::process::id()));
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
    use nullcode_protocol::ThreadEvent;
    use nullcode_reach::{Held, Named};
    use std::os::unix::process::ExitStatusExt;

    fn run(reaches: Vec<Reach>) -> Run {
        let reaches = reaches.into_iter().map(|reach| Reached { by: None, reach }).collect();
        let observation = Observation { reaches, status: std::process::ExitStatus::from_raw(0), ended_at: None };
        let expected = vec![Expected::Bind("/run/d.sock".into()), Expected::Open("/state/threads/1.jsonl".into())];
        Run { name: "nullcoded", observation, expected }
    }

    fn named(path: &str) -> Named {
        Named { written: path.into(), leads_to: path.into(), links: Vec::new() }
    }

    #[test]
    fn a_run_not_seen_doing_what_it_must_have_done_is_missing_it() {
        let bound = Reach::Address { call: "bind", address: Address::Unix(named("/run/d.sock")) };
        let tried = Reach::Open { path: named("/state/threads/1.jsonl"), opened: Opened::Nothing };
        let opened = Reach::Open {
            path: named("/state/threads/1.jsonl"),
            opened: Opened::File("/state/threads/1.jsonl".into()),
        };

        assert_eq!(missing(&run(Vec::new())).len(), 2);
        let open = [&Expected::Open("/state/threads/1.jsonl".into())];
        assert_eq!(missing(&run(vec![bound.clone(), tried])), open, "an open that failed was taken as seen");
        assert!(missing(&run(vec![bound, opened])).is_empty());
    }

    /// A listener at a socket of its own, which answers each connection with `line`, or with nothing.
    struct Listening {
        socket: PathBuf,
    }

    impl Listening {
        fn new(test: &str, line: Option<&'static str>) -> Self {
            let socket = std::env::temp_dir().join(format!("nullcode-reach-{test}-{}.sock", std::process::id()));
            let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
            std::thread::spawn(move || {
                let mut held = Vec::new();
                for stream in listener.incoming().flatten() {
                    if let Some(line) = line {
                        let _ = std::io::Write::write_all(&mut &stream, line.as_bytes());
                    }
                    held.push(stream);
                }
            });
            Self { socket }
        }
    }

    impl Drop for Listening {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.socket);
        }
    }

    #[test]
    fn waiting_for_the_daemon_to_answer_ends_at_its_deadline() {
        let silent = Listening::new("silent", None);
        let started = Instant::now();

        assert!(!answers(&silent.socket, started + Duration::from_millis(200)));
        assert!(started.elapsed() < Duration::from_secs(2), "the wait outlasted its deadline: {:?}", started.elapsed());
    }

    #[test]
    fn only_this_builds_hello_is_an_answer() {
        let deadline = || Instant::now() + Duration::from_secs(2);
        let hello = String::from_utf8(nullcode_protocol::encode(&Hello::current())).unwrap().leak();

        assert!(answers(&Listening::new("hello", Some(hello)).socket, deadline()));
        assert!(!answers(&Listening::new("other", Some("arrives.\n")).socket, deadline()));
        assert!(!answers(&Listening::new("older", Some("{\"protocol\":0}\n")).socket, deadline()));
    }

    /// The header of thread 1's file.
    fn header() -> String {
        let version = nullcoded::THREAD_VERSION;
        format!(
            "{{\"format\":\"nullcode-thread\",\"version\":{version},\"id\":1,\"agent\":\"test\",\"folder\":\"/\"}}\n"
        )
    }

    /// A thread file of `events`.
    fn file_of(events: &[ThreadEvent]) -> String {
        let change = |event: &ThreadEvent| String::from_utf8(nullcode_protocol::encode(event)).unwrap();
        events.iter().fold(header(), |file, event| file + &change(event))
    }

    /// The thread 1 a thread file's `text` holds, read as [`ThreadFile::read`] reads it.
    fn thread_of(text: &str) -> Result<Thread, String> {
        nullcoded::read_thread(ThreadId(1), text.as_bytes())
    }

    fn item(id: u64) -> nullcode_protocol::ItemId {
        nullcode_protocol::ItemId(id)
    }

    /// The events of a turn, opened by item `first`, in which the agent gives `reply`, ended if `ended`.
    fn replied(first: u64, reply: &str, ended: bool) -> Vec<ThreadEvent> {
        let (message, answer) = (item(first), item(first + 1));
        let mut events = vec![
            ThreadEvent::MessageWaiting { item: message, text: MESSAGE.to_owned(), send_id: None },
            ThreadEvent::TurnStarted { message },
            ThreadEvent::ItemStarted { item: answer, kind: ItemKind::AssistantText, text: String::new() },
            ThreadEvent::TextAppended { item: answer, text: reply.to_owned() },
            ThreadEvent::ItemCompleted { item: answer },
        ];
        events.extend(ended.then_some(ThreadEvent::TurnCompleted));
        events
    }

    fn held_in(text: &str, turns: &[Turn]) -> Result<(), String> {
        holds(&thread_of(text)?, turns)
    }

    #[test]
    fn only_a_thread_file_holding_the_message_and_the_whole_reply_holds_the_exchange() {
        let reply = nullcoded::REPLY;
        let exchange = || [Turn { message: MESSAGE, items: vec![said(nullcoded::REPLY)] }];

        assert_eq!(held_in(&file_of(&replied(0, reply, true)), &exchange()), Ok(()));
        assert!(held_in("", &exchange()).is_err(), "an empty file");
        assert!(held_in(&header(), &exchange()).is_err(), "a thread with nothing in it");
        let half = "Hello from the built-in test agent.";
        assert!(held_in(&file_of(&replied(0, half, true)), &exchange()).is_err(), "half the reply");
        assert!(
            held_in(&(file_of(&replied(0, reply, true)) + "arrives.\n"), &exchange()).is_err(),
            "a line not a change"
        );
        let kept = file_of(&replied(0, reply, true)) + "{\"type\":\"agent_kept\",\"kept\":\"session\"}\n";
        assert_eq!(held_in(&kept, &exchange()), Ok(()), "what the agent keeps for itself");
        let next = [replied(0, reply, true), replied(2, reply, false)].concat();
        assert!(held_in(&file_of(&next), &exchange()).is_err(), "a turn more, still running");
        let running = thread_of(&file_of(&replied(0, reply, false))).unwrap();
        assert_eq!(turns_ended(&running), 0, "a turn still running");
        assert_eq!(turns_ended(&thread_of(&file_of(&next)).unwrap()), 1, "a turn ended and one running");
    }

    /// The check reads a thread's file as the daemon reads it back, so that a line only the daemon reads, which the
    /// conversation with the test agent may never write, is read as the daemon reads it here too.
    #[test]
    fn a_thread_file_reads_whatever_the_daemon_keeps_in_it_for_itself() {
        let reply = nullcoded::REPLY;
        let waiting = ThreadEvent::MessageWaiting { item: item(2), text: MESSAGE.to_owned(), send_id: None };
        let file = file_of(&[replied(0, reply, true), vec![waiting]].concat())
            + "{\"type\":\"agent_kept\",\"kept\":\"session\"}\n"
            + "{\"type\":\"handed_over\",\"message\":2}\n";

        let thread = thread_of(&file).unwrap();
        assert_eq!(turns_ended(&thread), 1);
        assert_eq!(thread.waiting.iter().map(|message| message.id).collect::<Vec<_>>(), [item(2)]);
    }

    #[test]
    fn a_turn_holds_a_tools_call_and_the_request_to_use_it_either_way_round_and_each_as_it_ended() {
        let (message, call, request, reply) = (item(0), item(1), item(2), item(3));
        let call_events = vec![
            ThreadEvent::ItemStarted { item: call, kind: ItemKind::ToolCall, text: "Bash".to_owned() },
            ThreadEvent::ItemFailed { item: call },
        ];
        let request_events = |answer| {
            let asked = ThreadEvent::Asked {
                item: request,
                text: "Bash".to_owned(),
                call: None,
                deliberate: false,
                input: None,
            };
            vec![asked, ThreadEvent::Answered { item: request, answer }, ThreadEvent::ItemCompleted { item: request }]
        };
        let turn = |first: Vec<ThreadEvent>, then: Vec<ThreadEvent>| {
            let opened = [
                ThreadEvent::MessageWaiting { item: message, text: CALL_A_TOOL.to_owned(), send_id: None },
                ThreadEvent::TurnStarted { message },
            ];
            let replied = [
                ThreadEvent::ItemStarted { item: reply, kind: ItemKind::AssistantText, text: REFUSED.to_owned() },
                ThreadEvent::ItemCompleted { item: reply },
                ThreadEvent::TurnCompleted,
            ];
            file_of(&[opened.to_vec(), first, then, replied.to_vec()].concat())
        };
        let denied = || {
            [Turn { message: CALL_A_TOOL, items: vec![called(ItemState::Failed), asked(Answer::Deny), said(REFUSED)] }]
        };

        assert_eq!(held_in(&turn(call_events.clone(), request_events(Answer::Deny)), &denied()), Ok(()));
        assert_eq!(held_in(&turn(request_events(Answer::Deny), call_events.clone()), &denied()), Ok(()));
        assert!(held_in(&turn(call_events, request_events(Answer::Allow)), &denied()).is_err(), "allowed");
    }

    /// Each conversation is judged by the rules of what it runs: the test agent's runs the daemon's `git` and a
    /// thread's terminal, whose rules it has, and no adapter, so none of the rules the daemon has to run Claude's.
    #[test]
    fn the_conversation_with_the_test_agent_gives_the_daemon_the_rules_to_run_git_and_a_terminal_and_not_an_adapter() {
        let program = std::env::current_exe().unwrap();
        let programs = std::env::temp_dir().join(format!("nullcode-reach-git-programs-{}", std::process::id()));
        std::fs::create_dir_all(&programs).unwrap();
        let _ = std::fs::remove_file(programs.join("git"));
        std::os::unix::fs::symlink(&program, programs.join("git")).unwrap();
        let places = Places {
            home: "/home/user".into(),
            state: "/var/state".into(),
            socket: "/run/test/nullcoded.sock".into(),
            folder: "/srv/project".into(),
            programs: vec![program.clone(), program.clone()],
        };
        let git = Git { daemon: program.clone(), git: program.clone(), programs, settings: "/srv/settings".into() };
        // A program of its own, as the stand-in for the user's shell is, whose rules are its own and not the daemon's.
        let shell = Shell { daemon: program.clone(), shell: std::fs::canonicalize("/bin/sh").unwrap() };
        let daemon_runs = DaemonRuns { bin: "/srv/bin".into(), path: "/srv/bin".into(), git, shell };

        let allowed = allowed(&places, &daemon_runs, None).unwrap();
        std::fs::remove_dir_all(&daemon_runs.git.programs).unwrap();

        let stat = Reach::Open { path: named("/proc/1/stat"), opened: Opened::File("/proc/1/stat".into()) };
        assert_eq!(
            allowed.judge(Some(&program), &stat),
            None,
            "the daemon was refused the stat lines by which it learns `git` has ended"
        );
        let session = Reach::Held { call: "setsid", held: Held::LeadsANewSession };
        assert_eq!(
            allowed.judge(Some(&program), &session),
            None,
            "the daemon was refused starting `git` in a session of its own"
        );
        let hangs_up = Reach::Held { call: "kill", held: Held::HangsUpChildren };
        assert_eq!(
            allowed.judge(Some(&program), &hangs_up),
            None,
            "the daemon was refused hanging up a terminal's shell"
        );
        let group = Reach::Held { call: "setpgid", held: Held::LeadsANewGroup };
        assert!(
            allowed.judge(Some(&program), &group).is_some(),
            "the daemon was allowed starting an adapter in a group of its own"
        );
    }

    /// An adapter's directory of the test's own, removed with everything in it when dropped.
    struct AdapterDirectory(PathBuf);

    impl AdapterDirectory {
        fn new(test: &str) -> Self {
            let directory = std::env::temp_dir().join(format!("nullcode-reach-sdk-{test}-{}", std::process::id()));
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

    #[test]
    fn a_program_on_path_is_found_where_it_is_however_its_folder_is_named() {
        let base = AdapterDirectory::new("path");
        std::fs::create_dir(base.0.join("bin")).unwrap();
        std::fs::write(base.0.join("bin/node"), "").unwrap();
        let mut permissions = std::fs::metadata(base.0.join("bin/node")).unwrap().permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut permissions, 0o755);
        std::fs::set_permissions(base.0.join("bin/node"), permissions).unwrap();

        let found = first_on(OsStr::new("nowhere:bin"), "node", &base.0);

        assert_eq!(found, Some(base.0.join("bin/node")), "a folder on PATH named relatively");
        assert_eq!(first_on(OsStr::new("nowhere"), "node", &base.0), None);
    }

    #[test]
    fn a_socket_path_too_long_for_a_unix_socket_is_refused_at_once() {
        assert!(fits(Path::new(&format!("/{}", "s".repeat(106)))).is_ok());
        assert!(fits(Path::new(&format!("/{}", "s".repeat(107)))).is_err());
    }
}
