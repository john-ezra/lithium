mod accounts;
mod actions;
mod agents;
mod attach;
mod catch_up;
mod changes;
mod chooser;
mod conversation;
mod details;
mod drafts;
mod find;
mod fit;
mod frame;
mod group;
mod input;
mod interface;
mod issues;
mod keys;
mod keys_line;
mod limits;
mod link;
mod list;
mod machine;
mod machines;
mod menu;
mod notify;
mod page;
mod recall;
#[cfg(test)]
mod reconnecting;
mod rewind;
mod schedules;
mod screen;
mod search;
mod terminal;
#[cfg(test)]
mod testing;
mod theme;
mod thread_command;
mod worktree;
mod writer;

use drafts::Drafts;
use interface::Interface;
use link::{Link, Outbox};
use lithium_protocol::machines::{MachinesAnswer, MachinesRequest};
use lithium_protocol::{
    ClientMessage, Home, ProjectId, ThreadId, ThreadSummary, local_socket_path, log_panics_by_place_only,
    refuse_unread_settings,
};
use machine::{Machine, Machines};
use notify::Notifications;
use opentui::prelude::*;
use screen::Start;
use std::collections::HashMap;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

const SYNOPSIS: &str = "\
usage: lithium [--on <machine>] [--agent <name>] [<folder>]
       lithium [--on <machine>] --thread <id>";

const ABOUT: &str = "\
Shows a new thread in the project the daemon has had most recently at work, which starts with the first message sent
to it, or, with no project, the list, to add one or to start without one. The thread starts on the agent the daemon
knows as <name>, or else on the agent a new thread in the project starts on: the project's own default, the agent last
used, or the daemon's first agent. Given <folder>, shows the oldest thread of the project of <folder>, or, where it has none or <name> is
given, a new thread in it, the daemon adding the project if it has none, and making the folder if it is not there. With --thread, opens the daemon's thread <id> instead. Either way, ctrl+t lists every project the
daemon has, with its threads, and those of every machine this one pairs with, to open another, start one, or add,
rename, or remove a project. With --on, the thread shown first, and the project of <folder>, are on <machine>, a
machine this one pairs with, reached through this machine's daemon, and <folder> is a folder there, named by its
absolute path.";

