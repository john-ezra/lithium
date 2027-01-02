mod accounts;
mod actions;
mod agents;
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
#[cfg(test)]
mod handoff;
mod help;
mod highlight;
mod home;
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
mod notify;
mod opener;
mod page;
mod picture;
mod preferences;
mod private_prompt;
mod program_status;
mod projects;
mod proxies;
mod pull_request;
#[cfg(test)]
mod reconnecting;
mod reopen;
mod rewind;
mod schedules;
mod screen;
mod search;
mod selecting;
mod settings;
mod setup;
mod shown;
mod sidebar;
mod slash;
mod startup;
mod terminal;
#[cfg(test)]
mod testing;
mod theme;
mod thread_command;
mod thread_edit;
mod todos;
mod tray;
mod update;
mod usage;
mod usage_command;
mod viewer;
mod waker;
mod welcome;
mod window;
mod worktree;
mod writer;

use interface::Interface;
use lithium_client::data::Project;
use lithium_client::inbox::Inbox;
use lithium_client::launch::Request;
use lithium_client::link::{Link, Links};
use lithium_client::local::{
    Home, canonical, hold_set, home, local_socket_path, log_panics_by_place_only, maintain_installation,
    refuse_unread_settings, started_as,
};
use lithium_client::machine::{Machine, Machines};
use lithium_client::settings::StoredToolCalls;
use notify::Notifications;
use opentui::prelude::*;
use reopen::{Left, Replace, Wanted};
use screen::StartPage;
use std::cell::RefCell;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::runtime::Runtime;
use update::Update;
use waker::AppWaker;

const HELP: &str = "\
Usage: lithium [options]
       lithium <command> [options]

Open a new thread in your last project. Press the leader and pause to see
Shortcuts. The default is Ctrl+Space, or Ctrl+X on macOS. Leader k opens
Keyboard shortcuts. Leader p p chooses a project, Leader f f searches and
Leader s q quits.

Commands:
  pair            Manage linked machines
  preferences     Manage group defaults, presets and local overrides
  thread          Send a message or read a thread
  usage           Print tokens and estimated cost by model
  doctor          Check this installation and suggest repairs
  service         Manage the daemon's login service
  serve           Run the daemon in this terminal
  update          Upgrade Lithium
  uninstall       Remove Lithium or one interface

Options:
  --on <machine>  Open on a linked machine
  --agent <name>  Choose the agent for a new thread
  --thread <id>   Open an existing thread
  --resume <file> Bring back what an update kept
  -V, --version   Show the version
  -h, --help      Show help

Run 'lithium <command> --help' for details.";

fn main() -> ExitCode {
    let _set = hold_set();
    if std::env::args_os().nth(1).is_some_and(|arg| arg == "--package-info") {
        println!("{}", lithium_client::package_info(env!("CARGO_PKG_NAME")));
        return ExitCode::SUCCESS;
    }
    if std::env::args_os().nth(1).is_some_and(|arg| arg == "--version" || arg == "-V") {
        println!("lithium {}", lithium_client::VERSION);
        return ExitCode::SUCCESS;
    }
    // Set before the interface takes the terminal, whose own hook restores it and then calls this one.
    log_panics_by_place_only("lithium");
    if let Err(unread) = refuse_unread_settings() {
        report(&failure(&unread));
        return ExitCode::FAILURE;
    }
    let args = std::env::args_os().skip(1).map(|arg| arg.into_string()).collect::<Result<Vec<_>, _>>();
    let Ok(args) = args else {
        report("lithium: an argument is not UTF-8");
        return ExitCode::FAILURE;
    };
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    match &args[..] {
        ["pair", "--requests" | "--approve", ..] => daemon_command(&args),
        ["pair", rest @ ..] => invoke("lithium pair", machines::HELP, rest, machines::command, pair),
        ["preferences", rest @ ..] => {
            invoke("lithium preferences", preferences::HELP, rest, preferences::command, |command| {
                machine_command(preferences::run(command, &local_socket_path()))
            })
        }
        ["thread", rest @ ..] => invoke("lithium thread", thread_command::HELP, rest, thread_command::command, thread),
        ["update", rest @ ..] => invoke("lithium update", update::HELP, rest, update::command, update),
        ["usage", rest @ ..] => invoke("lithium usage", usage_command::HELP, rest, usage_command::command, |command| {
            machine_command(usage_command::run(command, &local_socket_path(), unix_now()))
        }),
        ["doctor" | "serve" | "service" | "uninstall", ..] => daemon_command(&args),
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
        say(help);
        return ExitCode::SUCCESS;
    }
    match parse(args) {
        Ok(command) => execute(command),
        Err(error) => {
            report(&format!("{}\n\nRun '{name} --help' for usage.", failure(&error)));
            ExitCode::FAILURE
        }
    }
}

