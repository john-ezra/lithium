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
mod notify;
mod panes;
mod pictures;
mod preferences;
mod pull_request;
mod reopen;
mod shell;
mod shown;
mod tabs;
mod terminal;

use gpui::App;
use lithium_client::local::{Home, home, log_panics_by_place_only, refuse_unread_settings};
use lithium_client::reopen::{Left, kept_in};
use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "Usage: lithium-gui [--version] [--resume <file>]

Opens Lithium's desktop app.

Options:
  --resume <file>  Bring back what an update kept
  -V, --version    Print the version";

/// The user's own places: their home, by which folders are named as shown, and the state directory every app keeps
/// what it keeps in.
pub struct Places {
    pub home: Option<PathBuf>,
    pub state: Option<PathBuf>,
}

fn main() -> ExitCode {
    log_panics_by_place_only("lithium-gui");
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut resume = None;
    match args.first().map(String::as_str) {
        None => {}
        Some("--resume") => match &args[1..] {
            [file] => resume = Some(PathBuf::from(file)),
            [] => return refused("--resume requires a file"),
            _ => return refused("--resume takes no other option"),
        },
        Some("--version" | "-V") => {
            println!("lithium-gui {}", lithium_client::VERSION);
            return ExitCode::SUCCESS;
        }
        Some("--help" | "-h") => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Some(other) => return refused(&format!("{other} is not an option")),
    }
    if let Err(unread) = refuse_unread_settings() {
        eprintln!("lithium-gui: {unread}");
        return ExitCode::FAILURE;
    }
    // What an update kept is read before anything opens, as the terminal interface reads it, and the file stays until
    // the app has taken it up.
    let resumed = match resume.clone().map(Left::read).transpose() {
        Ok(resumed) => resumed,
        Err(error) => {
            eprintln!("lithium-gui: {error}");
            return ExitCode::FAILURE;
        }
    };
    let places = Places { home: home(), state: Home::of_this_user().ok().map(|home| home.userdata()) };
    gpui_platform::application().run(move |cx: &mut App| {
        gpui_component::init(cx);
        reopen::start(&places, resumed, cx);
        look::start(&places, cx);
        preferences::start(places.state.as_deref(), cx);
        shell::open(places, cx);
    });
    if let Some(failed) = reopen::replace_now() {
        eprintln!("lithium-gui: {failed}");
        return ExitCode::FAILURE;
    }
    // Where the app ended before any daemon answered, what was kept is still to be taken up.
    if let Some(file) = resume.filter(|file| file.exists()) {
        eprintln!("lithium-gui: {}", kept_in(reopen::PROGRAM, &file));
    }
    ExitCode::SUCCESS
}

fn refused(why: &str) -> ExitCode {
    eprintln!("lithium-gui: {why}\n\n{USAGE}");
    ExitCode::FAILURE
}
