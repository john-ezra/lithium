//! Only a network address that Git can use with the receiving machine's own sign-in crosses the link.

use super::actions::repository_of;
use super::{Git, NAMED, NOT_INSTALLED, Purpose, WorkTree};
use crate::child::watched::{Stopping, failure, watched};
use lithium_protocol::environment::ProjectSource;
use std::io;
use std::path::Path;

/// What Git, ssh and a host say where this machine's sign-in was refused or missing, or ssh does not know the host.
const SIGN_IN_REFUSED: [&str; 6] = [
    "Permission denied (",
    "Host key verification failed",
    "Authentication failed",
    "could not read Username",
    "could not read Password",
    "returned error: 403",
];

pub(crate) const STOPPED: &str = "Stopped.";

pub(crate) struct Remote {
    pub url: String,
    pub repository: String,
}

impl Remote {
    pub(crate) fn parse(url: &str) -> Option<Self> {
        if url.contains(['?', '#', '\\']) || url.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return None;
        }
        let (scheme, authority, separator, path) = match url.split_once("://") {
            Some((scheme @ ("https" | "http" | "ssh" | "git"), rest)) => {
                let (authority, path) = rest.split_once('/')?;
                (format!("{scheme}://"), authority, '/', path)
            }
            Some(_) => return None,
            None => {
                let (authority, path) = url.split_once(':')?;
                // Git interprets <name>::<address> as a request to run a remote helper.
                if path.starts_with(':') {
                    return None;
                }
                (String::new(), authority, ':', path)
            }
        };
        let (user, host) = match authority.rsplit_once('@') {
            Some((_, host)) if matches!(scheme.as_str(), "https://" | "http://") => ("", host),
            Some(("git", host)) if matches!(scheme.as_str(), "" | "ssh://") => ("git@", host),
            Some(_) => return None,
            None => ("", authority),
        };
        if host.is_empty() || host.starts_with('-') || host.contains('/') || path.contains('@') {
            return None;
        }
        let url = format!("{scheme}{user}{host}{separator}{path}");
        Some(Self { repository: repository_of(&url)?, url })
    }

    /// The same repository over HTTPS where this is over SSH, and on GitHub the other way about, with the name of that
    /// way, since a machine may have a sign-in for only one of them. None where a port or a path from the
    /// host's root leaves the other address to guess at.
    fn other_way(&self) -> Option<(&'static str, String)> {
        let (host, path) = match self.url.split_once("://") {
            Some(("https", rest)) => {
                let path = rest.strip_prefix("github.com/")?;
                return Some(("SSH", format!("git@github.com:{path}")));
            }
            Some(("ssh", rest)) => rest.split_once('/')?,
            Some(_) => return None,
            None => self.url.split_once(':')?,
        };
        let host = host.strip_prefix("git@").unwrap_or(host);
        (!host.contains(':') && !path.starts_with('/')).then(|| ("HTTPS", format!("https://{host}/{path}")))
    }
}

/// Git names the address it used, which this machine's settings may have rewritten to one that carries a token.
fn without_credentials(said: &str) -> String {
    let word = |word: &str| {
        let Some((scheme, rest)) = word.split_once("://") else { return word.to_owned() };
        let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
        let host = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
        let path = match path.split_once('?') {
            Some((path, query)) => format!("{path}{}", query.find('\'').map_or("", |end| &query[end..])),
            None => path.to_owned(),
        };
        format!("{scheme}://{host}{path}")
    };
    said.split_whitespace().map(word).collect::<Vec<_>>().join(" ")
}

