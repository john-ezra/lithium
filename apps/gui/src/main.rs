//! Lithium's desktop app: one window laid out as the terminal interface lays out its screen, drawn with GPUI. The shell
//! ([`shell`]) holds the frame, who has the keys, and the features that fill it ([`features`]); the client library holds
//! everything the app knows of the daemons apart from drawing.

mod changes;
mod child;
mod choices;
mod conversation;
mod daemons;
mod dialog;
mod diff_view;
mod feature;
mod features;
mod find_line;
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
use lithium_client::launch::Request;
use lithium_client::local::{Home, home, log_panics_by_place_only, refuse_unread_settings};
use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "\
Usage: lithium-gui [options]

Opens Lithium's desktop app on a new thread in your last project.

Options:
  --on <machine>  Open on a linked machine
  --agent <name>  Choose the agent for a new thread
  --thread <id>   Open an existing thread
  -V, --version   Show the version
  -h, --help      Show help";

pub struct Places {
    pub home: Option<PathBuf>,
    pub state: Option<PathBuf>,
}

fn main() -> ExitCode {
    log_panics_by_place_only("lithium-gui");
    let args = std::env::args_os().skip(1).map(|arg| arg.into_string()).collect::<Result<Vec<_>, _>>();
    let Ok(args) = args else {
        eprintln!("lithium-gui: an argument is not UTF-8");
        return ExitCode::FAILURE;
    };
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    if args.iter().any(|arg| matches!(*arg, "-h" | "--help")) {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    if args.iter().any(|arg| matches!(*arg, "-V" | "--version")) {
        println!("lithium-gui {}", lithium_client::VERSION);
        return ExitCode::SUCCESS;
    }
    // What an update kept is the terminal interface's to bring back.
    let launch = match Request::from_args(&args) {
        Ok((_, Request::Resume(_))) => Err("unknown option '--resume'".to_owned()),
        parsed => parsed,
    };
    let (on, request) = match launch {
        Ok(launch) => launch,
        Err(error) => {
            eprintln!("lithium-gui: {error}\n\nRun 'lithium-gui --help' for usage.");
            return ExitCode::FAILURE;
        }
    };
    if let Err(unread) = refuse_unread_settings() {
        eprintln!("lithium-gui: {unread}");
        return ExitCode::FAILURE;
    }
    let places = Places { home: home(), state: Home::of_this_user().ok().map(|home| home.userdata()) };
    gpui_platform::application().run(move |cx: &mut App| {
        gpui_component::init(cx);
        look::start(&places, cx);
        preferences::start(places.state.as_deref(), cx);
        shell::open(places, on, request, cx);
    });
    ExitCode::SUCCESS
}