fn open((on, request): (Option<String>, Request)) -> ExitCode {
    let resumed = match &request {
        Request::Resume(file) => Some(file.clone()),
        Request::Home { .. } | Request::Open(_) => None,
    };
    match run(on, request) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            report(&failure(&error));
            if let Some(file) = resumed.filter(|file| file.exists()) {
                report(&fit::printable_line(&reopen::kept_in("lithium", &file)));
            }
            ExitCode::FAILURE
        }
    }
}

fn pair(command: (machines::PairCommand, Option<lithium_client::pairing::AccessAsked>)) -> ExitCode {
    machine_command(machines::run(command, &local_socket_path()))
}

fn machine_command(future: impl Future<Output = Result<String, String>>) -> ExitCode {
    let done = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())
        .and_then(|runtime| runtime.block_on(future));
    match done {
        Ok(said) => {
            say(&said);
            ExitCode::SUCCESS
        }
        Err(error) => {
            report(&failure(&error));
            ExitCode::FAILURE
        }
    }
}

fn thread((on, command): (Option<String>, thread_command::ThreadCommand)) -> ExitCode {
    let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(error) => {
            report(&failure(&error));
            return ExitCode::FAILURE;
        }
    };
    let outcome = runtime.block_on(thread_command::run(command, &local_socket_path(), on.as_deref()));
    if let Some(printed) = outcome.printed {
        say(&printed);
    }
    match outcome.failed {
        None => ExitCode::SUCCESS,
        Some((code, why)) => {
            report(&failure(&why));
            ExitCode::from(code)
        }
    }
}

/// The daemon has these commands, as a machine without this interface needs them too.
fn daemon_command(args: &[&str]) -> ExitCode {
    let run = || {
        if matches!(args[0], "serve" | "service") {
            // The login service's file names the daemon by this path, so an update must not take it away.
            let mut command = Command::new(lithium_client::startup::daemon()?);
            command.args(args);
            return run_in_place(command);
        }
        // A link beside the one we started through can lead to a different installation. Find the daemon
        // from the program itself, but let it find the command links even outside PATH.
        let started = started_as()?;
        let program = canonical(&started)?;
        // Normal mise startup asks every installed program for its version. A broken
        // interface must not keep doctor from reaching the daemon that can diagnose it.
        let daemon = match (args[0], lithium_update::Installer::at(&program)) {
            ("doctor", Some(installer @ lithium_update::Installer::MisePackages { .. })) => {
                installer.program("lithiumd").map_err(io::Error::other)?
            }
            _ => lithium_update::daemon_for(&program),
        };
        let mut command = Command::new(&daemon);
        command.args(args);
        if std::env::var_os("LITHIUM_INSTALL_BIN_DIR").is_none()
            && let Some(folder) = started.parent()
        {
            command.env("LITHIUM_INSTALL_BIN_DIR", folder);
        }
        run_in_place(command)
    };
    match run() {
        Ok(ended) => ended,
        Err(error) => {
            let mut why = format!("cannot run lithiumd {}: {error}", args[0]);
            if args[0] == "doctor" {
                why.push_str(". Check the daemon package for this install. If lithiumd is on PATH, try 'lithiumd doctor' directly.");
            }
            report(&failure(&why));
            ExitCode::FAILURE
        }
    }
}

