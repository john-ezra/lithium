use lithium_local::local_socket_path;
use lithium_protocol::{Home, ON_OPEN, RESTART_PENDING, canonical, log_panics_by_place_only, refuse_unread_settings};
use lithium_update::command_name;
use lithiumd::{
    Agents, Antigravity, Bridge, Claude, Codex, DOCTOR_COMMAND, Git, LOGIN, LocalSocket, Provider, ProviderParts,
    SERVICE_COMMAND, Store, TOOLS_MODE, Terminals, TestAgent, UNINSTALL_COMMAND, bridge, claude_writer, codex_writer,
    doctor, end_on_panics_outside_agents, name_this_program_anew, serve, service, take_login_environment, uninstall,
};
use std::env::consts::EXE_SUFFIX;
use std::io::Write;
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

#[cfg_attr(unix, path = "stop/unix.rs")]
#[cfg_attr(windows, path = "stop/windows.rs")]
mod stop;

/// A backstop: each agent's ending is bounded on its own, well within this.
const STOPPED_WITHIN: Duration = Duration::from_secs(10);

/// Runs the daemon as no word at all does.
const SERVE_COMMAND: &str = "serve";

const HELP: &str = "\
Usage: lithiumd [--login]

Run the daemon in the foreground.

  --login        Use the login shell's PATH
  -h, --help     Show help
  -V, --version  Show the daemon version

Run 'lithium --help' for the commands that manage Lithium. On a machine
without the terminal app, lithiumd takes these itself:

  lithiumd doctor     Check this installation and suggest repairs
  lithiumd pair       Manage pairing requests and invitations
  lithiumd serve      Run the daemon in this terminal
  lithiumd service    Start the daemon at login
  lithiumd uninstall  Remove Lithium or one interface";

fn serve_help(lithium: &str) -> String {
    format!(
        "\
Usage: {lithium} serve

Run the daemon in this terminal until you press Ctrl+C, with its log on
screen. Stopping it ends running turns, processes in thread terminals
and browser sessions.

To start the daemon at login instead, run {lithium} service install."
    )
}

/// The tool bridge needs a runtime only for Windows pipes.
fn main() -> ExitCode {
    let _set = lithium_update::hold_set();
    let mut args = std::env::args_os().skip(1);
    let first = args.next();
    if first.as_deref().is_some_and(|word| word == TOOLS_MODE) {
        return bridge();
    }
    if first.as_deref().is_some_and(|word| word == "pair") {
        return lithiumd::pair(args);
    }
    if first.as_deref().is_some_and(|word| word == DOCTOR_COMMAND) {
        return doctor(args);
    }
    if first.as_deref().is_some_and(|word| word == SERVICE_COMMAND) {
        return service(args);
    }
    if first.as_deref().is_some_and(|word| word == UNINSTALL_COMMAND) {
        return uninstall(args);
    }
    if first.as_deref().is_some_and(|word| word == SERVE_COMMAND) {
        let lithium = command_name();
        return match args.next() {
            None => run(false, false),
            Some(flag) if flag == "--help" || flag == "-h" => {
                println!("{}", serve_help(lithium));
                ExitCode::SUCCESS
            }
            Some(_) => {
                eprintln!("{lithium}: unexpected argument\n\nRun '{lithium} serve --help' for usage.");
                ExitCode::FAILURE
            }
        };
    }
    let login = first.as_deref().is_some_and(|word| word == LOGIN);
    let on_open = first.as_deref().is_some_and(|word| word == ON_OPEN);
    let flag = if login || on_open { args.next() } else { first };
    match flag {
        Some(flag) if flag == "--package-info" => {
            println!("{}", lithium_protocol::package_info(env!("CARGO_PKG_NAME")));
            ExitCode::SUCCESS
        }
        Some(flag) if flag == "--help" || flag == "-h" => {
            println!("{HELP}");
            ExitCode::SUCCESS
        }
        Some(flag) if flag == "--update-channel" => match update_channel() {
            Ok(channel) => {
                println!("{channel}");
                ExitCode::SUCCESS
            }
            Err(reason) => {
                eprintln!("lithiumd: {reason}");
                ExitCode::FAILURE
            }
        },
        Some(flag) if flag == "--version" || flag == "-V" => {
            println!("lithiumd {}", lithium_protocol::PACKAGE_VERSION);
            ExitCode::SUCCESS
        }
        Some(_) => {
            eprintln!("lithiumd: unexpected argument\n\nRun 'lithiumd --help' for usage.");
            ExitCode::FAILURE
        }
        None => run(login, on_open),
    }
}

