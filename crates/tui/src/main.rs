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
mod group;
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
mod slash;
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
mod window;
mod worktree;
mod writer;

use interface::Interface;
use lithium_client::data::{MachineKind, Project, ProjectId, ThreadId, ThreadSummary};
use lithium_client::drafts::Drafts;
use lithium_client::inbox::Inbox;
use lithium_client::link::{Link, Links, Transport};
use lithium_client::local::{Home, local_socket_path, log_panics_by_place_only, refuse_unread_settings};
use lithium_client::machine::{Machine, Machines};
use notify::Notifications;
use opentui::prelude::*;
use screen::StartPage;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::runtime::Runtime;
use update::Update;
use waker::AppWaker;

const SYNOPSIS: &str = "\
usage: lithium [--on <machine>] [--agent <name>] [<folder>]
       lithium [--on <machine>] --thread <id>";

const ABOUT: &str = "\
Shows a new thread in the project a message was last sent in from this machine's interface, on whichever member of
this machine's group has it, which starts with the first message sent to it, or, where there is no such project, in the
project the group has had most recently at work, or else without a project. The thread starts on the agent the daemon
knows as <name>, or else on the agent a new thread in the project starts on: the project's own default, the agent last
used, or the daemon's first agent. Given <folder>, shows the oldest thread of the project of <folder>, or, where it has none or <name> is
given, a new thread in it, the daemon adding the project if it has none, and making the folder if it is not there. With --thread, opens the daemon's thread <id> instead. Either way, alt+l lists every project the
daemon has, with its threads, and those of every other member of this machine's group, to open another, start one, or add,
rename, or remove a project. With --on, the thread shown first, and the project of <folder>, are on <machine>, a
member of this machine's group, by the name this machine knows it by, reached through this machine's daemon, and <folder> is a folder there, named by its
absolute path, and without <folder> the new thread is in the project <machine> has had most recently at work. A folder
whose repository another machine of the group keeps as a project is a checkout of that project, as is every folder of a
worker, which keeps no projects, and the new thread is in its project, on the machine that keeps it.";

fn usage() -> String {
    let (machines, threads, update) = (machines::SYNOPSIS, thread_command::SYNOPSIS, update::SYNOPSIS);
    let abouts = [ABOUT, machines::ABOUT, thread_command::ABOUT, update::ABOUT];
    format!("{SYNOPSIS}\n{machines}\n{threads}\n{update}\n\n{}", abouts.join("\n\n"))
}

fn main() -> ExitCode {
    // Set before the interface takes the terminal, whose own hook restores it and then calls this one.
    log_panics_by_place_only("lithium");
    if let Err(unread) = refuse_unread_settings() {
        eprintln!("{}", failure(&unread));
        return ExitCode::FAILURE;
    }
    let mut args = std::env::args_os().skip(1).peekable();
    if args.next_if(|first| first == "pair").is_some() {
        return pair(args);
    }
    if args.next_if(|first| first == "thread").is_some() {
        return thread(args);
    }
    if args.next_if(|first| first == "update").is_some() {
        return update(args);
    }
    let (on, request) = match Request::from_args(args) {
        Ok(Some(request)) => request,
        Ok(None) => {
            println!("{}", usage());
            return ExitCode::SUCCESS;
        }
        Err(error) => {
            eprintln!("{}\n\n{}", failure(&error), usage());
            return ExitCode::FAILURE;
        }
    };
    match run(on, request) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{}", failure(&error));
            ExitCode::FAILURE
        }
    }
}

