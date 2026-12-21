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
mod preferences;
mod private_prompt;
mod program_status;
mod projects;
mod pull_request;
mod question;
mod recall;
#[cfg(test)]
mod reconnecting;
mod reopen;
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
mod thread_edit;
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
use lithium_client::link::{Link, Links};
use lithium_client::local::{
    Home, canonical, home, local_socket_path, log_panics_by_place_only, refuse_unread_settings,
};
use lithium_client::machine::{Machine, Machines};
use notify::Notifications;
use opentui::prelude::*;
use reopen::{Left, Replace, Wanted};
use screen::StartPage;
use std::cell::RefCell;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::rc::Rc;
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
  preferences     Manage group defaults, presets and local overrides
  thread          Send a message or read a thread
  update          Upgrade Lithium

Options:
  --on <machine>  Open on a linked machine
  --agent <name>  Choose the agent for a new thread
  --thread <id>   Open an existing thread
  --resume <file> Bring back what an update kept
  -h, --help      Show help

Run 'lithium <command> --help' for details.";

fn main() -> ExitCode {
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
        ["pair", rest @ ..] => invoke("lithium pair", machines::HELP, rest, machines::command, pair),
        ["preferences", rest @ ..] => {
            invoke("lithium preferences", preferences::HELP, rest, preferences::command, |command| {
                machine_command(preferences::run(command, &local_socket_path()))
            })
        }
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
                report(&fit::printable_line(&reopen::kept_in(&file)));
            }
            ExitCode::FAILURE
        }
    }
}

fn pair(command: (machines::PairCommand, Option<MachineKind>)) -> ExitCode {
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

#[derive(Debug, PartialEq, Eq)]
enum Request {
    Home {
        agent: Option<String>,
    },
    Open(ThreadId),
    /// What the interface this one replaces left in the file.
    Resume(PathBuf),
}

impl Request {
    fn from_args(args: &[&str]) -> Result<(Option<String>, Self), String> {
        let (mut on, mut agent, mut thread, mut resume) = (None, None, None, None);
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
                "--resume" => resume = Some(PathBuf::from(value().ok_or("--resume requires a file")?)),
                flag if flag.starts_with('-') => return Err(format!("unknown option '{flag}'")),
                path if path.contains('/') || matches!(path, "." | ".." | "~") => {
                    return Err("unexpected folder argument. Press Alt+L in Lithium to choose a project".to_owned());
                }
                word => return Err(format!("unknown command '{word}'")),
            }
        }
        if resume.is_some() && (on.is_some() || agent.is_some() || thread.is_some()) {
            return Err("--resume takes no other option".to_owned());
        }
        if let Some(file) = resume {
            return Ok((None, Self::Resume(file)));
        }
        let request = match thread {
            Some(_) if agent.is_some() => return Err("--thread and --agent cannot be used together".to_owned()),
            Some(id) => Self::Open(id),
            None => Self::Home { agent },
        };
        Ok((on, request))
    }
}

fn run(on: Option<String>, request: Request) -> Result<(), Box<dyn std::error::Error>> {
    // Handed to the client library, whose links run on it.
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build()?;
    // Connecting, and opening a thread asked for by its id, before the app takes the terminal leaves any failure
    // readable in the shell.
    let path = local_socket_path();
    let state = Home::of_this_user().ok().map(|home| home.userdata());
    let mut link = match &on {
        Some(on) => runtime.block_on(Link::connect_on(&path, on))?,
        None if matches!(request, Request::Home { agent: None } | Request::Resume(_)) => {
            let Some(link) = startup::connect(&runtime, &path, state.as_deref())? else { return Ok(()) };
            link
        }
        None => runtime.block_on(Link::connect(&path))?,
    };
    let (paired, kind) = runtime.block_on(group(&path))?;
    let machines = Machines::new(paired);
    machines.here_is(kind);
    let named = match &on {
        Some(name) => machines
            .named(name)
            .ok_or_else(|| format!("{name} is not a member of this machine's group that it links to"))?,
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
        let mut command = std::process::Command::new(&program);
        command.arg("--resume").arg(&left);
        #[cfg(unix)]
        let failed = std::os::unix::process::CommandExt::exec(&mut command);
        // Windows replaces no running program, so this one waits for the new one and ends as it does.
        #[cfg(windows)]
        let failed = match command.status() {
            Ok(status) => std::process::exit(status.code().unwrap_or(1)),
            Err(error) => error,
        };
        return Err(format!("cannot run {}: {failed}. {}", program.display(), reopen::kept_in(&left)).into());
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
            Err(why) => left.notes.push(format!("The thread you were in did not open: {why}.")),
        }
    } else if let (Some(machine), Some(folder)) = (machine, left.untaken.new_folder()) {
        return Ok((machine, new_in(None, Some(folder.to_owned()).filter(|folder| !folder.is_empty()))));
    }
    let avoided = machines.avoided().contains(&Machine::HERE);
    let home = home_page(None, interface, avoided, || Ok(runtime.block_on(here.list())?.0))?;
    Ok((Machine::HERE, home))
}

/// The machines this one links to, in the order the interface lists them, and this machine's kind.
async fn group(path: &Path) -> io::Result<(Vec<lithium_client::machine::Linked>, MachineKind)> {
    let mut link = Link::connect_for_machines(path).await?;
    Ok((link.linked_machines().await?, link.own_kind().await?))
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
    let mut links = Links::new(runtime, path, Arc::new(inbox.clone()));
    for (machine, link) in made {
        links.carry(machine, link);
    }
    let terminal = Box::new(notify::TerminalNotifier);
    let notifications = match &state {
        Some(state) => Notifications::in_state(state, terminal),
        None => Notifications::kept_nowhere(terminal),
    };
    let keys = state.as_deref().map_or_else(lithium_client::keys::Keys::defaults, lithium_client::keys::Keys::in_state);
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
        left,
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
