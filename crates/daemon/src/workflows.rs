//! A project's workflows: scripts that say which agents to start, which commands to run and when to ask the user. Code
//! walks the script, so no agent sees the list it works through. A run is a turn of a thread whose agent is
//! [`WORKFLOW_AGENT`](lithium_protocol::WORKFLOW_AGENT).

mod record;
mod runner;
mod script;

pub(crate) use record::{RecordedRun, RunLine};
pub(crate) use script::Declared;

use crate::agent::Lister;
use crate::agents::Agents;
use crate::daemon::Daemon;
use crate::store::replace;
use crate::thread::{ListChange, ListSender};
use lithium_protocol::{Model, ModelList, ProjectId, SendId, WORKFLOW_AGENT};
use runner::Runner;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use tokio::sync::watch;

/// A daemon refuses a file of another version, which it would misread.
const VERSION: u32 = 1;

/// In characters, of a script.
pub(crate) const SCRIPT_LIMIT: usize = 100_000;

pub(crate) struct Workflows {
    path: PathBuf,
    held: Mutex<WorkflowsFile>,
    list: ListSender,
    /// Once the daemon serves. A run that goes on after a restart is given to its agent before that.
    daemon: watch::Sender<Option<Weak<Daemon>>>,
}

#[derive(Clone, Serialize, Deserialize)]
struct WorkflowsFile {
    version: u32,
    /// Oldest first.
    workflows: Vec<Workflow>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Workflow {
    /// Unlike any other machine's, so that one chosen elsewhere, or deleted since, is never taken for another.
    pub(crate) id: SendId,
    pub(crate) project: ProjectId,
    /// As the script declares both, read as it was saved.
    pub(crate) name: String,
    pub(crate) steps: Vec<String>,
    pub(crate) script: String,
}

impl Workflows {
    /// A file that is there but cannot be read is left as it is, since writing over it would lose every workflow.
    pub(crate) fn open(path: PathBuf, list: ListSender) -> io::Result<Arc<Self>> {
        let held = match std::fs::read(&path) {
            Ok(bytes) => read(&bytes).map_err(|why| {
                io::Error::new(io::ErrorKind::InvalidData, format!("workflows.json cannot be read: {why}"))
            })?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                WorkflowsFile { version: VERSION, workflows: Vec::new() }
            }
            Err(error) => return Err(error),
        };
        Ok(Arc::new(Self { path, held: Mutex::new(held), list, daemon: watch::channel(None).0 }))
    }

    pub(crate) fn serve(&self, daemon: &Arc<Daemon>) {
        self.daemon.send_replace(Some(Arc::downgrade(daemon)));
    }

    async fn daemon(&self) -> Option<Arc<Daemon>> {
        let mut serving = self.daemon.subscribe();
        let daemon = serving.wait_for(Option::is_some).await.ok()?.clone();
        daemon.and_then(|daemon| daemon.upgrade())
    }

    pub(crate) fn of(&self, project: ProjectId) -> Vec<Workflow> {
        self.lock().workflows.iter().filter(|workflow| workflow.project == project).cloned().collect()
    }

    pub(crate) fn get(&self, project: ProjectId, id: SendId) -> Option<Workflow> {
        self.lock().workflows.iter().find(|workflow| workflow.id == id && workflow.project == project).cloned()
    }

    /// In place of `id` where it is given, and otherwise a new one. The error is in words for the one who wrote the
    /// script.
    pub(crate) async fn save(
        &self,
        project: ProjectId,
        id: Option<SendId>,
        script: String,
    ) -> Result<Workflow, String> {
        let Declared { name, steps } = script::declared(&script).await?;
        let new = SendId::new().map_err(|error| format!("the daemon cannot name it: {error}"))?;
        self.change(|held| {
            let taken = |other: &&Workflow| other.project == project && other.name == name && Some(other.id) != id;
            if let Some(other) = held.workflows.iter().find(taken) {
                return Err(format!(
                    "this project already has a workflow named \"{name}\", with id {}. Save with that id to replace it.",
                    other.id
                ));
            }
            let saved = Workflow { id: id.unwrap_or(new), project, name, steps, script };
            match id {
                Some(id) => {
                    let kept = held.workflows.iter_mut().find(|kept| kept.id == id && kept.project == project);
                    *kept.ok_or_else(|| no_such(id))? = saved.clone();
                }
                None => held.workflows.push(saved.clone()),
            }
            Ok(saved)
        })
    }

    pub(crate) fn delete(&self, project: ProjectId, id: SendId) -> Result<(), String> {
        self.change(|held| {
            let at = held.workflows.iter().position(|kept| kept.id == id && kept.project == project);
            held.workflows.remove(at.ok_or_else(|| no_such(id))?);
            Ok(())
        })
    }

    /// For a project removed.
    pub(crate) fn forget(&self, project: ProjectId) {
        if self.of(project).is_empty() {
            return;
        }
        let forgotten = self.change(|held| {
            held.workflows.retain(|kept| kept.project != project);
            Ok(())
        });
        if let Err(error) = forgotten {
            eprintln!("lithiumd: the workflows of a removed project cannot be removed: {error}");
        }
    }

    /// Where `change` refuses or the file cannot keep the workflows, nothing changes. Every client is told of the rest.
    fn change<T>(&self, change: impl FnOnce(&mut WorkflowsFile) -> Result<T, String>) -> Result<T, String> {
        let mut held = self.lock();
        let mut changed = held.clone();
        let outcome = change(&mut changed)?;
        let bytes = serde_json::to_vec(&changed).map_err(|error| error.to_string())?;
        replace(&self.path, &bytes).map_err(|error| format!("the daemon cannot keep the workflows: {error}"))?;
        *held = changed;
        self.list.send(ListChange::Models(WORKFLOW_AGENT.to_owned(), listed(&held)));
        Ok(outcome)
    }

    fn lock(&self) -> MutexGuard<'_, WorkflowsFile> {
        self.held.lock().expect("the workflows are consistent")
    }
}

fn read(bytes: &[u8]) -> Result<WorkflowsFile, String> {
    let held: WorkflowsFile = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
    match held.version {
        VERSION => Ok(held),
        other => Err(format!("it is of version {other}, and this lithiumd reads only version {VERSION}")),
    }
}

pub(crate) fn no_such(id: impl std::fmt::Display) -> String {
    format!("this project has no workflow {id}")
}

fn listed(held: &WorkflowsFile) -> ModelList {
    let model = |workflow: &Workflow| Model {
        id: workflow.id.to_string(),
        name: workflow.name.clone(),
        description: workflow.steps.join(", "),
        project: Some(workflow.project),
    };
    ModelList::Listed {
        models: held.workflows.iter().map(model).collect(),
        options: HashMap::new().into_iter().collect(),
        default: None,
        resolved: HashMap::new().into_iter().collect(),
    }
}

/// Registers the agent that runs workflows, which the user picks a workflow of as they pick another agent's model.
pub(crate) fn register(agents: &Agents, workflows: &Arc<Workflows>) {
    let (listing, running) = (workflows.clone(), workflows.clone());
    let lister: Lister = Arc::new(move || {
        let listed = listed(&listing.lock());
        Box::pin(std::future::ready(listed))
    });
    agents.run_workflows(Arc::new(move |_, _| Box::new(Runner::new(running.clone()))), lister);
}
