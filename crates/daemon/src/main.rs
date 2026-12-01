use lithium_protocol::{Home, RESTART_PENDING, local_socket_path, log_panics_by_place_only, refuse_unread_settings};
use lithiumd::{
    Agents, Antigravity, Bridge, Claude, Codex, Git, LOGIN, LocalSocket, Provided, Provider, SERVICE_COMMAND, Store,
    TOOLS_MODE, Terminals, TestAgent, bridge, claude_writer, codex_writer, serve, service, take_login_environment,
};
use std::io::Write;
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;
use tokio::signal::unix::{SignalKind, signal};

/// The longest a daemon that is stopping waits for its agents to end what they started. Each ending is bounded on its
/// own, well within this; this bounds whatever no one foresaw.
const STOPPED_WITHIN: Duration = Duration::from_secs(10);

/// Runs the daemon, or, as `lithiumd --login`, the daemon in what the user's login shell sets up, as its service runs
/// it; or, as `lithiumd tools`, the bridge a provider's program reaches the daemon's tools through, which starts no
/// runtime; or, as `lithiumd service`, the command that installs, restarts, and removes its service.
fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1);
    match args.next() {
        Some(mode) if mode == TOOLS_MODE => bridge(),
        Some(command) if command == SERVICE_COMMAND => service(args),
        first => {
            if first.is_some_and(|first| first == LOGIN) {
                take_login_environment();
            }
            raise_open_files_limit();
            daemon()
        }
    }
}

#[tokio::main]
async fn daemon() -> ExitCode {
    log_panics_by_place_only("lithiumd");
    if let Err(unread) = refuse_unread_settings() {
        eprintln!("lithiumd: {unread}");
        return ExitCode::FAILURE;
    }
    let (store, home) = match Home::of_this_user().and_then(|home| Ok((Store::open(home.path())?, home))) {
        Ok((store, home)) => {
            eprintln!("lithiumd: keeping everything in {}", home.path().display());
            (store, home)
        }
        Err(error) => {
            eprintln!("lithiumd: cannot open its home: {error}");
            return ExitCode::FAILURE;
        }
    };
    let listen = match lithiumd::listen_addresses() {
        Ok(listen) => listen,
        Err(error) => {
            eprintln!("lithiumd: {error}");
            return ExitCode::FAILURE;
        }
    };
    let path = local_socket_path();
    let socket = match LocalSocket::bind(&path) {
        Ok(socket) => socket,
        Err(error) => {
            eprintln!("lithiumd: cannot listen at {}: {error}", path.display());
            return ExitCode::FAILURE;
        }
    };
    eprintln!("lithiumd: listening at {}", path.display());
    clear_restart_pending(&home.userdata().join(RESTART_PENDING));
    let (Ok(mut interrupt), Ok(mut terminate)) = (signal(SignalKind::interrupt()), signal(SignalKind::terminate()))
    else {
        eprintln!("lithiumd: cannot watch for signals");
        return ExitCode::FAILURE;
    };
    let agents = Agents::new();
    // The bridge is this program, and runs in a thread's folder, so the socket is named from the root.
    let bridge =
        std::env::current_exe().and_then(|program| Bridge::new(agents.tools(), program, std::path::absolute(&path)?));
    let (claude, codex, antigravity) = (Claude::installed(), Codex::installed(), Antigravity::installed());
    let (claude, codex, antigravity) = match bridge {
        Ok(bridge) => (claude.offering(bridge.clone()), codex.offering(bridge.clone()), antigravity.offering(bridge)),
        Err(_) => {
            eprintln!("lithiumd: cannot name its own program and socket to agents, so they are offered no tools");
            (claude, codex, antigravity)
        }
    };
    let (git, terminals) = (Git::installed(), Terminals::login());
    let agents = registered(agents, &claude, &codex, &antigravity, &git);
    tokio::select! {
        result = serve(socket, store.clone(), agents, git.clone(), terminals.clone(), listen) => {
            let Err(error) = result;
            eprintln!("lithiumd: cannot read the stored threads: {error}");
            return ExitCode::FAILURE;
        }
        _ = interrupt.recv() => {}
        _ = terminate.recv() => {}
    }
    // Stopping goes in this order: no new client, as serving ends; every thread file the daemon changed written and
    // synced to disk as the store closes, after which nothing more is recorded; and only then the agents ended, so
    // that a turn they are cut off in reads back as cut off by the daemon stopping, every `git` ended, so that a
    // worktree being made, which the store can no longer keep a thread for, is taken away, and every terminal ended,
    // with what runs in it.
    let saved = store.close();
    let stopping =
        async { tokio::join!(claude.stop(), codex.stop(), antigravity.stop(), git.stop(), terminals.stop()) };
    let kill_now = || {
        claude.kill_now();
        codex.kill_now();
        antigravity.kill_now();
        git.kill_now();
        terminals.kill_now();
    };
    match end_agents(saved, stopping, kill_now, STOPPED_WITHIN, &mut std::io::stderr()).await {
        Ending::Stopped => ExitCode::SUCCESS,
        Ending::Failed => ExitCode::FAILURE,
        // Returning would wait for the runtime's tasks, which are what has not ended.
        Ending::Now => std::process::exit(1),
    }
}

