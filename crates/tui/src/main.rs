mod link;
mod screen;

use link::Link;
use nullcode_protocol::local_socket_path;
use opentui::prelude::*;
use std::ffi::OsString;
use std::process::ExitCode;

const USAGE: &str = "\
usage: nullcode [--agent <name>] [<folder>]

Starts a thread on the agent the daemon knows as <name>, claude unless given, working in <folder>, the current
directory unless given.";

fn main() -> ExitCode {
    let start = match Start::from_args(std::env::args_os().skip(1)) {
        Ok(Some(start)) => start,
        Ok(None) => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(error) => {
            eprintln!("nullcode: {error}\n\n{USAGE}");
            return ExitCode::FAILURE;
        }
    };
    match run(start) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("nullcode: {error}");
            ExitCode::FAILURE
        }
    }
}

/// The thread the command line asks for.
#[derive(Debug, PartialEq, Eq)]
struct Start {
    agent: String,
    /// An absolute path.
    folder: String,
}

impl Start {
    /// Reads the arguments after the program's name. `None` asks for the usage.
    fn from_args(args: impl IntoIterator<Item = OsString>) -> Result<Option<Self>, String> {
        let mut agent = "claude".to_owned();
        let mut folder = None;
        let mut args = args.into_iter();
        while let Some(arg) = args.next() {
            match arg.to_str() {
                Some("-h" | "--help") => return Ok(None),
                Some("--agent") => {
                    let name = args.next().ok_or("--agent needs the name of an agent")?;
                    agent = name.into_string().map_err(|_| "the agent's name is not UTF-8")?;
                }
                Some(flag) if flag.starts_with('-') => return Err(format!("there is no option {flag}")),
                _ if folder.is_some() => return Err("give at most one folder".to_owned()),
                _ => folder = Some(arg),
            }
        }
        let folder = folder
            .map_or_else(std::env::current_dir, std::path::absolute)
            .map_err(|error| format!("cannot tell where the folder is: {error}"))?;
        let folder = folder.into_os_string().into_string().map_err(|_| "the folder's path is not UTF-8")?;
        Ok(Some(Self { agent, folder }))
    }
}

fn run(start: Start) -> Result<(), Box<dyn std::error::Error>> {
    // The interface owns the runtime and enters it, so the app's own tasks run on it too.
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build()?;
    let _entered = runtime.enter();
    // Starting the thread before the app takes the terminal leaves any failure readable in the shell.
    let mut link = runtime.block_on(Link::connect(&local_socket_path()))?;
    let thread = runtime.block_on(link.start(&start.agent, &start.folder))?;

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

    fn start(args: &[&str]) -> Result<Option<Start>, String> {
        Start::from_args(args.iter().map(OsString::from))
    }

    #[test]
    fn the_command_line_names_the_agent_and_the_folder_and_both_have_defaults() {
        let here = std::env::current_dir().unwrap().into_os_string().into_string().unwrap();

        assert_eq!(start(&[]), Ok(Some(Start { agent: "claude".to_owned(), folder: here.clone() })));
        assert_eq!(
            start(&["--agent", "test", "/srv/project"]),
            Ok(Some(Start { agent: "test".to_owned(), folder: "/srv/project".to_owned() }))
        );
        assert_eq!(start(&["work"]).unwrap().unwrap().folder, format!("{here}/work"));
        assert_eq!(start(&["--help"]), Ok(None));
        assert!(start(&["--agent"]).is_err() && start(&["a", "b"]).is_err() && start(&["--model"]).is_err());
    }
}
