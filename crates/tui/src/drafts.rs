//! What the user has typed for each thread and not sent, kept on this machine so that it is still in the thread's box
//! when the interface starts again, as T3 Code keeps its composer's drafts in the browser's own storage, written once
//! typing pauses for 300 milliseconds, as T3 Code writes them.
//!
//! A draft is kept in `drafts` in Null Code's state directory on the machine the interface runs on, whichever machine
//! the thread's daemon runs on, in a file of its own named by the identifier of the start that made its thread, which
//! no other thread of any daemon's state carries. The folder and each file are the user's alone. A draft is written
//! nowhere else and never logged. A thread kept before starts carried identifiers keeps no draft across a restart.

use nullcode_protocol::SendId;
use opentui::prelude::*;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fs::{DirBuilder, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

/// How long typing pauses before what was typed is kept.
const PAUSE: Duration = Duration::from_millis(300);

/// What starts the name of a draft still being written, which is never read as a draft.
const INCOMING: &str = ".incoming-";

/// The drafts kept in a folder, or kept nowhere. Clones share them.
#[derive(Clone)]
pub struct Drafts(Rc<Inner>);

struct Inner {
    folder: Option<PathBuf>,
    /// What each thread's draft is as this interface last read or kept it.
    known: RefCell<HashMap<SendId, String>>,
    /// The draft to write once typing pauses, if one waits.
    due: RefCell<Option<(SendId, String)>>,
    /// Counts each pause begun, so that only the latest writes.
    pauses: Cell<u64>,
    /// The number of the next draft written, which names it while it is written.
    next: Cell<u64>,
}

impl Drafts {
    /// The drafts kept in `drafts` in the state directory `state`.
    pub fn in_state(state: &Path) -> Self {
        Self::kept_in(Some(state.join("drafts")))
    }

    /// Drafts kept nowhere, which last only while the interface runs, as where no state directory can be named.
    pub fn none() -> Self {
        Self::kept_in(None)
    }

    fn kept_in(folder: Option<PathBuf>) -> Self {
        Self(Rc::new(Inner {
            folder,
            known: RefCell::default(),
            due: RefCell::default(),
            pauses: Cell::new(0),
            next: Cell::new(0),
        }))
    }

    /// The draft of the thread its start named `thread`, as last kept.
    pub fn read(&self, thread: SendId) -> String {
        if let Some((due, text)) = &*self.0.due.borrow()
            && *due == thread
        {
            return text.clone();
        }
        let path = self.0.folder.as_ref().map(|folder| folder.join(thread.to_string()));
        let text = path.and_then(|path| std::fs::read_to_string(path).ok()).unwrap_or_default();
        self.0.known.borrow_mut().insert(thread, text.clone());
        text
    }

    /// Keeps `text` as the draft of the thread `thread`, once typing pauses, if it is not what is kept already.
    pub fn keep(&self, app: &App, thread: SendId, text: &str) {
        if self.0.known.borrow().get(&thread).map(String::as_str) == Some(text) {
            return;
        }
        self.0.known.borrow_mut().insert(thread, text.to_owned());
        if let Some((other, text)) = self.0.due.replace(Some((thread, text.to_owned())))
            && other != thread
        {
            self.0.write(other, &text);
        }
        let pause = self.0.pauses.get() + 1;
        self.0.pauses.set(pause);
        let inner = self.0.clone();
        app.set_timeout(PAUSE, move |_| {
            if inner.pauses.get() == pause {
                inner.write_due();
            }
        });
    }

    /// Keeps `text` as the draft of the thread `thread` now.
    pub fn keep_now(&self, thread: SendId, text: &str) {
        self.0.known.borrow_mut().insert(thread, text.to_owned());
        if self.0.due.borrow().as_ref().is_some_and(|(due, _)| *due == thread) {
            self.0.due.replace(None);
        }
        self.0.write(thread, text);
    }

    /// Writes now the draft that waits for typing to pause, as before the interface ends.
    pub fn flush(&self) {
        self.0.write_due();
    }

    /// Keeps no draft of the thread `thread`, which is deleted.
    pub fn forget(&self, thread: SendId) {
        self.keep_now(thread, "");
        self.0.known.borrow_mut().remove(&thread);
    }
}

impl Inner {
    fn write_due(&self) {
        if let Some((thread, text)) = self.due.replace(None) {
            self.write(thread, &text);
        }
    }

    /// Keeps `text` as the draft of `thread` on disk, or none if it is empty. A draft the disk will not take is not
    /// kept, as T3 Code's storage drops a write it cannot make, and the box still holds it.
    fn write(&self, thread: SendId, text: &str) {
        let Some(folder) = &self.folder else { return };
        let path = folder.join(thread.to_string());
        if text.is_empty() {
            let _ = std::fs::remove_file(path);
            return;
        }
        let incoming =
            folder.join(format!("{INCOMING}{}-{}", std::process::id(), self.next.replace(self.next.get() + 1)));
        if write_whole(folder, &incoming, &path, text).is_err() {
            let _ = std::fs::remove_file(&incoming);
        }
    }
}

/// Writes `text` to `incoming` in `folder`, made private to the user if it is not there, and renames it to `path`,
/// so that the file is read whole or not at all, even beside another interface writing the same one.
pub fn write_whole(folder: &Path, incoming: &Path, path: &Path, text: &str) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(folder)?;
    let mut file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(incoming)?;
    file.write_all(text.as_bytes())?;
    std::fs::rename(incoming, path)
}
