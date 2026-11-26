//! The check: a conversation through the interface with the daemon's built-in test agent, and, where the Agent SDK is
//! installed, another with Claude, through its adapter and the SDK, with a stand-in for `claude`; every program in
//! them observed, and everything they reached judged.

use crate::terminal::Terminal;
use nullcode_protocol::{Hello, ItemKind, ItemState, Thread, ThreadEvent, ThreadId, decode};
use nullcode_reach::{
    Address, Allowed, ClaudeAdapter, Observation, Observed, Opened, Places, Reach, Reached, SDK, STAND_IN_REPLY,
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
            Self::Start(program) => write!(formatter, "start {}", program.display()),
        }
    }
}

/// What `run` was not seen to do that it must have done.
fn missing(run: &Run) -> Vec<&Expected> {
    run.expected.iter().filter(|expected| !expected.seen_in(&run.observation.reaches)).collect()
}

pub fn check(daemon: &Path, interface: &Path, stand_in: &Path) -> ExitCode {
    let scratch = match Scratch::new() {
        Ok(scratch) => scratch,
        Err(error) => return failed(format!("cannot make a directory to run in: {error}")),
    };
    let places = match places(&scratch, daemon, interface) {
        Ok(places) => places,
        Err(error) => return failed(error),
    };
    let claude = match Claude::installed(&scratch, &places, stand_in) {
        Ok(claude) => claude,
        Err(error) => return failed(error),
    };
    let allowed = Allowed::new(&places).and_then(|allowed| match &claude {
        Some(claude) => allowed.with_adapter(&claude.adapter),
        None => Ok(allowed),
    });
    let allowed = match allowed {
        Ok(allowed) => allowed,
        Err(error) => return failed(format!("cannot work out what the programs are allowed: {error}")),
    };
    let runs = RefCell::new(Vec::new());
    let conversation = converse(&places, claude.as_ref(), &scratch.0.join("daemon.log"), &runs);
    let runs = runs.into_inner();

    println!("nullcode-reach: what each program reached in the conversations, in the order first reached:");
    let mut breaches = Vec::new();
    let mut unseen = Vec::new();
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
        let log = std::fs::read_to_string(scratch.0.join("daemon.log")).unwrap_or_default();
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
             and the call table in crates/reach/src/calls.rs."
        );
    }
    ExitCode::FAILURE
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

/// Holds the conversations, the one with Claude only if `claude` is given, recording each program's run in `runs` as
/// it ends, or, if a conversation fails, once it has been ended, so that what each reached is judged either way.
fn converse(places: &Places, claude: Option<&Claude>, log: &Path, runs: &RefCell<Vec<Run>>) -> Result<(), String> {
    let [daemon, interface] = places.programs.as_slice() else { unreachable!("the places name both programs") };
    let reply_ends = nullcoded::REPLY.split_whitespace().last().expect("the reply has words");
    let connects = || vec![Expected::Connect(places.socket.clone())];

    let first = Running::new("nullcoded, first run", start_daemon(places, daemon, None, log)?, runs);
    first.until_it_answers(&places.socket)?;
    let (starting, mut terminal) =
        start_interface(places, interface, &["--agent".as_ref(), "test".as_ref(), places.folder.as_os_str()])?;
    let starting = Running::new("nullcode, starting a thread and sending a message", starting, runs);
    // The bar names the folder of the new thread, and says it is idle after it, once the interface has connected.
    terminal.wait_for(&places.folder.to_string_lossy(), WAIT)?;
    terminal.wait_for("idle", WAIT)?;
    terminal.type_keys(format!("{MESSAGE}\r").as_bytes()).map_err(|error| format!("cannot type: {error}"))?;
    terminal.wait_for(reply_ends, WAIT)?;
    terminal.type_keys(CONTROL_C).map_err(|error| format!("cannot type into the interface: {error}"))?;
    starting.finish(connects())?;
    first.signal(libc::SIGTERM)?;
    let (thread, file) = stored_thread(&places.state, &[])?;
    let keeps = || vec![Expected::Bind(places.socket.clone()), Expected::Open(file.clone())];
    first.finish(keeps())?;
    recorded(&file, nullcoded::REPLY)?;

    let second = Running::new("nullcoded, second run", start_daemon(places, daemon, None, log)?, runs);
    second.until_it_answers(&places.socket)?;
    let (opening, mut terminal) = start_interface(places, interface, &["--thread".as_ref(), thread.as_ref()])?;
    let opening = Running::new("nullcode, opening the thread again", opening, runs);
    // Each word of the reply, in order, as the interface draws it from the thread the daemon read back.
    for word in drawn_words(nullcoded::REPLY) {
        terminal.wait_for(&word, WAIT)?;
    }
    terminal.type_keys(CONTROL_C).map_err(|error| format!("cannot type into the interface: {error}"))?;
    opening.finish(connects())?;
    second.signal(libc::SIGTERM)?;
    second.finish(keeps())?;
    match claude {
        Some(claude) => converse_with_claude(places, claude, &thread, log, runs),
        None => Ok(()),
    }
}

