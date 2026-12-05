//! The terminals open in a thread's folder. None is written to the thread's file, since a terminal runs only while
//! the daemon does.

use super::Thread;
use super::log::Shown;
use lithium_protocol::TerminalNumber;
use std::collections::HashMap;

/// Of each number, the terminals that said they run and have yet to say they ended.
#[derive(Default)]
pub(super) struct TerminalsState(HashMap<TerminalNumber, usize>);

/// The thread as its terminals reach it.
pub(crate) struct Terminals<'a>(pub(super) &'a Thread);

impl Terminals<'_> {
    /// A terminal may say it has ended after the next of its number has begun, so the thread counts those of each
    /// number that run.
    pub(crate) fn running(&self, number: TerminalNumber, running: bool) {
        let state = &mut *self.0.record.peek();
        let count = state.terminals.0.entry(number).or_default();
        *count = if running { *count + 1 } else { count.saturating_sub(1) };
        let running = *count > 0;
        if !running {
            state.terminals.0.remove(&number);
        }
        if state.log.thread().terminals.contains(&number) != running {
            state.log.show(Shown::Terminal { number, running });
        }
    }
}
