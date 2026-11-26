//! The check: a conversation through the interface with the daemon's built-in test agent, every program in it
//! observed, and everything they reached judged.

use crate::terminal::Terminal;
use nullcode_reach::{Allowed, Observation, Observed, Places};
use std::ffi::OsStr;
use std::fs::File;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

/// The longest any step may take: far more than any takes, so a slow machine never fails the check.
const WAIT: Duration = Duration::from_secs(10);

/// One program's part in the conversation.
struct Run {
    name: &'static str,
    observation: Observation,
}

pub fn check(daemon: &Path, interface: &Path) -> ExitCode {
    let scratch = match Scratch::new() {
        Ok(scratch) => scratch,
        Err(error) => return failed(format!("cannot make a directory to run in: {error}")),
    };
    let places = match places(&scratch, daemon, interface) {
        Ok(places) => places,
        Err(error) => return failed(error),
    };
    let allowed = match Allowed::new(&places) {
        Ok(allowed) => allowed,
        Err(error) => return failed(format!("cannot work out what the programs are allowed: {error}")),
    };
    let runs = match converse(&places, &scratch.0.join("daemon.log")) {
        Ok(runs) => runs,
        Err(error) => {
            let log = std::fs::read_to_string(scratch.0.join("daemon.log")).unwrap_or_default();
            return failed(format!(
                "the conversation failed, so nothing was judged: {error}\nthe daemon's log:\n{log}"
            ));
        }
    };

    println!(
        "nullcode-reach: what each program reached in a conversation with the test agent, in the order first reached:"
    );
    let mut breaches = Vec::new();
    for run in &runs {
        println!("  {}", run.name);
        let mut seen = Vec::new();
        for reach in &run.observation.reaches {
            if !seen.contains(&reach) {
                seen.push(reach);
                println!("    {reach}");
            }
        }
        breaches.extend(allowed.breaches(&run.observation.reaches).into_iter().map(|breach| (run.name, breach)));
    }
    if breaches.is_empty() {
        println!("nullcode-reach: every file opened and every address reached is allowed");
        return ExitCode::SUCCESS;
    }
    eprintln!("nullcode-reach: FAILED: the programs reached what they are not allowed to:");
    for (name, breach) in breaches {
        eprintln!("  {name}: {breach}");
    }
    eprintln!("The rules are in crates/reach/src/allowed.rs.");
    ExitCode::FAILURE
}

fn failed(error: String) -> ExitCode {
    eprintln!("nullcode-reach: FAILED: {error}");
    ExitCode::FAILURE
}

fn places(scratch: &Scratch, daemon: &Path, interface: &Path) -> Result<Places, String> {
    let home = std::env::var_os("HOME").ok_or("HOME is not set, so the home directory is unknown")?;
    let canonical = |path: &Path| std::fs::canonicalize(path).map_err(|error| format!("{}: {error}", path.display()));
    let folder = scratch.0.join("folder");
    std::fs::create_dir(&folder).map_err(|error| format!("cannot make the thread's folder: {error}"))?;
    Ok(Places {
        home: canonical(Path::new(&home))?,
        state: scratch.0.join("state"),
        socket: scratch.0.join("nullcoded.sock"),
        folder,
        programs: vec![canonical(daemon)?, canonical(interface)?],
    })
}