/// Every way `lithium` is run, then what each does.
fn usage() -> String {
    let (machines, threads) = (machines::SYNOPSIS, thread_command::SYNOPSIS);
    format!("{SYNOPSIS}\n{machines}\n{threads}\n\n{ABOUT}\n\n{}\n\n{}", machines::ABOUT, thread_command::ABOUT)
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

/// Carries out `lithium pair` as the arguments after it say.
fn pair(args: impl Iterator<Item = OsString>) -> ExitCode {
    let request = match machines::request(args) {
        Ok(request) => request,
        Err(error) => {
            eprintln!("{}\n\n{}", failure(&error), usage());
            return ExitCode::FAILURE;
        }
    };
    let done = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())
        .and_then(|runtime| runtime.block_on(machines::run(request, &local_socket_path())));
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

/// Carries out `lithium thread` as the arguments after it say.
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

/// What the program says of `error` when it stops for it, in a line of its own: an error may hold a path or an
/// argument from outside, which is written to the terminal as text on the screen is.
fn failure(error: &dyn std::fmt::Display) -> String {
    format!("lithium: {}", fit::printable_line(&error.to_string()))
}

/// The thread the command line asks for.
#[derive(Debug, PartialEq, Eq)]
enum Request {
    /// A new thread, on `agent` if it names one, in the project most recently at work, if there is one.
    Home { agent: Option<String> },
    /// The oldest thread of the project of `folder`, an absolute path, or a new thread in it, on `agent` if it names
    /// one, where it has none or an agent is named.
    Start { agent: Option<String>, folder: String },
    /// A thread the daemon has.
    Open(ThreadId),
}

impl Request {
    /// Reads the arguments after the program's name: the machine whose daemon is asked, if it is another's, and the
    /// thread. `None` asks for the usage.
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
                    let name = args.next().ok_or("--on needs the name of a machine this one pairs with")?;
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
        // The folder of another machine is named as that machine's daemon reads it, from its root.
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

/// Shows the thread `request` asks for, of the daemon of the machine `on`, if it names one, and else of this one's.
fn run(on: Option<String>, request: Request) -> Result<(), Box<dyn std::error::Error>> {
    // The interface owns the runtime and enters it, so the app's own tasks run on it too.
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build()?;
    let _entered = runtime.enter();
    // Connecting, and opening a thread asked for by its id, before the app takes the terminal leaves any failure
    // readable in the shell.
    let path = local_socket_path();
    let mut link = match &on {
        Some(on) => runtime.block_on(Link::connect_on(&path, on))?,
        None => runtime.block_on(Link::connect(&path))?,
    };
    let machines = Machines::new(runtime.block_on(paired(&path))?);
    let started_on = match &on {
        Some(name) => machines.named(name).ok_or_else(|| format!("this machine no longer pairs with {name}"))?,
        None => Machine::HERE,
    };
    let start = match request {
        Request::Home { agent } => {
            let (projects, _) = runtime.block_on(link.list())?;
            match list::projects_in_order(&projects).first() {
                Some(project) => Start::New { agent, folder: project.folder.clone() },
                None => Start::Projects { agent },
            }
        }
        Request::Start { agent, folder } => {
            // The daemon names the folder as it names a thread's, with every link in its path resolved.
            let project = runtime.block_on(link.add_project(&folder))?;
            // An agent named asks for a new thread on it, which no thread the project has would be.
            let first = match agent {
                Some(_) => None,
                None => first_thread(&runtime.block_on(link.list())?.1, project.id),
            };
            match first {
                Some(thread) => Start::Thread(Box::new(runtime.block_on(link.open(thread))?)),
                None => Start::New { agent, folder: project.folder },
            }
        }
        Request::Open(thread) => Start::Thread(Box::new(runtime.block_on(link.open(thread))?)),
    };

    let mut links = vec![(started_on, link)];
    if started_on != Machine::HERE {
        links.push((Machine::HERE, runtime.block_on(Link::connect(&path))?));
    }

    let app = App::new(AppOptions::default().with_theme(theme::of_terminal()).with_title("Lithium"))?;
    show(&app, links, machines, started_on, path, start, std::env::var("HOME").ok());
    app.run()?;
    Ok(())
}

/// The names of the machines the daemon at `path` pairs with, in the order it lists them.
async fn paired(path: &Path) -> io::Result<Vec<String>> {
    let mut link = Link::connect_for_machines(path).await?;
    match link.ask(&MachinesRequest::List).await? {
        MachinesAnswer::Machines { reaches, .. } => Ok(reaches.into_iter().map(|reached| reached.name).collect()),
        _ => Err(io::Error::other("the daemon answered with what was not asked")),
    }
}

/// The thread of the project `project` that `lithium <folder>` opens, as `t3 <path>` opens the first of the project's
/// threads in T3 Code's index, which holds them least recently changed first: of the threads in `threads` that no
/// thread delegated a task to and that are not archived, the oldest, as Lithium does not keep when a thread last
/// changed.
fn first_thread(threads: &[ThreadSummary], project: ProjectId) -> Option<ThreadId> {
    let own = |thread: &&ThreadSummary| thread.project == project && thread.parent.is_none();
    let listed = threads.iter().filter(own).filter(|thread| thread.place.archived.is_none());
    listed.map(|thread| thread.id).min_by_key(|id| id.0)
}

/// Fills `app` with the screen, showing `start`, of the machine `on`, among `machines`, and folders in `home` from a
/// `~`, and carries what passes between it and each machine's daemon, on the current Tokio runtime: over the link of
/// `links` to it, if there is one, and over a new connection through the daemon at `path` once there is none.
fn show(
    app: &App,
    mut links: Vec<(Machine, Link)>,
    machines: Machines,
    on: Machine,
    path: PathBuf,
    start: Start,
    home: Option<String>,
) {
    let mut outboxes = HashMap::<Machine, Outbox>::new();
    for machine in machines.all() {
        let outbox = match links.iter().position(|(linked, _)| *linked == machine) {
            Some(at) => {
                let (_, link) = links.swap_remove(at);
                let listed = link.listed();
                let outbox = link.carry(machine, path.clone(), app.proxy());
                if !listed {
                    outbox.send(ClientMessage::List);
                }
                outbox
            }
            // A machine reached in the background, so that one slow to answer holds up nothing.
            None => Link::later(machine, machines.name(machine).to_owned(), path.clone(), app.proxy()),
        };
        outboxes.insert(machine, outbox);
    }
    let state = Home::of_this_user().ok().map(|home| home.userdata());
    let drafts = state.as_deref().map_or_else(Drafts::none, Drafts::in_state);
    let terminal = Box::new(notify::Terminal);
    let notifications = match &state {
        Some(state) => Notifications::in_state(state, terminal),
        None => Notifications::kept_nowhere(terminal),
    };
    let keys = state.as_deref().map_or_else(keys::Keys::defaults, keys::Keys::in_state);
    let interface = state.as_deref().map_or_else(Interface::kept_nowhere, Interface::in_state);
    let send = move |machine, message| outboxes.get(&machine).is_some_and(|outbox| outbox.send(message));
    screen::build(app, on, start, home, machines, drafts, notifications, keys, interface, unix_now, send);
}

/// The time, in seconds since the Unix epoch, by the machine's clock.
fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TestDirectory;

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

    /// An error may hold what came from outside, as a path or an argument does, which the terminal is shown as one
    /// line, of what it would show of it.
    #[test]
    fn what_the_program_says_when_it_stops_is_one_printable_line() {
        let directory = TestDirectory::new("failure");
        let path = directory.socket("x\rbad\u{1b}]0;title\u{7}/so\u{301}ck\n界");
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let error = runtime.block_on(Link::connect(&path)).err().expect("no daemon listens there");

        let said = failure(&error);

        // The carriage return goes back to the start of the error, as on the terminal, where what follows writes
        // over it; the escape sequence shows nothing, and the line break parts two words.
        let shown = format!("bad/so\u{301}ck is listening at {}/x 界; start one with lithiumd", directory.0.display());
        assert_eq!(said, format!("lithium: {shown}"));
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
