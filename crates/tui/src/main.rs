mod accounts;
mod actions;
mod agents;
mod amounts;
mod asked;
mod attach;
mod blocks;
mod branches;
mod browse;
mod changes;
mod child;
mod chooser;
mod click;
mod companions;
mod composer;
mod confirm;
mod conversation;
mod details;
mod dialog;
mod dialogs;
mod diff_view;
mod feature;
mod find;
mod fit;
mod focus;
mod fork;
mod frame;
mod group;
mod handoff;
mod highlight;
mod home;
mod input;
mod interface;
mod issues;
mod keys;
mod keys_line;
mod large;
mod launcher;
mod limits;
mod links;
mod list;
mod machines;
mod machines_page;
mod marks;
mod menu;
mod message_box;
mod not_loaded;
mod notify;
mod opener;
mod page;
mod panes;
mod picture;
mod program_status;
mod projects;
mod pull_request;
mod question;
mod recall;
#[cfg(test)]
mod reconnecting;
mod rewind;
mod schedules;
mod screen;
mod search;
mod settings;
mod setup;
mod shown;
mod skills;
mod slash;
mod startup;
mod steps;
mod terminal;
#[cfg(test)]
mod testing;
mod theme;
mod thread_command;
mod todos;
mod tray;
mod update;
mod usage;
mod viewer;
mod visibility;
mod waker;
mod welcome;
mod window;
mod worktree;
mod writer;

use interface::Interface;
use lithium_client::data::{MachineKind, Project, ThreadId};
use lithium_client::inbox::Inbox;
use lithium_client::link::{Link, Links, Transport};
use lithium_client::local::{Home, local_socket_path, log_panics_by_place_only, refuse_unread_settings};
use lithium_client::machine::{Machine, Machines};
use notify::Notifications;
use opentui::prelude::*;
use screen::StartPage;
use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::runtime::Runtime;
use update::Update;
use waker::AppWaker;

const HELP: &str = "\
Usage: lithium [options]
       lithium <command> [options]

Open a new thread in your last project. Press Alt+L to choose or add a project.

Commands:
  pair            Manage linked machines
  thread          Send a message or read a thread
  update          Upgrade Lithium

Options:
  --on <machine>  Open on a linked machine
  --agent <name>  Choose the agent for a new thread
  --thread <id>   Open an existing thread
  -h, --help      Show help

Run 'lithium <command> --help' for details.";

fn main() -> ExitCode {
    // Set before the interface takes the terminal, whose own hook restores it and then calls this one.
    log_panics_by_place_only("lithium");
    if let Err(unread) = refuse_unread_settings() {
        eprintln!("{}", failure(&unread));
        return ExitCode::FAILURE;
    }
    let args = std::env::args_os().skip(1).map(|arg| arg.into_string()).collect::<Result<Vec<_>, _>>();
    let Ok(args) = args else {
        eprintln!("lithium: an argument is not UTF-8");
        return ExitCode::FAILURE;
    };
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    match &args[..] {
        ["pair", rest @ ..] => invoke("lithium pair", machines::HELP, rest, machines::command, pair),
        ["thread", rest @ ..] => invoke("lithium thread", thread_command::HELP, rest, thread_command::command, thread),
        ["update", rest @ ..] => invoke("lithium update", update::HELP, rest, update::command, update),
        _ => invoke("lithium", HELP, &args, Request::from_args, open),
    }
}

fn invoke<T>(
    name: &str,
    help: &str,
    args: &[&str],
    parse: impl FnOnce(&[&str]) -> Result<T, String>,
    execute: impl FnOnce(T) -> ExitCode,
) -> ExitCode {
    if args.iter().any(|arg| matches!(*arg, "-h" | "--help")) {
        println!("{help}");
        return ExitCode::SUCCESS;
    }
    match parse(args) {
        Ok(command) => execute(command),
        Err(error) => {
            eprintln!("{}\n\nRun '{name} --help' for usage.", failure(&error));
            ExitCode::FAILURE
        }
    }
}

fn open((on, request): (Option<String>, Request)) -> ExitCode {
    match run(on, request) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{}", failure(&error));
            ExitCode::FAILURE
        }
    }
}

fn pair(command: (machines::PairCommand, Option<MachineKind>)) -> ExitCode {
    let done = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())
        .and_then(|runtime| runtime.block_on(machines::run(command, &local_socket_path())));
    match done {
        Ok(said) => {
            println!("{said}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{}", failure(&error));
            ExitCode::FAILURE
        }
    }
}