fn converse(places: &Places, log: &Path) -> Result<Vec<Run>, String> {
    let [daemon, interface] = places.programs.as_slice() else { unreachable!("the places name both programs") };
    let reply_ends = nullcoded::REPLY.split_whitespace().last().expect("the reply has words");
    let mut runs = Vec::new();

    let first = start_daemon(places, daemon, log)?;
    let (starting, mut terminal) =
        start_interface(places, interface, &["--agent".as_ref(), "test".as_ref(), places.folder.as_os_str()])?;
    // The session bar says so once the thread is open.
    terminal.wait_for("idle", WAIT)?;
    terminal.type_keys(b"Hello\r").map_err(|error| format!("cannot type into the interface: {error}"))?;
    terminal.wait_for(reply_ends, WAIT)?;
    terminal.type_keys(CONTROL_C).map_err(|error| format!("cannot type into the interface: {error}"))?;
    runs.push(finish("nullcode, starting a thread and sending a message", starting)?);
    first.signal(libc::SIGTERM).map_err(|error| format!("cannot stop the daemon: {error}"))?;
    runs.push(finish("nullcoded, first run", first)?);

    let thread = stored_thread(&places.state)?;
    let second = start_daemon(places, daemon, log)?;
    let (opening, mut terminal) = start_interface(places, interface, &["--thread".as_ref(), thread.as_ref()])?;
    terminal.wait_for(reply_ends, WAIT)?;
    terminal.type_keys(CONTROL_C).map_err(|error| format!("cannot type into the interface: {error}"))?;
    runs.push(finish("nullcode, opening the thread again", opening)?);
    second.signal(libc::SIGTERM).map_err(|error| format!("cannot stop the daemon: {error}"))?;
    runs.push(finish("nullcoded, second run", second)?);
    Ok(runs)
}

/// What the interface quits on.
const CONTROL_C: &[u8] = b"\x03";

/// `program` set to run in an environment of only what the conversation needs, with the user's own home directory,
/// so that whatever a program would read there is reached for where it really is.
fn command(places: &Places, program: &Path) -> Command {
    let mut command = Command::new(program);
    command
        .env_clear()
        .env("HOME", &places.home)
        .env("TERM", "xterm-256color")
        .env("NULLCODE_STATE_DIR", &places.state)
        .env("NULLCODE_SOCKET", &places.socket);
    if let Some(path) = std::env::var_os("PATH") {
        command.env("PATH", path);
    }
    command
}

/// The daemon at `program`, observed, once it is listening.
fn start_daemon(places: &Places, program: &Path, log: &Path) -> Result<Observed, String> {
    let log = File::options().create(true).append(true).open(log).map_err(|error| format!("cannot log: {error}"))?;
    let mut daemon = command(places, program);
    daemon.stdin(Stdio::null()).stdout(log.try_clone().map_err(|error| error.to_string())?).stderr(log);
    let daemon = Observed::start(daemon).map_err(|error| format!("cannot start the daemon: {error}"))?;
    let deadline = Instant::now() + WAIT;
    while !places.socket.exists() {
        if Instant::now() > deadline {
            return Err(format!("the daemon did not listen within {WAIT:?}"));
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Ok(daemon)
}

/// The interface at `program`, observed, in a terminal of its own.
fn start_interface(places: &Places, program: &Path, args: &[&OsStr]) -> Result<(Observed, Terminal), String> {
    let mut terminal = Terminal::open(100, 30).map_err(|error| format!("cannot open a terminal: {error}"))?;
    let mut interface = command(places, program);
    interface.args(args);
    terminal.attach(&mut interface).map_err(|error| format!("cannot open a terminal: {error}"))?;
    let interface = Observed::start(interface).map_err(|error| format!("cannot start the interface: {error}"))?;
    Ok((interface, terminal))
}

fn finish(name: &'static str, program: Observed) -> Result<Run, String> {
    let observation = program.finish(WAIT).map_err(|error| format!("{name}: cannot observe its end: {error}"))?;
    if !observation.status.success() {
        return Err(format!("{name}: ended with {}", observation.status));
    }
    Ok(Run { name, observation })
}

/// The id of the one thread the daemon keeps in `state`.
fn stored_thread(state: &Path) -> Result<String, String> {
    let threads =
        std::fs::read_dir(state.join("threads")).map_err(|error| format!("cannot list the threads: {error}"))?;
    let names: Vec<String> = threads.filter_map(|entry| entry.ok()?.file_name().into_string().ok()).collect();
    match names.as_slice() {
        [name] => name.strip_suffix(".jsonl").map(str::to_owned).ok_or_else(|| format!("{name} is not a thread")),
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
