//! A project's workflows: scripts that say which agents to start, which commands to run and when to ask the user. Code
//! walks the script, so no agent sees the list it works through. A run is a turn of a thread whose agent is
//! [`WORKFLOW_AGENT`](lithium_protocol::WORKFLOW_AGENT).

mod answers;
mod command;
mod elsewhere;
mod hosted;
mod played;
mod record;
mod resuming;
mod runner;
mod script;
mod shape;
mod shared;

pub(crate) use hosted::Hosted;
pub(crate) use record::{HandedIn, RecordedRun, Resumed, RunEnd, RunLine};
pub(crate) use resuming::resume;
pub(crate) use script::Declared;
pub(crate) use shared::Packet;

use crate::agent::Lister;
use crate::agents::Agents;
use crate::daemon::Daemon;
use crate::projects::{no_such_project, now};
use crate::store::replace;
use crate::thread::{ListChange, ListSender};
use answers::Awaited;
use lithium_protocol::{
    Failure, Model, ModelList, ProjectId, SendId, ThreadId, WORKFLOW_AGENT, WORKFLOW_SCRIPT_MOST, Workflow,
    WorkflowAnswer, WorkflowAsk, request,
};
use runner::Runner;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use shared::{Content, Record, Version};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use tokio::sync::watch;

/// A daemon refuses a file of a later version, which it would misread.
const VERSION: u32 = 2;