fn run(login: bool, on_open: bool) -> ExitCode {
    #[cfg(unix)]
    unblock_signals();
    #[cfg(unix)]
    if on_open {
        // Leave the opening terminal's session before any agents inherit it. On restart we already lead ours.
        // SAFETY: these calls read or change only this process's session, with no pointers.
        if unsafe { libc::getsid(0) != libc::getpid() && libc::setsid() == -1 } {
            eprintln!("lithiumd: cannot detach from the terminal: {}", std::io::Error::last_os_error());
            return ExitCode::FAILURE;
        }
    }
    if on_open {
        match lithiumd::start_if_enabled() {
            Ok(true) => return ExitCode::SUCCESS,
            Ok(false) => {}
            Err(error) => {
                eprintln!("lithiumd: {error}");
                return ExitCode::FAILURE;
            }
        }
    }
    if login {
        name_this_program_anew();
    }
    if login || on_open {
        take_login_environment();
    }
    #[cfg(unix)]
    raise_open_files_limit();
    let mut restart = false;
    let result = daemon(&mut restart);
    if restart && result == ExitCode::SUCCESS {
        return relaunch();
    }
    result
}

// The installer uses the same channel as Settings when adding another interface.
fn update_channel() -> Result<&'static str, String> {
    use lithium_protocol::machines::Channel;
    use lithium_update::Installer;
    let state = Home::of_this_user().map_err(|e| e.to_string())?.userdata();
    let installer = std::env::current_exe().and_then(canonical).ok().and_then(|program| Installer::at(&program));
    let installed = installer.as_ref().map(Installer::components).transpose()?.flatten();
    let channel = match (&installer, &installed) {
        (Some(installer), Some(installed)) => installer.channel(&state, installed)?,
        _ => lithium_update::channel(&state, Channel::default())?,
    };
    Ok(match channel {
        Channel::Stable => "stable",
        Channel::Dev => "dev",
    })
}

// Keep the launch path through the installer's link, which now selects the confirmed version.
fn relaunch() -> ExitCode {
    let Some(launcher) = std::env::args_os().next() else { return ExitCode::FAILURE };
    let mut command = std::process::Command::new(launcher);
    command.arg(ON_OPEN);
    #[cfg(unix)]
    let error = std::os::unix::process::CommandExt::exec(&mut command);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, 0x08000000); // CREATE_NO_WINDOW
    #[cfg(windows)]
    let error = match command.spawn() {
        Ok(_) => return ExitCode::SUCCESS,
        Err(error) => error,
    };
    eprintln!("lithiumd: cannot restart: {error}");
    ExitCode::FAILURE
}

