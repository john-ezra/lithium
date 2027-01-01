//! The answers that runs wait for their agents to hand in, each from its agent's tool call to the step that asked.

use crate::daemon::Daemon;
use lithium_protocol::ThreadId;
use serde_json::{Map, Value};
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::sync::{mpsc, oneshot};

const NOT_ASKED: &str = "No step of a workflow waits for an answer from this thread now, so nothing was handed in.";

#[derive(Clone, Default)]
pub(super) struct Awaited(Arc<Mutex<Vec<Wanted>>>);

struct Wanted {
    run: ThreadId,
    agent: Agent,
    to: mpsc::UnboundedSender<HandedIn>,
}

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

/// Nothing more is handed in once this is dropped.
pub(super) struct Awaiting {
    awaited: Awaited,
    pub(super) answers: mpsc::UnboundedReceiver<HandedIn>,
}

impl Awaited {
    fn lock(&self) -> MutexGuard<'_, Vec<Wanted>> {
        self.0.lock().expect("an answer wanted is only added and removed")
    }

    pub(super) fn wait_for(&self, run: ThreadId, agent: Agent) -> Awaiting {
        let (to, answers) = mpsc::unbounded_channel();
        self.lock().push(Wanted { run, agent, to });
        Awaiting { awaited: self.clone(), answers }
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
        let run = daemon.thread(daemon.thread(agent)?.delegated_from()?.thread)?;
        let task = run.tasks().open_of(None, agent).and_then(|task| run.tasks().get(task));
        let request = task.and_then(|task| task.request).map(Agent::Starting);
        let asks = |wanted: &&Wanted| {
            wanted.run == run.id() && (wanted.agent == Agent::Started(agent) || Some(&wanted.agent) == request.as_ref())
        };
        self.lock().iter().find(asks).map(|wanted| wanted.to.clone())
    }
}

impl Drop for Awaiting {
    fn drop(&mut self) {
        self.answers.close();
        self.awaited.lock().retain(|wanted| !wanted.to.is_closed());
    }
}
