//! What the page says of its daemon under its bar, before what was said on it, in the client library's words: why
//! the daemon cannot be used, as when it is not running or its Lithium speaks another protocol, or that the app is
//! catching up with it; that a provider is to be chosen; which threads a daemon keeps and does not list; and the
//! updates the check as the app opened found. A side chat's page says only what is of its own daemon, and leaves what
//! is of the whole app to the window's.

use super::super::chooser::Page as ChooserPage;
use crate::daemons::Daemons;
use crate::keys::{self, Command};
use crate::reopen;
use crate::shown::Showing;
use gpui::App;
use lithium_client::daemons::Page;
use lithium_client::down::{self, CATCHING_UP, Down};
use lithium_client::local::home;
use lithium_client::machine::{Machine, ThreadAt};
use lithium_client::palette::Tone;
use lithium_client::settings;

/// Each thing said, with how it is meant: on the page of `side_chat`, or else the window's, where `updates_found` is
/// how many machines the check as the app opened found an update for.
pub fn about(side_chat: Option<ThreadAt>, updates_found: usize, cx: &App) -> Vec<(String, Tone)> {
    let daemons = Daemons::global(cx);
    let snapshot = daemons.snapshot();
    let page = side_chat.map_or_else(|| Showing::global(cx).page(), Page::Thread);
    let machine = page.machine();
    let key = |command| keys::bindings(cx).hint(command, "", |_| true).map(|hint| hint.key.to_string());
    let followed = match page {
        Page::New(_) => true,
        Page::Thread(at) => snapshot.thread(at).is_some_and(|of| of.follows()),
    };
    let link = match daemons.down(machine) {
        Some(disconnected) => {
            let name = snapshot.roster().name(machine);
            let updates_key = key(Command::Updates);
            let updating = snapshot.machines().iter().any(|state| state.machine == machine && state.updating);
            let reason = match disconnected.reason.trim() {
                "" => "the reason given shows as nothing",
                reason => reason,
            };
            let down = Down {
                machine,
                name: &name,
                disconnected: &disconnected,
                reason,
                updating,
                updates_key: updates_key.as_deref(),
                reopens: reopen::reopens(cx),
            };
            Some((down.said(), down.tone()))
        }
        None if daemons.client().is_some() && !(snapshot.up(machine) && followed) => {
            Some((CATCHING_UP.to_owned(), Tone::Error))
        }
        None if daemons.client().is_some() => {
            down::provider_notice(&ChooserPage::of(side_chat, cx), key(Command::Model).as_deref())
                .map(|said| (said, Tone::Muted))
        }
        None => None,
    };
    if side_chat.is_some() {
        return link.into_iter().collect();
    }
    let list = snapshot.list();
    let mut machines: Vec<&Machine> = list.not_loaded.keys().collect();
    machines.sort_unstable();
    let home = home().and_then(|home| home.into_os_string().into_string().ok());
    let not_listed = machines.into_iter().filter_map(|machine| {
        let named = snapshot.roster().paired_name(*machine);
        down::not_loaded(&list.not_loaded[machine], home.as_deref(), named.as_deref())
    });
    let updates = (updates_found > 0).then(|| {
        let key = key(Command::Updates).unwrap_or_else(|| {
            if super::super::settings::group_updates(cx) {
                "Settings > Group > Group updates".to_owned()
            } else {
                "Settings > This machine > Updates".to_owned()
            }
        });
        (settings::found(updates_found, &key).0, Tone::Accent)
    });
    link.into_iter().chain(not_listed.map(|said| (said, Tone::Error))).chain(updates).collect()
}
