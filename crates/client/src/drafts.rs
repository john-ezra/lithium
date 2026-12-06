//! Drafts are kept on the machine the app runs on, whichever machine the thread's daemon runs on, each in a file named
//! by the identifier of the start that made its thread, and its comments, where it has any, in a file of that name with
//! `.comments` after it. The folder and each file are the user's alone. A draft is written nowhere else and never
//! logged.
//!
//! The app tells [`Drafts::keep`] of each change to a box, and the library writes the draft once typing pauses, on a
//! thread of its own, so that no app keeps a timer for it and a keystroke never waits on the disk. What is due is
//! written as the drafts are dropped.

use crate::comments::Comment;
use crate::files::write_whole;
use lithium_protocol::SendId;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

const PAUSE: Duration = Duration::from_millis(300);

/// Starts the name of a draft still being written, which is never read as a draft.
const INCOMING: &str = ".incoming-";

const COMMENTS: &str = ".comments";

/// What a thread's box holds that outlasts the app.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SavedDraft {
    pub text: String,
    pub comments: Vec<Comment>,
}

/// Clones share them.
#[derive(Clone)]
pub struct Drafts(Rc<Local>);

struct Local {
    /// As each draft was last read or kept, so that a change that changes nothing writes nothing.
    known: RefCell<HashMap<SendId, SavedDraft>>,
    disk: Arc<Disk>,
}

/// Shared with the library's thread that writes a draft once typing pauses.
struct Disk {
    /// `None` where drafts last only while the app runs.
    folder: Option<PathBuf>,
    /// Held across each write, and each read, so that drafts reach the disk in the order they were kept and a read
    /// finds the last of them.
    writing: Mutex<()>,
    due: Mutex<Due>,
    /// Wakes the library's thread when what is due changes or the app is done with the drafts.
    changed: Condvar,
    /// Names the draft's file while it is written.
    next: AtomicU64,
}

#[derive(Default)]
struct Due {
    /// Written once typing has paused until then.
    draft: Option<(SendId, SavedDraft, Instant)>,
    ended: bool,
}

impl Drafts {
    pub fn in_state(state: &Path) -> Self {
        let drafts = Self::kept_in(Some(state.join("drafts")));
        let disk = drafts.0.disk.clone();
        // Without the thread, a draft is still written as the app leaves its thread and as it ends.
        let _ = std::thread::Builder::new().name("drafts".to_owned()).spawn(move || disk.write_at_pauses());
        drafts
    }

    /// Last only while the app runs, for where no state directory can be named.
    pub fn none() -> Self {
        Self::kept_in(None)
    }

    fn kept_in(folder: Option<PathBuf>) -> Self {
        let disk = Disk {
            folder,
            writing: Mutex::default(),
            due: Mutex::default(),
            changed: Condvar::new(),
            next: AtomicU64::new(0),
        };
        Self(Rc::new(Local { known: RefCell::default(), disk: Arc::new(disk) }))
    }

    /// Comments that cannot be read are none.
    pub(crate) fn read(&self, thread: SendId) -> SavedDraft {
        let typed = self.0.disk.read(thread);
        self.0.known.borrow_mut().insert(thread, typed.clone());
        typed
    }

    /// Of each change to the thread's box, which is written once typing pauses.
    pub(crate) fn keep(&self, thread: SendId, text: &str, comments: &[Comment]) {
        let known =
            self.0.known.borrow().get(&thread).is_some_and(|known| known.text == text && known.comments == comments);
        if known {
            return;
        }
        let typed = SavedDraft { text: text.to_owned(), comments: comments.to_vec() };
        self.0.known.borrow_mut().insert(thread, typed.clone());
        self.0.disk.keep(thread, typed);
    }

    pub(crate) fn keep_now(&self, thread: SendId, typed: SavedDraft) {
        self.0.disk.write_now(thread, &typed);
        self.0.known.borrow_mut().insert(thread, typed);
    }

    /// What is due is written now, for an app that ends without dropping the drafts.
    pub(crate) fn flush(&self) {
        self.0.disk.write_due();
    }

    pub(crate) fn forget(&self, thread: SendId) {
        self.keep_now(thread, SavedDraft::default());
        self.0.known.borrow_mut().remove(&thread);
    }
}

impl Drop for Local {
    fn drop(&mut self) {
        self.disk.write_due();
        self.disk.due().ended = true;
        self.disk.changed.notify_one();
    }
}

impl Disk {
    fn due(&self) -> MutexGuard<'_, Due> {
        held(&self.due)
    }

    fn writing(&self) -> MutexGuard<'_, ()> {
        held(&self.writing)
    }

    fn keep(&self, thread: SendId, typed: SavedDraft) {
        let replaced = self.due().draft.replace((thread, typed, Instant::now() + PAUSE));
        // A thread waiting for an earlier pause finds this one when it wakes, so a keystroke wakes it only from idle.
        if replaced.is_none() {
            self.changed.notify_one();
        }
        // Only one draft waits for a pause, so another thread's is written as this one's begins to wait.
        if let Some((other, typed, _)) = replaced.filter(|(other, ..)| *other != thread) {
            let _writing = self.writing();
            self.write(other, &typed);
        }
    }

    fn write_now(&self, thread: SendId, typed: &SavedDraft) {
        let _writing = self.writing();
        self.due().draft.take_if(|(due, ..)| *due == thread);
        self.write(thread, typed);
    }

    fn write_due(&self) {
        let _writing = self.writing();
        let due = self.due().draft.take();
        if let Some((thread, typed, _)) = due {
            self.write(thread, &typed);
        }
    }

    fn read(&self, thread: SendId) -> SavedDraft {
        let _writing = self.writing();
        if let Some((_, typed, _)) = self.due().draft.as_ref().filter(|(due, ..)| *due == thread) {
            return typed.clone();
        }
        let read = |suffix: &str| {
            let path = self.folder.as_ref()?.join(format!("{thread}{suffix}"));
            std::fs::read_to_string(path).ok()
        };
        let text = read("").unwrap_or_default();
        let comments = read(COMMENTS).and_then(|json| serde_json::from_str(&json).ok()).unwrap_or_default();
        SavedDraft { text, comments }
    }

    /// The library's thread, until the app is done with the drafts.
    fn write_at_pauses(&self) {
        let mut due = self.due();
        while !due.ended {
            let Some(at) = due.draft.as_ref().map(|(.., at)| *at) else {
                due = self.changed.wait(due).unwrap_or_else(PoisonError::into_inner);
                continue;
            };
            let now = Instant::now();
            if now < at {
                due = self.changed.wait_timeout(due, at - now).unwrap_or_else(PoisonError::into_inner).0;
                continue;
            }
            drop(due);
            self.write_paused();
            due = self.due();
        }
    }

    /// Typing may have begun again since the pause was found.
    fn write_paused(&self) {
        let _writing = self.writing();
        let paused = self.due().draft.take_if(|(.., at)| *at <= Instant::now());
        if let Some((thread, typed, _)) = paused {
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
        let next = self.next.fetch_add(1, Ordering::Relaxed);
        let incoming = folder.join(format!("{INCOMING}{}-{next}", std::process::id()));
        if write_whole(folder, &incoming, &path, text).is_err() {
            let _ = std::fs::remove_file(&incoming);
        }
    }
}

/// Nothing that holds these leaves what they guard half changed, so a poisoned lock still guards a whole value.
fn held<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(PoisonError::into_inner)
}
