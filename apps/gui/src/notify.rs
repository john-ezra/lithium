//! Telling the user of a thread that wants attention, by the client library's rule ([`lithium_client::notify`]), as
//! the terminal interface tells: when, why, and in what words are the library's. The app tells through the desktop's
//! own notification service, which GPUI reaches over the session bus, and only while its window is not the one in
//! use. Choosing a notification brings the app to its thread. The app plays no sound of its own, so it offers the
//! choices with sound as the terminal does, and refuses them in words.
//!
//! How the user wants to be told is the one choice every app on the machine keeps, read again as Settings opens and
//! before each telling, so that a choice made in the terminal interface holds here too.

use crate::daemons::{Daemons, Told as Heard};
use crate::listing::Listed;
use crate::look;
use gpui::{App, Global, SharedString, SystemNotification};
use lithium_client::client::{Notice, Part};
use lithium_client::machine::{Machine, ThreadAt};
use lithium_client::notify::{Mode, Watching};
use std::path::{Path, PathBuf};

pub struct Notifications {
    state: Option<PathBuf>,
    mode: Mode,
    watching: Watching,
    /// The threads told of, each by the tag of its notifications: its place here.
    tags: Vec<ThreadAt>,
}

impl Global for Notifications {}

pub fn start(state: Option<&Path>, cx: &mut App) {
    let mode = state.map_or(Mode::Off, Mode::kept_in);
    let state = state.map(Path::to_owned);
    cx.set_global(Notifications { state, mode, watching: Watching::default(), tags: Vec::new() });
    cx.subscribe(&Daemons::entity(cx), |_, heard, cx| {
        if let Heard::Notice(Notice::Changed(Part::List | Part::Machines)) = heard {
            watch(cx);
        }
    })
    .detach();
}

pub fn mode(cx: &App) -> Mode {
    cx.global::<Notifications>().mode
}

/// As this machine keeps it now, where another app may have changed it.
pub fn read_again(cx: &mut App) {
    let notifications = cx.global_mut::<Notifications>();
    if let Some(state) = &notifications.state {
        notifications.mode = Mode::kept_in(state);
    }
}

/// Kept for every app on the machine, or the words that say why it is not.
pub fn choose(mode: Mode, cx: &mut App) -> Option<&'static str> {
    if mode.sound() {
        return Some("The desktop app plays no sound. Notifications only is still available.");
    }
    let notifications = cx.global_mut::<Notifications>();
    match notifications.state.as_deref().map(|state| mode.keep(state)) {
        Some(Ok(())) => {
            notifications.mode = mode;
            None
        }
        _ => Some("Could not save notifications. The setting is unchanged."),
    }
}

/// The thread a chosen notification tells of.
pub fn chosen(tag: &str, cx: &App) -> Option<ThreadAt> {
    cx.global::<Notifications>().tags.get(tag.parse::<usize>().ok()?).copied()
}

fn watch(cx: &mut App) {
    let listed = Listed::new(Daemons::global(cx).snapshot().clone(), Machine::HERE);
    let told = cx.global_mut::<Notifications>().watching.watch(listed.list(), listed.family());
    if told.is_empty() || cx.active_window().is_some() {
        return;
    }
    read_again(cx);
    if !mode(cx).desktop() {
        return;
    }
    for told in told {
        let notifications = cx.global_mut::<Notifications>();
        let tag = match notifications.tags.iter().position(|at| *at == told.thread) {
            Some(at) => at,
            None => {
                notifications.tags.push(told.thread);
                notifications.tags.len() - 1
            }
        };
        cx.show_system_notification(SystemNotification {
            tag: SharedString::from(tag.to_string()),
            title: told.why.title().into(),
            body: told.body(look::one_line).into(),
            actions: Vec::new(),
        });
    }
}