#[tokio::main]
async fn daemon(restart: &mut bool) -> ExitCode {
    log_panics_by_place_only("lithiumd");
    end_on_panics_outside_agents();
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
    remove_unused_versions(&home);
    clear_restart_pending(&home.userdata().join(RESTART_PENDING));
    let Ok(stop) = stop::asked() else {
        eprintln!("lithiumd: cannot watch for signals");
        return ExitCode::FAILURE;
    };
    lithium_update::Installer::when_removed(lithiumd::end_with_app);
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
        result = serve(socket, store.clone(), agents, git.clone(), terminals.clone(), listen, lithiumd::SleepRequests::System) => {
            let Err(error) = result;
            eprintln!("lithiumd: cannot read the stored threads: {error}");
            return ExitCode::FAILURE;
        }
        () = stop => {}
        () = lithiumd::stop_requested() => {}
        () = lithiumd::restart_requested() => *restart = true,
    }
    // Order matters. Clients stop first; the store then closes, syncing every thread file, after which nothing is
    // recorded; only then are the agents ended, so that a turn cut off reads back as cut off by the stop, and every
    // `git`, so that a worktree being made, which the store can no longer keep a thread for, is taken away.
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
        ShutdownOutcome::Stopped => ExitCode::SUCCESS,
        ShutdownOutcome::Failed => ExitCode::FAILURE,
        // Returning would wait for the runtime's tasks, which are what has not ended.
        ShutdownOutcome::Now => std::process::exit(1),
    }
}

/// A program starts with the signals blocked that were blocked on the thread that started it, and the desktop app
/// starts the daemon from a thread of a macOS work queue, which blocks them all. Left so, no signal would ever stop
/// the daemon, and everything it starts would inherit the same. Called before the daemon starts any thread.
#[cfg(unix)]
fn unblock_signals() {
    // SAFETY: sigemptyset fills the set it is given, and pthread_sigmask reads that set and changes only which
    // signals this thread blocks.
    unsafe {
        let mut none = std::mem::zeroed();
        libc::sigemptyset(&mut none);
        libc::pthread_sigmask(libc::SIG_SETMASK, &none, std::ptr::null_mut());
    }
}

/// To the hard limit, at most 2^20, as Node does, so that the agents and their builds inherit that room rather than a
/// login's default, which is 256 on macOS.
#[cfg(unix)]
fn raise_open_files_limit() {
    let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: getrlimit only writes this process's own limit into `limit`, and setrlimit only changes it, refusing a
    // value it does not take.
    unsafe {
        if libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) == 0 && limit.rlim_cur < limit.rlim_max.min(1 << 20) {
            limit.rlim_cur = limit.rlim_max.min(1 << 20);
            libc::setrlimit(libc::RLIMIT_NOFILE, &limit);
        }
    }
}

/// Run once this daemon has its home's store. Where it is the daemon the home's installer selects, no older one runs
/// from the installer's other versions. The combined package's installer unpacks among its versions, so those go only
/// once the restart that an update awaited has come. The removing has a thread of its own, as serving waits on
/// nothing that goes and mise is asked where it holds the packages.
fn remove_unused_versions(home: &Home) {
    let Ok(program) = std::env::current_exe().and_then(canonical) else { return };
    let Some(installer) = lithium_update::Installer::at(&program) else { return };
    let current = lithium_protocol::PACKAGE_VERSION;
    let selected = canonical(home.path().join(format!("versions/current/bin/lithiumd{EXE_SUFFIX}")))
        .is_ok_and(|binary| binary == program)
        && installer.version().as_deref() == Ok(current);
    let sets = || installer.components().is_ok_and(|installed| installed.is_some());
    let awaited = || {
        std::fs::read_to_string(home.userdata().join(RESTART_PENDING)).is_ok_and(|awaited| awaited.trim() == current)
    };
    let no_older_daemon = selected && (sets() || awaited());
    std::thread::spawn(move || {
        for (folder, error) in installer.remove_unused(no_older_daemon) {
            eprintln!("lithiumd: cannot remove {}: {error}", folder.display());
        }
    });
}

fn clear_restart_pending(marker: &Path) {
    let Ok(awaited) = std::fs::read_to_string(marker) else { return };
    if newer(awaited.trim(), lithium_protocol::PACKAGE_VERSION) {
        return;
    }
    if let Err(error) = std::fs::remove_file(marker) {
        eprintln!("lithiumd: cannot remove {}: {error}", marker.display());
    }
}

fn newer(version: &str, than: &str) -> bool {
    use lithium_update::Version;
    matches!((Version::parse(version), Version::parse(than)), (Ok(version), Ok(than)) if version > than)
}

