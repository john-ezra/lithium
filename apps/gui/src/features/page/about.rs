//! What the page says of its daemon under its bar, before what was said on it, in the client library's words: why
//! the daemon cannot be used, as when it is not running or its Lithium speaks another protocol, or that the app is
//! catching up with it; that a provider is to be chosen; which threads a daemon keeps and does not list; and how many
//! machines the check at startup found an update for.

use super::super::chooser::Page as ChooserPage;
use crate::daemons::Daemons;
use crate::features::settings::updates;
use crate::keys::{self, Command};
use crate::reopen;
use crate::shown::Showing;
use gpui::App;
use lithium_client::chooser;
use lithium_client::daemons::Page;
use lithium_client::down::{self, CATCHING_UP, Down};
use lithium_client::local::home;
use lithium_client::machine::Machine;
use lithium_client::palette::Tone;
use lithium_client::settings;

/// Each thing said, with how it is meant.
pub fn about(cx: &App) -> Vec<(String, Tone)> {
    let (daemons, showing) = (Daemons::global(cx), Showing::global(cx));
    let snapshot = daemons.snapshot();
    let machine = showing.machine();
    let key = |command| keys::bindings(cx).hint(command, "", |_| true).map(|hint| hint.key.to_string());
    let followed = match showing.page() {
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
        None if daemons.client().is_some() && chooser::needs_provider(&ChooserPage::of(None, cx)) => {
            Some((down::choose_provider(key(Command::Model).as_deref()), Tone::Error))
        }
        None => None,
    };
    let list = snapshot.list();
    let mut machines: Vec<&Machine> = list.not_loaded.keys().collect();
    machines.sort_unstable();
    let home = home().and_then(|home| home.into_os_string().into_string().ok());
    let not_listed = machines.into_iter().filter_map(|machine| {
        let named = snapshot.roster().paired_name(*machine);
        down::not_loaded(&list.not_loaded[machine], home.as_deref(), named.as_deref())
    });
    let found = match updates::found(cx) {
        0 => None,
        count => {
            let key = key(Command::Updates).unwrap_or_else(|| "Settings > Updates".to_owned());
            let [said, _] = settings::found(count, &key);
            Some((said, Tone::Accent))
        }
    };
    link.into_iter().chain(not_listed.map(|said| (said, Tone::Error))).chain(found).collect()
}
