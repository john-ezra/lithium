//! The desktop app's conversation, on a desktop of the check's own: the app shows a thread, starts a new one on the test
//! agent with a message and shows the reply, opens the thread's changes and a terminal, Settings and the usage dialog,
//! and quits, while the observer watches it as it watches the terminal interface, and what it says on the buses is heard.

use crate::conversation::{
    DISABLED, DaemonRuns, Expected, MESSAGE, Run, RunRecorder, Scratch, SessionReport, ThreadFile, Turn, allowed, call,
    command, failed, judged, places, said, start_daemon, turns_ended,
};
use crate::screen::{NoScreen, Screen, Shown, wayland_summary, without_wayland};
use lithium_protocol::{SendId, ThreadId, request};
use lithium_reach::shell_stand_in::EXIT;
use lithium_reach::{Bus, Desktop, ObservedProcess, Places, ProgramReach, Reach};
use std::cell::RefCell;
use std::fs::File;
use std::path::Path;
use std::process::{ExitCode, Stdio};
use std::time::{Duration, Instant};

const APP: &str = "lithium-gui, showing a thread, starting one, opening its changes, a terminal, Settings and usage";

/// What the app names its window, by which the compositor tells of it.
const APP_ID: &str = "lithium-gui";

/// Long enough for the app's first frame where it is drawn without a graphics card, as on the check's runner, where the
/// driver compiles every shader the window draws with on the processor before the window shows.
const FIRST_FRAME: Duration = Duration::from_secs(90);

/// Long enough for a dialog or a pane to have opened and asked the daemon for what it shows.
const SETTLE: Duration = Duration::from_secs(1);

/// Keys typed before the window has the keyboard go nowhere, so the first are typed again after this until they land.
const TYPE_AGAIN: Duration = Duration::from_secs(2);

const TYPED_IN_APP: &str = "Hello from the desktop app";

/// The terminal's shell, the reach stand-in, says what it heard and ends on `exit`.
const TYPED: &str = "hello";

pub fn check(daemon: &Path, app: &Path, shell: &Path) -> ExitCode {
    let scratch = match Scratch::new("desktop") {
        Ok(scratch) => scratch,
        Err(error) => return failed(format!("cannot make a directory to run in: {error}")),
    };
    let screen = match Screen::start(&scratch.0) {
        Ok(screen) => screen,
        Err(NoScreen::Missing(why)) => {
            println!(
                "lithium-reach: NOT OBSERVED: what the desktop app reaches, since this system cannot show it: {why}"
            );
            return ExitCode::from(2);
        }
        Err(NoScreen::Failed(why)) => return failed(format!("cannot make a desktop for the app: {why}")),
    };
    let report = match run(&scratch, &screen, daemon, app, shell) {
        Ok(report) => report,
        Err(error) => return failed(error),
    };
    drop(screen);
    match judged(&[report]) {
        true => ExitCode::SUCCESS,
        false => ExitCode::FAILURE,
    }
}

fn run(scratch: &Scratch, screen: &Screen, daemon: &Path, app: &Path, shell: &Path) -> Result<SessionReport, String> {
    let places = places(scratch, daemon, app)?;
    let desktop =
        Desktop { display: screen.display(), buses: [Bus::Session, Bus::System].map(|kind| screen.bus(kind)) };
    let places = Places { desktop: Some(desktop), ..places };
    let daemon_runs = DaemonRuns::new(scratch, &places, shell)?;
    for name in ["node", "claude"] {
        daemon_runs.put(&daemon_runs.silent, name)?;
    }
    let allowed = allowed(&places, &daemon_runs, None)?;
    let log = scratch.0.join("daemon.log");
    let runs = RefCell::new(Vec::new());
    let conversation = converse(scratch, screen, &places, &daemon_runs, &log, &runs)
        .and_then(|()| daemon_runs.require_idle(&runs.borrow(), &DISABLED))
        .and_then(|()| daemon_runs.require_idle(&runs.borrow(), &["node", "claude"]));
    let mut runs = runs.into_inner();
    // The app is the only program on the buses.
    let [_, app] = places.programs.as_slice() else { unreachable!("the places name both programs") };
    let said = screen.heard()?.into_iter().map(|message| Reach::Said { message: Box::new(message) });
    if let Some(Run { observation, .. }) = runs.iter_mut().find(|run| run.name == APP) {
        observation.reaches.extend(said.map(|reach| ProgramReach { by: Some(app.clone()), reach }));
    }
    let read = |log: &Path| std::fs::read_to_string(log).unwrap_or_default();
    let log = match conversation {
        Ok(()) => String::new(),
        Err(_) => {
            let app = read(&scratch.0.join("app.log"));
            format!(
                "{}\nthe app's log:\n{}\nwhat the app heard and showed over Wayland:\n{}",
                read(&log),
                without_wayland(&app),
                wayland_summary(&app)
            )
        }
    };
    Ok(SessionReport { conversation, log, runs, allowed })
}

