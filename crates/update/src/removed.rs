//! A person removes the Mac app by moving it to the Trash, and macOS ends nothing that runs from an app so moved. So
//! each program the app carries follows one rule about the app it started from: it holds the app's folder open, the
//! kernel tells it when that folder is renamed or deleted, and it then looks at the place the app was in. The same
//! folder there means nothing has happened to it, whatever else cannot be told. Another copy there has taken its
//! place, as an update's or a file manager's does, and the program goes on as that copy's. Nothing there and this
//! copy in another folder means it was moved, and that folder is its place from then on. Nothing there and this copy
//! in a Trash, or nowhere, means the app is removed, and the program ends.

use crate::{Installer, PROGRAMS, command_folders};

impl Installer {
    /// Has `end` run, on a thread of its own, once the Mac app this program started from is removed, with the app
    /// as it last was. The `lithium` command the app linked is gone by then, as far as this program can find it.
    /// Nothing is watched for any other owner, whose programs are removed by its own command.
    pub fn when_removed(end: impl FnOnce(&Installer) + Send + 'static) {
        #[cfg(target_os = "macos")]
        if let Some(Self::App { app }) =
            std::env::current_exe().and_then(lithium_protocol::canonical).ok().and_then(|program| Self::at(&program))
        {
            std::thread::spawn(move || {
                // A folder that cannot be watched, or followed by name, is never taken to be removed.
                let Ok(app) = watch::until_removed(app) else { return };
                let installer = Self::App { app };
                for link in installer.links(command_folders(), &PROGRAMS) {
                    let _ = std::fs::remove_file(link);
                }
                end(&installer);
            });
        }
        #[cfg(not(target_os = "macos"))]
        let _ = (end, PROGRAMS, command_folders);
    }
}

#[cfg(target_os = "macos")]
mod watch {
    use rustix::event::kqueue::{Event, EventFilter, EventFlags, VnodeEvents, kevent, kqueue};
    use rustix::fd::{AsRawFd, OwnedFd};
    use rustix::fs::{Mode, OFlags, fstat, getpath, open, stat};
    use rustix::io::Errno;
    use std::ffi::OsString;
    use std::io;
    use std::mem::MaybeUninit;
    use std::os::unix::ffi::OsStringExt;
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    /// As long as whatever moved the app away is given to put another in its place: an update does both at once, and
    /// a file manager that replaces a folder may not.
    const SETTLES: Duration = Duration::from_secs(2);

    /// What has become of the app at `place`, whose folder is `held`.
    enum Fate {
        Stays,
        /// Another copy is in its place, watched from here on.
        Replaced(OwnedFd),
        /// It is in this folder now, and nothing is in its place.
        Moved(PathBuf),
        Removed,
    }

    /// Returns once the app at `place` is removed, with the place it was last in.
    pub(super) fn until_removed(mut place: PathBuf) -> io::Result<PathBuf> {
        let queue = kqueue()?;
        let mut held = watched(&queue, &place)?;
        // Named as the kernel names it, which is how it is named again after a move. A folder the kernel does not
        // name cannot be followed.
        place = whereabouts(&held).ok_or_else(|| io::Error::other("the kernel does not name the folder"))?;
        loop {
            // Each look comes once the watch is on, so that no change after it goes untold.
            match fate(&queue, &place, &held) {
                Fate::Stays => {
                    changed(&queue)?;
                    std::thread::sleep(SETTLES);
                }
                Fate::Replaced(copy) => held = copy,
                Fate::Moved(folder) => place = folder,
                Fate::Removed => return Ok(place),
            }
        }
    }

