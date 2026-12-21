//! What is read goes to the connection that asked, and nowhere else: nothing of it is kept or logged.

use lithium_protocol::{Folder, FolderListing};
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

/// So that a link to a network share that does not answer holds up none of the folders beside it.
const LINK_WITHIN: Duration = Duration::from_secs(1);

/// Across every browse. One that does not answer cannot be stopped, and holds a thread until it does, so beyond these a
/// link is left out.
const LINKS_AT_ONCE: usize = 2;

static LINKS_ASKED: AtomicUsize = AtomicUsize::new(0);

pub(crate) async fn listed(path: String, from: Option<String>) -> FolderListing {
    let home = lithium_protocol::home().and_then(|home| home.into_os_string().into_string().ok());
    let (path, from, home) = (slashed(&path), from.as_deref().map(slashed), home.as_deref().map(slashed));
    let Some(target) = target(&path, from.as_deref(), home.as_deref()) else {
        return FolderListing::Unread { missing: false };
    };
    let whole = path.ends_with('/') || path == "~";
    let (parent, prefix) = match target.rsplit_once('/') {
        _ if whole => (target.clone(), String::new()),
        // A root keeps its slash, as `/` and `C:/` do.
        Some((parent, name)) if !parent.contains('/') => (target[..=parent.len()].to_owned(), name.to_owned()),
        Some((parent, name)) => (parent.to_owned(), name.to_owned()),
        None => (target.clone(), String::new()),
    };
    let reading = parent.clone();
    let read = tokio::task::spawn_blocking(move || entries(Path::new(&reading)));
    let entries = match read.await.unwrap_or_else(|error| Err(io::Error::other(error))) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => Vec::new(),
        Err(error) => return FolderListing::Unread { missing: error.kind() == io::ErrorKind::NotFound },
    };
    let hidden = whole || prefix.starts_with('.');
    let prefix = prefix.to_lowercase();
    let mut folders = Vec::new();
    let mut links = Vec::new();
    for (name, kind) in entries {
        if !name.to_lowercase().starts_with(&prefix) || (!hidden && name.starts_with('.')) {
            continue;
        }
        let path = native(if parent.ends_with('/') { format!("{parent}{name}") } else { format!("{parent}/{name}") });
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
    FolderListing::Folders { parent: native(parent), folders }
}

/// As the folder says, without following it.
enum Kind {
    Folder,
    Link,
    Other,
}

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

/// Taken to be no folder where [`LINKS_AT_ONCE`] are being asked of already.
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

fn target(path: &str, from: Option<&str>, home: Option<&str>) -> Option<String> {
    let from_here = matches!(path, "." | "..") || path.starts_with("./") || path.starts_with("../");
    let path = match from_here {
        true => format!("{}/{path}", from_home(from?, home)?),
        false => from_home(path, home)?,
    };
    (path.starts_with('/') || Path::new(&path).is_absolute()).then(|| normal(&path))
}

fn from_home(path: &str, home: Option<&str>) -> Option<String> {
    match path.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => Some(format!("{}{rest}", home?)),
        _ => Some(path.to_owned()),
    }
}

/// Without asking the file system.
fn normal(path: &str) -> String {
    let (root, rest) = path.split_at(path.find('/').map_or(0, |at| at + 1));
    let mut parts: Vec<&str> = Vec::new();
    for part in rest.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    format!("{root}{}", parts.join("/"))
}

/// Windows parts a path with `\`, which is read as `/` here and given back as Windows writes it.
fn slashed(path: &str) -> String {
    path.replace(std::path::MAIN_SEPARATOR, "/")
}

fn native(path: String) -> String {
    path.replace('/', std::path::MAIN_SEPARATOR_STR)
}