/// Git clears up after a clone that fails, but not once it writes the files out: half of them would pass for a checkout
/// at the next try. Only a folder Git made a repository of has anything of its own to clear.
fn clear_clone(folder: &Path) -> io::Result<()> {
    if !folder.join(".git").exists() {
        return Ok(());
    }
    for entry in std::fs::read_dir(folder)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            std::fs::remove_dir_all(entry.path())?;
        } else {
            std::fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

/// Why a program that reaches a remote failed.
struct Unreached {
    said: String,
    sign_in: bool,
}

impl Git {
    pub(crate) async fn checkout_remote(&self, folder: &Path) -> Option<Remote> {
        Remote::parse(&self.primary_url(folder).await?)
    }

    /// What another machine clones to have the project of `folder`.
    pub(crate) async fn source(&self, folder: &Path) -> Option<ProjectSource> {
        let remote = self.checkout_remote(folder).await?;
        let WorkTree::Inside(top) = self.work_tree(folder).await else { return None };
        let slashed = |path: &Path| Some(path.to_str()?.replace(std::path::MAIN_SEPARATOR, "/"));
        let within = slashed(folder.strip_prefix(&top).ok()?)?;
        let home = lithium_protocol::home().and_then(|home| lithium_protocol::canonical(home).ok());
        let under = home.and_then(|home| slashed(Path::new(&top).strip_prefix(home).ok()?));
        let name = remote.url.trim_end_matches('/').rsplit(['/', ':']).next()?;
        let under = under.filter(|under| !under.is_empty());
        let folder = format!("~/{}", under.as_deref().unwrap_or(name.strip_suffix(".git").unwrap_or(name)));
        Some(ProjectSource {
            identity: None,
            remote: remote.url,
            within: Some(within).filter(|within| !within.is_empty()),
            folder,
        })
    }

    /// Clones into an empty folder, and otherwise only checks that the folder is a checkout of the repository. Says
    /// whether it cloned, and `say` hears each line of Git's progress.
    pub(crate) async fn checkout(
        &self,
        folder: &str,
        remote: &Remote,
        stop: &Stopping,
        say: &(dyn Fn(String) + Sync),
    ) -> Result<bool, String> {
        // A retry while Git is cloning must not register the folder as soon as its .git appears.
        let making = self.making_of(folder);
        let _held = making.lock().await;
        let path = Path::new(folder);
        let empty = std::fs::read_dir(path).map_err(|error| error.to_string())?.next().is_none();
        if empty {
            self.clone_into(path, remote, stop, say).await?;
        }
        // Git names the top with `/`, where Windows names the folder with `\`.
        let named = folder.replace(std::path::MAIN_SEPARATOR, "/");
        if matches!(self.work_tree(path).await, WorkTree::Inside(top) if top == named)
            && self.repository(path).await.as_ref() == Some(&remote.repository)
        {
            Ok(empty)
        } else {
            Err("Choose an empty folder or the root of an existing checkout of this repository.".into())
        }
    }

    /// Leaves the folder empty where it fails or is stopped.
    async fn clone_into(
        &self,
        folder: &Path,
        remote: &Remote,
        stop: &Stopping,
        say: &(dyn Fn(String) + Sync),
    ) -> Result<(), String> {
        const SIGN_IN: &str = "Sign Git in on that machine, with an SSH key or a credential helper such as \
                               `gh auth setup-git`, then try again.";
        let cloning = async |url: &str| {
            // Git checks again that the destination is empty.
            let cloned = self.reaching(folder, ["clone", "--progress", "--", url, "."], stop, say).await;
            let Err(mut failed) = cloned else { return Ok(()) };
            let begun = folder.to_owned();
            let cleared = tokio::task::spawn_blocking(move || clear_clone(&begun)).await.map_err(io::Error::other);
            if let Err(error) = cleared.flatten() {
                failed.said += &format!(" What was cloned so far is still there, so empty the folder first: {error}.");
            }
            Err(failed)
        };
        let Err(first) = cloning(&remote.url).await else { return Ok(()) };
        if stop.is_asked() {
            return Err(STOPPED.into());
        }
        if !first.sign_in {
            return Err(first.said);
        }
        let Some((way, url)) = remote.other_way() else { return Err(format!("{} {SIGN_IN}", first.said)) };
        say(format!("Git could not sign in. Trying {way}"));
        let Err(second) = cloning(&url).await else { return Ok(()) };
        if stop.is_asked() {
            return Err(STOPPED.into());
        }
        Err(format!("{} Over {way} instead: {} {SIGN_IN}", first.said, second.said))
    }

    /// Fetches the submodules of a checkout just cloned, where it has any.
    pub(crate) async fn submodules(
        &self,
        folder: &Path,
        stop: &Stopping,
        say: &(dyn Fn(String) + Sync),
    ) -> Result<(), String> {
        if !folder.join(".gitmodules").is_file() {
            return Ok(());
        }
        let args = ["submodule", "update", "--init", "--recursive", "--progress"];
        self.reaching(folder, args, stop, say).await.map_err(|failed| failed.said)
    }

    async fn reaching<const N: usize>(
        &self,
        folder: &Path,
        args: [&str; N],
        stop: &Stopping,
        say: &(dyn Fn(String) + Sync),
    ) -> Result<(), Unreached> {
        let not_run = |said: String| Unreached { said, sign_in: false };
        if let Some(why) = self.only_placeholder(folder, Purpose::Reach) {
            return Err(not_run(why.to_owned()));
        }
        let mut command = self.command(folder, Purpose::Reach, args);
        command.env("GIT_PROGRESS_DELAY", "0");
        let started = |command: &mut _| self.groups.start_session(NAMED, command);
        let printed = |lines: Vec<String>| {
            // Git clones into the folder it runs in, and names it `.`.
            if let Some(line) = lines.iter().rfind(|line| !line.starts_with("Cloning into")) {
                say(without_credentials(line));
            }
        };
        let (status, printed) =
            watched(command, started, stop.asked(), printed).await.map_err(|error| match error.kind() {
                io::ErrorKind::NotFound => not_run(NOT_INSTALLED.to_owned()),
                _ => not_run(format!("git cannot be run: {error}")),
            })?;
        let Some(why) = failure(status) else { return Ok(()) };
        let said = without_credentials(&printed.lines().join(" "));
        let printed = String::from_utf8_lossy(&printed.whole()).into_owned();
        let sign_in = SIGN_IN_REFUSED.iter().any(|refused| printed.contains(refused));
        Err(Unreached { said: if said.is_empty() { format!("Git {why}.") } else { said }, sign_in })
    }
}
