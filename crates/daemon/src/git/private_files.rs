//! Only the checkout can decide whether a file is private. Check its index and ignore rules again for each access.

mod dotenv;
#[cfg(test)]
mod tests;

use super::{Git, PRINTED, Purpose};
use rustix::fs::{AtFlags, FileType, Mode, OFlags, RenameFlags, mkdirat, openat, renameat_with, statat, unlinkat};
use rustix::io::Errno;
use std::fs::File;
use std::hash::{BuildHasher, Hasher, RandomState};
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

pub(crate) use dotenv::{has_secret, validate_secret};

const LIMIT: usize = 1024 * 1024;
const TOO_LARGE: &str = "A private project file can be at most 1 MiB.";
const CHANGED: &str = "The local file changed. Check the current copy before trying again.";
const INVALID: &str = "Choose a regular file inside the project, without links or nested repositories.";
const STAGING: &str = ".lithium-private-";
const OPEN: OFlags = OFlags::RDONLY.union(OFlags::CLOEXEC).union(OFlags::NOFOLLOW).union(OFlags::NONBLOCK);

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

fn directory(root: &Path) -> io::Result<File> {
    if root.canonicalize()? != root {
        return Err(io::Error::other(INVALID));
    }
    File::options().read(true).custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW).open(root)
}

// Hold each directory open until opening the next one. A link is never a way to a file outside the checkout.
fn parent<'a>(root: &File, path: &'a str, create: bool) -> io::Result<(File, &'a str)> {
    let mut parts = path.split('/');
    let name = parts.next_back().unwrap();
    let mut here = root.try_clone()?;
    for part in parts {
        let flags = OPEN | OFlags::DIRECTORY;
        let child = match openat(&here, part, flags, Mode::empty()) {
            Err(Errno::NOENT) if create => {
                match mkdirat(&here, part, Mode::RWXU) {
                    Ok(()) | Err(Errno::EXIST) => {}
                    Err(error) => return Err(error.into()),
                }
                openat(&here, part, flags, Mode::empty())?
            }
            opened => opened?,
        };
        if !matches!(statat(&child, ".git", AtFlags::SYMLINK_NOFOLLOW), Err(Errno::NOENT)) {
            return Err(io::Error::other(INVALID));
        }
        here = child.into();
    }
    Ok((here, name))
}

pub(crate) fn suggested(path: &str) -> bool {
    dotenv::destination(path) || path.rsplit('/').next() == Some(".envrc")
}

pub(crate) async fn candidates(git: &Git, root: &Path) -> Result<Vec<String>, String> {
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
        let common = |path: &&str| suggested(path);
        Ok(paths
            .clone()
            .filter(common)
            .chain(paths.filter(|path| !common(path)))
            .filter(|path| validate(path).is_ok())
            .take(200)
            .filter_map(|path| {
                let (folder, name) = parent(&root, path, false).ok()?;
                let info = statat(folder, name, AtFlags::SYMLINK_NOFOLLOW).ok()?;
                (FileType::from_raw_mode(info.st_mode) == FileType::RegularFile
                    && info.st_nlink == 1
                    && info.st_size <= LIMIT as i64)
                    .then(|| path.to_owned())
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
    let root = root.to_owned();
    let path = path.to_owned();
    blocking(move || work(&directory(&root)?, &path)).await
}

pub(crate) type Stamp = (u64, i64, u32);

fn stamp(info: rustix::fs::Stat) -> Stamp {
    (info.st_ino, info.st_ctime, info.st_ctime_nsec as u32)
}

pub(crate) fn stamps<'a>(root: &Path, paths: impl Iterator<Item = &'a String>) -> Vec<Option<Stamp>> {
    let root = directory(root).ok();
    paths
        .map(|path| {
            validate(path).ok()?;
            let (parent, name) = parent(root.as_ref()?, path, false).ok()?;
            statat(parent, name, AtFlags::SYMLINK_NOFOLLOW).ok().map(stamp)
        })
        .collect()
}

fn contents(folder: &File, name: &str) -> io::Result<Option<Vec<u8>>> {
    let mut file = match openat(folder, name, OPEN, Mode::empty()) {
        Ok(fd) => File::from(fd),
        Err(Errno::NOENT) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let before = file.metadata()?;
    if !before.is_file() || before.nlink() != 1 {
        return Err(io::Error::other(INVALID));
    }
    let mut bytes = Vec::new();
    (&mut file).take(LIMIT as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > LIMIT {
        return Err(io::Error::other(TOO_LARGE));
    }
    let after = file.metadata()?;
    if (before.ctime(), before.ctime_nsec()) != (after.ctime(), after.ctime_nsec()) {
        return Err(io::Error::other(CHANGED));
    }
    Ok(Some(bytes))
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

fn create(folder: &File, name: &str, bytes: &[u8]) -> io::Result<File> {
    let flags = OFlags::CLOEXEC | OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL;
    let mut file = File::from(openat(folder, name, flags, Mode::RUSR | Mode::WUSR)?);
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(file)
}

fn install(folder: &File, name: &str, before: Option<&[u8]>, bytes: &[u8]) -> io::Result<Stamp> {
    // The temporary copy must be ignored too, including during a checkpoint or if a save is interrupted.
    let temporary = format!("{STAGING}{:016x}", RandomState::new().build_hasher().finish());
    mkdirat(folder, temporary.as_str(), Mode::RWXU)?;
    let stage = File::from(openat(folder, temporary.as_str(), OPEN | OFlags::DIRECTORY, Mode::empty())?);
    let mut keep = false;
    let result = (|| {
        create(&stage, ".gitignore", b"*\n")?;
        let installed = create(&stage, "file", bytes)?;
        let flags = if before.is_some() { RenameFlags::EXCHANGE } else { RenameFlags::NOREPLACE };
        renameat_with(&stage, "file", folder, name, flags)?;
        // Compare the displaced file too. An editor can have saved after our read.
        if before.is_some() && !matches!(contents(&stage, "file"), Ok(old) if old.as_deref() == before) {
            keep = true;
            renameat_with(&stage, "file", folder, name, RenameFlags::EXCHANGE).map_err(|_| {
                io::Error::other(format!("The local file changed. Its displaced copy is in {temporary}/file."))
            })?;
            keep = false;
            return Err(io::Error::other(CHANGED));
        }
        // A replacement by an editor must still look new to the watcher.
        Ok(stamp(rustix::fs::fstat(&installed)?))
    })();
    if !keep && matches!(unlinkat(&stage, "file", AtFlags::empty()), Ok(()) | Err(Errno::NOENT)) {
        let _ = unlinkat(&stage, ".gitignore", AtFlags::empty());
        let _ = unlinkat(folder, temporary.as_str(), AtFlags::REMOVEDIR);
    }
    result
}