/// Raises this process's soft limit on open files as far as its hard limit allows, as Node does at start, so that the
/// agents the daemon starts and the builds they run inherit that room rather than a login's default, which is 256 on
/// macOS. macOS refuses a soft limit above the kernel's own per-process cap even under an unlimited hard limit, so the
/// highest value it takes is searched for.
fn raise_open_files_limit() {
    let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: getrlimit only writes this process's own limit into `limit`.
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) } != 0 {
        return;
    }
    let set = |soft| {
        let raised = libc::rlimit { rlim_cur: soft, rlim_max: limit.rlim_max };
        // SAFETY: setrlimit only changes this process's own limit, and refuses a value it does not take.
        unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &raised) == 0 }
    };
    let (mut taken, mut refused) = (limit.rlim_cur, limit.rlim_max.min(1 << 20));
    if taken >= refused || set(refused) {
        return;
    }
    while refused - taken > 1 {
        let tried = taken + (refused - taken) / 2;
        if set(tried) { taken = tried } else { refused = tried }
    }
}

/// Removes the marker at `marker` that a restart is due, unless it names a version newer than this daemon's.
fn clear_restart_pending(marker: &Path) {
    let Ok(awaited) = std::fs::read_to_string(marker) else { return };
    if newer(awaited.trim(), env!("CARGO_PKG_VERSION")) {
        return;
    }
    if let Err(error) = std::fs::remove_file(marker) {
        eprintln!("lithiumd: cannot remove {}: {error}", marker.display());
    }
}

/// Whether `version` is a version of numbers parted by dots that comes after `than`.
fn newer(version: &str, than: &str) -> bool {
    let numbers = |version: &str| version.split('.').map(str::parse::<u64>).collect::<Result<Vec<_>, _>>().ok();
    matches!((numbers(version), numbers(than)), (Some(version), Some(than)) if version > than)
}

/// How a daemon that has stopped ends.
#[derive(Debug, PartialEq, Eq)]
enum Ending {
    /// It returns, having stopped cleanly.
    Stopped,
    /// It returns with a failing status.
    Failed,
    /// It exits at once with a failing status, without waiting for what has not ended.
    Now,
}

/// Ends the agents once the store has closed, `saved` saying whether the disk has every change the store recorded:
/// waits for `stopping` to end them, for at most `within`, and otherwise kills them with `kill_now`. Writes to `log`
/// how the stop went.
async fn end_agents(
    saved: bool,
    stopping: impl Future,
    kill_now: impl FnOnce(),
    within: Duration,
    log: &mut impl Write,
) -> Ending {
    let killed = tokio::time::timeout(within, stopping).await.is_err();
    // There is no one to tell of a log that cannot be written.
    if killed {
        kill_now();
        let _ = writeln!(log, "lithiumd: stopped without waiting any longer for its agents to end what they started");
    }
    // Whether every change is on disk is said last, however the agents ended. Which changes the disk lacks has been
    // said already, a line for each thread's file.
    if !saved {
        let _ = writeln!(log, "lithiumd: stopped before every change it made was on disk");
    } else if !killed {
        let _ = writeln!(log, "lithiumd: stopped");
    }
    match (killed, saved) {
        (true, _) => Ending::Now,
        (false, true) => Ending::Stopped,
        (false, false) => Ending::Failed,
    }
}