    /// Told first from what is at the place, and only where nothing is there from where the held folder is now.
    fn fate(queue: &OwnedFd, place: &Path, held: &OwnedFd) -> Fate {
        match watched(queue, place) {
            Ok(there) if same(&there, held) => Fate::Stays,
            Ok(copy) => Fate::Replaced(copy),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                match whereabouts(held).filter(|folder| !in_trash(folder)) {
                    Some(folder) => Fate::Moved(folder),
                    None => Fate::Removed,
                }
            }
            // Whether anything is there cannot be told, which is no leave to end anything.
            Err(_) => Fate::Stays,
        }
    }

    /// The folder at `place`, held open for its events alone, which keeps no disk from being ejected, with `queue`
    /// told of its renaming and its deletion.
    fn watched(queue: &OwnedFd, place: &Path) -> io::Result<OwnedFd> {
        // rustix does not name the flag.
        let events_only = OFlags::from_bits_retain(libc::O_EVTONLY as _);
        let folder = open(place, events_only | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty())?;
        let filter = EventFilter::Vnode { vnode: folder.as_raw_fd(), flags: VnodeEvents::RENAME | VnodeEvents::DELETE };
        let watch = Event::new(filter, EventFlags::ADD | EventFlags::CLEAR, std::ptr::null_mut());
        let mut none: [MaybeUninit<Event>; 0] = [];
        // SAFETY: the one descriptor the event names is open, and closing it takes its event out of the queue.
        unsafe { kevent(queue, &[watch], &mut none, None) }?;
        Ok(folder)
    }

    /// Waits for the watched folder to be renamed or deleted.
    fn changed(queue: &OwnedFd) -> io::Result<()> {
        let mut told = [MaybeUninit::<Event>::uninit()];
        loop {
            // SAFETY: no event is added, and what is read back is only counted.
            match unsafe { kevent(queue, &[], &mut told, None) } {
                Ok(([], _)) => {}
                Ok(_) => return Ok(()),
                Err(Errno::INTR) => {}
                Err(error) => return Err(error.into()),
            }
        }
    }

    /// Where the folder held open is now, where it is anywhere: the kernel goes on naming a deleted folder as it was.
    fn whereabouts(held: &OwnedFd) -> Option<PathBuf> {
        let named = PathBuf::from(OsString::from_vec(getpath(held).ok()?.into_bytes()));
        let (there, held) = (stat(&named).ok()?, fstat(held).ok()?);
        ((there.st_dev, there.st_ino) == (held.st_dev, held.st_ino)).then_some(named)
    }

    /// Whether both are the one folder, under whatever names.
    fn same(one: &OwnedFd, other: &OwnedFd) -> bool {
        matches!((fstat(one), fstat(other)), (Ok(one), Ok(other)) if (one.st_dev, one.st_ino) == (other.st_dev, other.st_ino))
    }

    /// Whether `folder` is in a Trash: a user's own, or a disk's, which holds each user's.
    fn in_trash(folder: &Path) -> bool {
        folder.components().any(|part| matches!(part.as_os_str().to_str(), Some(".Trash" | ".Trashes")))
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use lithium_testing::TestFolder;
        use std::fs::{create_dir_all, remove_dir_all, rename};

        #[test]
        fn an_app_is_removed_in_a_trash_or_deleted_and_not_when_replaced_or_moved() {
            let folder = TestFolder::new("lithium-app-removed", 0);
            let root = folder.path();
            let queue = kqueue().unwrap();
            for folder in ["Applications", "Elsewhere", "replaced/one", ".Trash"] {
                create_dir_all(root.join(folder)).unwrap();
            }
            let app = root.join("Applications/Lithium.app");
            let installed = || {
                create_dir_all(&app).unwrap();
                let held = watched(&queue, &app).unwrap();
                (whereabouts(&held).unwrap(), held)
            };

            let (place, held) = installed();
            assert!(matches!(fate(&queue, &place, &held), Fate::Stays));
            // As an update swaps the app: work that runs from the one set aside goes on, as the new one's.
            rename(&app, root.join("replaced/one/Lithium.app")).unwrap();
            let (_, new) = installed();
            let Fate::Replaced(copy) = fate(&queue, &place, &held) else { panic!("an update ended the work") };
            assert!(same(&copy, &new));
            // As a file manager replaces it, deleting the one that was there.
            remove_dir_all(root.join("replaced/one/Lithium.app")).unwrap();
            assert!(matches!(fate(&queue, &place, &held), Fate::Replaced(_)), "a replaced app ended the work");

            let moved = root.join("Elsewhere/Renamed.app");
            rename(&app, &moved).unwrap();
            let Fate::Moved(place) = fate(&queue, &place, &new) else { panic!("a move ended the work") };
            assert!(place.ends_with("Elsewhere/Renamed.app"));
            rename(&moved, root.join(".Trash/Renamed.app")).unwrap();
            assert!(matches!(fate(&queue, &place, &new), Fate::Removed), "an app in the Trash ran on");

            let (place, held) = installed();
            remove_dir_all(&app).unwrap();
            assert!(matches!(fate(&queue, &place, &held), Fate::Removed), "a deleted app ran on");
        }
    }
}
