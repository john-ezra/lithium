//! Antigravity's subagents, as its session's updates tell of them, read as T3 Code reads them. Antigravity starts one
//! by a call of its subagent tool, `invoke_subagent`, or `start_subagent` before release 1.5, whose input names the
//! role and the prompt of each subagent it starts, and which completes once they have started. The subagent then runs
//! inside Antigravity, which opens it no session of its own and says nothing more of it but its failure, if it fails
//! to start; what it runs streams as calls of its parent's session, which shows them, as T3 Code's does. So, as T3 Code
//! holds one, a subagent runs until the turn that started it ends, which Antigravity holds open while its subagents
//! work, and ends as that turn does: done where it ended well, which T3 Code calls idle, failed where it failed, and
//! stopped where the user stopped it, however the turn then ends.

use crate::subagents::{Started, Subagent, Subagents};
use lithium_protocol::TaskStatus;
use serde::Deserialize;
use std::collections::HashMap;

/// The titles Antigravity gives a call of its subagent tool, as T3 Code knows them: running, asking to run, and run
/// without asking, as Antigravity 1.5 runs it.
const TITLES: &[&str] = &[
    "Running start_subagent",
    "Run start_subagent?",
    "Running invoke_subagent",
    "Run invoke_subagent?",
    "Run invoke_subagent",
];

/// What a launch whose input does not say its subagents is titled, as T3 Code titles it.
const UNSAID: &str = "Antigravity subagent batch";

/// Why a subagent failed that Antigravity said failed without saying why.
const FAILED: &str = "Antigravity said this subagent failed, without saying why.";

/// The subagents a call of Antigravity's subagent tool starts, as one task, as T3 Code makes it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Launch {
    pub title: String,
    pub prompt: String,
}

/// The launch the call titled `title`, of the kind `kind`, through the tool server of another unless `mcp` is false,
/// that was given `input`, the JSON Antigravity wrote, and returned `output`, makes, as T3 Code tells one: a call of
/// the subagent tool by its title, of no kind but other and not a tool of another's server, its subagents' roles its
/// title and their prompts its prompt; or none for any other call.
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

/// The input of a call of the subagent tool: a batch, as releases before 1.5 send, or one subagent, as 1.5 does.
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

/// The subagents one turn's calls started, until the turn ends.
pub(super) struct Natives {
    told: Subagents,
    /// Each that has yet to end, by the id of the call that started it.
    running: HashMap<String, Subagent>,
    /// Whether the user stopped the turn.
    stopped: bool,
}

impl Natives {
    pub(super) fn new(told: Subagents) -> Self {
        Self { told, running: HashMap::new(), stopped: false }
    }

    /// Tells of the subagents the call `call` started as `launch` says, as one task.
    pub(super) fn start(&mut self, call: String, launch: Launch) {
        let Launch { title, prompt } = launch;
        // As T3 Code offers no stop for Antigravity's subagents, and Antigravity names no model for them.
        let started = Started { call: call.clone(), native: call.clone(), title, prompt, model: None, stops: None };
        let subagent = self.told.start(started);
        self.running.insert(call, subagent);
    }

    /// The subagents the call `call` started failed, as `why` says, if it says.
    pub(super) fn failed(&mut self, call: &str, why: Option<String>) {
        if let Some(subagent) = self.running.remove(call) {
            subagent.end(TaskStatus::Failed, why.unwrap_or_else(|| FAILED.to_owned()), false);
        }
    }

    /// The user stopped the turn, so every subagent it started that has yet to end ends stopped, however the turn
    /// ends, as T3 Code settles them: Antigravity may end the turn as if nothing happened, or never answer, so that
    /// the daemon ends the turn without it, dropping these.
    pub(super) fn stop(&mut self) {
        self.stopped = true;
    }

    /// The turn ended as `status` says, for the reason `why` where it failed, and so does every subagent it started
    /// that has yet to end, as T3 Code ends them with their turn.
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