/// Holds a conversation with Claude, in a thread of its own beside `others`: it starts the thread, sends a message,
/// and waits for the stand-in's reply, which comes through `claude`'s adapter and the SDK, then stops both programs.
fn converse_with_claude(
    places: &Places,
    claude: &Claude,
    others: &str,
    log: &Path,
    runs: &RefCell<Vec<Run>>,
) -> Result<(), String> {
    let [daemon, interface] = places.programs.as_slice() else { unreachable!("the places name both programs") };
    let reply_ends = STAND_IN_REPLY.split_whitespace().last().expect("the reply has words");
    let started = Running::new("nullcoded, with Claude", start_daemon(places, daemon, Some(&claude.path), log)?, runs);
    started.until_it_answers(&places.socket)?;
    let (starting, mut terminal) =
        start_interface(places, interface, &["--agent".as_ref(), "claude".as_ref(), places.folder.as_os_str()])?;
    let starting = Running::new("nullcode, starting a thread on Claude and sending a message", starting, runs);
    terminal.wait_for(&places.folder.to_string_lossy(), WAIT)?;
    terminal.wait_for("idle", WAIT)?;
    terminal.type_keys(format!("{MESSAGE}\r").as_bytes()).map_err(|error| format!("cannot type: {error}"))?;
    terminal.wait_for(reply_ends, WAIT)?;
    terminal.type_keys(CONTROL_C).map_err(|error| format!("cannot type into the interface: {error}"))?;
    starting.finish(vec![Expected::Connect(places.socket.clone())])?;
    started.signal(libc::SIGTERM)?;
    let (_, file) = stored_thread(&places.state, &[others])?;
    started.finish(vec![
        Expected::Start(claude.adapter.node.clone()),
        Expected::Open(claude.sdk.clone()),
        Expected::Start(claude.adapter.claude.clone()),
        Expected::Open(file.clone()),
    ])?;
    recorded(&file, STAND_IN_REPLY)
}

/// The conversation with Claude, where the Agent SDK is installed at the version its lockfile pins.
struct Claude {
    adapter: ClaudeAdapter,
    /// The `PATH` the daemon runs with, on which `node` and `claude` are found first where the check put them.
    path: OsString,
    /// The SDK's entry, which Node must be seen to open.
    sdk: PathBuf,
}

/// The directory of the daemon's adapter, without the `..` the daemon names it by where it can be followed.
fn adapter_directory() -> PathBuf {
    let directory = Path::new(nullcoded::CLAUDE_ADAPTER).parent().expect("the adapter is a file in a directory");
    std::fs::canonicalize(directory).unwrap_or_else(|_| directory.to_owned())
}

