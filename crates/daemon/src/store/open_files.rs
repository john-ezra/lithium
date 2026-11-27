use super::journal::Target;
use std::collections::{BTreeMap, HashMap};
use std::io;
use std::sync::{Arc, Mutex, MutexGuard};

/// The thread files the store holds open, at most so many at once: those of the threads written to most recently.
/// A journal takes its file from here for each write, and a file held beyond that many closes the one written to
/// longest ago, which its journal opens again when it next writes. A file closed while a write is using it stays
/// open until that write ends, so writers at once can each keep one more open for the length of their write. The set
/// is held only while a file is found or placed in it, never while one is opened, written, synced, or closed, so that
/// no thread waits on another's file.
pub(super) struct OpenFiles {
    most: usize,
    set: Mutex<Set>,
    /// What a test stands in for each thread file opened again, to see what is done to it.
    #[cfg(test)]
    stand_in: Option<StandIn>,
}

/// What a test stands in for a thread file opened again, given the file and its path.
#[cfg(test)]
pub(super) type StandIn = Box<dyn Fn(std::fs::File, &std::path::Path) -> Arc<dyn Target> + Send + Sync>;

#[derive(Default)]
struct Set {
    /// Each file by its journal's key, with the use that last took it.
    files: HashMap<u64, (u64, Arc<dyn Target>)>,
    /// The keys by the use that last took each, the longest ago first.
    order: BTreeMap<u64, u64>,
    /// How many times a file has been taken, so that each use has a number of its own.
    uses: u64,
    /// The key the next journal is given.
    next: u64,
}

impl OpenFiles {
    /// A set that holds at most `most` files open, and at least one.
    pub(super) fn new(most: usize) -> Self {
        Self {
            most: most.max(1),
            set: Mutex::default(),
            #[cfg(test)]
            stand_in: None,
        }
    }

    /// The set, with each thread file opened again stood in for by what `stand_in` makes of it.
    #[cfg(test)]
    pub(super) fn standing_in(self, stand_in: StandIn) -> Self {
        Self { stand_in: Some(stand_in), ..self }
    }

    /// `file`, the thread file at `path` opened again, as a journal writes to it.
    pub(super) fn reopened(&self, file: std::fs::File, path: &std::path::Path) -> Arc<dyn Target> {
        #[cfg(test)]
        if let Some(stand_in) = &self.stand_in {
            return stand_in(file, path);
        }
        let _ = path;
        Arc::new(file)
    }

    /// A key no other journal has, under which a journal's file is held.
    pub(super) fn key(&self) -> u64 {
        let mut set = self.lock();
        set.next += 1;
        set.next
    }

    /// The file held for `key`, if it is still open, now the one used last.
    pub(super) fn get(&self, key: u64) -> Option<Arc<dyn Target>> {
        let mut set = self.lock();
        set.uses += 1;
        let now = set.uses;
        let (used, file) = set.files.get_mut(&key)?;
        let (before, file) = (std::mem::replace(used, now), file.clone());
        set.order.remove(&before);
        set.order.insert(now, key);
        Some(file)
    }

    /// Holds `file` open for `key`, as the one used last, closing the file used longest ago if that makes one too
    /// many. A write in the middle of using a file this closes keeps it open until that write has finished.
    pub(super) fn hold(&self, key: u64, file: Arc<dyn Target>) {
        let mut closing = Vec::new();
        let mut set = self.lock();
        set.uses += 1;
        let now = set.uses;
        if let Some((before, replaced)) = set.files.insert(key, (now, file)) {
            set.order.remove(&before);
            closing.push(replaced);
        }
        set.order.insert(now, key);
        while set.files.len() > self.most {
            let (_, oldest) = set.order.pop_first().expect("the order holds every file");
            closing.extend(set.files.remove(&oldest).map(|(_, file)| file));
        }
        drop(set);
        drop(closing);
    }

    /// Whether the file of `key` is held open.
    pub(super) fn holds(&self, key: u64) -> bool {
        self.lock().files.contains_key(&key)
    }

    /// Closes the file held for `key`, if it is open.
    pub(super) fn release(&self, key: u64) {
        let mut set = self.lock();
        let released = set.files.remove(&key);
        if let Some((used, _)) = &released {
            set.order.remove(used);
        }
        drop(set);
        drop(released);
    }

    /// How many files are held open.
    #[cfg(test)]
    pub(super) fn count(&self) -> usize {
        self.lock().files.len()
    }

    fn lock(&self) -> MutexGuard<'_, Set> {
        // Nothing panics while the lock is held except on a bug that already broke the set.
        self.set.lock().expect("the set of open files is consistent")
    }
}

/// How many thread files the store holds open at most: a quarter of the files this process may have open, read from
/// its own limit, so that the rest are there for clients' connections, adapters' pipes, and content files, and never
/// more than [`MOST`].
pub(super) fn most_open() -> io::Result<usize> {
    let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: the call writes only the limit it is given room for.
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(most_for(limit.rlim_cur))
}

/// The most thread files the store holds open, however high its limit: the quarter of 1,024, Linux's usual limit.
/// A file held open saves only the open of its next write, and the threads that change in any stretch of minutes are
/// far fewer, so more would keep descriptors and kernel memory for files that are rarely written again. An unlimited
/// limit, too, ends at this rather than at whatever the kernel's own ceiling is.
const MOST: usize = 256;

/// How many thread files the store holds open at most when its process may have `soft` files open.
fn most_for(soft: libc::rlim_t) -> usize {
    usize::try_from(soft / 4).map_or(MOST, |quarter| quarter.min(MOST))
}

#[cfg(test)]
mod tests {
    use super::most_for;

    /// The store holds a quarter of what its process may open, but never more than it holds at Linux's usual limit,
    /// however high or unlimited the limit is.
    #[test]
    fn the_files_held_open_are_a_quarter_of_the_limit_up_to_a_quarter_of_linuxs_usual_one() {
        let limits = [16, 256, 1_024, 4_096, 1 << 20, libc::RLIM_INFINITY];
        assert_eq!(limits.map(most_for), [4, 64, 256, 256, 256, 256]);
    }
}
