//! Drafts are kept on the machine the interface runs on, whichever machine the thread's daemon runs on, each in a file
//! named by the identifier of the start that made its thread, and its comments, where it has any, in a file of that
//! name with `.comments` after it. The folder and each file are the user's alone. A draft is written nowhere else and
//! never logged.

use lithium_client::comments::Comment;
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

const COMMENTS: &str = ".comments";

/// What a thread's box holds that outlasts the interface.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SavedDraft {
    pub text: String,
    pub comments: Vec<Comment>,
}

/// Clones share them.
#[derive(Clone)]
pub struct Drafts(Rc<Inner>);

struct Inner {
    folder: Option<PathBuf>,
    known: RefCell<HashMap<SendId, SavedDraft>>,
    due: RefCell<Option<(SendId, SavedDraft)>>,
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

    /// Comments that cannot be read are none.
    pub fn read(&self, thread: SendId) -> SavedDraft {
        if let Some((due, typed)) = &*self.0.due.borrow()
            && *due == thread
        {
            return typed.clone();
        }
        let read = |suffix: &str| {
            let path = self.0.folder.as_ref()?.join(format!("{thread}{suffix}"));
            std::fs::read_to_string(path).ok()
        };
        let text = read("").unwrap_or_default();
        let comments = read(COMMENTS).and_then(|json| serde_json::from_str(&json).ok()).unwrap_or_default();
        let typed = SavedDraft { text, comments };
        self.0.known.borrow_mut().insert(thread, typed.clone());
        typed
    }

    pub fn keep(&self, app: &App, thread: SendId, text: &str, comments: &[Comment]) {
        let known =
            self.0.known.borrow().get(&thread).is_some_and(|known| known.text == text && known.comments == comments);
        if known {
            return;
        }
        let typed = SavedDraft { text: text.to_owned(), comments: comments.to_vec() };
        self.0.known.borrow_mut().insert(thread, typed.clone());
        if let Some((other, typed)) = self.0.due.replace(Some((thread, typed)))
            && other != thread
        {
            self.0.write(other, &typed);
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

    pub fn keep_now(&self, thread: SendId, typed: SavedDraft) {
        if self.0.due.borrow().as_ref().is_some_and(|(due, _)| *due == thread) {
            self.0.due.replace(None);
        }
        self.0.write(thread, &typed);
        self.0.known.borrow_mut().insert(thread, typed);
    }

    /// Called before the interface ends.
    pub fn flush(&self) {
        self.0.write_due();
    }

    pub fn forget(&self, thread: SendId) {
        self.keep_now(thread, SavedDraft::default());
        self.0.known.borrow_mut().remove(&thread);
    }
}

impl Inner {
    fn write_due(&self) {
        if let Some((thread, typed)) = self.due.replace(None) {
            self.write(thread, &typed);
        }
    }

    /// A draft the disk will not take is not kept, and the box still holds it.
    fn write(&self, thread: SendId, SavedDraft { text, comments }: &SavedDraft) {
        let comments = match comments.is_empty() {
            true => String::new(),
            false => serde_json::to_string(comments).expect("comments are written as JSON"),
        };
        self.write_file(&thread.to_string(), text);
        self.write_file(&format!("{thread}{COMMENTS}"), &comments);
    }

    /// An empty `text` keeps none.
    fn write_file(&self, name: &str, text: &str) {
        let Some(folder) = &self.folder else { return };
        let path = folder.join(name);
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
