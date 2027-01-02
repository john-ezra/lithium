//! Check Git’s index and ignore rules on each access when there is a repository. In a plain folder the user chooses.

mod dotenv;
#[cfg(all(test, unix))]
mod tests;

#[cfg_attr(unix, path = "private_files/unix.rs")]
#[cfg_attr(windows, path = "private_files/windows.rs")]
mod platform;

use super::{Git, PRINTED, Purpose};
use lithium_protocol::environment::suggested_file;
use platform::{contents, directory, install, parent, shareable, stamped};
use std::fs::File;
use std::io;
use std::path::Path;

pub(crate) use dotenv::{has_secret, validate_secret};

const LIMIT: usize = 1024 * 1024;
const TOO_LARGE: &str = "A private project file can be at most 1 MiB.";
const CHANGED: &str = "The local file changed. Check the current copy before trying again.";
const STAGING: &str = ".lithium-private-";

pub(crate) fn validate(path: &str) -> Result<(), String> {
    if path.len() > 4095
        || path.starts_with(':')
        || path.contains('\\')
        || path.contains(char::is_control)
        // HFS ignores these characters even in a spelling of .git.
        || path.contains(|c| matches!(c, '\u{200c}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{206a}'..='\u{206f}' | '\u{feff}'))
        || path.split('/').any(|part| {
            matches!(part, "" | "." | "..")
                || part.len() > 255
                || part.eq_ignore_ascii_case(".git")
                || part.starts_with(STAGING)
        })
    {
        return Err("Choose a relative file path within the project, outside .git.".into());
    }
    Ok(())
}

// A broken repository or missing Git executable must never relax the protections on tracked files.
fn plain(root: &Path) -> bool {
    root.ancestors().all(
        |path| matches!(path.join(".git").symlink_metadata(), Err(error) if error.kind() == io::ErrorKind::NotFound),
    )
}

pub(crate) async fn candidates(git: &Git, root: &Path) -> Result<Vec<String>, String> {
    if plain(root) {
        let root = root.to_owned();
        return blocking(move || {
            let folder = directory(&root)?;
            let mut names: Vec<_> = std::fs::read_dir(root)?
                .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
                .filter(|name| suggested_file(name) && validate(name).is_ok() && shareable(&folder, name))
                .take(200)
                .collect();
            names.sort();
            Ok(names)
        })
        .await;
    }
    let _reading = git.reading.acquire().await.expect("the reads are never closed");
    let args = ["ls-files", "-z", "--others", "--ignored", "--exclude-standard", "--directory", "--no-empty-directory"];
    let output = git.output(root, Purpose::Read, LIMIT, args).await?;
    if !output.status.success() && !output.cut {
        return Err("Git could not list the ignored files for this checkout.".into());
    }
    let root = root.to_owned();
    blocking(move || {
        let root = directory(&root)?;
        // Prefer environment files even when a larger directory fills the list. A cut record is not a path.
        let paths = output
            .stdout
            .split_inclusive(|b| *b == 0)
            .filter_map(|record| std::str::from_utf8(record.strip_suffix(&[0])?).ok())
            .filter(|path| !path.ends_with('/'));
        let common = |path: &&str| suggested_file(path);
        Ok(paths
            .clone()
            .filter(common)
            .chain(paths.filter(|path| !common(path)))
            .filter(|path| validate(path).is_ok())
            .take(200)
            .filter_map(|path| {
                let (folder, name) = parent(&root, path, false).ok()?;
                shareable(&folder, name).then(|| path.to_owned())
            })
            .collect())
    })
    .await
}

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> io::Result<T> + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| "The private file operation was interrupted.")?
        .map_err(|error| error.to_string())
}

async fn access<T: Send + 'static>(
    git: &Git,
    root: &Path,
    path: &str,
    work: impl FnOnce(&File, &str) -> io::Result<T> + Send + 'static,
) -> Result<T, String> {
    validate(path)?;
    if !plain(root) {
        let _reading = git.reading.acquire().await.expect("the reads are never closed");
        let ignored = git.run(root, Purpose::Read, PRINTED, ["check-ignore", "-q", "--", path]).await?;
        if ignored.code != Some(0) {
            return Err("Choose an untracked file ignored by Git in this checkout.".into());
        }
        // check-ignore can miss a tracked file under another capitalization on a case-insensitive volume.
        let literal = format!(":(icase,literal){path}");
        let tracked = git.run(root, Purpose::Read, PRINTED, ["ls-files", "--cached", "-z", "--", &literal]).await?;
        if tracked.code != Some(0) || !tracked.stdout.is_empty() {
            return Err("Choose a file that Git does not track under any capitalization.".into());
        }
    }
    let root = root.to_owned();
    let path = path.to_owned();
    blocking(move || work(&directory(&root)?, &path)).await
}

pub(crate) type Stamp = (u64, i64, u32);

pub(crate) fn stamps<'a>(root: &Path, paths: impl Iterator<Item = &'a String>) -> Vec<Option<Stamp>> {
    let root = directory(root).ok();
    paths
        .map(|path| {
            validate(path).ok()?;
            let (parent, name) = parent(root.as_ref()?, path, false).ok()?;
            stamped(&parent, name)
        })
        .collect()
}

pub(crate) async fn read(git: &Git, root: &Path, path: &str) -> Result<Option<Vec<u8>>, String> {
    access(git, root, path, |root, path| match parent(root, path, false) {
        Ok((folder, name)) => contents(&folder, name),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    })
    .await
}

pub(crate) async fn write(
    git: &Git,
    root: &Path,
    path: &str,
    previous: Option<&[u8]>,
    bytes: &[u8],
) -> Result<Stamp, String> {
    if bytes.len() > LIMIT || previous.is_some_and(|old| old.len() > LIMIT) {
        return Err(TOO_LARGE.into());
    }
    let previous = previous.map(<[u8]>::to_vec);
    let bytes = bytes.to_vec();
    change(git, root, path, move |current| {
        if previous.as_deref() != current {
            return Err(io::Error::other(CHANGED));
        }
        Ok(bytes)
    })
    .await
}

pub(crate) async fn save_secret(git: &Git, root: &Path, path: &str, name: &str, value: &str) -> Result<(), String> {
    validate_secret(path, name)?;
    let quoted = dotenv::quote(value)?;
    let name = name.to_owned();
    change(git, root, path, move |current| dotenv::set(current.unwrap_or_default(), &name, &quoted)).await.map(drop)
}

async fn change(
    git: &Git,
    root: &Path,
    path: &str,
    update: impl FnOnce(Option<&[u8]>) -> io::Result<Vec<u8>> + Send + 'static,
) -> Result<Stamp, String> {
    access(git, root, path, move |root, path| {
        let (folder, name) = parent(root, path, true)?;
        let before = contents(&folder, name)?;
        let bytes = update(before.as_deref())?;
        if bytes.len() > LIMIT {
            return Err(io::Error::other(TOO_LARGE));
        }
        install(&folder, name, before.as_deref(), &bytes)
    })
    .await
}