fn converse(
    scratch: &Scratch,
    screen: &Screen,
    places: &Places,
    daemon_runs: &DaemonRuns,
    log: &Path,
    runs: &RefCell<Vec<Run>>,
) -> Result<(), String> {
    let [daemon, app] = places.programs.as_slice() else { unreachable!("the places name both programs") };
    let started = RunRecorder::new("lithiumd", start_daemon(places, daemon, daemon_runs, log)?, runs);
    let folder = places.folder.to_str().ok_or("the project path is not UTF-8")?.to_owned();
    call(started.until_it_answers(&places.socket)?, request::AddProject { folder: folder.clone() })
        .map_err(|error| format!("cannot add the project: {error}"))?;
    // A thread whose turn has ended, so that the app's showing it is kept in its file, which tells the check the app has
    // the keyboard.
    let send_id = SendId::new().map_err(|error| format!("cannot name the thread's start: {error}"))?;
    let start = request::Start { agent: Some("test".to_owned()), folder, worktree: None, first: None, send_id };
    call(started.until_it_answers(&places.socket)?, start)
        .map_err(|error| format!("cannot start a thread: {error}"))?;
    let shown_thread = ThreadFile::new(&places.lithium.userdata(), &[]);
    let (id, kept) = shown_thread.found()?;
    let thread = ThreadId(id.parse().map_err(|_| format!("{} is named for no thread", kept.display()))?);
    let send_id = SendId::new().map_err(|error| format!("cannot name the message: {error}"))?;
    let first = request::Send {
        thread,
        text: MESSAGE.to_owned(),
        send_id,
        agent: None,
        selection: None,
        attachments: Vec::new(),
        steer: None,
    };
    call(started.until_it_answers(&places.socket)?, first)
        .map_err(|error| format!("cannot send a message: {error}"))?;
    shown_thread.wait_until("the end of its turn", |thread| turns_ended(thread) == 1)?;
    shown_thread.holds(&[Turn { message: MESSAGE, items: vec![said(lithiumd::REPLY)] }])?;

    let showing = RunRecorder::new(APP, start_app(scratch, screen, places, app)?, runs);
    let started_at = Instant::now();
    // Asked while the app runs, as its window goes with it.
    let shown = |result: Result<(), String>| {
        result.map_err(|error| {
            let elapsed = started_at.elapsed();
            format!("{error}, the app having run {elapsed:.1?}; the compositor shows:\n{}", screen.described())
        })
    };
    shown(window_focused(screen))?;
    // Typed again until the thread is shown, since keys typed before the window has the keyboard go nowhere; jumping to
    // the one thread shows it however often it is typed.
    let mut typed: Option<Instant> = None;
    let jump = || {
        if typed.is_some_and(|at| at.elapsed() < TYPE_AGAIN) {
            return Ok(());
        }
        typed = Some(Instant::now());
        screen.type_keys(CONTROL_1)
    };
    let seen = |thread: &lithium_protocol::Thread| thread.ended.is_some() && thread.seen == thread.ended;
    shown(shown_thread.until("its turn seen in the app", jump, seen))?;
    // The new thread is on the agent the app was started with.
    screen.type_keys(ALT_N)?;
    std::thread::sleep(SETTLE);
    screen.type_keys(&[TYPED_IN_APP])?;
    screen.type_keys(&["-k", "Return"])?;
    let started_in_app = ThreadFile::new(&places.lithium.userdata(), &[&id]);
    started_in_app.wait_until("the end of its turn", |thread| turns_ended(thread) == 1)?;
    started_in_app.holds(&[Turn { message: TYPED_IN_APP, items: vec![said(lithiumd::REPLY)] }])?;
    let (_, kept) = started_in_app.found()?;

    screen.type_keys(ALT_C)?;
    std::thread::sleep(SETTLE);
    screen.type_keys(ALT_T)?;
    let library = places.libraries[0].join(OPENTUI);
    showing.wait_until(
        "load the terminal's emulator",
        |reach| matches!(reach, Reach::Open { path } if path.leads_to == library),
    )?;
    std::thread::sleep(SETTLE);
    for line in [TYPED, EXIT] {
        screen.type_keys(&[line])?;
        screen.type_keys(&["-k", "Return"])?;
        std::thread::sleep(SETTLE);
    }
    // Hidden, the terminal gives the keys back to the thread, which Settings and usage open from.
    screen.type_keys(ALT_T)?;
    std::thread::sleep(SETTLE);
    for dialog in [ALT_COMMA, ALT_U] {
        screen.type_keys(dialog)?;
        std::thread::sleep(SETTLE);
        screen.type_keys(&["-k", "Escape"])?;
        std::thread::sleep(SETTLE);
    }
    screen.type_keys(CONTROL_Q)?;
    let shows = vec![
        Expected::Connect(places.socket.clone()),
        Expected::Connect(screen.display()),
        Expected::Connect(screen.bus(Bus::Session)),
        Expected::Connect(screen.bus(Bus::System)),
        Expected::Open(library),
    ];
    showing.finish(shows)?;
    started.signal(libc::SIGTERM)?;
    started.finish(vec![Expected::Open(kept), Expected::Start(daemon_runs.shell.clone())])
}

