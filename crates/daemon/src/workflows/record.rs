//! What a run goes on from after a restart, or once the user resumes one that failed: its script and every answer that
//! script was given, each in the thread's file before the script sees it. The script runs again from its top, is given
//! the answers on record, and asks for what it had not been answered. Only the daemon reads these lines.

use super::script::{Answer, Call};
use lithium_protocol::{ItemId, SendId};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;

/// What one workflow hands another beside the text: plain data by name, for the scripts alone.
pub(crate) type Values = Map<String, Value>;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type")]
pub(crate) enum RunLine {
    #[serde(rename = "workflow_given")]
    Given(Given),
    #[serde(rename = "workflow_begun")]
    Begun(Begun),
    #[serde(rename = "workflow_answered")]
    Answered(Answered),
    #[serde(rename = "workflow_handed_in")]
    HandedIn(HandedIn),
    #[serde(rename = "workflow_ended")]
    Ended(RunEnd),
    #[serde(rename = "workflow_resumed")]
    Resumed(Resumed),
}

/// The values another workflow gives the run that `message` is to begin, in the file no later than the message is, which
/// holds its task. The run has them in its [`Begun`] from there.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Given {
    pub(crate) message: SendId,
    pub(crate) values: Values,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Begun {
    pub(crate) workflow: String,
    /// The message that began the run, with where each file attached to it is kept.
    pub(crate) task: String,
    /// None where no workflow started the run, or one that gave it none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) values: Option<Values>,
    pub(crate) steps: Vec<String>,
    /// As the workflow was when the run began, whatever becomes of it since.
    pub(crate) script: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Answered {
    /// Which of the script's calls, counting from 1 in the order it makes them. It is a path and not one number so that
    /// calls made at once, in branches of their own, can each have a place that does not depend on which ends first.
    pub(crate) at: Vec<u32>,
    /// Tells whether the script asks for the same thing again.
    pub(crate) asked: String,
    pub(crate) answer: Answer,
}

/// An answer Lithium took from an agent, in the shape the call asked for, before the agent's turn ended. The last of an
/// attempt stands.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct HandedIn {
    /// As in [`Answered`], of the call that asked.
    pub(crate) at: Vec<u32>,
    /// Which message to the agent it answers, as the run numbers those of one call.
    pub(crate) attempt: u32,
    pub(crate) answer: Value,
}

/// How a run that did not fail ended, written before its turn ends. Whoever started the run goes by this, and never by
/// what the run said.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct RunEnd {
    /// What the script's function returned, as it returned it. None where it returned nothing, or stopped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) result: Option<String>,
    /// What it returned after that, which only a workflow that started the run is given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) values: Option<Values>,
    /// The reason the script gave for stopping.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) stopped: Option<String>,
}

impl RunEnd {
    /// In words, where there are any: its result, or that it stopped and why.
    pub(crate) fn told(&self) -> Option<String> {
        match &self.stopped {
            Some(reason) => Some(format!("The workflow stopped: {reason}")),
            None => self.result.clone().filter(|result| !result.trim().is_empty()),
        }
    }
}

/// That the run that failed last in the thread goes on, in the turn about to open. What is recorded after it is of that
/// run still.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Resumed {
    /// As the run goes on: the message it began with, and the workflow as it is by now.
    pub(crate) begun: Begun,
    /// The calls made again, by their places. What these were answered, and what came after them on the same path, no
    /// longer stands.
    pub(crate) again: Vec<Vec<u32>>,
}

/// A run as far as it got.
#[derive(Clone, Debug)]
pub(crate) struct RecordedRun {
    pub(crate) begun: Begun,
    /// In the order the script was given them.
    pub(crate) answers: Vec<Answered>,
    /// By the call and the attempt.
    pub(crate) handed_in: HashMap<(Vec<u32>, u32), Value>,
    /// The items that opened the turns it failed in, oldest first.
    pub(crate) failed_in: Vec<ItemId>,
    /// The calls made again since, oldest first.
    pub(crate) earlier: Vec<Earlier>,
}

/// A call of a run that failed, whose answer no longer stands.
#[derive(Clone, Debug)]
pub(crate) struct Earlier {
    /// The items that opened the turns the run had failed in by then, oldest first. It was made in one of them.
    pub(crate) turns: Vec<ItemId>,
    pub(crate) at: Vec<u32>,
    pub(crate) asked: String,
}

impl RecordedRun {
    pub(crate) fn new(begun: Begun) -> Self {
        Self { begun, answers: Vec::new(), handed_in: HashMap::new(), failed_in: Vec::new(), earlier: Vec::new() }
    }

    /// `turn` names the turn it failed in.
    pub(crate) fn resume(&mut self, Resumed { begun, again }: Resumed, turn: ItemId) {
        self.begun = begun;
        self.failed_in.push(turn);
        // An answer that stands holds what was handed in for it, and the others are asked for anew.
        self.handed_in.clear();
        let fell = self.answers.extract_if(.., |answered| again.iter().any(|call| is_from(&answered.at, call)));
        self.earlier.extend(fell.map(|Answered { at, asked, .. }| Earlier {
            turns: self.failed_in.clone(),
            at,
            asked,
        }));
    }
}

pub(super) fn digest(call: &Call) -> String {
    let asked = serde_json::to_vec(call).expect("a call is plain data");
    Sha256::digest(asked).iter().take(16).map(|byte| format!("{byte:02x}")).collect()
}

/// Whether the call at `at` is the one at `call` or came after it on its path. A place names a call and a branch of it
/// by turns, and what another branch of the same call did is on a path of its own.
fn is_from(at: &[u32], call: &[u32]) -> bool {
    match at.iter().zip(call).position(|(at, call)| at != call) {
        Some(apart) => apart % 2 == 0 && at[apart] > call[apart],
        None => at.len() >= call.len(),
    }
}