#[derive(Debug, PartialEq, Eq)]
enum ShutdownOutcome {
    Stopped,
    Failed,
    Now,
}

/// `saved` says whether the disk has every change the store recorded.
async fn end_agents(
    saved: bool,
    stopping: impl Future,
    kill_now: impl FnOnce(),
    within: Duration,
    log: &mut impl Write,
) -> ShutdownOutcome {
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
        (true, _) => ShutdownOutcome::Now,
        (false, true) => ShutdownOutcome::Stopped,
        (false, false) => ShutdownOutcome::Failed,
    }
}

/// The first is also the agent for a client that names none. Each provider is registered here and nowhere else.
fn registered(agents: Agents, claude: &Claude, codex: &Codex, antigravity: &Antigravity, git: &Git) -> Agents {
    let (claude, codex, antigravity) = (claude.clone(), codex.clone(), antigravity.clone());
    let (claude_git, codex_git) = (git.clone(), git.clone());
    let claude = Provider {
        name: "Claude".to_owned(),
        programs: &["claude"],
        hears_limits: true,
        takes_arguments: true,
        standard_speed: Some(Claude::standard_speed()),
        agent: Arc::new(move |launching| {
            let writer = Some(claude_writer(&claude_git, launching.clone()));
            let claude = claude.on(launching);
            let (lister, commander, asker) = (claude.lister(), claude.commander(), Some(claude.asker()));
            let sign_in = Some(claude.sign_in());
            let constructor = Arc::new(move |folder: &Path, session| Box::new(claude.agent(folder, session)) as _);
            ProviderParts { constructor, lister, commander, asker, sign_in, changed: None, live: false, writer }
        }),
    };
    let codex = Provider {
        name: "Codex".to_owned(),
        programs: &["codex"],
        hears_limits: true,
        takes_arguments: true,
        standard_speed: Some(Codex::standard_speed()),
        agent: Arc::new(move |launching| {
            let writer = Some(codex_writer(&codex_git, launching.clone()));
            let codex = codex.on(launching);
            let (lister, commander, asker) = (codex.lister(), codex.commander(), Some(codex.asker()));
            let sign_in = Some(codex.sign_in());
            let constructor =
                Arc::new(move |folder: &Path, conversation| Box::new(codex.agent(folder, conversation)) as _);
            ProviderParts { constructor, lister, commander, asker, sign_in, changed: None, live: false, writer }
        }),
    };
    let antigravity = Provider {
        name: "Antigravity".to_owned(),
        programs: &["agy"],
        hears_limits: true,
        takes_arguments: false,
        standard_speed: None,
        agent: Arc::new(move |launching| {
            let antigravity = antigravity.on(launching);
            let (lister, commander) = (antigravity.lister(), antigravity.commander());
            let (changed, writer) = (Some(antigravity.changed_commands()), Some(antigravity.writer()));
            let asker = antigravity.asker();
            let sign_in = antigravity.sign_in();
            let constructor = Arc::new(move |folder: &Path, session| Box::new(antigravity.agent(folder, session)) as _);
            ProviderParts { constructor, lister, commander, asker, sign_in, changed, live: true, writer }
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
    use super::{STOPPED_WITHIN, ShutdownOutcome, end_agents};

    #[tokio::test(start_paused = true)]
    async fn the_last_line_of_a_stop_says_whether_every_change_is_on_disk_though_the_agents_would_not_stop() {
        let waited = "lithiumd: stopped without waiting any longer for its agents to end what they started";
        let unsaved = "lithiumd: stopped before every change it made was on disk";
        let cases = [
            (true, false, ShutdownOutcome::Stopped, vec!["lithiumd: stopped"]),
            (false, false, ShutdownOutcome::Failed, vec![unsaved]),
            (true, true, ShutdownOutcome::Now, vec![waited]),
            (false, true, ShutdownOutcome::Now, vec![waited, unsaved]),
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
