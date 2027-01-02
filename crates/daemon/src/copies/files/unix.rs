use super::{Entry, LIMIT};
use rustix::fs::{AtFlags, FileType, Mode, OFlags, mkdirat, openat, readlinkat, statat, symlinkat, unlinkat};
use rustix::io::Errno;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

const OPEN: OFlags = OFlags::RDONLY.union(OFlags::CLOEXEC).union(OFlags::NOFOLLOW).union(OFlags::NONBLOCK);

pub(super) struct Root(File);

impl Root {
    pub(super) fn open(root: &Path, create: bool) -> Result<Self, String> {
        let open = || -> io::Result<File> {
            if create {
                // Create from an already open ancestor. A link in a missing destination's
                // parent path must not redirect even the creation of an empty directory.
                let path = root.strip_prefix("/").map_err(io::Error::other)?;
                let mut folder = File::open("/")?;
                for part in path.components() {
                    let std::path::Component::Normal(name) = part else {
                        return Err(io::Error::other("Choose an absolute project folder."));
                    };
                    folder = child(&folder, name, true)?;
                }
                Ok(folder)
            } else {
                if root.canonicalize()? != root {
                    return Err(io::Error::other("Use the real project folder."));
                }
                File::options().read(true).custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW).open(root)
            }
        };
        open().map(Self).map_err(|e| format!("Cannot open {}. {e}", root.display()))
    }

    fn parent<'a>(&self, path: &'a str, create: bool) -> io::Result<(File, &'a str)> {
        let mut parts = path.split('/');
        let name = parts.next_back().unwrap();
        let mut folder = self.0.try_clone()?;
        for part in parts {
            folder = child(&folder, part.as_ref(), create)?;
        }
        Ok((folder, name))
    }

    fn stat(&self, path: &str) -> io::Result<rustix::fs::Stat> {
        let (folder, name) = self.parent(path, false)?;
        Ok(statat(&folder, name, AtFlags::SYMLINK_NOFOLLOW)?)
    }

    pub(super) fn identity(&self, path: &str) -> io::Result<(libc::dev_t, libc::ino_t)> {
        let info = self.stat(path)?;
        Ok((info.st_dev, info.st_ino))
    }

    pub(super) fn aliases(&self, first: &str, second: &str) -> io::Result<bool> {
        #[cfg(target_os = "macos")]
        {
            use std::os::fd::AsRawFd;
            use unicode_normalization::UnicodeNormalization;
            // SAFETY: this open directory owns the descriptor throughout fpathconf.
            let sensitive = unsafe { libc::fpathconf(self.0.as_raw_fd(), libc::_PC_CASE_SENSITIVE) };
            if sensitive != 1 || first.nfd().eq(second.nfd()) {
                return Ok(true);
            }
        }
        // Case folding can also be enabled for individual directories on Linux.
        match (self.identity(first), self.identity(second)) {
            (Ok(a), Ok(b)) => Ok(a == b),
            (Err(e), _) | (_, Err(e)) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            (Err(e), _) | (_, Err(e)) => Err(e),
        }
    }

    pub(super) fn read(&self, path: &str) -> io::Result<Option<(Vec<u8>, bool, bool)>> {
        match self.parent(path, false) {
            Ok((folder, name)) => read(&folder, name),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub(super) fn create(&self, path: &str, bytes: &[u8], entry: &Entry) -> io::Result<()> {
        let (folder, name) = self.parent(path, true)?;
        match write(&folder, name, entry, bytes) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists && state(&folder, name)?.as_ref() == Some(entry) => {
                Ok(())
            }
            outcome => outcome,
        }
    }
}

fn child(folder: &File, part: &std::ffi::OsStr, create: bool) -> io::Result<File> {
    let open = || openat(folder, part, OPEN | OFlags::DIRECTORY, Mode::empty());
    match open() {
        Err(Errno::NOENT) if create => {
            match mkdirat(folder, part, Mode::RWXU) {
                Ok(()) | Err(Errno::EXIST) => {}
                Err(e) => return Err(e.into()),
            }
            Ok(open()?.into())
        }
        opened => Ok(opened?.into()),
    }
}

fn state(folder: &File, name: &str) -> io::Result<Option<Entry>> {
    Ok(read(folder, name)?.map(|(bytes, executable, link)| Entry::of(&bytes, executable, link)))
}

fn read(folder: &File, name: &str) -> io::Result<Option<(Vec<u8>, bool, bool)>> {
    let info = match statat(folder, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => stat,
        Err(Errno::NOENT) => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    match FileType::from_raw_mode(info.st_mode) {
        FileType::Symlink => return Ok(Some((readlinkat(folder, name, Vec::new())?.into_bytes(), false, true))),
        FileType::RegularFile if info.st_nlink == 1 => (),
        _ => return Err(io::Error::other("Expected a regular file without hard links.")),
    }
    if info.st_size > LIMIT as i64 {
        return Err(io::Error::other(super::TOO_LARGE));
    }
    let mut file = File::from(openat(folder, name, OPEN, Mode::empty())?);
    let mut bytes = Vec::new();
    (&mut file).take(LIMIT as u64 + 1).read_to_end(&mut bytes)?;
    let after = file.metadata()?;
    if (info.st_ino, info.st_ctime, info.st_ctime_nsec as u32)
        != (after.ino(), after.ctime(), after.ctime_nsec() as u32)
    {
        return Err(io::Error::other("File changed while being copied."));
    }
    if bytes.len() > LIMIT {
        return Err(io::Error::other(super::TOO_LARGE));
    }
    Ok(Some((bytes, after.mode() & 0o111 != 0, false)))
}

fn write(folder: &File, name: &str, entry: &Entry, bytes: &[u8]) -> io::Result<()> {
    if entry.link {
        symlinkat(bytes, folder, name)?;
        return Ok(());
    }
    let flags = OFlags::CLOEXEC | OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL;
    let mode = Mode::RUSR | Mode::WUSR;
    let mode = if entry.executable { mode | Mode::XUSR } else { mode };
    let mut file = File::from(openat(folder, name, flags, mode)?);
    if let Err(e) = file.write_all(bytes) {
        let _ = unlinkat(folder, name, AtFlags::empty());
        return Err(e);
    }
    Ok(())
}
