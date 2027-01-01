//! What a run goes on from after a restart: the script it started with and every answer that script was given, each in
//! the thread's file before the script sees it. The script runs again from its top, is given the answers on record, and
//! asks for what it had not been answered. Only the daemon reads these lines.

use super::script::{Answer, Call};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, VecDeque};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type")]
pub(crate) enum RunLine {
    #[serde(rename = "workflow_begun")]
    Begun(Begun),
    #[serde(rename = "workflow_answered")]
    Answered(Answered),
    #[serde(rename = "workflow_handed_in")]
    HandedIn(HandedIn),
    #[serde(rename = "workflow_ended")]
    Ended(RunEnd),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Begun {
    pub(crate) workflow: String,
    /// The message that began the run, with where each file attached to it is kept.
    pub(crate) task: String,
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

/// A run the daemon stopped in the middle of.
#[derive(Debug)]
pub(crate) struct RecordedRun {
    pub(crate) begun: Begun,
    pub(crate) answers: VecDeque<Answered>,
    /// By the call and the attempt.
    pub(crate) handed_in: HashMap<(Vec<u32>, u32), Value>,
}

impl RecordedRun {
    pub(crate) fn new(begun: Begun) -> Self {
        Self { begun, answers: VecDeque::new(), handed_in: HashMap::new() }
    }
}

pub(super) fn digest(call: &Call) -> String {
    let asked = serde_json::to_vec(call).expect("a call is plain data");
    Sha256::digest(asked).iter().take(16).map(|byte| format!("{byte:02x}")).collect()
}