/// `command` takes this program's place, so that it alone has the terminal's keys and signals. Windows replaces no
/// running program, so there this one waits.
fn run_in_place(mut command: Command) -> io::Result<ExitCode> {
    #[cfg(unix)]
    return Err(std::os::unix::process::CommandExt::exec(&mut command));
    #[cfg(windows)]
    command.status().map(|status| if status.success() { ExitCode::SUCCESS } else { ExitCode::FAILURE })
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
            report(&failure(&error));
            ExitCode::FAILURE
        }
    }
}

/// An error may hold a path or an argument from outside, so it is made printable as text on the screen is.
fn failure(error: &dyn std::fmt::Display) -> String {
    format!("lithium: {}", fit::printable_line(&error.to_string()))
}

/// What a command leaves in the shell it ran in. Nobody may be there to take it, as where the terminal closed under the
/// interface or a pipe's reader left: `println!` panics on both, and this does not.
fn say(line: &str) {
    let _ = writeln!(io::stdout(), "{line}");
}

/// As [`say`], on stderr.
fn report(line: &str) {
    let _ = writeln!(io::stderr(), "{line}");
}

fn run(on: Option<String>, request: Request) -> Result<(), Box<dyn std::error::Error>> {
    // Handed to the client library, whose links run on it.
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build()?;
    // Connecting, and opening a thread asked for by its id, before the app takes the terminal leaves any failure
    // readable in the shell.
    let path = local_socket_path();
    let state = Home::of_this_user().ok().map(|home| home.userdata());
    let mut link = startup::connect(&runtime, &path, on.as_deref())?;
    let machines = runtime.block_on(Machines::of_group(&(&path).into()))?;
    let named = match &on {
        Some(name) => machines.member(name)?,
        None => Machine::HERE,
    };
    let interface = state.as_deref().map_or_else(Interface::kept_nowhere, Interface::in_state);
    let (mut left, mut read) = (None, None);
    let mut links = Vec::new();
    let (started_on, start) = match request {
        // A machine asked for by name is the one to start on, whatever was used last.
        Request::Home { agent } if on.is_some() => {
            let (projects, _) = runtime.block_on(link.list())?;
            let first = if machines.hosts_projects(named) {
                list::projects_in_order(projects.iter()).first().copied()
            } else {
                None
            };
            (named, new_in(agent, first.map(|project| project.folder.clone())))
        }
        Request::Home { agent } => {
            let avoided = machines.avoided().contains(&Machine::HERE);
            (named, home_page(agent, &interface, avoided, || Ok(runtime.block_on(link.list())?.0))?)
        }
        Request::Open(thread) => (named, StartPage::Thread(Box::new(runtime.block_on(link.open(thread))?))),
        Request::Resume(file) => {
            let mut kept = Left::read(file)?;
            let page = page_left(&runtime, &path, &machines, &interface, &mut link, &mut links, &mut kept)?;
            read = kept.file.take();
            left = Some(kept);
            page
        }
    };
    if named != Machine::HERE {
        links.push((Machine::HERE, runtime.block_on(Link::connect(&path))?));
    }
    links.push((named, link));

    let app = App::new(screen::app_options())?;
    maintain_installation();
    let home = home().and_then(|home| home.into_os_string().into_string().ok());
    let own = UserPlaces { home, state, interface, left };
    show(&app, Linked { runtime, links }, machines, started_on, path, start, own);
    if let Some(file) = read
        && let Err(error) = std::fs::remove_file(&file)
    {
        report(&format!("Cannot remove {}: {error}", file.display()));
    }
    // An upgrade can remove the folder of this interface before it is replaced.
    let running = std::env::current_exe().and_then(canonical).map_err(|error| error.to_string());
    app.on_message(move |cx, _: &Wanted| reopen::find(running.clone(), cx.app().proxy()));
    // The Mac app is removed by moving it to the Trash, which is to end what runs from it, nobody asked.
    struct Removed;
    let proxy = app.proxy();
    lithium_update::Installer::when_removed(move |_| {
        let _ = proxy.send(Removed);
    });
    app.on_message(|cx, _: &Removed| cx.app().quit());
    let replaced = Rc::new(RefCell::new(None));
    app.on_message({
        let replaced = replaced.clone();
        move |cx, replace: &Replace| {
            replaced.replace(Some(replace.clone()));
            cx.app().quit();
        }
    });
    app.run()?;
    if let Some(Replace { program, left }) = replaced.take() {
        return Err(reopen::take_place(&program, &left, "lithium").into());
    }
    Ok(())
}

