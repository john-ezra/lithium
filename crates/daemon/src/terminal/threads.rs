//! The terminals the threads keep: of each number, a thread's last, until another of the number is opened, it is
//! closed, or the thread is archived or deleted.

use super::{Feed, Histories, Terminal, TerminalFollower, Terminals};
use crate::thread::Thread;
use lithium_protocol::{TerminalId, TerminalNumber, TerminalSize, ThreadId};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

pub(crate) enum TerminalOpening {
    Terminal(TerminalFollower, Feed),
    Ended,
    Failed(String),
}

/// Each terminal ends as it is dropped.
pub(crate) struct ThreadTerminals {
    terminals: Terminals,
    histories: Histories,
    kept: Mutex<HashMap<ThreadId, BTreeMap<TerminalNumber, Terminal>>>,
}

impl Drop for ThreadTerminals {
    fn drop(&mut self) {
        // Dropping the table ends the shells, possibly before the store closes and Terminals::stop runs.
        // Their relays must already know to keep history for the restart.
        self.terminals.groups.begin_stop();
    }
}

impl ThreadTerminals {
    pub(crate) fn new(terminals: Terminals, histories: Histories) -> Self {
        Self { terminals, histories, kept: Mutex::default() }
    }

    pub(crate) fn private(
        &self,
        command: tokio::process::Command,
    ) -> std::io::Result<(super::PrivateInput, super::PrivateTerminal)> {
        super::PrivateTerminal::start(&self.terminals, command)
    }

    /// One started where none of the number is kept takes up the history of the last, as after the daemon restarts;
    /// one started in place of one that ended starts with none. `None` once the thread is deleted.
    pub(crate) fn open(
        &self,
        thread: &Arc<Thread>,
        number: TerminalNumber,
        size: TerminalSize,
    ) -> Option<TerminalOpening> {
        let id = thread.id();
        let mut kept = self.lock();
        // Under the lock, so that no terminal is kept for a thread after its deletion forgot its terminals.
        thread.glance(|_| ())?;
        let terminals = kept.entry(id).or_default();
        if terminals.get(&number).is_some_and(Terminal::ended)
            && let Some(ended) = terminals.remove(&number)
        {
            ended.forget();
        }
        if let Some(terminal) = terminals.get(&number) {
            let (following, feed) = terminal.open(size);
            return Some(TerminalOpening::Terminal(following, feed));
        }
        let folder = thread.folder();
        // Weak, so that the terminal does not keep a deleted thread.
        let thread = Arc::downgrade(thread);
        let told = move |update| {
            if let Some(thread) = thread.upgrade() {
                thread.terminals().update(number, update);
            }
        };
        Some(match self.terminals.start(id, Path::new(&folder), size, self.histories.of(id, number), told) {
            Ok(terminal) => {
                let (following, feed) = terminals.entry(number).or_insert(terminal).open(size);
                TerminalOpening::Terminal(following, feed)
            }
            Err(error) => TerminalOpening::Failed(format!("cannot start a shell in {folder}: {error}")),
        })
    }

    /// Starts none. One the thread keeps nothing of has ended.
    pub(crate) fn follow(
        &self,
        thread: ThreadId,
        number: TerminalNumber,
        terminal: TerminalId,
        size: TerminalSize,
    ) -> TerminalOpening {
        let kept = self.lock();
        let found = kept.get(&thread).and_then(|terminals| terminals.get(&number)).filter(|kept| kept.id() == terminal);
        match found.filter(|kept| !kept.ended()) {
            Some(kept) => {
                let (following, feed) = kept.follow(size);
                TerminalOpening::Terminal(following, feed)
            }
            None => TerminalOpening::Ended,
        }
    }

    /// Dropped, the terminal begins to end. Its followers are told, and the thread once every process in the shell's
    /// session has ended. Its history goes from disk, kept by a terminal that ran or by one before the daemon restarted.
    pub(crate) fn close(&self, thread: ThreadId, number: TerminalNumber) {
        match self.lock().get_mut(&thread).and_then(|terminals| terminals.remove(&number)) {
            Some(terminal) => terminal.forget(),
            None => self.histories.of(thread, number).remove(),
        }
    }

    /// For a thread archived or deleted: each of its terminals ends, and every history it kept goes.
    pub(crate) fn forget_thread(&self, thread: ThreadId) {
        let ended = self.lock().remove(&thread);
        ended.iter().flat_map(BTreeMap::values).for_each(Terminal::forget);
        drop(ended);
        self.histories.remove_thread(thread);
    }

    /// Ends once every process the thread's terminals started has.
    pub(crate) fn end_all_of(&self, thread: ThreadId) -> impl Future<Output = bool> + Send + 'static {
        let terminals = self.terminals.clone();
        async move { terminals.end_all_of(thread).await }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<ThreadId, BTreeMap<TerminalNumber, Terminal>>> {
        // Nothing panics while the lock is held, so it is never poisoned.
        self.kept.lock().expect("the kept terminals are consistent")
    }
}
