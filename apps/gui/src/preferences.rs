//! The shared preferences in force, which every view that draws by one reads with [`in_force`]: the conversation which
//! tool calls it shows, the details whether they list skills, the page its width, the list which projects. They are the
//! group's where this machine's daemon lists them, and else what this machine keeps, which the terminal interface on
//! the same machine keeps too; the client library says how the two meet.
//!
//! A view hears that they moved as [`crate::feature::Word::Preferences`], where a choice kept here changed them, or as
//! the notice that the group changed, where the daemon listed the group again.

use crate::daemons::Daemons;
use gpui::{App, Global};
use lithium_client::data::{ToolCalls, Values};
use lithium_client::settings::{self, Kept, StoredToolCalls};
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

/// What this machine keeps, as another app may have changed it since.
pub fn read_again(cx: &mut App) {
    cx.global_mut::<Preferences>().kept.read_again();
}

/// Whether this machine checks the group for updates as an interface opens.
pub fn checks_updates_on_startup(cx: &App) -> bool {
    cx.global::<Preferences>().kept.checks_updates_on_startup()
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
