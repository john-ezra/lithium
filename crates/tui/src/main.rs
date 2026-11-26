mod link;
mod screen;

use link::Link;
use nullcode_protocol::{ClientMessage, ThreadId, local_socket_path, log_panics_by_place_only};
use opentui::prelude::*;
use std::ffi::OsString;
use std::process::ExitCode;

const USAGE: &str = "\
usage: nullcode [--agent <name>] [<folder>]
       nullcode --thread <id>

Starts a thread on the agent the daemon knows as <name>, or on the daemon's first agent, working in <folder>, the
current directory unless given. With --thread, opens the daemon's thread <id> instead, as the top bar names it.";

fn main() -> ExitCode {
    // Set before the interface takes the terminal, whose own hook restores it and then calls this one.
    log_panics_by_place_only("nullcode");
    let request = match Request::from_args(std::env::args_os().skip(1)) {
        Ok(Some(request)) => request,
        Ok(None) => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(error) => {
            eprintln!("nullcode: {error}\n\n{USAGE}");
            return ExitCode::FAILURE;
        }
    };
    match run(request) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("nullcode: {error}");
            ExitCode::FAILURE
        }
    }
}

/// The thread the command line asks for.
#[derive(Debug, PartialEq, Eq)]
enum Request {
    /// A new thread, on the daemon's first agent if it names none, its folder an absolute path.
    Start { agent: Option<String>, folder: String },
    /// A thread the daemon has.
    Open(ThreadId),
}

impl Request {
    /// Reads the arguments after the program's name. `None` asks for the usage.
    fn from_args(args: impl IntoIterator<Item = OsString>) -> Result<Option<Self>, String> {
        let mut agent = None;
        let mut folder = None;
        let mut thread = None;
        let mut args = args.into_iter();
        while let Some(arg) = args.next() {
            match arg.to_str() {
                Some("-h" | "--help") => return Ok(None),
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
            return Ok(Some(Self::Open(thread)));
        }
        let folder = folder
            .map_or_else(std::env::current_dir, std::path::absolute)
            .map_err(|error| format!("cannot tell where the folder is: {error}"))?;
        let folder = folder.into_os_string().into_string().map_err(|_| "the folder's path is not UTF-8")?;
        Ok(Some(Self::Start { agent, folder }))
    }
}

fn run(request: Request) -> Result<(), Box<dyn std::error::Error>> {
    // The interface owns the runtime and enters it, so the app's own tasks run on it too.
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build()?;
    let _entered = runtime.enter();
    // Opening the thread before the app takes the terminal leaves any failure readable in the shell.
    let mut link = runtime.block_on(Link::connect(&local_socket_path()))?;
    let message = match request {
        Request::Start { agent, folder } => ClientMessage::Start { agent, folder },
        Request::Open(thread) => ClientMessage::Open { thread },
    };
    let thread = runtime.block_on(link.open(message))?;

    let app = App::new(AppOptions::default().with_title("Null Code"))?;
    let outbox = link.carry(app.proxy());
    screen::build(&app, thread, move |message| {
        // A closed outbox means the link is gone, and the screen already says so.
        let _ = outbox.send(message);
    });
    app.run()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(args: &[&str]) -> Result<Option<Request>, String> {
        Request::from_args(args.iter().map(OsString::from))
    }

    fn start(agent: Option<&str>, folder: &str) -> Option<Request> {
        Some(Request::Start { agent: agent.map(str::to_owned), folder: folder.to_owned() })
    }

    #[test]
    fn the_command_line_may_name_the_agent_and_the_folder_and_the_folder_defaults_to_here() {
        let here = std::env::current_dir().unwrap().into_os_string().into_string().unwrap();

        assert_eq!(request(&[]), Ok(start(None, &here)));
        assert_eq!(request(&["--agent", "test", "/srv/project"]), Ok(start(Some("test"), "/srv/project")));
        assert_eq!(request(&["work"]), Ok(start(None, &format!("{here}/work"))));
        assert_eq!(request(&["--help"]), Ok(None));
        assert!(request(&["--agent"]).is_err() && request(&["a", "b"]).is_err() && request(&["--model"]).is_err());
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
