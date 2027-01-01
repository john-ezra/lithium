use crate::SendId;
use serde::{Deserialize, Serialize};

/// In characters, of a workflow's script.
pub const WORKFLOW_SCRIPT_MOST: usize = 100_000;

/// A workflow as its project lists it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Workflow {
    pub id: SendId,
    /// Numbered where an older one of the project declares the same, as two machines apart can each have made one.
    pub name: String,
    pub steps: Vec<String>,
    pub script: String,
    /// The workflow this is an earlier version of, where two machines changed it while apart and it is still there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy_of: Option<SendId>,
}

/// A workflow as the client last read it. What has changed since is left as it is, since nobody has seen what would be
/// lost.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeenWorkflow {
    pub id: SendId,
    pub script: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WorkflowAsk {
    List,
    /// What a script declares. Nothing is kept, and the function it gives `workflow` is not run.
    Check {
        script: String,
    },
    /// Refused where the project has a workflow of the name the script declares, unless `replaces` is one.
    Import {
        script: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        replaces: Option<SeenWorkflow>,
    },
    /// A run already started keeps its script.
    Remove {
        workflow: SeenWorkflow,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WorkflowAnswer {
    /// The project's workflows as they then stand, oldest first.
    Listed { workflows: Vec<Workflow> },
    /// Answers [`WorkflowAsk::Check`]. `namesakes` are the project's workflows that declare the same name.
    Declares { name: String, steps: Vec<String>, namesakes: Vec<SendId> },
}