fn thread((on, command): (Option<String>, thread_command::ThreadCommand)) -> ExitCode {
    let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("{}", failure(&error));
            return ExitCode::FAILURE;
        }
    };
    let outcome = runtime.block_on(thread_command::run(command, &local_socket_path(), on.as_deref()));
    if let Some(printed) = outcome.printed {
        println!("{printed}");
    }
    match outcome.failed {
        None => ExitCode::SUCCESS,
        Some((code, why)) => {
            eprintln!("{}", failure(&why));
            ExitCode::from(code)
        }
    }
}

fn update(yes: bool) -> ExitCode {
    let done = Update::of_this_program(yes).and_then(|update| {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build();
        let runtime = runtime.map_err(|error| error.to_string())?;
        runtime.block_on(update.run(&local_socket_path()))
    });
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{}", failure(&error));
            ExitCode::FAILURE
        }
    }
}

/// An error may hold a path or an argument from outside, so it is made printable as text on the screen is.
fn failure(error: &dyn std::fmt::Display) -> String {
    format!("lithium: {}", fit::printable_line(&error.to_string()))
}

#[derive(Debug, PartialEq, Eq)]
enum Request {
    Home { agent: Option<String> },
    Open(ThreadId),
}

impl Request {
    fn from_args(args: &[&str]) -> Result<(Option<String>, Self), String> {
        let (mut on, mut agent, mut thread) = (None, None, None);
        let mut args = args.iter().copied().peekable();
        while let Some(arg) = args.next() {
            let mut value = || args.next_if(|word| !word.starts_with("--"));
            match arg {
                "--on" => on = Some(value().ok_or("--on requires a machine name")?.to_owned()),
                "--agent" => agent = Some(value().ok_or("--agent requires an agent name")?.to_owned()),
                "--thread" => {
                    let id = value().ok_or("--thread requires a thread ID")?;
                    thread = Some(ThreadId(id.parse().map_err(|_| "a thread ID must be a number")?));
                }
                flag if flag.starts_with('-') => return Err(format!("unknown option '{flag}'")),
                path if path.contains('/') || matches!(path, "." | ".." | "~") => {
                    return Err("unexpected folder argument. Press Alt+L in Lithium to choose a project".to_owned());
                }
                word => return Err(format!("unknown command '{word}'")),
            }
        }
        let request = match thread {
            Some(_) if agent.is_some() => return Err("--thread and --agent cannot be used together".to_owned()),
            Some(id) => Self::Open(id),
            None => Self::Home { agent },
        };
        Ok((on, request))
    }
}

struct Reopen;

fn run(on: Option<String>, request: Request) -> Result<(), Box<dyn std::error::Error>> {
    // Handed to the client library, whose links run on it.
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build()?;
    // Connecting, and opening a thread asked for by its id, before the app takes the terminal leaves any failure
    // readable in the shell.
    let path = local_socket_path();
    let state = Home::of_this_user().ok().map(|home| home.userdata());
    let mut link = match &on {
        Some(on) => runtime.block_on(Link::connect_on(&path, on))?,
        None if matches!(request, Request::Home { agent: None }) => {
            let Some(link) = startup::connect(&runtime, &path, state.as_deref())? else { return Ok(()) };
            link
        }
        None => runtime.block_on(Link::connect(&path))?,
    };
    let (paired, kind) = runtime.block_on(group(&path))?;
    let machines = Machines::new(paired);
    machines.here_is(kind);
    let started_on = match &on {
        Some(name) => machines
            .named(name)
            .ok_or_else(|| format!("{name} is not a member of this machine's group that it links to"))?,
        None => Machine::HERE,
    };
    let interface = state.as_deref().map_or_else(Interface::kept_nowhere, Interface::in_state);
    let start = match request {
        // A machine asked for by name is the one to start on, whatever was used last.
        Request::Home { agent } if on.is_some() => {
            let (projects, _) = runtime.block_on(link.list())?;
            match list::projects_in_order(projects.iter().filter(|p| !p.checkout)).first() {
                Some(project) => StartPage::New { agent, folder: project.folder.clone() },
                None => StartPage::Home { agent },
            }
        }
        Request::Home { agent } => {
            let avoided = machines.avoided().contains(&Machine::HERE);
            home_page(agent, &interface, avoided, || Ok(runtime.block_on(link.list())?.0))?
        }
        Request::Open(thread) => StartPage::Thread(Box::new(runtime.block_on(link.open(thread))?)),
    };

    let mut links = vec![(started_on, link)];
    if started_on != Machine::HERE {
        links.push((Machine::HERE, runtime.block_on(Link::connect(&path))?));
    }

    let app = App::new(screen::app_options())?;
    let own = UserPlaces { home: std::env::var("HOME").ok(), state, interface };
    show(&app, Linked { runtime, links }, machines, started_on, path, start, own);
    // An upgrade can remove the folder of this interface before it is reopened.
    let program = std::env::current_exe().and_then(|p| p.canonicalize());
    let reopen = std::rc::Rc::new(std::cell::Cell::new(false));
    app.on_message({
        let reopen = reopen.clone();
        move |cx, _: &Reopen| {
            reopen.set(true);
            cx.app().quit();
        }
    });
    app.run()?;
    if reopen.get() {
        use std::os::unix::process::CommandExt;
        let installer = lithium_update::Installer::of(Path::new("mise"), &program?)?;
        let binary = installer.selected()?.1.join("bin/lithium");
        return Err(std::process::Command::new(binary).exec().into());
    }
    Ok(())
}