/// The page of the interface that this one replaces, or home where its thread does not open, as where its machine is
/// yet to be updated.
fn page_left(
    runtime: &Runtime,
    path: &Path,
    machines: &Machines,
    interface: &Interface,
    here: &mut Link,
    links: &mut Vec<(Machine, Link)>,
    left: &mut Left,
) -> io::Result<(Machine, StartPage)> {
    let machine = machines.of_paired(left.machine.as_deref());
    if let Some(thread) = left.thread {
        let opened = match machine {
            None => Err(io::Error::other("its machine is no longer in this group")),
            Some(Machine::HERE) => runtime.block_on(here.open(thread)).map(|opened| (Machine::HERE, opened)),
            Some(machine) => runtime.block_on(async {
                let mut link = Link::connect_on(path, &machines.name(machine)).await?;
                let opened = link.open(thread).await?;
                links.push((machine, link));
                Ok((machine, opened))
            }),
        };
        match opened {
            Ok((machine, opened)) => return Ok((machine, StartPage::Thread(Box::new(opened)))),
            Err(why) => left.notes.push(reopen::not_opened(why)),
        }
    } else if let (Some(machine), Some(folder)) = (machine, left.typed.new_folder()) {
        return Ok((machine, new_in(None, Some(folder.to_owned()).filter(|folder| !folder.is_empty()))));
    }
    let avoided = machines.avoided().contains(&Machine::HERE);
    let home = home_page(None, interface, avoided, || Ok(runtime.block_on(here.list())?.0))?;
    Ok((Machine::HERE, home))
}

fn new_in(agent: Option<String>, folder: Option<String>) -> StartPage {
    match folder {
        Some(folder) => StartPage::New { agent, folder },
        None => StartPage::Home { agent },
    }
}

/// Show a local preferred checkout immediately. Other projects need the group listing to
/// resolve the preference, including the last project if it was used on an alternate machine.
fn home_page(
    agent: Option<String>,
    interface: &Interface,
    avoided: bool,
    list: impl FnOnce() -> io::Result<Vec<Project>>,
) -> io::Result<StartPage> {
    let last = interface.last_project().filter(|last| last.machine.is_none() && !avoided);
    let Some(folder) = last.map(|last| last.folder.clone()) else { return Ok(new_in(agent, None)) };
    let held = list()?.iter().any(|project| project.folder == folder && !project.checkout);
    Ok(new_in(agent, held.then_some(folder)))
}

/// The user's own places: their home, by which folders are named as shown, and where the interface keeps what it keeps.
struct UserPlaces {
    home: Option<String>,
    state: Option<PathBuf>,
    interface: Interface,
    left: Option<Left>,
}

/// The links made before the app began, and the runtime they were made on, which the client library runs them on.
struct Linked {
    runtime: Runtime,
    links: Vec<(Machine, Link)>,
}

fn show(
    app: &App,
    Linked { runtime, links: made }: Linked,
    machines: Machines,
    on: Machine,
    path: PathBuf,
    start: StartPage,
    UserPlaces { home, state, interface, left }: UserPlaces,
) {
    let inbox = Inbox::new(Arc::new(AppWaker(app.proxy())));
    let mut links = Links::new(runtime, (&path).into(), Arc::new(inbox.clone()));
    for (machine, link) in made {
        links.carry(machine, link);
    }
    let terminal = Box::new(notify::TerminalNotifier);
    let notifications = match &state {
        Some(state) => Notifications::in_state(state, terminal),
        None => Notifications::kept_nowhere(terminal),
    };
    let keys = state.as_deref().map_or_else(lithium_client::keys::Keys::defaults, lithium_client::keys::Keys::in_state);
    let visibility = state.as_deref().map_or_else(StoredToolCalls::kept_nowhere, StoredToolCalls::in_state);
    let look = theme::Look::new(theme::Display::Terminal, state.as_deref(), home.as_deref().map(Path::new));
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
        left,
    );
}

/// In seconds.
fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs())
}
