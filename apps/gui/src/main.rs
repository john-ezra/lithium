//! Lithium's desktop app: one window laid out as the terminal interface lays out its screen, drawn with GPUI. The shell
//! ([`shell`]) holds the frame, who has the keys, and the features that fill it ([`features`]); the client library holds
//! everything the app knows of the daemons apart from drawing.

mod browser;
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
#[cfg(target_os = "linux")]
mod install;
mod keys;
mod launcher;
mod limits;
mod listing;
mod look;
mod measure;
#[cfg(target_os = "macos")]
mod menu;
#[cfg(target_os = "macos")]
mod misplaced;
mod notify;
mod opener;
mod panes;
mod parts;
mod pictures;
mod preferences;
mod pull_request;
mod reopen;
mod selecting;
mod shell;
mod shown;
mod tabs;
mod terminal;
mod viewer;

use gpui::App;
use lithium_client::launch::Request;
use lithium_client::local::Installer;
use lithium_client::local::{
    Home, hold_set, home, log_panics_by_place_only, maintain_installation, refuse_unread_settings, set_up_installation,
};
use lithium_client::reopen::{Left, kept_in};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

/// Seconds since the Unix epoch.
pub fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs())
}

/// Milliseconds since the Unix epoch.
pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_millis() as u64)
}

const USAGE: &str = "\
Usage: lithium-gui [options]
       lithium-gui launcher (install | uninstall)

Opens Lithium's desktop app on a new thread in your last project.

Commands:
  launcher install    List the app in your desktop's app launcher
  launcher uninstall  Remove it from the app launcher

Options:
  --on <machine>  Open on a linked machine
  --agent <name>  Choose the agent for a new thread
  --thread <id>   Open an existing thread
  --resume <file> Bring back what an update kept
  -V, --version   Show the version
  -h, --help      Show help";

pub struct Places {
    pub home: Option<PathBuf>,
    pub state: Option<PathBuf>,
}

fn main() -> ExitCode {
    let _set = hold_set();
    if std::env::args_os().nth(1).is_some_and(|arg| arg == "--package-info") {
        println!("{}", lithium_client::package_info(env!("CARGO_PKG_NAME")));
        return ExitCode::SUCCESS;
    }
    log_panics_by_place_only("lithium-gui");
    let args = std::env::args_os().skip(1).map(|arg| arg.into_string()).collect::<Result<Vec<_>, _>>();
    let Ok(args) = args else {
        eprintln!("lithium-gui: an argument is not UTF-8");
        return ExitCode::FAILURE;
    };
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    #[cfg(target_os = "linux")]
    if args.is_empty()
        && let Some(package) = install::package()
    {
        install::open(package);
        return ExitCode::SUCCESS;
    }
    if let ["launcher", rest @ ..] = &args[..] {
        return launcher(rest);
    }
    if args.iter().any(|arg| matches!(*arg, "-h" | "--help")) {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    if args.iter().any(|arg| matches!(*arg, "-V" | "--version")) {
        println!("lithium-gui {}", lithium_client::VERSION);
        return ExitCode::SUCCESS;
    }
    #[cfg(target_os = "macos")]
    if lithium_client::local::misplaced() {
        misplaced::open();
        return ExitCode::SUCCESS;
    }
    let (on, request) = match Request::from_args(&args) {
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
    // What an update kept is read before anything opens, as the terminal interface reads it, and the file stays until
    // the app has taken it up.
    let resume = match &request {
        Request::Resume(file) => Some(file.clone()),
        Request::Home { .. } | Request::Open(_) => None,
    };
    let resumed = match resume.clone().map(Left::read).transpose() {
        Ok(resumed) => resumed,
        Err(error) => {
            eprintln!("lithium-gui: {error}");
            return ExitCode::FAILURE;
        }
    };
    let places = Places { home: home(), state: Home::of_this_user().ok().map(|home| home.userdata()) };
    let set_up = set_up_installation(false);
    maintain_installation();
    let platform = gpui_platform::current_platform(false);
    let text = platform.text_system();
    gpui::Application::with_platform(platform).with_assets(parts::Icons).run(move |cx: &mut App| {
        gpui_component::init(cx);
        parts::start_key_labels(text, cx);
        #[cfg(target_os = "macos")]
        menu::start(cx);
        end_with_app(cx);
        reopen::start(&places, resumed, cx);
        look::start(&places, cx);
        preferences::start(places.state.as_deref(), cx);
        shell::open(places, on, request, set_up, cx);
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

/// The Mac app is removed by moving it to the Trash, which is to end what runs from it, nobody asked: see
/// [`Installer::when_removed`].
fn end_with_app(cx: &mut App) {
    let (removed, waited) = futures::channel::oneshot::channel();
    Installer::when_removed(move |_| {
        let _ = removed.send(());
    });
    cx.spawn(async move |cx| {
        if waited.await.is_ok() {
            cx.update(|cx| cx.quit());
        }
    })
    .detach();
}

fn launcher(args: &[&str]) -> ExitCode {
    let done = match args {
        [help] if matches!(*help, "-h" | "--help") => Ok(launcher::HELP.to_owned()),
        ["install"] => launcher::install(),
        ["uninstall"] => launcher::uninstall(),
        _ => Err("expected launcher install or uninstall\n\nRun 'lithium-gui launcher --help' for usage.".to_owned()),
    };
    match done {
        Ok(said) => {
            println!("{said}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("lithium-gui: {error}");
            ExitCode::FAILURE
        }
    }
}
