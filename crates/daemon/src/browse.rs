//! Lists the folders under a path the user is typing, to browse to the folder of a project to add, as
//! [`ClientMessage::Browse`] says and T3 Code's `filesystem.browse` lists them. What is read goes to the connection
//! that asked, and nowhere else: nothing of it is kept or logged.
//!
//! [`ClientMessage::Browse`]: lithium_protocol::ClientMessage::Browse

use lithium_protocol::{Folder, Listed};
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

/// How long a link's target has to say whether it is a folder, so that a link to a network share that does not
/// answer holds up none of the folders beside it, as T3 Code gives it.
const LINK_WITHIN: Duration = Duration::from_secs(1);

/// The most links whose targets are asked of at once, across every browse. One that does not answer cannot be
/// stopped, and holds a thread until it does, so beyond these a link is left out, as T3 Code leaves it.
const LINKS_AT_ONCE: usize = 2;

static LINKS_ASKED: AtomicUsize = AtomicUsize::new(0);

/// The folders under `path`, as typed, from `from` for a path from `.` or `..`, as [`ClientMessage::Browse`] says.
///
/// [`ClientMessage::Browse`]: lithium_protocol::ClientMessage::Browse
pub(crate) async fn listed(path: String, from: Option<String>) -> Listed {
    let home = std::env::var("HOME").ok().filter(|home| !home.is_empty());
    let Some(target) = target(&path, from.as_deref(), home.as_deref()) else {
        return Listed::Unread { missing: false };
    };
    let whole = path.ends_with('/') || path == "~";
    let (parent, prefix) = match target.rsplit_once('/') {
        _ if whole => (target.clone(), String::new()),
        Some(("", name)) => ("/".to_owned(), name.to_owned()),
        Some((parent, name)) => (parent.to_owned(), name.to_owned()),
        None => (target.clone(), String::new()),
    };
    let reading = parent.clone();
    let read = tokio::task::spawn_blocking(move || entries(Path::new(&reading)));
    let entries = match read.await.unwrap_or_else(|error| Err(io::Error::other(error))) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => Vec::new(),
        Err(error) => return Listed::Unread { missing: error.kind() == io::ErrorKind::NotFound },
    };
    let hidden = whole || prefix.starts_with('.');
    let prefix = prefix.to_lowercase();
    let mut folders = Vec::new();
    let mut links = Vec::new();
    for (name, kind) in entries {
        if !name.to_lowercase().starts_with(&prefix) || (!hidden && name.starts_with('.')) {
            continue;
        }
        let path = if parent == "/" { format!("/{name}") } else { format!("{parent}/{name}") };
        match kind {
            Kind::Folder => folders.push(Folder { name, path }),
            Kind::Link => links.push(Folder { name, path }),
            Kind::Other => {}
        }
    }
    for pair in links.chunks(LINKS_AT_ONCE) {
        let mut asking = tokio::task::JoinSet::new();
        for link in pair.iter().cloned() {
            asking.spawn(async move {
                let folder = tokio::time::timeout(LINK_WITHIN, leads_to_folder(link.path.clone())).await;
                folder.unwrap_or(false).then_some(link)
            });
        }
        while let Some(asked) = asking.join_next().await {
            folders.extend(asked.ok().flatten());
        }
    }
    folders.sort_by_cached_key(|folder| (folder.name.to_lowercase(), folder.name.clone()));
    Listed::Folders { parent, folders }
}

/// What an entry of a folder is, as the folder says, without following it.
enum Kind {
    Folder,
    Link,
    Other,
}

/// The entries of `folder` whose names are UTF-8, each with what it is.
fn entries(folder: &Path) -> io::Result<Vec<(String, Kind)>> {
    let mut entries = Vec::new();
    for entry in std::fs::read_dir(folder)?.flatten() {
        let (Ok(name), Ok(kind)) = (entry.file_name().into_string(), entry.file_type()) else { continue };
        let kind = match () {
            () if kind.is_dir() => Kind::Folder,
            () if kind.is_symlink() => Kind::Link,
            () => Kind::Other,
        };
        entries.push((name, kind));
    }
    Ok(entries)
}

/// Whether the link at `path` leads to a folder, which is taken to be not where [`LINKS_AT_ONCE`] are being asked
/// of already.
async fn leads_to_folder(path: String) -> bool {
    if LINKS_ASKED.fetch_add(1, Ordering::SeqCst) >= LINKS_AT_ONCE {
        LINKS_ASKED.fetch_sub(1, Ordering::SeqCst);
        return false;
    }
    let asking = tokio::task::spawn_blocking(move || {
        let folder = std::fs::metadata(path).is_ok_and(|target| target.is_dir());
        LINKS_ASKED.fetch_sub(1, Ordering::SeqCst);
        folder
    });
    asking.await.unwrap_or(false)
}

/// The absolute path `path` names, with `~` read as `home`, from `from` if it is a path from `.` or `..`, and with its
/// `.` and `..` taken away; or None where it names none.
fn target(path: &str, from: Option<&str>, home: Option<&str>) -> Option<String> {
    let from_here = matches!(path, "." | "..") || path.starts_with("./") || path.starts_with("../");
    let path = match from_here {
        true => format!("{}/{path}", from_home(from?, home)?),
        false => from_home(path, home)?,
    };
    path.starts_with('/').then(|| normal(&path))
}

/// `path` with a leading `~` read as `home`.
fn from_home(path: &str, home: Option<&str>) -> Option<String> {
    match path.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => Some(format!("{}{rest}", home?)),
        _ => Some(path.to_owned()),
    }
}

/// The absolute `path` without its `.` and `..` parts, its empty ones, and a `/` at its end, as Node's
/// `path.resolve` gives it, without asking the file system.
fn normal(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    format!("/{}", parts.join("/"))
}
