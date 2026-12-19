//! Only a network address that Git can use with the receiving machine's own sign-in crosses the link.

use super::actions::repository_of;
use super::{Git, PRINTED, Purpose, WorkTree};
use std::path::Path;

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
}

impl Git {
    pub(crate) async fn checkout_remote(&self, folder: &Path) -> Option<Remote> {
        Remote::parse(&self.primary_url(folder).await?)
    }

    pub(crate) async fn checkout(&self, folder: &str, remote: &Remote) -> Result<(), String> {
        // A retry while Git is cloning must not register the folder as soon as its .git appears.
        let making = self.making_of(folder);
        let _held = making.lock().await;
        let path = Path::new(folder);
        let mut entries = std::fs::read_dir(path).map_err(|error| error.to_string())?;
        if entries.next().is_none() {
            // Git checks again that the destination is empty. Its error may include a rewritten URL.
            let args = ["clone", "--quiet", "--", &remote.url, "."];
            let cloned = self.output(path, Purpose::Reach, PRINTED, args).await?;
            if !cloned.status.success() {
                return Err("Git could not clone the project. Check Git access on the destination machine.".into());
            }
        }
        // Git names the top with `/`, where Windows names the folder with `\`.
        let named = folder.replace(std::path::MAIN_SEPARATOR, "/");
        if matches!(self.work_tree(path).await, WorkTree::Inside(top) if top == named)
            && self.repository(path).await.as_ref() == Some(&remote.repository)
        {
            Ok(())
        } else {
            Err("Choose an empty folder or the root of an existing checkout of this repository.".into())
        }
    }
}
