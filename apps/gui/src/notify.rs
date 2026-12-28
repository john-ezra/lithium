//! Telling the user of a thread that wants attention, by the client library's rule ([`lithium_client::notify`]), as
//! the terminal interface tells: when, why, and in what words are the library's. The app tells through the desktop's
//! own notification service while another window is in use. Choosing a notification brings the app to its thread.
//! The app plays no sound of its own, so it offers the choices with sound as the terminal does, and refuses them
//! in words.
//!
//! How the user wants to be told is the one choice every app on the machine keeps, read again as Settings opens and
//! before each telling, so that a choice made in the terminal interface holds here too.

use crate::daemons::{Daemons, Told as Heard};
use crate::listing::Listed;
use crate::look;
use gpui::{App, Global};
use lithium_client::client::{Notice, Part};
use lithium_client::machine::{Machine, ThreadAt};
use lithium_client::notify::{Mode, Told, Watching};
use std::path::{Path, PathBuf};

#[derive(Default)]
pub struct Notifications {
    state: Option<PathBuf>,
    mode: Mode,
    watching: Watching,
    /// GPUI returns the notification's tag, the thread's place here.
    #[cfg(not(target_os = "linux"))]
    tags: Vec<ThreadAt>,
}

impl Global for Notifications {}

pub fn start(state: Option<&Path>, cx: &mut App) {
    let mode = state.map_or(Mode::Off, Mode::kept_in);
    let state = state.map(Path::to_owned);
    cx.set_global(Notifications { state, mode, ..Default::default() });
}

fn subscribe(cx: &mut App, show: impl Fn(Told, &mut App) + 'static) {
    cx.subscribe(&Daemons::entity(cx), move |_, heard, cx| {
        if let Heard::Notice(Notice::Changed(Part::List | Part::Machines)) = heard {
            watch(cx, &show);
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

fn watch(cx: &mut App, show: impl Fn(Told, &mut App)) {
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
        show(told, cx);
    }
}

/// GPUI's Linux notifications omit the desktop entry and icon. Give the server the installed image too,
/// since a running shell can still have the icon theme it loaded before installation.
#[cfg(target_os = "linux")]
pub fn listen(cx: &mut App, open: impl Fn(ThreadAt, &mut App) + Clone + 'static) {
    use lithium_client::local::LauncherEntry;
    use notify_rust::{Hint, Notification, NotificationResponse};

    subscribe(cx, move |told, cx| {
        let open = open.clone();
        cx.spawn(async move |cx| {
            let mut notification = Notification::new();
            notification
                .summary(told.why.title())
                .body(&told.body(look::one_line))
                .icon(LauncherEntry::APP_ID)
                .hint(Hint::DesktopEntry(LauncherEntry::APP_ID.to_owned()))
                .action("default", "default");
            if let Some(icon) = LauncherEntry::of_this_user().map(|entry| entry.icon())
                && icon.is_file()
                && let Some(path) = icon.to_str()
            {
                notification.image_path(path);
            }
            let Ok(handle) = notification.show_async().await else { return };
            handle
                .wait_for_action_async(|response| {
                    if *response == NotificationResponse::Default {
                        cx.update(|cx| open(told.thread, cx));
                    }
                })
                .await;
        })
        .detach();
    });
}

#[cfg(not(target_os = "linux"))]
pub fn listen(cx: &mut App, open: impl Fn(ThreadAt, &mut App) + 'static) {
    use gpui::{SharedString, SystemNotification};

    cx.on_system_notification_response(move |response, cx| {
        let Ok(tag) = response.tag.parse::<usize>() else { return };
        if let Some(&at) = cx.global::<Notifications>().tags.get(tag) {
            open(at, cx);
        }
    });
    subscribe(cx, |told, cx| {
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
    });
}
