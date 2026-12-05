//! The background commands of the agent's program, as the thread shows them. None is written to the thread's file, as
//! they run only while the program does.

use super::Thread;
use super::log::{Log, Shown};
use lithium_protocol::BackgroundCommand;

#[derive(Default)]
pub(super) struct CommandsState {
    /// The commands the agent waits for that its program stopped listing while no turn ran. They are shown still, since
    /// the agent is woken to their end only as its next turn begins.
    ended: Vec<String>,
}

impl CommandsState {
    /// One the agent waits for is waited for while it is among them, and stays shown past them until the thread's next
    /// turn begins, where none runs.
    pub(super) fn show(&mut self, log: &mut Log, mut commands: Vec<BackgroundCommand>, idle: bool) {
        let (mut shown, mut ended) = (Vec::new(), Vec::new());
        for was in log.thread().commands.iter().filter(|was| was.awaited) {
            match commands.iter_mut().find(|command| command.id == was.id) {
                Some(command) => command.awaited = true,
                None if idle => {
                    ended.extend(was.id.clone());
                    shown.push(was.clone());
                }
                None => {}
            }
        }
        shown.append(&mut commands);
        self.ended = ended;
        if log.thread().commands != shown {
            log.show(Shown::Commands(shown));
        }
    }

    pub(super) fn end(&mut self, log: &mut Log) {
        self.ended.clear();
        if !log.thread().commands.is_empty() {
            log.show(Shown::Commands(Vec::new()));
        }
    }

    /// Those of `ids` that can be waited for, which are now waited for or not as `awaited` says.
    pub(super) fn wait_for(&mut self, log: &mut Log, ids: &[String], awaited: bool) -> Vec<String> {
        let (mut commands, mut matched) = (log.thread().commands.clone(), Vec::new());
        for command in &mut commands {
            if let Some(id) = command.id.as_ref().filter(|id| ids.contains(id)) {
                command.awaited = awaited;
                matched.push(id.clone());
            }
        }
        if !awaited {
            // One shown past its end was shown only because it was waited for.
            let went = |id: &String| matched.contains(id) && self.ended.contains(id);
            commands.retain(|command| !command.id.as_ref().is_some_and(went));
            self.ended.retain(|id| !matched.contains(id));
        }
        if log.thread().commands != commands {
            log.show(Shown::Commands(commands));
        }
        matched
    }

    /// The agent is woken to the end of those shown past it as the turn begins, so they go.
    pub(super) fn turn_began(&mut self, log: &mut Log) {
        let ended = std::mem::take(&mut self.ended);
        if !ended.is_empty() {
            let went = |command: &BackgroundCommand| command.id.as_ref().is_some_and(|id| ended.contains(id));
            let commands = log.thread().commands.iter().filter(|command| !went(command)).cloned().collect();
            log.show(Shown::Commands(commands));
        }
    }
}

/// The thread as those who wait on its agent's background commands reach it.
pub(crate) struct Commands<'a>(pub(super) &'a Thread);

impl Commands<'_> {
    /// Those of `ids` that can be waited for, which are now waited for or not as `awaited` says.
    pub(crate) fn wait_for(&self, ids: &[String], awaited: bool) -> Vec<String> {
        let state = &mut *self.0.record.peek();
        state.commands.wait_for(&mut state.log, ids, awaited)
    }
}
