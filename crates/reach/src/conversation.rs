//! The check: a conversation through the interface with the daemon's built-in test agent, every program in it
//! observed, and everything they reached judged.

use crate::terminal::Terminal;
use nullcode_reach::{Address, Allowed, Observation, Observed, Opened, Places, Reach};
use std::ffi::OsStr;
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
}

impl Expected {
    fn seen_in(&self, reaches: &[Reach]) -> bool {
        reaches.iter().any(|reach| match (self, reach) {
            (Self::Bind(socket), Reach::Address { call: "bind", address: Address::Unix(path) })
            | (Self::Connect(socket), Reach::Address { call: "connect", address: Address::Unix(path) }) => {
                path.written == *socket
            }
            (Self::Open(file), Reach::Open { opened: Opened::File(opened), .. }) => opened == file,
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
        }
    }
}

/// What `run` was not seen to do that it must have done.
fn missing(run: &Run) -> Vec<&Expected> {
    run.expected.iter().filter(|expected| !expected.seen_in(&run.observation.reaches)).collect()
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
    let mut unseen = Vec::new();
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
        unseen.extend(missing(run).into_iter().map(|expected| (run.name, expected)));
    }
    if breaches.is_empty() && unseen.is_empty() {
        println!("nullcode-reach: every system call made, every path named, and every address reached is allowed");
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
            eprintln!("  {name}: {breach}");
        }
        eprintln!("The rules are in crates/reach/src/allowed.rs, and the call table in crates/reach/src/calls.rs.");
    }
    ExitCode::FAILURE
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

fn converse(places: &Places, log: &Path) -> Result<Vec<Run>, String> {
    let [daemon, interface] = places.programs.as_slice() else { unreachable!("the places name both programs") };
    let reply_ends = nullcoded::REPLY.split_whitespace().last().expect("the reply has words");
    let mut runs = Vec::new();

    let connects = || vec![Expected::Connect(places.socket.clone())];

    let first = start_daemon(places, daemon, log)?;
    let (starting, mut terminal) =
        start_interface(places, interface, &["--agent".as_ref(), "test".as_ref(), places.folder.as_os_str()])?;
    // The session bar names the folder, and says the thread is idle after it once the thread is open.
    terminal.wait_for(&places.folder.to_string_lossy(), WAIT)?;
    terminal.wait_for("idle", WAIT)?;
    terminal.type_keys(b"Hello\r").map_err(|error| format!("cannot type into the interface: {error}"))?;
    terminal.wait_for(reply_ends, WAIT)?;
    terminal.type_keys(CONTROL_C).map_err(|error| format!("cannot type into the interface: {error}"))?;
    runs.push(finish("nullcode, starting a thread and sending a message", starting, connects())?);
    first.signal(libc::SIGTERM).map_err(|error| format!("cannot stop the daemon: {error}"))?;
    let (thread, file) = stored_thread(&places.state)?;
    let keeps = || vec![Expected::Bind(places.socket.clone()), Expected::Open(file.clone())];
    runs.push(finish("nullcoded, first run", first, keeps())?);

    let second = start_daemon(places, daemon, log)?;
    let (opening, mut terminal) = start_interface(places, interface, &["--thread".as_ref(), thread.as_ref()])?;
    terminal.wait_for(reply_ends, WAIT)?;
    terminal.type_keys(CONTROL_C).map_err(|error| format!("cannot type into the interface: {error}"))?;
    runs.push(finish("nullcode, opening the thread again", opening, connects())?);
    second.signal(libc::SIGTERM).map_err(|error| format!("cannot stop the daemon: {error}"))?;
    runs.push(finish("nullcoded, second run", second, keeps())?);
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

/// The daemon at `program`, observed, once it answers on its socket.
fn start_daemon(places: &Places, program: &Path, log: &Path) -> Result<Observed, String> {
    let log = File::options().create(true).append(true).open(log).map_err(|error| format!("cannot log: {error}"))?;
    let mut daemon = command(places, program);
    daemon.stdin(Stdio::null()).stdout(log.try_clone().map_err(|error| error.to_string())?).stderr(log);
    let daemon = Observed::start(daemon).map_err(|error| format!("cannot start the daemon: {error}"))?;
    let deadline = Instant::now() + WAIT;
    while !answers(&places.socket) {
        if Instant::now() > deadline {
            return Err(format!("the daemon did not answer on its socket within {WAIT:?}"));
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Ok(daemon)
}

/// Whether a daemon listening at `socket` sends its hello, which it does first on every connection. Closing then,
/// before sending one back, ends the connection without the daemon doing anything more.
fn answers(socket: &Path) -> bool {
    let Ok(stream) = UnixStream::connect(socket) else { return false };
    if stream.set_read_timeout(Some(WAIT)).is_err() {
        return false;
    }
    let mut hello = String::new();
    BufReader::new(stream).read_line(&mut hello).is_ok_and(|_| hello.ends_with('\n'))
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

fn finish(name: &'static str, program: Observed, expected: Vec<Expected>) -> Result<Run, String> {
    let observation = program.finish(WAIT).map_err(|error| format!("{name}: cannot observe its end: {error}"))?;
    if !observation.status.success() {
        return Err(format!("{name}: ended with {}", observation.status));
    }
    Ok(Run { name, observation, expected })
}

/// The id of the one thread the daemon keeps in `state`, and the file it keeps it in.
fn stored_thread(state: &Path) -> Result<(String, PathBuf), String> {
    let threads = state.join("threads");
    let listed = std::fs::read_dir(&threads).map_err(|error| format!("cannot list the threads: {error}"))?;
    let names: Vec<String> = listed.filter_map(|entry| entry.ok()?.file_name().into_string().ok()).collect();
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
    use nullcode_reach::Named;
    use std::os::unix::process::ExitStatusExt;

    fn run(reaches: Vec<Reach>) -> Run {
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

    #[test]
    fn a_socket_path_too_long_for_a_unix_socket_is_refused_at_once() {
        assert!(fits(Path::new(&format!("/{}", "s".repeat(106)))).is_ok());
        assert!(fits(Path::new(&format!("/{}", "s".repeat(107)))).is_err());
    }
}
