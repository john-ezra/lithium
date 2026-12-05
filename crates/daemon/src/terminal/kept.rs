//! A terminal's history on disk, kept as T3 Code keeps its own: what the shell printed, appended at most every
//! [`EVERY`] while it prints, and the file written afresh from the screen and its history once an append would take it
//! past [`FILE_BYTES`]. It is also written afresh once the terminal changes size, so that all of it was written at the
//! one size it names first, and is drawn again as it was. A terminal started where a file is takes it up. The file goes
//! when its terminal is closed or its shell exits, and with every other of its thread when the thread is archived or
//! deleted.

use crate::store::{incoming, replace};
use lithium_protocol::{TerminalNumber, TerminalSize, ThreadId};
use std::fs::{DirBuilder, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

/// T3 Code's wait before it writes what a terminal printed, which gathers what comes meanwhile into one write.
pub(crate) const EVERY: Duration = Duration::from_millis(250);

/// T3 Code's bound on its file, twice what it keeps of a terminal's history, so that each time the file is written
/// afresh at least as much again is appended before the next.
pub(crate) const FILE_BYTES: usize = 2 * super::screen::HISTORY_BYTES;

/// `userdata/terminals`, which holds a folder for each thread whose terminals have history, and in it a file for each
/// terminal by its number.
pub(crate) struct Histories {
    directory: PathBuf,
}

impl Histories {
    pub(crate) fn in_userdata(userdata: &Path) -> Self {
        Self { directory: userdata.join("terminals") }
    }

    pub(crate) fn of(&self, thread: ThreadId, number: TerminalNumber) -> HistoryFile {
        let thread = self.directory.join(thread.0.to_string());
        let path = thread.join(number.0.to_string());
        HistoryFile { directory: self.directory.clone(), thread, path, removed: Mutex::new(false) }
    }

    /// Only once each of the thread's terminals is forgotten, as one that runs may write again.
    pub(crate) fn remove_thread(&self, thread: ThreadId) {
        match std::fs::remove_dir_all(self.directory.join(thread.0.to_string())) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                eprintln!("lithiumd: a deleted thread's terminal history could not be removed: {error}");
            }
            _ => {}
        }
    }
}

pub(crate) struct HistoryFile {
    directory: PathBuf,
    thread: PathBuf,
    path: PathBuf,
    /// Once set, nothing more is written.
    removed: Mutex<bool>,
}

impl HistoryFile {
    /// The size it was written at, and what it holds, the first absent where nothing names it.
    pub(crate) fn read(&self) -> Option<(Option<TerminalSize>, Vec<u8>)> {
        // Left by a daemon that ended as it wrote the file afresh, which leaves the file as it was.
        let _ = std::fs::remove_file(incoming(&self.path));
        let written = match std::fs::read(&self.path) {
            Ok(written) => written,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return None,
            Err(error) => {
                eprintln!("lithiumd: a terminal's history could not be read: {error}");
                return None;
            }
        };
        Some(match sized(&written) {
            Some((size, after)) => (Some(size), written[after..].to_vec()),
            None => (None, written),
        })
    }

    /// Returns how many bytes the file holds.
    pub(crate) fn rewrite(&self, size: TerminalSize, drawn: &[u8]) -> io::Result<usize> {
        let removed = self.removed.lock().expect("whether the history was removed is consistent");
        let mut written = format!("\x1b[8;{};{}t", size.rows, size.cols).into_bytes();
        written.extend_from_slice(drawn);
        if !*removed {
            for directory in [&self.directory, &self.thread] {
                DirBuilder::new().mode(0o700).create(directory).or_else(|error| match error.kind() {
                    io::ErrorKind::AlreadyExists => Ok(()),
                    _ => Err(error),
                })?;
            }
            replace(&self.path, &written)?;
        }
        Ok(written.len())
    }

    /// Unlike [`HistoryFile::rewrite`], makes no file, so that one gone since is written afresh rather than in part.
    pub(crate) fn append(&self, printed: &[u8]) -> io::Result<()> {
        let removed = self.removed.lock().expect("whether the history was removed is consistent");
        if *removed || printed.is_empty() {
            return Ok(());
        }
        OpenOptions::new().append(true).custom_flags(libc::O_NOFOLLOW).open(&self.path)?.write_all(printed)
    }

    pub(crate) fn remove(&self) {
        let mut removed = self.removed.lock().expect("whether the history was removed is consistent");
        *removed = true;
        for path in [self.path.clone(), incoming(&self.path)] {
            match std::fs::remove_file(&path) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => {
                    eprintln!("lithiumd: a closed terminal's history could not be removed: {error}");
                }
                _ => {}
            }
        }
        // Only where no other terminal of the thread has history.
        let _ = std::fs::remove_dir(&self.thread);
    }
}

/// xterm's request to resize the text area, which begins every file, and where what follows it begins.
fn sized(written: &[u8]) -> Option<(TerminalSize, usize)> {
    let rest = written.strip_prefix(b"\x1b[8;")?;
    let end = rest.iter().position(|&byte| byte == b't')?;
    let (rows, cols) = std::str::from_utf8(&rest[..end]).ok()?.split_once(';')?;
    let size = TerminalSize { cols: cols.parse().ok()?, rows: rows.parse().ok()? };
    Some((size, b"\x1b[8;".len() + end + 1))
}
