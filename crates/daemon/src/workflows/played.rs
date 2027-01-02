//! A run's script as it stands: the steps it is in, the calls it waits on and how it ended. A run that goes on, after a
//! restart or from where it failed, has its script given every answer on record first, one at a time and in the order
//! the record has them, so it goes the same way again, and the calls it then waits on stand in the order they stood in.

use super::record::{Answered, Begun, digest};
use super::script::{Answer, Call, Called, Ending, Moved, Playing, Said};
use lithium_protocol::{Todo, TodoState, WorkflowCommand};
use std::collections::HashSet;

pub(super) struct Played {
    /// `None` until it has started, and where it cannot.
    playing: Option<Playing>,
    pub(super) steps: Vec<Todo>,
    pub(super) open: Vec<Open>,
    /// The commands the user allowed for the rest of the run, by the answers on record, each with the machine its call
    /// names.
    pub(super) allowed: HashSet<(Option<String>, WorkflowCommand)>,
    pub(super) ended: Option<Ending>,
}

/// A call that the script waits on.
pub(super) struct Open {
    pub(super) called: Called,
    pub(super) begun: bool,
}

/// The script asked for something else than the record holds.
pub(super) struct Changed;

impl Played {
    /// Nothing of it runs yet.
    pub(super) fn new(begun: &Begun) -> Self {
        let steps = begun.steps.iter().map(|step| Todo { text: step.clone(), state: TodoState::Pending }).collect();
        Self { playing: None, steps, open: Vec::new(), allowed: HashSet::new(), ended: None }
    }

    /// Starts the script `begun` holds and gives it `answers`.
    pub(super) async fn start(&mut self, begun: &Begun, answers: Vec<Answered>) -> Result<(), Changed> {
        match Playing::start(&begun.script, &begun.task, begun.values.clone()).await {
            Ok((playing, moved)) => {
                self.playing = Some(playing);
                self.hear(moved);
            }
            Err(why) => self.ended = Some(Ending::failed(why)),
        }
        for Answered { at, asked, answer } in answers {
            let same = |open: &&Open| open.called.at == at && digest(&open.called.call) == asked;
            let Some(open) = self.open.iter().find(same).filter(|_| self.ended.is_none()) else { return Err(Changed) };
            if let (Call::Run { command, machine }, Answer::Ran { allowed: true, .. }) = (&open.called.call, &answer) {
                self.allowed.insert((machine.clone(), command.clone()));
            }
            self.answer(at, answer).await;
        }
        Ok(())
    }

    /// `at` names a call the script waits on.
    pub(super) async fn answer(&mut self, at: Vec<u32>, answer: Answer) {
        self.open.retain(|open| open.called.at != at);
        if let Some(playing) = &mut self.playing {
            let moved = playing.answer(at, answer).await;
            self.hear(moved);
        }
    }

    pub(super) fn agents_at_once(&self) -> usize {
        self.playing.as_ref().map_or(0, |playing| playing.agents_at_once)
    }

    fn hear(&mut self, moved: Moved) {
        for said in moved.said {
            match said {
                Said::In(steps) => self.enter(&steps),
                Said::Called(called) => self.open.push(Open { called: *called, begun: false }),
            }
        }
        self.ended = moved.ended;
    }

    fn enter(&mut self, steps: &[String]) {
        for todo in &mut self.steps {
            if steps.contains(&todo.text) {
                todo.state = TodoState::InProgress;
            } else if todo.state == TodoState::InProgress {
                todo.state = TodoState::Done;
            }
        }
    }
}
