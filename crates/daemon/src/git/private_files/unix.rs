use super::{CHANGED, LIMIT, STAGING, Stamp, TOO_LARGE};
use rustix::fs::{AtFlags, FileType, Mode, OFlags, RenameFlags, mkdirat, openat, renameat_with, statat, unlinkat};
use rustix::io::Errno;
use std::fs::File;
use std::hash::{BuildHasher, Hasher, RandomState};
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

const INVALID: &str = "Choose a regular file inside the project, without links or nested repositories.";
const OPEN: OFlags = OFlags::RDONLY.union(OFlags::CLOEXEC).union(OFlags::NOFOLLOW).union(OFlags::NONBLOCK);

pub(super) fn directory(root: &Path) -> io::Result<File> {
    if root.canonicalize()? != root {
        return Err(io::Error::other(INVALID));
    }
    File::options().read(true).custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW).open(root)
}

// Hold each directory open until opening the next one. A link is never a way to a file outside the checkout.
pub(super) fn parent<'a>(root: &File, path: &'a str, create: bool) -> io::Result<(File, &'a str)> {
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

/// A regular file, linked once, no larger than a private file may be.
pub(super) fn shareable(folder: &File, name: &str) -> bool {
    statat(folder, name, AtFlags::SYMLINK_NOFOLLOW).is_ok_and(|info| {
        FileType::from_raw_mode(info.st_mode) == FileType::RegularFile
            && info.st_nlink == 1
            && info.st_size <= LIMIT as i64
    })
}

pub(super) fn stamped(folder: &File, name: &str) -> Option<Stamp> {
    statat(folder, name, AtFlags::SYMLINK_NOFOLLOW).ok().map(stamp)
}

fn stamp(info: rustix::fs::Stat) -> Stamp {
    (info.st_ino, info.st_ctime, info.st_ctime_nsec as u32)
}

pub(super) fn contents(folder: &File, name: &str) -> io::Result<Option<Vec<u8>>> {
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

fn create(folder: &File, name: &str, bytes: &[u8]) -> io::Result<File> {
    let flags = OFlags::CLOEXEC | OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL;
    let mut file = File::from(openat(folder, name, flags, Mode::RUSR | Mode::WUSR)?);
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(file)
}

pub(super) fn install(folder: &File, name: &str, before: Option<&[u8]>, bytes: &[u8]) -> io::Result<Stamp> {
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
