//! The answers that runs wait for their agents to hand in, each from its agent's tool call to the step that asked. An
//! agent hands in to the daemon of its own machine. Where its run is on another, that run's daemon asks this one for
//! what the agent hands in, and says how each answer fared.

use super::elsewhere;
use crate::daemon::Daemon;
use lithium_protocol::{SendId, ThreadId};
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::sync::{mpsc, oneshot};

const NOT_ASKED: &str = "No step of a workflow waits for an answer from this thread now, so nothing was handed in.";

#[derive(Clone, Default)]
pub(super) struct Awaited(Arc<Mutex<Waits>>);

#[derive(Default)]
struct Waits {
    wanted: Vec<Wanted>,
    /// What a run on another machine was given and has yet to say how it fared, by the message the run asks under. Its
    /// agent waits to hear.
    given: HashMap<SendId, HandedIn>,
}

struct Wanted {
    from: From,
    to: mpsc::UnboundedSender<HandedIn>,
}

/// Whose answer is waited for.
#[derive(Clone, PartialEq, Eq)]
enum From {
    Agent {
        run: ThreadId,
        agent: Agent,
    },
    /// The thread here that a run on another machine sent the message so named. That run's daemon waits here for it.
    Sent(SendId),
}

/// An agent of a run on this machine.
#[derive(Clone, PartialEq, Eq)]
pub(super) enum Agent {
    Started(ThreadId),
    /// One that is about to start, by the request its task is to have. It may hand in before its starting is over.
    Starting(String),
}

pub(super) struct HandedIn {
    pub(super) answer: Map<String, Value>,
    /// Whether the step took it, or why not, in words for the agent.
    pub(super) told: oneshot::Sender<Result<(), String>>,
}

/// What an agent hands in to a step, from here on.
pub(super) enum Awaiting {
    Here(Waiting),
    /// The agent is on another machine, whose daemon is asked for what it hands in there.
    Elsewhere(Box<elsewhere::Answers>),
}

impl Awaiting {
    /// `None` once no more can be handed in.
    pub(super) async fn next(&mut self) -> Option<HandedIn> {
        match self {
            Self::Here(waiting) => waiting.answers.recv().await,
            Self::Elsewhere(answers) => Some(answers.next().await),
        }
    }
}

/// Nothing more is handed in once this is dropped.
pub(super) struct Waiting {
    awaited: Awaited,
    answers: mpsc::UnboundedReceiver<HandedIn>,
}

impl Awaited {
    fn lock(&self) -> MutexGuard<'_, Waits> {
        self.0.lock().expect("an answer wanted is only added and removed")
    }

    pub(super) fn wait_for(&self, run: ThreadId, agent: Agent) -> Awaiting {
        Awaiting::Here(self.wait(From::Agent { run, agent }))
    }

    /// Whoever waited for the same before waits no longer: a run that asks again has lost the link it asked by, which
    /// this machine may not know yet.
    fn wait(&self, from: From) -> Waiting {
        let (to, answers) = mpsc::unbounded_channel();
        let mut waits = self.lock();
        waits.wanted.retain(|wanted| wanted.from != from);
        waits.wanted.push(Wanted { from, to });
        Waiting { awaited: self.clone(), answers }
    }

    /// Returns once the step has taken the answer, which is then on record. The error is in words for the agent.
    pub(super) async fn hand_in(
        &self,
        daemon: &Daemon,
        agent: ThreadId,
        answer: Map<String, Value>,
    ) -> Result<(), String> {
        let to = self.step_of(daemon, agent).ok_or(NOT_ASKED)?;
        let (told, heard) = oneshot::channel();
        to.send(HandedIn { answer, told }).map_err(|_| NOT_ASKED)?;
        heard.await.unwrap_or_else(|_| Err(NOT_ASKED.to_owned()))
    }

    fn step_of(&self, daemon: &Daemon, agent: ThreadId) -> Option<mpsc::UnboundedSender<HandedIn>> {
        let thread = daemon.thread(agent)?;
        let Some(from) = thread.delegated_from() else {
            // No thread here started it. A run on another machine may have, and is known by a message it sent.
            let sent = |wanted: &Wanted| match wanted.from {
                From::Sent(message) => Some((message, wanted.to.clone())),
                From::Agent { .. } => None,
            };
            let asked: Vec<_> = self.lock().wanted.iter().filter_map(sent).collect();
            let holds = |message| thread.read(|thread| thread.holds(message)).unwrap_or(false);
            // The one asked for last: a thread asked again holds its earlier messages too, and a run that went through
            // them again after its daemon restarted may be known to wait under one of those for a moment yet.
            return asked.into_iter().rev().find(|(message, _)| holds(*message)).map(|(_, to)| to);
        };
        let run = daemon.thread(from.thread)?;
        let task = run.tasks().open_of(None, agent).and_then(|task| run.tasks().get(task));
        let request = task.and_then(|task| task.request).map(Agent::Starting);
        let asks = |wanted: &&Wanted| match &wanted.from {
            From::Agent { run: of, agent: wanted } => {
                *of == run.id() && (*wanted == Agent::Started(agent) || Some(wanted) == request.as_ref())
            }
            From::Sent(_) => false,
        };
        self.lock().wanted.iter().find(asks).map(|wanted| wanted.to.clone())
    }

    /// For a run on another machine, which asks under the `message` it sent its agent's thread here: the next answer
    /// that thread hands in, once the agent has been told how the one given before fared, where `last` says. An
    /// answer the run was given and says nothing of is given again: its link dropped before it had it, or before it
    /// could say.
    pub(super) async fn next_for(&self, message: SendId, last: Option<Result<(), String>>) -> Map<String, Value> {
        // From before the agent hears of its last, since it may hand in another at once.
        let mut waiting = self.wait(From::Sent(message));
        let again = {
            let mut waits = self.lock();
            waits.given.retain(|_, handed| !handed.told.is_closed());
            match last {
                Some(fared) => {
                    if let Some(handed) = waits.given.remove(&message) {
                        let _ = handed.told.send(fared);
                    }
                    None
                }
                None => waits.given.get(&message).map(|handed| handed.answer.clone()),
            }
        };
        if let Some(answer) = again {
            return answer;
        }
        let Some(handed) = waiting.answers.recv().await else { return std::future::pending().await };
        let answer = handed.answer.clone();
        self.lock().given.insert(message, handed);
        answer
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        self.answers.close();
        self.awaited.lock().wanted.retain(|wanted| !wanted.to.is_closed());
    }
}