const OPENTUI: &str = "libopentui.so";

/// Until the compositor shows the app's window with the keyboard, which it gives a window it maps once the app has drawn
/// its first frame.
fn window_focused(screen: &Screen) -> Result<(), String> {
    let deadline = Instant::now() + FIRST_FRAME;
    loop {
        let shown = screen.window(APP_ID)?;
        if shown == Shown::Focused {
            return Ok(());
        }
        if Instant::now() > deadline {
            return Err(format!("the app's window was {shown:?}, not shown with the keyboard, within {FIRST_FRAME:?}"));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

const CONTROL_1: &[&str] = &["-M", "ctrl", "1", "-m", "ctrl"];
const ALT_C: &[&str] = &["-M", "alt", "c", "-m", "alt"];
const ALT_N: &[&str] = &["-M", "alt", "n", "-m", "alt"];
const ALT_T: &[&str] = &["-M", "alt", "t", "-m", "alt"];
const ALT_U: &[&str] = &["-M", "alt", "u", "-m", "alt"];
const ALT_COMMA: &[&str] = &["-M", "alt", ",", "-m", "alt"];
const CONTROL_Q: &[&str] = &["-M", "ctrl", "q", "-m", "ctrl"];

/// With the user's home directory, as the terminal interface is, and the check's desktop in place of the user's.
fn start_app(scratch: &Scratch, screen: &Screen, places: &Places, app: &Path) -> Result<ObservedProcess, String> {
    let log = File::create(scratch.0.join("app.log")).map_err(|error| format!("cannot keep the app's log: {error}"))?;
    let output = log.try_clone().map_err(|error| format!("cannot keep the app's log: {error}"))?;
    let mut showing = command(places, app, None);
    showing.args(["--agent", "test"]).envs(screen.environment()).stdin(Stdio::null()).stdout(output).stderr(log);
    // So that a check that fails says what the app heard and showed over Wayland.
    showing.env("WAYLAND_DEBUG", "1");
    ObservedProcess::start(showing).map_err(|error| format!("cannot start the app: {error}"))
}
