//! The terminals open in a thread's folder. None is written to the thread's file, since a terminal runs only while
//! the daemon does.

use super::Thread;
use super::log::Shown;
use crate::terminal::Update;
use lithium_protocol::{TerminalId, TerminalNumber};
use std::collections::HashMap;

/// An old shell can report its end after the replacement of the same number has started.
#[derive(Default)]
pub(super) struct TerminalsState {
    running: HashMap<TerminalNumber, TerminalId>,
    /// Terminal numbers are reused. A restart approved for an old shell does not cover its replacement.
    starts: u64,
}

/// The thread as its terminals reach it.
pub(crate) struct Terminals<'a>(pub(super) &'a Thread);

impl Terminals<'_> {
    pub(crate) fn starts(&self) -> u64 {
        self.0.record.peek().terminals.starts
    }

    pub(crate) fn update(&self, number: TerminalNumber, update: Update) {
        let state = &mut *self.0.record.peek();
        let terminals = &mut state.terminals;
        let (running, activity) = match update {
            Update::Started(id) => {
                terminals.starts += 1;
                terminals.running.insert(number, id);
                (true, None)
            }
            Update::Activity(id, activity) if terminals.running.get(&number) == Some(&id) => (true, Some(activity)),
            Update::Ended(id, activity) if terminals.running.get(&number) == Some(&id) => {
                terminals.running.remove(&number);
                (false, Some(activity))
            }
            _ => return,
        };
        let activity = activity.filter(|a| a != &Default::default());
        let thread = state.log.thread();
        if thread.terminals.contains(&number) != running || thread.reports(number) != activity.as_ref() {
            state.log.show(Shown::Terminal { number, running, activity });
        }
    }
}
