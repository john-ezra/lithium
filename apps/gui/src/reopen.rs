//! An update replaces the app with the one it installed, as the terminal interface replaces itself and T3 Code's
//! desktop app opens itself again. Once this machine is updated from Settings, or its daemon runs a newer Lithium, or
//! the user asks for it in Settings, the shell waits until nothing the user has begun would be cut short, this finds
//! the program the installer now has, the shell leaves what was typed and not sent with the page it was on in a file
//! of its own and ends the app, and `main` then runs that program with `--resume` and the file, which takes it all up
//! as it links. Finding that program, what the file holds, and the words said where this cannot be done, are the
//! client library's ([`lithium_client::reopen`]).

use crate::Places;
use gpui::{App, AppContext, Global, Task};
use lithium_client::local::canonical;
use lithium_client::reopen::{Left, installed_since, kept_in};
use std::path::PathBuf;
use std::sync::Mutex;

/// The command that opens the app, as what is said names it.
pub const PROGRAM: &str = "lithium-gui";

struct Reopening {
    stage: Stage,
    /// This program as it started, since an update can remove its folder.
    running: Result<PathBuf, String>,
    state: Option<PathBuf>,
    /// What the app this one replaced left, until the client takes it up.
    resumed: Option<Left>,
    /// Whether this launch takes the place of an app an update replaced.
    resumes: bool,
    /// What the new app is to say, as which other machines Settings failed to update.
    notes: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    No,
    /// It waits for what the user has begun: a dialog, a question, an answer.
    Due,
    /// The installed program is being found.
    Looking,
    /// It could not be replaced where this machine's daemon runs a newer Lithium, which was said.
    GaveUp,
}

impl Global for Reopening {}

/// The program to run in this one's place once the app has ended, with the file left to it.
static REPLACE: Mutex<Option<(PathBuf, PathBuf)>> = Mutex::new(None);

pub fn start(places: &Places, resumed: Option<Left>, cx: &mut App) {
    let running = std::env::current_exe().and_then(canonical).map_err(|error| error.to_string());
    let resumes = resumed.is_some();
    let state = places.state.clone();
    cx.set_global(Reopening { stage: Stage::No, running, state, resumed, resumes, notes: Vec::new() });
}

/// Whether this launch takes the place of an app an update replaced, which skips the check for updates at startup.
pub fn resumes(cx: &App) -> bool {
    cx.global::<Reopening>().resumes
}

/// What the app this one replaced left, once.
pub fn take_resumed(cx: &mut App) -> Option<Left> {
    cx.global_mut::<Reopening>().resumed.take()
}

/// Whether the app replaces itself where this machine's daemon runs a newer Lithium: until it has failed to.
pub fn reopens(cx: &App) -> bool {
    cx.global::<Reopening>().stage != Stage::GaveUp
}

/// This machine's daemon runs a newer Lithium. Says whether that makes the app due to be replaced, as it was not and
/// had not failed to be.
pub fn due(cx: &mut App) -> bool {
    let reopening = cx.global_mut::<Reopening>();
    let due = reopening.stage == Stage::No;
    if due {
        reopening.stage = Stage::Due;
    }
    due
}

/// Settings asks for the app to be replaced, as this machine is updated or by hand, the new app to say `notes`. Says
/// whether that makes the app due to be replaced, as it was not: one that failed to be is tried again.
pub fn asked(notes: Vec<String>, cx: &mut App) -> bool {
    let reopening = cx.global_mut::<Reopening>();
    reopening.notes = notes;
    let due = matches!(reopening.stage, Stage::No | Stage::GaveUp);
    if due {
        reopening.stage = Stage::Due;
    }
    due
}

/// What the new app is to say, which Settings gave as it asked.
pub fn notes(cx: &App) -> Vec<String> {
    cx.global::<Reopening>().notes.clone()
}

pub fn is_due(cx: &App) -> bool {
    cx.global::<Reopening>().stage == Stage::Due
}

/// The program the installer now has, found away from the app's thread, as asking mise starts it.
pub fn look(cx: &mut App) -> Task<Result<PathBuf, String>> {
    let reopening = cx.global_mut::<Reopening>();
    reopening.stage = Stage::Looking;
    let running = reopening.running.clone();
    cx.background_spawn(async move { running.and_then(|running| installed_since(&running, PROGRAM)) })
}

/// The app leaves `left` and ends, for `program` to take its place; or why it cannot.
pub fn replace(program: PathBuf, left: &Left, cx: &mut App) -> Result<(), String> {
    let state = cx.global::<Reopening>().state.clone().ok_or("there is no folder to keep what you typed in")?;
    let file = left.write(&state).map_err(|error| format!("cannot keep what you typed: {error}"))?;
    *REPLACE.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some((program, file));
    cx.quit();
    Ok(())
}

/// The app could not be replaced. Where this machine's daemon runs a newer Lithium, it is given up on, and that no
/// longer makes the app due; otherwise the user can ask again.
pub fn failed(lost: bool, cx: &mut App) {
    cx.global_mut::<Reopening>().stage = if lost { Stage::GaveUp } else { Stage::No };
}

/// Run by `main` once the app has ended: the program found takes this one's place, and what is returned is why it
/// could not, where it was to.
pub fn replace_now() -> Option<String> {
    let (program, left) = REPLACE.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).take()?;
    let mut command = std::process::Command::new(&program);
    command.arg("--resume").arg(&left);
    #[cfg(unix)]
    let failed = std::os::unix::process::CommandExt::exec(&mut command);
    // Windows replaces no running program, so this one waits for the new one and ends as it does.
    #[cfg(windows)]
    let failed = match command.status() {
        Ok(status) => std::process::exit(status.code().unwrap_or(1)),
        Err(error) => error,
    };
    Some(format!("cannot run {}: {failed}. {}", program.display(), kept_in(PROGRAM, &left)))
}