fn pair(args: impl Iterator<Item = OsString>) -> ExitCode {
    let command = match machines::command(args) {
        Ok(command) => command,
        Err(error) => {
            eprintln!("{}\n\n{}", failure(&error), usage());
            return ExitCode::FAILURE;
        }
    };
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

fn thread(args: impl Iterator<Item = OsString>) -> ExitCode {
    let (on, command) = match thread_command::command(args) {
        Ok(asked) => asked,
        Err(error) => {
            eprintln!("{}\n\n{}", failure(&error), usage());
            return ExitCode::FAILURE;
        }
    };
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

fn update(args: impl Iterator<Item = OsString>) -> ExitCode {
    let yes = match update::command(args) {
        Ok(yes) => yes,
        Err(error) => {
            eprintln!("{}\n\n{}", failure(&error), usage());
            return ExitCode::FAILURE;
        }
    };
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
    Home {
        agent: Option<String>,
    },
    /// `folder` is an absolute path.
    Start {
        agent: Option<String>,
        folder: String,
    },
    Open(ThreadId),
}

impl Request {
    /// `None` asks for the usage.
    fn from_args(args: impl IntoIterator<Item = OsString>) -> Result<Option<(Option<String>, Self)>, String> {
        let mut on = None;
        let mut agent = None;
        let mut folder = None;
        let mut thread = None;
        let mut args = args.into_iter();
        while let Some(arg) = args.next() {
            match arg.to_str() {
                Some("-h" | "--help") => return Ok(None),
                Some("--on") => {
                    let name = args.next().ok_or("--on needs the name of a member of this machine's group")?;
                    on = Some(name.into_string().map_err(|_| "the machine's name is not UTF-8")?);
                }
                Some("--agent") => {
                    let name = args.next().ok_or("--agent needs the name of an agent")?;
                    agent = Some(name.into_string().map_err(|_| "the agent's name is not UTF-8")?);
                }
                Some("--thread") => {
                    let id = args.next().ok_or("--thread needs a thread's id")?;
                    let id = id.to_str().and_then(|id| id.parse().ok()).ok_or("a thread's id is a number")?;
                    thread = Some(ThreadId(id));
                }
                Some(flag) if flag.starts_with('-') => return Err(format!("there is no option {flag}")),
                _ if folder.is_some() => return Err("give at most one folder".to_owned()),
                _ => folder = Some(arg),
            }
        }
        if let Some(thread) = thread {
            if agent.is_some() || folder.is_some() {
                return Err("a thread opened by its id already has its agent and folder".to_owned());
            }
            return Ok(Some((on, Self::Open(thread))));
        }
        let Some(folder) = folder else { return Ok(Some((on, Self::Home { agent }))) };
        let folder = PathBuf::from(folder);
        // Another machine's daemon reads the folder from its root, not from this machine's current directory.
        let folder = match on {
            Some(_) if !folder.is_absolute() => {
                return Err("with --on, the folder is named by its absolute path on that machine".to_owned());
            }
            Some(_) => folder,
            None => std::env::current_dir()
                .map_err(|error| format!("cannot find the current directory: {error}"))?
                .join(folder),
        };
        let folder = folder.into_os_string().into_string().map_err(|_| "the folder's path is not UTF-8")?;
        Ok(Some((on, Self::Start { agent, folder })))
    }
}

fn run(on: Option<String>, request: Request) -> Result<(), Box<dyn std::error::Error>> {
    // Handed to the client library, whose links run on it.
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build()?;
    // Connecting, and opening a thread asked for by its id, before the app takes the terminal leaves any failure
    // readable in the shell.
    let path = local_socket_path();
    let mut link = match &on {
        Some(on) => runtime.block_on(Link::connect_on(&path, on))?,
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
    let state = Home::of_this_user().ok().map(|home| home.userdata());
    let interface = state.as_deref().map_or_else(Interface::kept_nowhere, Interface::in_state);
    let start = match request {
        // A machine asked for by name is the one to start on, whatever was used last.
        Request::Home { agent } if on.is_some() => {
            let (projects, _) = runtime.block_on(link.list())?;
            match list::projects_in_order(&projects).first() {
                Some(project) => StartPage::New { agent, folder: project.folder.clone() },
                None => StartPage::Home { agent },
            }
        }
        Request::Home { agent } => {
            let avoided = machines.avoided().contains(&Machine::HERE);
            home_page(agent, &interface, avoided, || Ok(runtime.block_on(link.list())?.0))?
        }
        Request::Start { agent, folder } => {
            // Listed first, since the daemon answers with a project it had as it does with one it makes.
            let had: Vec<ProjectId> = runtime.block_on(link.list())?.0.iter().map(|project| project.id).collect();
            // `project.folder`, not `folder`, is the daemon's name for it, with every link in its path resolved.
            let added = runtime.block_on(link.add_project(&folder))?;
            let (projects, threads) = runtime.block_on(link.list())?;
            let project = projects.into_iter().find(|project| project.id == added);
            let project = project.ok_or("the daemon added the project, then listed it no more")?;
            // A named agent asks for a new thread on it, which no existing thread of the project is.
            let first = match agent {
                Some(_) => None,
                None => first_thread(&threads, project.id),
            };
            match first {
                Some(thread) => StartPage::Thread(Box::new(runtime.block_on(link.open(thread))?)),
                None if had.contains(&added) => StartPage::New { agent, folder: project.folder },
                None => StartPage::Added { agent, folder: project.folder, project: added },
            }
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
    app.run()?;
    Ok(())
}

/// The machines this one links to, in the order the interface lists them, and this machine's kind.
async fn group(path: &Path) -> io::Result<(Vec<lithium_client::machine::Linked>, MachineKind)> {
    let mut link = Link::connect_for_machines(path).await?;
    Ok((link.linked_machines().await?, link.own_kind().await?))
}

/// Where `lithium` opens when given no folder. The project last used is settled here where it is this machine's and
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

/// The oldest, where T3 Code opens the least recently changed: Lithium does not keep when a thread last changed.
fn first_thread(threads: &[ThreadSummary], project: ProjectId) -> Option<ThreadId> {
    let own = |thread: &&ThreadSummary| thread.project == project && thread.parent.is_none();
    let listed = threads.iter().filter(own).filter(|thread| thread.place.archived.is_none());
    listed.map(|thread| thread.id).min_by_key(|id| id.0)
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
    let drafts = state.as_deref().map_or_else(Drafts::none, Drafts::in_state);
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
        drafts,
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

    fn request(args: &[&str]) -> Result<Option<Request>, String> {
        Request::from_args(args.iter().map(OsString::from)).map(|asked| asked.map(|(_, request)| request))
    }

    fn start(agent: Option<&str>, folder: &str) -> Option<Request> {
        Some(Request::Start { agent: agent.map(str::to_owned), folder: folder.to_owned() })
    }

    #[test]
    fn the_command_line_may_name_the_agent_and_the_folder_and_without_a_folder_asks_for_the_latest_project() {
        let here = std::env::current_dir().unwrap().into_os_string().into_string().unwrap();

        assert_eq!(request(&[]), Ok(Some(Request::Home { agent: None })));
        assert_eq!(request(&["--agent", "test"]), Ok(Some(Request::Home { agent: Some("test".to_owned()) })));
        assert_eq!(request(&["--agent", "test", "/"]), Ok(start(Some("test"), "/")));
        assert_eq!(request(&["src"]), Ok(start(None, &format!("{here}/src"))));
        assert_eq!(request(&["--help"]), Ok(None));
        assert!(request(&["--agent"]).is_err() && request(&["a", "b"]).is_err() && request(&["--model"]).is_err());
        assert!(request(&["--on", "mini", "src"]).is_err());
    }

    #[test]
    fn the_command_line_opens_a_thread_by_its_id_and_nothing_else_with_it() {
        assert_eq!(request(&["--thread", "12"]), Ok(Some(Request::Open(ThreadId(12)))));
        for wrong in [&["--thread"][..], &["--thread", "twelve"], &["--thread", "-3"], &["--thread", "12", "work"]] {
            assert!(request(wrong).is_err(), "{wrong:?} was taken");
        }
        assert!(request(&["--agent", "test", "--thread", "12"]).is_err());
    }
}
