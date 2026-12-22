//! The shared preferences in force, which every view that draws by one reads with [`in_force`]: the conversation which
//! tool calls it shows, the details whether they list skills, the page its width, the list which projects. They are the
//! group's where this machine's daemon lists them, and else what this machine keeps, which the terminal interface on
//! the same machine keeps too; the client library says how the two meet.
//!
//! A view hears that they moved as [`crate::feature::Word::Preferences`], where a choice kept here changed them, or as
//! the notice that the group changed, where the daemon listed the group again; [`moved`] says which it heard.

use crate::daemons::Daemons;
use crate::feature::{Heard, Word};
use crate::look::LANE;
use crate::shown::Showing;
use gpui::{App, Global, Length, Pixels, relative};
use lithium_client::client::{Notice, Part};
use lithium_client::daemons::Page;
use lithium_client::data::{ToolCalls, Values};
use lithium_client::home::LastProject;
use lithium_client::machine::{Machine, ProjectAt};
use lithium_client::settings::{self, Kept, StoredToolCalls};
use lithium_client::welcome::Setup;
use std::path::Path;

pub struct Preferences {
    kept: Kept,
    tool_calls: StoredToolCalls,
}

impl Global for Preferences {}

pub fn start(state: Option<&Path>, cx: &mut App) {
    let preferences = match state {
        Some(state) => Preferences { kept: Kept::in_state(state), tool_calls: StoredToolCalls::in_state(state) },
        None => Preferences { kept: Kept::kept_nowhere(), tool_calls: StoredToolCalls::kept_nowhere() },
    };
    cx.set_global(preferences);
}

/// Each shared preference's value in force.
pub fn in_force(cx: &App) -> Values {
    let listed = Daemons::global(cx).snapshot().machines_listed();
    let preferences = cx.global::<Preferences>();
    settings::in_force(
        listed.as_ref().and_then(|group| group.preferences.as_deref()),
        &preferences.kept,
        &preferences.tool_calls,
    )
}

/// Whether what was heard may have moved the preferences in force: a choice kept here, or the group listed again.
pub fn moved(heard: Heard) -> bool {
    matches!(heard, Heard::Word(Word::Preferences) | Heard::Notice(Notice::Changed(Part::Machines | Part::Group)))
}

/// Whether the page keeps its conversation and what is under it to a readable line, as the client library says.
pub fn keeps_lane(cx: &App) -> bool {
    let new_thread = matches!(Showing::global(cx).page(), Page::New(_));
    settings::keeps_lane(in_force(cx).readable_line_length.unwrap_or(true), new_thread)
}

/// How far a line of the page runs: [`LANE`] where it keeps to a readable line, and else across the whole pane.
pub fn lane(cx: &App) -> Length {
    match keeps_lane(cx) {
        true => LANE.into(),
        false => relative(1.).into(),
    }
}

/// How far a line of the page runs in `width`, as [`lane`] says.
pub fn lane_within(width: Pixels, cx: &App) -> Pixels {
    match keeps_lane(cx) {
        true => width.min(LANE),
        false => width,
    }
}

/// Whether this is the first launch of an app on this machine, which from now on it is not.
pub fn initialize(cx: &mut App) -> bool {
    cx.global_mut::<Preferences>().kept.initialize().unwrap_or_else(|error| {
        eprintln!("Cannot initialize interface preferences: {error}");
        false
    })
}

/// What this machine keeps, as another app may have changed it since.
pub fn read_again(cx: &mut App) {
    cx.global_mut::<Preferences>().kept.read_again();
}

/// Whether this machine checks the group for updates as an interface opens.
pub fn checks_updates_on_startup(cx: &App) -> bool {
    cx.global::<Preferences>().kept.checks_updates_on_startup()
}

/// The same, read again, as another app may have changed it since.
pub fn refresh_startup_checks(cx: &mut App) -> bool {
    cx.global_mut::<Preferences>().kept.refresh_startup_checks()
}

/// Whether the choice was written.
pub fn toggle_startup_checks(cx: &mut App) -> bool {
    let kept = &mut cx.global_mut::<Preferences>().kept;
    kept.refresh_startup_checks();
    kept.toggle_startup_checks()
}

/// Keeps the value on this machine, where the group lists no preferences.
pub fn keep_tool_calls(chosen: ToolCalls, cx: &mut App) {
    cx.global_mut::<Preferences>().tool_calls.choose(chosen);
}

pub fn keep_loaded_skills(show: bool, cx: &mut App) {
    cx.global_mut::<Preferences>().kept.show_loaded_skills(show);
}

pub fn keep_readable(readable: bool, cx: &mut App) {
    cx.global_mut::<Preferences>().kept.keep_readable(readable);
}

pub fn keep_every_project(every: bool, cx: &mut App) {
    cx.global_mut::<Preferences>().kept.list_every_project(every);
}

/// The project the user last sent a message in, which another app on the machine may have changed.
pub fn last_project(cx: &App) -> Option<LastProject> {
    cx.global::<Preferences>().kept.last_project().cloned()
}

/// The project of the page is the one last used, where it is a project: a thread without one is in none to come back
/// to. Kept as a message goes from the page.
pub fn use_page_project(cx: &mut App) {
    let (showing, snapshot) = (Showing::global(cx), Daemons::global(cx).snapshot());
    let machine = showing.machine();
    let folder = match showing.page() {
        Page::New(_) => snapshot.new_thread().choices.folder,
        Page::Thread(at) => {
            let Some(of) = snapshot.thread(at) else { return };
            let project = ProjectAt::new(at.machine, of.thread().project);
            let Some(project) = snapshot.list().projects.get(&project).map(|project| project.folder.clone()) else {
                return;
            };
            project
        }
    };
    let scratch = snapshot.offer(machine).and_then(|offer| offer.scratch);
    if folder.is_empty() || scratch.as_ref() == Some(&folder) {
        return;
    }
    let used = LastProject { machine: snapshot.roster().paired_name(machine), folder };
    cx.global_mut::<Preferences>().kept.use_project(used);
}

pub fn permissions_due(cx: &App) -> bool {
    cx.global::<Preferences>().kept.permissions_due()
}

pub fn setup(cx: &App) -> Option<Setup> {
    cx.global::<Preferences>().kept.setup()
}

pub fn set_setup(step: Option<Setup>, cx: &mut App) {
    if let Err(error) = cx.global_mut::<Preferences>().kept.set_setup(step) {
        eprintln!("Cannot save setup progress: {error}");
    }
}

pub fn await_permissions(on: Machine, folder: String, cx: &mut App) {
    let snapshot = Daemons::global(cx).snapshot();
    let machine = snapshot.roster().paired_name(on);
    let scratch = snapshot.offer(on).and_then(|offer| offer.scratch);
    let folder = if scratch.as_ref() == Some(&folder) { String::new() } else { folder };
    set_setup(Some(Setup::Permissions(LastProject { machine, folder })), cx);
}
