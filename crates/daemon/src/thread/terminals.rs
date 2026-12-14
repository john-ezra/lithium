//! The terminals open in a thread's folder. None is written to the thread's file, since a terminal runs only while
//! the daemon does.

use super::Thread;
use super::log::Shown;
use lithium_protocol::TerminalNumber;
use std::collections::HashMap;

/// Of each number, the terminals that said they run and have yet to say they ended.
#[derive(Default)]
pub(super) struct TerminalsState {
    running: HashMap<TerminalNumber, usize>,
    /// Terminal numbers are reused. A restart approved for an old shell does not cover its replacement.
    starts: u64,
}

/// The thread as its terminals reach it.
pub(crate) struct Terminals<'a>(pub(super) &'a Thread);

impl Terminals<'_> {
    pub(crate) fn starts(&self) -> u64 {
        self.0.record.peek().terminals.starts
    }

    /// A terminal may say it has ended after the next of its number has begun, so the thread counts those of each
    /// number that run.
    pub(crate) fn running(&self, number: TerminalNumber, running: bool) {
        let state = &mut *self.0.record.peek();
        if running {
            state.terminals.starts += 1;
        }
        let count = state.terminals.running.entry(number).or_default();
        *count = if running { *count + 1 } else { count.saturating_sub(1) };
        let running = *count > 0;
        if !running {
            state.terminals.running.remove(&number);
        }
        if state.log.thread().terminals.contains(&number) != running {
            state.log.show(Shown::Terminal { number, running });
        }
    }
}
