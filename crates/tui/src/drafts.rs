//! Drafts are kept on the machine the interface runs on, whichever machine the thread's daemon runs on, each in a file
//! named by the identifier of the start that made its thread. The folder and each file are the user's alone. A draft is
//! written nowhere else and never logged.

use lithium_protocol::SendId;
use opentui::prelude::*;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fs::{DirBuilder, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

const PAUSE: Duration = Duration::from_millis(300);

/// Starts the name of a draft still being written, which is never read as a draft.
const INCOMING: &str = ".incoming-";

/// Clones share them.
#[derive(Clone)]
pub struct Drafts(Rc<Inner>);

struct Inner {
    folder: Option<PathBuf>,
    known: RefCell<HashMap<SendId, String>>,
    due: RefCell<Option<(SendId, String)>>,
    /// Counts each pause begun, so that only the latest writes.
    pauses: Cell<u64>,
    /// Names the draft's file while it is written.
    next: Cell<u64>,
}

impl Drafts {
    pub fn in_state(state: &Path) -> Self {
        Self::kept_in(Some(state.join("drafts")))
    }

    /// Last only while the interface runs, for where no state directory can be named.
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

    pub fn keep_now(&self, thread: SendId, text: &str) {
        self.0.known.borrow_mut().insert(thread, text.to_owned());
        if self.0.due.borrow().as_ref().is_some_and(|(due, _)| *due == thread) {
            self.0.due.replace(None);
        }
        self.0.write(thread, text);
    }

    /// Called before the interface ends.
    pub fn flush(&self) {
        self.0.write_due();
    }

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

    /// An empty `text` keeps none. A draft the disk will not take is not kept, and the box still holds it.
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

/// Renamed into place so that the file is read whole or not at all, even beside another interface writing the same one.
pub fn write_whole(folder: &Path, incoming: &Path, path: &Path, text: &str) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(folder)?;
    let mut file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(incoming)?;
    file.write_all(text.as_bytes())?;
    std::fs::rename(incoming, path)
}