impl Claude {
    /// The conversation with Claude, with `stand_in` for `claude` and the first `node` on `PATH`, or `None` where the
    /// SDK is not installed. Installed at another version than its lockfile pins, it is not the SDK to observe.
    fn installed(scratch: &Scratch, places: &Places, stand_in: &Path) -> Result<Option<Self>, String> {
        let directory = adapter_directory();
        if pinned_sdk(&directory)?.is_none() {
            return Ok(None);
        }
        let here = std::env::current_dir().map_err(|error| format!("cannot learn the working directory: {error}"))?;
        let found = std::env::var_os("PATH").and_then(|path| first_on(&path, "node", &here));
        let node = found.ok_or("the Agent SDK is installed, but no `node` is on PATH to run its adapter")?;
        let canonical =
            |path: &Path| std::fs::canonicalize(path).map_err(|error| format!("{}: {error}", path.display()));
        let bin = scratch.0.join("bin");
        let link = |target: &Path, name: &str| {
            std::os::unix::fs::symlink(target, bin.join(name))
                .map(|()| bin.join(name))
                .map_err(|error| format!("cannot put {name} on the daemon's PATH: {error}"))
        };
        std::fs::create_dir(&bin).map_err(|error| format!("cannot make a directory for PATH: {error}"))?;
        let (node, claude) = (link(&node, "node")?, link(&canonical(stand_in)?, "claude")?);
        let path = std::env::var_os("PATH").unwrap_or_default();
        let path = std::env::join_paths(std::iter::once(bin.clone()).chain(std::env::split_paths(&path)))
            .map_err(|error| format!("cannot make the daemon's PATH: {error}"))?;
        Ok(Some(Self {
            adapter: ClaudeAdapter {
                daemon: places.programs[0].clone(),
                node,
                program: nullcoded::CLAUDE_ADAPTER.into(),
                claude,
            },
            path,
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

/// Whether the thread's `file` records the exchange: the message sent and the agent's whole `reply`, each complete.
fn recorded(file: &Path, reply: &str) -> Result<(), String> {
    let text = std::fs::read_to_string(file).map_err(|error| format!("cannot read {}: {error}", file.display()))?;
    holds_the_exchange(&text, reply).map_err(|error| format!("{}: {error}", file.display()))
}

fn holds_the_exchange(text: &str, reply: &str) -> Result<(), String> {
    let mut lines = text.lines();
    lines.next().ok_or("it is empty")?;
    // After the header, each line is a change to the thread, as the daemon sends it to clients, or what the thread's
    // agent keeps for itself, which no client sees, as Claude keeps its session.
    let mut thread = Thread::new(ThreadId(0), "", "");
    for (number, line) in lines.enumerate() {
        let kept = serde_json::from_str::<serde_json::Value>(line).is_ok_and(|line| line["type"] == "agent_kept");
        if kept {
            continue;
        }
        let change =
            decode::<ThreadEvent>(line).map_err(|error| format!("line {} is no change: {error}", number + 2))?;
        thread.apply(&change);
    }
    let held: Vec<_> = thread.items.iter().map(|item| (item.kind, item.text.as_str(), item.state)).collect();
    let exchange =
        [(ItemKind::UserMessage, MESSAGE, ItemState::Complete), (ItemKind::AssistantText, reply, ItemState::Complete)];
    if held != exchange {
        return Err(format!("it does not hold the message sent and the whole reply, but {held:?}"));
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

/// What the interface quits on.
const CONTROL_C: &[u8] = b"\x03";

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

/// The daemon at `program`, observed, with `path` as its `PATH`, or else the check's own.
fn start_daemon(places: &Places, program: &Path, path: Option<&OsStr>, log: &Path) -> Result<Observed, String> {
    let log = File::options().create(true).append(true).open(log).map_err(|error| format!("cannot log: {error}"))?;
    let mut daemon = command(places, program, path);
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
fn stored_thread(state: &Path, others: &[&str]) -> Result<(String, PathBuf), String> {
    let threads = state.join("threads");
    let listed = std::fs::read_dir(&threads).map_err(|error| format!("cannot list the threads: {error}"))?;
    let names: Vec<String> = listed
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|name| !others.iter().any(|other| name.strip_suffix(".jsonl") == Some(*other)))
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
    use nullcode_reach::Named;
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

    /// A thread file of the conversation, with the reply its agent gave.
    fn thread_file(reply: &str) -> String {
        let change = |event: &ThreadEvent| String::from_utf8(nullcode_protocol::encode(event)).unwrap();
        let (message, answer) = (nullcode_protocol::ItemId(0), nullcode_protocol::ItemId(1));
        let mut file = String::from(
            "{\"format\":\"nullcode-thread\",\"version\":1,\"id\":1,\"agent\":\"test\",\"folder\":\"/\"}\n",
        );
        for event in [
            ThreadEvent::MessageWaiting { item: message, text: MESSAGE.to_owned() },
            ThreadEvent::TurnStarted { message },
            ThreadEvent::ItemStarted { item: answer, kind: ItemKind::AssistantText, text: String::new() },
            ThreadEvent::TextAppended { item: answer, text: reply.to_owned() },
            ThreadEvent::ItemCompleted { item: answer },
            ThreadEvent::TurnCompleted,
        ] {
            file.push_str(&change(&event));
        }
        file
    }

    #[test]
    fn only_a_thread_file_holding_the_message_and_the_whole_reply_records_the_exchange() {
        let header = "{\"format\":\"nullcode-thread\",\"version\":1,\"id\":1,\"agent\":\"test\",\"folder\":\"/\"}\n";

        let reply = nullcoded::REPLY;
        assert_eq!(holds_the_exchange(&thread_file(reply), reply), Ok(()));
        assert!(holds_the_exchange("", reply).is_err(), "an empty file");
        assert!(holds_the_exchange(header, reply).is_err(), "a thread with nothing in it");
        let half = "Hello from the built-in test agent.";
        assert!(holds_the_exchange(&thread_file(half), reply).is_err(), "half the reply");
        assert!(holds_the_exchange(&(thread_file(reply) + "arrives.\n"), reply).is_err(), "a line not a change");
        let kept = thread_file(reply) + "{\"type\":\"agent_kept\",\"kept\":\"session\"}\n";
        assert_eq!(holds_the_exchange(&kept, reply), Ok(()), "what the agent keeps for itself");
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
