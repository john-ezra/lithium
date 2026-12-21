//! The options Lithium's apps take as they start: the machine to open on, the agent for a new thread, a thread to
//! open, and, in the terminal interface, what an update kept. Parsed here once, so that each app takes them by the same
//! names and says the same of a mistake.

use lithium_protocol::ThreadId;
use std::path::PathBuf;

/// What an app is asked to open as it starts.
#[derive(Debug, PartialEq, Eq)]
pub enum Request {
    /// A new thread, where home places it, on the agent named.
    Home { agent: Option<String> },
    /// The thread, by its id on the machine opened on.
    Open(ThreadId),
    /// What the interface this one replaces left in the file.
    Resume(PathBuf),
}

impl Request {
    /// Of the options an app is started with, with the machine named by `--on`; or what is wrong with them, said for
    /// the user.
    pub fn from_args(args: &[&str]) -> Result<(Option<String>, Self), String> {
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
