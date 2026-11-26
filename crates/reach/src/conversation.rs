//! The check: a conversation through the interface with the daemon's built-in test agent, in a thread started in a
//! new worktree of a repository, every program in it observed, the git the daemon starts among them, and everything
//! they reached judged.

use crate::terminal::Terminal;
use nullcode_protocol::{Hello, ItemKind, ItemState, Thread, ThreadEvent, ThreadId, decode};
use nullcode_reach::{Address, Allowed, Observation, Observed, Opened, Places, Reach};
use std::cell::RefCell;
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
    Exec(PathBuf),
}

impl Expected {
    fn seen_in(&self, reaches: &[Reach]) -> bool {
        reaches.iter().any(|reach| match (self, reach) {
            (Self::Bind(socket), Reach::Address { call: "bind", address: Address::Unix(path) })
            | (Self::Connect(socket), Reach::Address { call: "connect", address: Address::Unix(path) }) => {
                path.written == *socket
            }
            (Self::Open(file), Reach::Open { opened: Opened::File(opened), .. }) => opened == file,
            (Self::Exec(program), Reach::Exec { path }) => path.written == *program,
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
            Self::Exec(program) => write!(formatter, "start {}", program.display()),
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
    let runs = RefCell::new(Vec::new());
    let conversation = converse(&places, &scratch.0.join("daemon.log"), &runs);
    let runs = runs.into_inner();

    println!(
        "nullcode-reach: what each program reached in a conversation with the test agent, in the order first reached:"
    );
    let mut breaches = Vec::new();
    let mut unseen = Vec::new();
    for run in &runs {
        println!("  {}", run.name);
        if let Some(call) = &run.observation.ended_at {
            println!("    ended by the observer, before the kernel ran it, at: {call}");
        }
        let mut seen = Vec::new();
        for reach in &run.observation.reaches {
            if !seen.contains(&reach) {
                seen.push(reach);
                println!("    {reach}");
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
    repository(&folder)?;
    let git = found_on_path("git").ok_or("git is not on PATH, and the daemon runs it")?;
    let exec_path = git_exec_path(&git)?;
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
        started: vec![git.clone(), exec_path.join("git")],
    })
}

/// Makes `folder` a Git repository on `main` with one commit, as a project is, by the `git` on `PATH`, unobserved,
/// with no settings but its own.
fn repository(folder: &Path) -> Result<(), String> {
    let git = |args: &[&str]| {
        let status = Command::new("git")
            .arg("-C")
            .arg(folder)
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map_err(|error| format!("cannot run git to make the thread's repository: {error}"))?;
        match status.success() {
            true => Ok(()),
            false => Err(format!("git {} ended with {status}, making the thread's repository", args.join(" "))),
        }
    };
    git(&["init", "--quiet", "--initial-branch=main"])?;
    git(&["config", "user.name", "Null Code"])?;
    git(&["config", "user.email", "check@nullcode.invalid"])?;
    std::fs::write(folder.join("README.md"), "A project.\n").map_err(|error| format!("cannot write: {error}"))?;
    git(&["add", "README.md"])?;
    git(&["commit", "--quiet", "--message", "Begin"])
}

/// Where `git` keeps the programs it starts itself, its own among them, which it finds there first.
fn git_exec_path(git: &Path) -> Result<PathBuf, String> {
    let output = Command::new(git)
        .arg("--exec-path")
        .stdin(Stdio::null())
        .output()
        .map_err(|error| format!("cannot ask git where its programs are: {error}"))?;
    let path = String::from_utf8(output.stdout).map_err(|_| "git's programs are at a path that is not UTF-8")?;
    match output.status.success() {
        true => Ok(PathBuf::from(path.trim_end())),
        false => Err(format!("git --exec-path ended with {}", output.status)),
    }
}

/// The first `name` in a directory of `PATH`, as a program started by that name is found.
fn found_on_path(name: &str) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|directory| directory.join(name)).find(|program| {
        program.metadata().is_ok_and(|found| found.is_file() && found.permissions().mode() & 0o111 != 0)
    })
}

/// Holds the conversation, recording each program's run in `runs` as it ends, or, if the conversation fails, once it
/// has been ended, so that what each reached is judged either way.
fn converse(places: &Places, log: &Path, runs: &RefCell<Vec<Run>>) -> Result<(), String> {
    let [daemon, interface] = places.programs.as_slice() else { unreachable!("the places name both programs") };
    let reply_ends = nullcoded::REPLY.split_whitespace().last().expect("the reply has words");
    let connects = || vec![Expected::Connect(places.socket.clone())];

    let first = Running::new("nullcoded, first run", start_daemon(places, daemon, log)?, runs);
    first.until_it_answers(&places.socket)?;
    let (starting, mut terminal) =
        start_interface(places, interface, &["--agent".as_ref(), "test".as_ref(), places.folder.as_os_str()])?;
    let starting = Running::new("nullcode, starting a thread and sending a message", starting, runs);
    // The bar names the folder of the new thread, and says it is idle after it, once the interface has connected.
    terminal.wait_for(&places.folder.to_string_lossy(), WAIT)?;
    terminal.wait_for("idle", WAIT)?;
    // The thread starts in a new worktree, on a branch the daemon names: enter leaves the branch empty.
    terminal.type_keys(CONTROL_G).map_err(|error| format!("cannot type into the interface: {error}"))?;
    terminal.wait_for("worktree on branch", WAIT)?;
    terminal.type_keys(format!("\r{MESSAGE}\r").as_bytes()).map_err(|error| format!("cannot type: {error}"))?;
    terminal.wait_for(reply_ends, WAIT)?;
    terminal.type_keys(CONTROL_C).map_err(|error| format!("cannot type into the interface: {error}"))?;
    starting.finish(connects())?;
    first.signal(libc::SIGTERM)?;
    let (thread, file) = stored_thread(&places.state)?;
    let git = places.started.clone().into_iter().map(Expected::Exec);
    let made =
        vec![Expected::Bind(places.socket.clone()), Expected::Open(file.clone())].into_iter().chain(git).collect();
    first.finish(made)?;
    recorded(&file)?;
    let worktree = places.state.join("worktrees/folder").join(BRANCH);
    if !worktree.join("README.md").is_file() {
        return Err(format!("the thread's worktree is not at {}, with the repository's commit", worktree.display()));
    }
    let keeps = || vec![Expected::Bind(places.socket.clone()), Expected::Open(file.clone())];

    let second = Running::new("nullcoded, second run", start_daemon(places, daemon, log)?, runs);
    second.until_it_answers(&places.socket)?;
    let (opening, mut terminal) = start_interface(places, interface, &["--thread".as_ref(), thread.as_ref()])?;
    let opening = Running::new("nullcode, opening the thread again", opening, runs);
    // The bar names the worktree's branch, then each word of the reply, in order, as the interface draws it from the
    // thread the daemon read back.
    terminal.wait_for(&format!("worktree {BRANCH}"), WAIT)?;
    for word in drawn_words(nullcoded::REPLY) {
        terminal.wait_for(&word, WAIT)?;
    }
    terminal.type_keys(CONTROL_C).map_err(|error| format!("cannot type into the interface: {error}"))?;
    opening.finish(connects())?;
    second.signal(libc::SIGTERM)?;
    second.finish(keeps())?;
    Ok(())
}

/// The words of the Markdown `text` as they are drawn: without the marks that make them bold, and without the
/// marks that begin each point of a list, which are drawn otherwise.
fn drawn_words(text: &str) -> Vec<String> {
    text.split_whitespace().map(|word| word.replace('*', "")).filter(|word| word != "-").collect()
}

/// Whether the thread's `file` records the exchange: the message sent and the test agent's whole reply, each
/// complete.
fn recorded(file: &Path) -> Result<(), String> {
    let text = std::fs::read_to_string(file).map_err(|error| format!("cannot read {}: {error}", file.display()))?;
    holds_the_exchange(&text).map_err(|error| format!("{}: {error}", file.display()))
}

fn holds_the_exchange(text: &str) -> Result<(), String> {
    let mut lines = text.lines();
    lines.next().ok_or("it is empty")?;
    // After the header, each line is a change to the thread, as the daemon sends it to clients.
    let mut thread = Thread::new(ThreadId(0), "", "");
    for (number, line) in lines.enumerate() {
        let change =
            decode::<ThreadEvent>(line).map_err(|error| format!("line {} is no change: {error}", number + 2))?;
        thread.apply(&change);
    }
    let held: Vec<_> = thread.items.iter().map(|item| (item.kind, item.text.as_str(), item.state)).collect();
    let exchange = [
        (ItemKind::UserMessage, MESSAGE, ItemState::Complete),
        (ItemKind::AssistantText, nullcoded::REPLY, ItemState::Complete),
    ];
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

/// What chooses, on a new thread's page, to start it in a new worktree.
const CONTROL_G: &[u8] = b"\x07";

/// The branch the daemon names the first worktree's.
const BRANCH: &str = "nullcode-1";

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
    // Only where the daemon's git is, so that its search for git reaches into no other directory of the user's
    // PATH, some of which lie in the home directory.
    if let Some(git) = places.started.first().and_then(|git| git.parent()) {
        command.env("PATH", git);
    }
    command
}

/// The daemon at `program`, observed.
fn start_daemon(places: &Places, program: &Path, log: &Path) -> Result<Observed, String> {
    let log = File::options().create(true).append(true).open(log).map_err(|error| format!("cannot log: {error}"))?;
    let mut daemon = command(places, program);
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
    let mut terminal = Terminal::open(160, 30).map_err(|error| format!("cannot open a terminal: {error}"))?;
    let mut interface = command(places, program);
    interface.args(args);
    terminal.attach(&mut interface).map_err(|error| format!("cannot open a terminal: {error}"))?;
    let interface = Observed::start(interface).map_err(|error| format!("cannot start the interface: {error}"))?;
    Ok((interface, terminal))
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

        assert_eq!(holds_the_exchange(&thread_file(nullcoded::REPLY)), Ok(()));
        assert!(holds_the_exchange("").is_err(), "an empty file");
        assert!(holds_the_exchange(header).is_err(), "a thread with nothing in it");
        assert!(holds_the_exchange(&thread_file("Hello from the built-in test agent.")).is_err(), "half the reply");
        assert!(holds_the_exchange(&(thread_file(nullcoded::REPLY) + "arrives.\n")).is_err(), "a line not a change");
    }

    #[test]
    fn a_socket_path_too_long_for_a_unix_socket_is_refused_at_once() {
        assert!(fits(Path::new(&format!("/{}", "s".repeat(106)))).is_ok());
        assert!(fits(Path::new(&format!("/{}", "s".repeat(107)))).is_err());
    }
}