pub(crate) struct Workflows {
    path: PathBuf,
    held: Mutex<WorkflowsFile>,
    list: ListSender,
    /// Once the daemon serves. A run that goes on after a restart is given to its agent before that.
    daemon: watch::Sender<Option<Weak<Daemon>>>,
    awaited: Awaited,
    hosted: Hosted,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct WorkflowsFile {
    version: u32,
    /// Names this machine in the version of a workflow it changes.
    writer: String,
    /// The repository the group last knew each of this machine's projects by. Kept after the group is left, so that
    /// the projects keep their workflows.
    projects: BTreeMap<ProjectId, String>,
    workflows: Vec<Kept>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Kept {
    record: Record,
    /// Only of one that stays on this machine. Project numbers never cross a group connection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    project: Option<ProjectId>,
    /// Holds a change made here that the hub has yet to confirm it has.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    unsent: bool,
}

impl WorkflowsFile {
    fn new() -> io::Result<Self> {
        let writer = SendId::new()?.to_string();
        Ok(Self { version: VERSION, writer, projects: BTreeMap::new(), workflows: Vec::new() })
    }

    fn belongs(&self, kept: &Kept, project: ProjectId) -> bool {
        kept.project == Some(project)
            || self.projects.get(&project).is_some_and(|known| kept.record.repositories.contains(known))
    }

    /// Oldest first, which is the same order on every machine.
    fn of(&self, project: ProjectId) -> Vec<Workflow> {
        let mut records: Vec<_> = self
            .workflows
            .iter()
            .filter(|kept| self.belongs(kept, project))
            .filter_map(|kept| Some((&kept.record, kept.record.content.as_ref()?)))
            .collect();
        records.sort_by_key(|(record, _)| (record.made, record.id.to_string()));
        let declared: HashSet<&str> = records.iter().map(|(_, content)| content.name.as_str()).collect();
        let mut used = HashSet::new();
        let listed = records.iter().map(|(record, content)| {
            let mut name = content.name.clone();
            if used.contains(&name) {
                let numbered = (2..).map(|number| format!("{} {number}", content.name));
                let free = |name: &String| !used.contains(name) && !declared.contains(name.as_str());
                name = numbered.into_iter().find(free).expect("some number names none");
            }
            used.insert(name.clone());
            let Content { steps, script, .. } = Content::clone(content);
            // Once the other is removed, this is the workflow and no longer a copy beside it.
            let copy_of = record.copy_of.filter(|of| records.iter().any(|(other, _)| other.id == *of));
            Workflow { id: record.id, name, steps, script, copy_of }
        });
        listed.collect()
    }

    fn held_mut(&mut self, project: ProjectId, id: SendId) -> Result<&mut Kept, String> {
        let at = self
            .workflows
            .iter()
            .position(|kept| kept.record.id == id && kept.record.content.is_some() && self.belongs(kept, project));
        at.map(|at| &mut self.workflows[at]).ok_or_else(|| no_such(id))
    }

    fn declaring(&self, project: ProjectId, name: &str) -> Vec<SendId> {
        let declares = |kept: &&Kept| kept.record.content.as_ref().is_some_and(|content| content.name == name);
        let theirs = self.workflows.iter().filter(|kept| self.belongs(kept, project));
        theirs.filter(declares).map(|kept| kept.record.id).collect()
    }

    fn take(&mut self, theirs: Record, unsent: bool) {
        let Some(kept) = self.workflows.iter_mut().find(|kept| kept.record.id == theirs.id) else {
            self.workflows.push(Kept { record: theirs, project: None, unsent });
            return;
        };
        if kept.record.version.includes(&theirs.version) {
            return;
        }
        if theirs.version.includes(&kept.record.version) {
            (kept.record, kept.unsent) = (theirs, unsent);
            return;
        }
        // Until the hub confirms the two made one, this machine may be all that holds its own script.
        kept.unsent = true;
        if let Some(copy) = kept.record.reconcile(theirs) {
            self.take(copy, true);
        }
    }
}

impl Workflows {
    /// A file that is there but cannot be read is left as it is, since writing over it would lose every workflow.
    pub(crate) fn open(path: PathBuf, list: ListSender) -> io::Result<Arc<Self>> {
        let held = match std::fs::read(&path) {
            Ok(bytes) => read(&bytes).map_err(|why| {
                io::Error::new(io::ErrorKind::InvalidData, format!("workflows.json cannot be read: {why}"))
            })?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => WorkflowsFile::new()?,
            Err(error) => return Err(error),
        };
        Ok(Arc::new(Self {
            path,
            held: Mutex::new(held),
            list,
            daemon: watch::channel(None).0,
            awaited: Awaited::default(),
            hosted: Hosted::default(),
        }))
    }

    pub(crate) fn serve(&self, daemon: &Arc<Daemon>) {
        self.daemon.send_replace(Some(Arc::downgrade(daemon)));
    }

    async fn daemon(&self) -> Option<Arc<Daemon>> {
        let mut serving = self.daemon.subscribe();
        let daemon = serving.wait_for(Option::is_some).await.ok()?.clone();
        daemon.and_then(|daemon| daemon.upgrade())
    }

    /// What this machine does for runs on other machines.
    pub(crate) fn hosted(&self) -> &Hosted {
        &self.hosted
    }

    /// Names this machine's daemon, and no other's, for as long as it keeps its workflows.
    fn writer(&self) -> String {
        self.lock().writer.clone()
    }

    /// Gives the step that waits for `agent` its answer. The error is in words for the agent.
    pub(crate) async fn hand_in(
        &self,
        daemon: &Daemon,
        agent: ThreadId,
        answer: Map<String, Value>,
    ) -> Result<(), String> {
        self.awaited.hand_in(daemon, agent, answer).await
    }

    /// For a run on another machine, the next answer its agent here hands in, as [`request::AwaitAnswer`] says.
    pub(crate) async fn next_answer(&self, asked: request::AwaitAnswer) -> Map<String, Value> {
        self.awaited.next_for(asked.message, asked.last).await
    }

    pub(crate) fn of(&self, project: ProjectId) -> Vec<Workflow> {
        self.lock().of(project)
    }

    pub(crate) fn get(&self, project: ProjectId, id: SendId) -> Option<Workflow> {
        self.of(project).into_iter().find(|workflow| workflow.id == id)
    }

    /// The one a selection names as its model.
    pub(crate) fn chosen(&self, project: ProjectId, model: Option<&str>) -> Option<Workflow> {
        self.get(project, model?.parse().ok()?)
    }

    /// By the name its project lists it under. The error names those there are.
    pub(crate) fn named(&self, project: ProjectId, name: &str) -> Result<SendId, String> {
        let all = self.of(project);
        let found = all.iter().find(|workflow| workflow.name == name).map(|workflow| workflow.id);
        found.ok_or_else(|| {
            let names: Vec<String> = all.iter().map(|workflow| format!("\"{}\"", workflow.name)).collect();
            format!("This project has no workflow named \"{name}\". It has: {}.", names.join(", "))
        })
    }

    /// In place of `id` where it is given, and otherwise a new one. `seen` is the script it is to have until then,
    /// where that matters. The error is in words for the one who wrote the script.
    pub(crate) async fn save(
        &self,
        project: ProjectId,
        id: Option<SendId>,
        seen: Option<&str>,
        script: String,
    ) -> Result<Workflow, String> {
        let Declared { name, steps } = script::declared(&script).await?;
        let new = SendId::new().map_err(|error| format!("the daemon cannot name it: {error}"))?;
        let saved = id.unwrap_or(new);
        self.change(|held| {
            let namesakes = held.declaring(project, &name);
            // One that shares its name already, as a copy does, can be changed without first being renamed.
            if let Some(other) = namesakes.first().filter(|_| !namesakes.iter().any(|known| Some(*known) == id)) {
                return Err(format!(
                    "this project already has a workflow named \"{name}\", with id {other}. Save with that id to replace \
                     it."
                ));
            }
            let (writer, content) = (held.writer.clone(), Some(Content { name, steps, script }));
            if let Some(id) = id {
                held.held_mut(project, id)?.as_seen(seen)?.write(&writer, content);
                return Ok(());
            }
            let known = held.projects.get(&project).cloned();
            let mut kept = Kept {
                project: known.is_none().then_some(project),
                record: Record {
                    id: new,
                    made: now(),
                    repositories: known.into_iter().collect(),
                    version: Version::default(),
                    copy_of: None,
                    content: None,
                },
                unsent: true,
            };
            kept.write(&writer, content);
            held.workflows.push(kept);
            Ok(())
        })?;
        self.get(project, saved).ok_or_else(|| no_such(saved))
    }

    /// `seen` as [`Self::save`] takes it.
    pub(crate) fn delete(&self, project: ProjectId, id: SendId, seen: Option<&str>) -> Result<(), String> {
        self.change(|held| {
            let writer = held.writer.clone();
            held.held_mut(project, id)?.as_seen(seen)?.write(&writer, None);
            // No other machine has to hear of one that never left this one.
            held.workflows.retain(|kept| kept.project.is_none() || kept.record.content.is_some());
            Ok(())
        })
    }

    /// For a project removed from this machine. What the group shares is still the project's on the others.
    pub(crate) fn forget(&self, project: ProjectId) {
        self.change_or_say("the workflows of a removed project cannot be removed", |held| {
            held.workflows.retain(|kept| kept.project != Some(project));
            held.projects.remove(&project);
        });
    }

    /// For a machine that has limited access now, which keeps nothing of the group's. A change only this machine has
    /// stays.
    pub(crate) fn withdraw(&self) {
        self.change_or_say("the group's workflows cannot be removed", |held| {
            held.workflows.retain(|kept| kept.project.is_some() || kept.unsent);
        });
    }

    /// Takes what the group knows each of this machine's projects by. The workflows of one it did not know are shared
    /// from then on, and a project whose repository changed keeps those it had. Whether any is to be sent.
    pub(crate) fn know(&self, repositories: BTreeMap<ProjectId, String>) -> bool {
        self.change_or_say("a project's workflows cannot be shared", |held| {
            let mut share = false;
            for (project, repository) in repositories {
                let before = held.projects.insert(project, repository.clone());
                if before.as_ref() == Some(&repository) {
                    continue;
                }
                for kept in &mut held.workflows {
                    let theirs = before.as_ref().is_some_and(|before| kept.record.repositories.contains(before));
                    if kept.project != Some(project) && !theirs {
                        continue;
                    }
                    kept.project = kept.project.filter(|kept| *kept != project);
                    if kept.record.repositories.insert(repository.clone()) {
                        kept.record.version.advance(&held.writer);
                        (kept.unsent, share) = (true, true);
                    }
                }
            }
            share
        })
        .unwrap_or(false)
    }

    /// What to tell another machine next, once what it told is kept here, and whether that changed anything.
    pub(crate) fn exchange(&self, theirs: Option<Packet>) -> Result<(Packet, bool), String> {
        let Some(mut theirs) = theirs else {
            return Ok((Packet::of(self.lock().workflows.iter().map(|kept| &kept.record), None), false));
        };
        let brought = std::mem::take(&mut theirs.records);
        self.change(|held| {
            let before = held.workflows.clone();
            for record in brought {
                held.take(record, false);
            }
            let changed = held.workflows != before;
            for kept in &mut held.workflows {
                kept.unsent &= !theirs.holds(&kept.record);
            }
            Ok((Packet::of(held.workflows.iter().map(|kept| &kept.record), Some(&theirs)), changed))
        })
    }

    fn change_or_say<T>(&self, failed: &str, change: impl FnOnce(&mut WorkflowsFile) -> T) -> Option<T> {
        self.change(|held| Ok(change(held))).inspect_err(|error| eprintln!("lithiumd: {failed}: {error}")).ok()
    }

    /// Where `change` refuses or the file cannot keep the workflows, nothing changes. Every client is told of the rest.
    fn change<T>(&self, change: impl FnOnce(&mut WorkflowsFile) -> Result<T, String>) -> Result<T, String> {
        let mut held = self.lock();
        let mut changed = held.clone();
        let outcome = change(&mut changed)?;
        if changed == *held {
            return Ok(outcome);
        }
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

impl Kept {
    fn as_seen(&mut self, seen: Option<&str>) -> Result<&mut Self, String> {
        match (seen, &self.record.content) {
            (Some(seen), Some(content)) if content.script != seen => {
                Err("it has changed since you opened this page. Go back and open it again to see the change."
                    .to_owned())
            }
            _ => Ok(self),
        }
    }

    /// A copy changed here has been taken in hand, and is a workflow of its own from then on.
    fn write(&mut self, writer: &str, content: Option<Content>) {
        self.record.content = content;
        self.record.copy_of = None;
        self.record.version.advance(writer);
        self.unsent = true;
    }
}

fn read(bytes: &[u8]) -> Result<WorkflowsFile, String> {
    #[derive(Deserialize)]
    struct Versioned {
        version: u32,
    }
    let Versioned { version } = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
    match version {
        1 => from_first(bytes),
        VERSION => serde_json::from_slice(bytes).map_err(|error| error.to_string()),
        other => Err(format!("it is of version {other}, and this lithiumd reads only versions up to {VERSION}")),
    }
}

/// The first version kept each workflow under its project's number alone, oldest first.
fn from_first(bytes: &[u8]) -> Result<WorkflowsFile, String> {
    #[derive(Deserialize)]
    struct First {
        workflows: Vec<FirstWorkflow>,
    }
    #[derive(Deserialize)]
    struct FirstWorkflow {
        id: SendId,
        project: ProjectId,
        #[serde(flatten)]
        content: Content,
    }
    let First { workflows } = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
    let mut held = WorkflowsFile::new().map_err(|error| error.to_string())?;
    for (made, FirstWorkflow { id, project, content }) in (1..).zip(workflows) {
        let (repositories, mut version) = (BTreeSet::new(), Version::default());
        version.advance(&held.writer);
        let record = Record { id, made, repositories, version, copy_of: None, content: Some(content) };
        held.workflows.push(Kept { record, project: Some(project), unsent: true });
    }
    Ok(held)
}

/// What an interface asks of a project's workflows, for the user.
pub(crate) async fn answer(daemon: &Daemon, project: ProjectId, ask: WorkflowAsk) -> Result<WorkflowAnswer, Failure> {
    if daemon.projects().get(project).is_none() {
        return Err(Failure::not_found(no_such_project(project)));
    }
    let workflows = daemon.workflows();
    if let WorkflowAsk::Check { script } | WorkflowAsk::Import { script, .. } = &ask
        && script.chars().count() > WORKFLOW_SCRIPT_MOST
    {
        return Err(Failure::refused(format!(
            "it is longer than the {WORKFLOW_SCRIPT_MOST} characters a script may have"
        )));
    }
    match ask {
        WorkflowAsk::List => {}
        WorkflowAsk::Check { script } => {
            let Declared { name, steps } = script::declared(&script).await.map_err(Failure::refused)?;
            let namesakes = workflows.lock().declaring(project, &name);
            return Ok(WorkflowAnswer::Declares { name, steps, namesakes });
        }
        WorkflowAsk::Import { script, replaces } => {
            let (id, seen) = replaces.map(|seen| (seen.id, seen.script)).unzip();
            workflows.save(project, id, seen.as_deref(), script).await.map_err(Failure::refused)?;
            daemon.machines.share_changes();
        }
        WorkflowAsk::Remove { workflow } => {
            workflows.delete(project, workflow.id, Some(&workflow.script)).map_err(Failure::refused)?;
            daemon.machines.share_changes();
        }
    }
    Ok(WorkflowAnswer::Listed { workflows: workflows.of(project) })
}

pub(crate) fn no_such(id: impl std::fmt::Display) -> String {
    format!("this project has no workflow {id}")
}

fn listed(held: &WorkflowsFile) -> ModelList {
    let projects: BTreeSet<ProjectId> =
        held.projects.keys().copied().chain(held.workflows.iter().filter_map(|kept| kept.project)).collect();
    let model = |project: ProjectId, workflow: Workflow| {
        let description = match workflow.copy_of {
            Some(_) => "The earlier of two changes made apart".to_owned(),
            None => workflow.steps.join(", "),
        };
        Model { id: workflow.id.to_string(), name: workflow.name, description, project: Some(project) }
    };
    ModelList::Listed {
        models: projects
            .into_iter()
            .flat_map(|project| held.of(project).into_iter().map(move |workflow| model(project, workflow)))
            .collect(),
        options: BTreeMap::new(),
        default: None,
        resolved: BTreeMap::new(),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::tests::TestDirectory;

    #[tokio::test]
    async fn a_workflow_two_machines_change_while_apart_keeps_both_scripts_on_each() {
        let directory = TestDirectory::new();
        let project = ProjectId(1);
        let machine = |name: &str| {
            let workflows = Workflows::open(directory.beside(name), ListSender::new(4)).unwrap();
            workflows.know([(project, "github.com/example/site".to_owned())].into());
            workflows
        };
        let (desk, laptop) = (machine("desk.json"), machine("laptop.json"));
        let meet = || {
            let mut told = desk.exchange(None).unwrap().0;
            for _ in 0..4 {
                let answer = laptop.exchange(Some(told)).unwrap().0;
                told = desk.exchange(Some(answer)).unwrap().0;
            }
        };
        let script =
            |says: &str| format!("workflow(\"Ship\", {{steps = {{\"Say\"}}}}, function() say(\"{says}\") end)");
        let id = desk.save(project, None, None, script("first")).await.unwrap().id;
        meet();
        desk.save(project, Some(id), None, script("desk")).await.unwrap();
        laptop.save(project, Some(id), None, script("laptop")).await.unwrap();
        meet();

        for machine in [desk, laptop] {
            let mut scripts: Vec<_> = machine.of(project).into_iter().map(|workflow| workflow.script).collect();
            scripts.sort();
            assert_eq!(scripts, [script("desk"), script("laptop")]);
        }
    }

    /// The user would lose a script nobody had read.
    #[tokio::test]
    async fn a_workflow_changed_since_it_was_read_is_neither_replaced_nor_removed() {
        let directory = TestDirectory::new();
        let project = ProjectId(1);
        let workflows = Workflows::open(directory.beside("workflows.json"), ListSender::new(4)).unwrap();
        let script =
            |says: &str| format!("workflow(\"Ship\", {{steps = {{\"Say\"}}}}, function() say(\"{says}\") end)");
        let read = workflows.save(project, None, None, script("read")).await.unwrap();
        workflows.save(project, Some(read.id), None, script("changed")).await.unwrap();

        let replaced = workflows.save(project, Some(read.id), Some(&read.script), script("imported")).await;
        let removed = workflows.delete(project, read.id, Some(&read.script));

        assert!(replaced.is_err() && removed.is_err());
        assert_eq!(workflows.get(project, read.id).unwrap().script, script("changed"));
    }
}