/// `agents` with every agent a client can start threads on, by name, the first also for a client that names none:
/// each of the user's accounts with each provider, the first named as its provider is, and the test agent. Each
/// provider is registered here and nowhere else.
fn registered(agents: Agents, claude: &Claude, codex: &Codex, antigravity: &Antigravity, git: &Git) -> Agents {
    let (claude, codex, antigravity) = (claude.clone(), codex.clone(), antigravity.clone());
    let (claude_git, codex_git) = (git.clone(), git.clone());
    let claude = Provider {
        name: "Claude".to_owned(),
        hears_limits: true,
        takes_arguments: true,
        takes_key: false,
        agent: Arc::new(move |launching| {
            let writer = Some(claude_writer(&claude_git, launching.clone()));
            let claude = claude.on(launching);
            let (lister, commander) = (claude.lister(), claude.commander());
            let constructor = Arc::new(move |folder: &Path, session| Box::new(claude.agent(folder, session)) as _);
            Provided { constructor, lister, commander, changed: None, live: false, writer }
        }),
    };
    let codex = Provider {
        name: "Codex".to_owned(),
        hears_limits: true,
        takes_arguments: true,
        takes_key: false,
        agent: Arc::new(move |launching| {
            let writer = Some(codex_writer(&codex_git, launching.clone()));
            let codex = codex.on(launching);
            let (lister, commander) = (codex.lister(), codex.commander());
            let constructor =
                Arc::new(move |folder: &Path, conversation| Box::new(codex.agent(folder, conversation)) as _);
            Provided { constructor, lister, commander, changed: None, live: false, writer }
        }),
    };
    let antigravity = Provider {
        name: "Antigravity".to_owned(),
        hears_limits: false,
        takes_arguments: false,
        takes_key: true,
        agent: Arc::new(move |launching| {
            let antigravity = antigravity.on(launching);
            let (lister, commander) = (antigravity.lister(), antigravity.commander());
            let (changed, writer) = (Some(antigravity.changed_commands()), Some(antigravity.writer()));
            let constructor = Arc::new(move |folder: &Path, session| Box::new(antigravity.agent(folder, session)) as _);
            Provided { constructor, lister, commander, changed, live: true, writer }
        }),
    };
    agents.provide("claude", claude).provide("codex", codex).provide("antigravity", antigravity).register_choosing(
        "test",
        |_, _| Box::new(TestAgent::default()),
        TestAgent::lister(),
    )
}

#[cfg(test)]
mod tests {
    use super::{Ending, STOPPED_WITHIN, end_agents};

    /// The last line of a stop says whether the disk has every change, whether the agents stopped when asked or were
    /// killed for not stopping, and a stop that kills them ends at once, failing.
    #[tokio::test(start_paused = true)]
    async fn the_last_line_of_a_stop_says_whether_every_change_is_on_disk_though_the_agents_would_not_stop() {
        let waited = "lithiumd: stopped without waiting any longer for its agents to end what they started";
        let unsaved = "lithiumd: stopped before every change it made was on disk";
        let cases = [
            (true, false, Ending::Stopped, vec!["lithiumd: stopped"]),
            (false, false, Ending::Failed, vec![unsaved]),
            (true, true, Ending::Now, vec![waited]),
            (false, true, Ending::Now, vec![waited, unsaved]),
        ];
        for (saved, ignoring, ending, lines) in cases {
            let (mut log, mut killed) = (Vec::new(), false);
            // A provider that ignores being asked to stop never ends of itself.
            let stopping = async move {
                if ignoring {
                    std::future::pending::<()>().await;
                }
            };
            let ended = end_agents(saved, stopping, || killed = true, STOPPED_WITHIN, &mut log).await;
            let log = String::from_utf8(log).unwrap();
            let case = format!("saved: {saved}, ignoring the stop: {ignoring}");
            assert_eq!((ended, killed), (ending, ignoring), "{case}");
            assert_eq!(log.lines().collect::<Vec<_>>(), lines, "{case}");
        }
    }
}
