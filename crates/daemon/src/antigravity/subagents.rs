//! Antigravity opens a subagent no session of its own and says nothing more of it but its failure to start; what it
//! runs streams as calls of its parent's session. So a subagent runs until the turn that started it ends, which
//! Antigravity holds open while its subagents work, and ends as that turn does.

use crate::subagents::{NewSubagent, Subagent, Subagents};
use lithium_protocol::TaskStatus;
use serde::Deserialize;
use std::collections::HashMap;

const TITLES: &[&str] = &[
    "Running start_subagent",
    "Run start_subagent?",
    "Running invoke_subagent",
    "Run invoke_subagent?",
    "Run invoke_subagent",
];

const UNSAID: &str = "Antigravity subagent batch";

const FAILED: &str = "Antigravity said this subagent failed, without saying why.";

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Launch {
    pub title: String,
    pub prompt: String,
}

pub(crate) fn launch(
    title: &str,
    kind: Option<&str>,
    mcp: bool,
    input: Option<&str>,
    output: Option<&str>,
) -> Option<Launch> {
    if kind.is_some_and(|kind| kind != "other") || mcp || !TITLES.contains(&title) {
        return None;
    }
    let roles = input.and_then(|input| serde_json::from_str::<Launched>(input).ok()).and_then(Launched::roles);
    Some(match roles.as_deref() {
        Some([only]) => Launch { title: only.role.clone(), prompt: only.prompt.clone() },
        Some(roles) => Launch {
            title: roles.iter().map(|role| role.role.as_str()).collect::<Vec<_>>().join(", "),
            prompt: roles.iter().map(|role| format!("{}\n{}", role.role, role.prompt)).collect::<Vec<_>>().join("\n\n"),
        },
        None => Launch { title: UNSAID.to_owned(), prompt: output.unwrap_or(title).to_owned() },
    })
}

/// A batch, as releases before 1.5 send, or one subagent, as 1.5 does.
#[derive(Deserialize)]
#[serde(untagged)]
enum Launched {
    Batch {
        #[serde(rename = "Subagents")]
        subagents: Vec<Role>,
    },
    One(Role),
}

impl Launched {
    fn roles(self) -> Option<Vec<Role>> {
        match self {
            Launched::Batch { subagents } => Some(subagents).filter(|subagents| !subagents.is_empty()),
            Launched::One(role) => Some(vec![role]),
        }
    }
}

#[derive(Deserialize)]
struct Role {
    #[serde(rename = "Role")]
    role: String,
    #[serde(rename = "Prompt")]
    prompt: String,
}

pub(super) struct Natives {
    told: Subagents,
    /// By the id of the call that started it.
    running: HashMap<String, Subagent>,
    stopped: bool,
}

impl Natives {
    pub(super) fn new(told: Subagents) -> Self {
        Self { told, running: HashMap::new(), stopped: false }
    }

    pub(super) fn start(&mut self, call: String, launch: Launch) {
        let Launch { title, prompt } = launch;
        // Antigravity names no model for them.
        let started = NewSubagent { call: call.clone(), native: call.clone(), title, prompt, model: None, stops: None };
        let subagent = self.told.start(started);
        self.running.insert(call, subagent);
    }

    pub(super) fn failed(&mut self, call: &str, why: Option<String>) {
        if let Some(subagent) = self.running.remove(call) {
            subagent.end(TaskStatus::Failed, why.unwrap_or_else(|| FAILED.to_owned()), false);
        }
    }

    /// Every subagent yet to end then ends stopped, however the turn ends: Antigravity may end the turn as if nothing
    /// happened, or never answer, so that the daemon ends the turn without it, dropping these.
    pub(super) fn stop(&mut self) {
        self.stopped = true;
    }

    pub(super) fn end(&mut self, status: TaskStatus, why: &str) {
        let status = if self.stopped { TaskStatus::Interrupted } else { status };
        let result = if status == TaskStatus::Failed { why } else { "" };
        for (_, subagent) in self.running.drain() {
            subagent.end(status, result.to_owned(), false);
        }
    }
}

impl Drop for Natives {
    fn drop(&mut self) {
        // Those of a turn the user did not stop end failed as their handles drop, as any the agent stops telling of.
        if self.stopped {
            self.end(TaskStatus::Interrupted, "");
        }
    }
}
