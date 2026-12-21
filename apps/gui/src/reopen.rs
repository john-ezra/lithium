//! An update replaces the app with the one it installed, as the terminal interface replaces itself and T3 Code's
//! desktop app opens itself again. Once this machine's daemon runs a newer Lithium, the shell waits until nothing the
//! user has begun would be cut short, this finds the program the installer now has, the shell leaves what was typed
//! and not sent with the page it was on in a file of its own and ends the app, and `main` then runs that program with
//! `--resume` and the file, which takes it all up as it links. What the file holds, and the words said where this
//! cannot be done, are the client library's ([`lithium_client::reopen`]).

use crate::Places;
use gpui::{App, AppContext, Global, Task};
use lithium_client::local::canonical;
use lithium_client::reopen::{Left, kept_in};
use lithium_update::Installer;
use std::path::{Path, PathBuf};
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
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    No,
    /// It waits for what the user has begun: a dialog, a question, an answer.
    Due,
    /// The installed program is being found.
    Looking,
    /// It could not be replaced, which was said.
    GaveUp,
}

impl Global for Reopening {}

/// The program to run in this one's place once the app has ended, with the file left to it.
static REPLACE: Mutex<Option<(PathBuf, PathBuf)>> = Mutex::new(None);

pub fn start(places: &Places, resumed: Option<Left>, cx: &mut App) {
    let running = std::env::current_exe().and_then(canonical).map_err(|error| error.to_string());
    let resumes = resumed.is_some();
    cx.set_global(Reopening { stage: Stage::No, running, state: places.state.clone(), resumed, resumes });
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

/// This machine's daemon runs a newer Lithium. Says whether that makes the app due to be replaced, as it was not.
pub fn due(cx: &mut App) -> bool {
    let reopening = cx.global_mut::<Reopening>();
    let due = reopening.stage == Stage::No;
    if due {
        reopening.stage = Stage::Due;
    }
    due
}

pub fn is_due(cx: &App) -> bool {
    cx.global::<Reopening>().stage == Stage::Due
}

/// The program the installer now has, found away from the app's thread, as asking mise starts it.
pub fn look(cx: &mut App) -> Task<Result<PathBuf, String>> {
    let reopening = cx.global_mut::<Reopening>();
    reopening.stage = Stage::Looking;
    let running = reopening.running.clone();
    cx.background_spawn(async move { running.and_then(|running| installed_since(&running)) })
}

/// The app leaves `left` and ends, for `program` to take its place; or why it cannot.
pub fn replace(program: PathBuf, left: &Left, cx: &mut App) -> Result<(), String> {
    let state = cx.global::<Reopening>().state.clone().ok_or("there is no folder to keep what you typed in")?;
    let file = left.write(&state).map_err(|error| format!("cannot keep what you typed: {error}"))?;
    *REPLACE.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some((program, file));
    cx.quit();
    Ok(())
}

pub fn gave_up(cx: &mut App) {
    cx.global_mut::<Reopening>().stage = Stage::GaveUp;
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

/// The app the installer selects, where it is another version than this one: in the folder of the terminal interface
/// it installed with it.
fn installed_since(running: &Path) -> Result<PathBuf, String> {
    let (version, folder) = Installer::of(Path::new("mise"), running)?.selected()?;
    match version == lithium_client::VERSION {
        true => Err(format!("the Lithium installed here is still {version}")),
        false => Ok(folder.join("bin").join(format!("{PROGRAM}{}", std::env::consts::EXE_SUFFIX))),
    }
}