/// The machines this one links to, in the order the interface lists them, and this machine's kind.
async fn group(path: &Path) -> io::Result<(Vec<lithium_client::machine::Linked>, MachineKind)> {
    let mut link = Link::connect_for_machines(path).await?;
    Ok((link.linked_machines().await?, link.own_kind().await?))
}

/// The project last used is settled here where it is this machine's and
/// its daemon still has it, so that the first frame is drawn in the project; the screen finds any other home as the
/// group's machines list. Starting `lithium` picks no machine, so where no thread starts on this one unasked, having
/// used it last settles nothing.
fn home_page(
    agent: Option<String>,
    interface: &Interface,
    avoided: bool,
    list: impl FnOnce() -> io::Result<Vec<Project>>,
) -> io::Result<StartPage> {
    let last = interface.last_project().filter(|last| last.machine.is_none() && !avoided);
    let Some(folder) = last.map(|last| last.folder.clone()) else { return Ok(StartPage::Home { agent }) };
    Ok(match list()?.iter().any(|project| project.folder == folder) {
        true => StartPage::New { agent, folder },
        false => StartPage::Home { agent },
    })
}

/// The user's own places: their home, by which folders are named as shown, and where the interface keeps what it keeps.
struct UserPlaces {
    home: Option<String>,
    state: Option<PathBuf>,
    interface: Interface,
}

/// The links made before the app began, and the runtime they were made on, which the client library runs them on.
struct Linked {
    runtime: Runtime,
    links: Vec<(Machine, Link)>,
}

fn show(
    app: &App,
    Linked { runtime, links: mut made }: Linked,
    machines: Machines,
    on: Machine,
    path: PathBuf,
    start: StartPage,
    UserPlaces { home, state, interface }: UserPlaces,
) {
    let inbox = Inbox::new(Arc::new(AppWaker(app.proxy())));
    let mut links = Links::new(runtime, path, Arc::new(inbox.clone()));
    for machine in machines.all() {
        match made.iter().position(|(linked, _)| *linked == machine) {
            Some(at) => links.carry(machine, made.swap_remove(at).1),
            // In the background, so that a machine slow to answer holds up nothing.
            None => links.link(machine, &machines.name(machine)),
        }
    }
    let terminal = Box::new(notify::TerminalNotifier);
    let notifications = match &state {
        Some(state) => Notifications::in_state(state, terminal),
        None => Notifications::kept_nowhere(terminal),
    };
    let keys = state.as_deref().map_or_else(keys::Keys::defaults, keys::Keys::in_state);
    let visibility = state
        .as_deref()
        .map_or_else(visibility::StoredVisibility::kept_nowhere, visibility::StoredVisibility::in_state);
    let look = match &state {
        Some(state) => theme::Look::in_state(state, home.as_deref().map(Path::new)),
        None => theme::Look::kept_nowhere(),
    };
    screen::build(
        app,
        on,
        start,
        home,
        machines,
        notifications,
        visibility,
        look,
        keys,
        interface,
        unix_now,
        App::copy_to_clipboard,
        Box::new(links),
        inbox,
    );
}

/// In seconds.
fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(args: &[&str]) -> Result<Request, String> {
        Request::from_args(args).map(|(_, request)| request)
    }

    #[test]
    fn a_mistyped_command_or_folder_cannot_start_a_project() {
        for args in [&["udpate"][..], &["./project"], &["--on", "mini", "/work/project"]] {
            assert!(request(args).is_err(), "{args:?} was accepted");
        }
    }

    #[test]
    fn the_command_line_opens_a_thread_by_its_id_and_nothing_else_with_it() {
        assert_eq!(request(&["--thread", "12"]), Ok(Request::Open(ThreadId(12))));
        for wrong in [&["--thread"][..], &["--thread", "twelve"], &["--thread", "-3"], &["--thread", "12", "work"]] {
            assert!(request(wrong).is_err(), "{wrong:?} was taken");
        }
        assert!(request(&["--agent", "test", "--thread", "12"]).is_err());
    }
}
