//! Lithium's desktop app: one window laid out as the terminal interface lays out its screen, drawn with GPUI. The shell
//! ([`shell`]) holds the frame, who has the keys, and the features that fill it ([`features`]); the client library holds
//! everything the app knows of the daemons apart from drawing.

mod changes;
mod choices;
mod conversation;
mod daemons;
mod dialog;
mod diff_view;
mod feature;
mod features;
mod fonts;
mod frame;
mod home;
mod keys;
mod listing;
mod look;
mod opener;
mod panes;
mod pictures;
mod preferences;
mod pull_request;
mod shell;
mod shown;
mod tabs;
mod terminal;
mod viewer;

use gpui::App;
use lithium_client::local::{Home, home, log_panics_by_place_only, refuse_unread_settings};
use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "Usage: lithium-gui [--version]\n\nOpens Lithium's desktop app.";

/// The user's own places: their home, by which folders are named as shown, and the state directory every app keeps
/// what it keeps in.
pub struct Places {
    pub home: Option<PathBuf>,
    pub state: Option<PathBuf>,
}

fn main() -> ExitCode {
    log_panics_by_place_only("lithium-gui");
    match std::env::args().nth(1).as_deref() {
        None => {}
        Some("--version" | "-V") => {
            println!("lithium-gui {}", lithium_client::VERSION);
            return ExitCode::SUCCESS;
        }
        Some("--help" | "-h") => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Some(other) => {
            eprintln!("lithium-gui: {other} is not an option\n\n{USAGE}");
            return ExitCode::FAILURE;
        }
    }
    if let Err(unread) = refuse_unread_settings() {
        eprintln!("lithium-gui: {unread}");
        return ExitCode::FAILURE;
    }
    let places = Places { home: home(), state: Home::of_this_user().ok().map(|home| home.userdata()) };
    gpui_platform::application().run(move |cx: &mut App| {
        gpui_component::init(cx);
        look::start(&places, cx);
        preferences::start(places.state.as_deref(), cx);
        shell::open(places, cx);
    });
    ExitCode::SUCCESS
}
