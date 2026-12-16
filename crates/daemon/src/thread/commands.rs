//! The background commands of the agents' programs, as the thread shows them. None is written to the thread's file, as
//! they run only while the program does.

use super::Thread;
use super::log::{Log, Shown};
use lithium_protocol::BackgroundCommand;
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct CommandsState {
    /// By the agent whose program runs them: one the thread went on from may have left some running.
    agents: BTreeMap<String, Commanded>,
}

#[derive(Default)]
struct Commanded {
    /// As the thread shows them.
    commands: Vec<BackgroundCommand>,
    /// The commands the agent waits for that its program stopped listing while the agent was in no turn. They are shown
    /// still, since the agent is woken to their end only as its next turn begins.
    ended: Vec<String>,
}

impl CommandsState {
    fn tell(&self, log: &mut Log) {
        let shown: Vec<BackgroundCommand> =
            self.agents.values().flat_map(|commanded| &commanded.commands).cloned().collect();
        if log.thread().commands != shown {
            log.show(Shown::Commands(shown));
        }
    }

    /// One the agent waits for is waited for while it is among them, and stays shown past them until the agent's next
    /// turn begins, where it is in none.
    pub(super) fn show(&mut self, log: &mut Log, agent: &str, mut commands: Vec<BackgroundCommand>, idle: bool) {
        let commanded = self.agents.entry(agent.to_owned()).or_default();
        let (mut shown, mut ended) = (Vec::new(), Vec::new());
        for was in commanded.commands.iter().filter(|was| was.awaited) {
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
        *commanded = Commanded { commands: shown, ended };
        self.tell(log);
    }

    pub(super) fn end(&mut self, log: &mut Log, agent: &str) {
        self.agents.remove(agent);
        self.tell(log);
    }

    /// Those of `ids` that can be waited for, which are now waited for or not as `awaited` says.
    pub(super) fn wait_for(&mut self, log: &mut Log, ids: &[String], awaited: bool) -> Vec<String> {
        let mut matched = Vec::new();
        for Commanded { commands, ended } in self.agents.values_mut() {
            for command in commands.iter_mut() {
                if let Some(id) = command.id.as_ref().filter(|id| ids.contains(id)) {
                    command.awaited = awaited;
                    matched.push(id.clone());
                }
            }
            if !awaited {
                // One shown past its end was shown only because it was waited for.
                let went = |id: &String| matched.contains(id) && ended.contains(id);
                commands.retain(|command| !command.id.as_ref().is_some_and(went));
                ended.retain(|id| !matched.contains(id));
            }
        }
        self.tell(log);
        matched
    }

    /// The agent is woken to the end of those shown past it as its turn begins, so they go.
    pub(super) fn turn_began(&mut self, log: &mut Log) {
        if let Some(Commanded { commands, ended }) = self.agents.get_mut(&log.thread().agent) {
            let ended = std::mem::take(ended);
            commands.retain(|command| !command.id.as_ref().is_some_and(|id| ended.contains(id)));
            self.tell(log);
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
