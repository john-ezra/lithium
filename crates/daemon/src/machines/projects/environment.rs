//! The hub orders revisions. Only a participating checkout knows which bytes a revision names.
mod joining;
mod peer;
mod sync;

use super::{Checkout, Definitions, Machines, PublicKey, Roster, files};
use crate::git::Git;
use crate::machines::{hub, lock, said};
use crate::private_files;
use crate::projects::no_such_project;
use lithium_protocol::environment::{
    CheckoutId, EnvironmentAction, EnvironmentCheckout, EnvironmentChoices, ProjectEnvironment, ProjectSource,
    SharedFiles,
};
use lithium_protocol::{ProjectId, encode};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::{Arc, Mutex};
use tokio::sync::{Mutex as AsyncMutex, Notify};

const CHANGED: &str = "The project environment changed. Refresh and check the files and machines again.";

#[derive(Default)]
pub(in crate::machines) struct Environments {
    pub(in crate::machines) git: Git,
    pub(super) changed: Notify,
    writing: Mutex<BTreeMap<ProjectId, Arc<AsyncMutex<()>>>>,
}

impl Environments {
    async fn editing(&self, project: ProjectId) -> tokio::sync::OwnedMutexGuard<()> {
        let serial = lock(&self.writing).entry(project).or_default().clone();
        serial.lock_owned().await
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(in crate::machines) struct Sharing {
    plan: SharedFiles,
    versions: BTreeMap<String, Revision>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Revision {
    token: [u8; 16],
    writer: CheckoutId,
}

impl Checkout {
    fn id(self) -> CheckoutId {
        CheckoutId { member: self.owner.member_id(), project: self.project }
    }
}

impl Sharing {
    pub(super) fn empty(&self) -> bool {
        self.plan == SharedFiles::default()
    }

    pub(super) fn retain(&mut self, folders: &[Checkout]) {
        self.plan.participants.retain(|id| folders.iter().any(|at| at.id() == *id));
        if self.plan.participants.is_empty() {
            *self = Self::default();
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(in crate::machines) enum Change {
    Select { source: CheckoutId, repository: Option<String>, expected: SharedFiles, plan: SharedFiles },
    Publish { project: ProjectId, file: String, expected: Option<[u8; 16]>, token: [u8; 16] },
}

fn validate(files: &BTreeSet<String>) -> Result<(), String> {
    if files.len() > 200 {
        return Err("Choose up to 200 private files.".into());
    }
    files.iter().try_for_each(|name| private_files::validate(name))
}

impl Definitions {
    pub(in crate::machines) fn for_limited(&mut self, limited: PublicKey) {
        // Project identity is self-reported. Only a machine with full access can add the checkout to the sharing
        // plan.
        let limited = limited.member_id();
        self.0.retain_mut(|definition| {
            let selected = &definition.environment.plan.participants;
            if !selected.iter().any(|at| at.member == limited) {
                return false;
            }
            definition.folders.retain(|at| selected.contains(&at.id()));
            definition.preferred = None;
            true
        });
    }

    pub(in crate::machines) fn change_environment(&mut self, caller: PublicKey, change: Change) -> Result<(), String> {
        let source = match &change {
            Change::Select { source, .. } => source.clone(),
            Change::Publish { project, .. } => Checkout { owner: caller, project: *project }.id(),
        };
        let definition = self.0.iter_mut().find(|d| d.folders.iter().any(|at| at.id() == source)).ok_or(CHANGED)?;
        let sharing = &mut definition.environment;
        match change {
            Change::Select { repository, expected, plan, .. } => {
                validate(&plan.files)?;
                if expected != sharing.plan
                    || repository != definition.repository
                    || !plan.participants.iter().all(|id| definition.folders.iter().any(|folder| folder.id() == *id))
                {
                    return Err(CHANGED.into());
                }
                if !plan.files.is_empty() && plan.participants.is_empty() {
                    return Err("Include at least one checkout for shared files.".into());
                }
                if plan.participants.is_disjoint(&sharing.plan.participants) {
                    sharing.versions.clear();
                }
                sharing.versions.retain(|file, _| plan.files.contains(file));
                sharing.plan = plan;
            }
            Change::Publish { file, expected, token, .. } => {
                let writer = source;
                if !sharing.plan.participants.contains(&writer)
                    || !sharing.plan.files.contains(&file)
                    || sharing.versions.get(&file).map(|held| held.token) != expected
                {
                    return Err(CHANGED.into());
                }
                sharing.versions.insert(file, Revision { writer, token });
            }
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
struct Local {
    format: String,
    version: u32,
    paths: BTreeSet<String>,
    copies: BTreeMap<String, sync::Copy>,
}

impl Local {
    fn filename(project: ProjectId) -> String {
        format!("environment-{}.json", project.0)
    }

    fn read(directory: &Path, project: ProjectId) -> Result<Self, String> {
        let format = "lithium-project-environment";
        Ok(files::read(directory, &Self::filename(project), format).map_err(said)?.unwrap_or_else(|| Self {
            format: format.into(),
            version: 1,
            paths: BTreeSet::new(),
            copies: BTreeMap::new(),
        }))
    }

    fn save(&self, directory: &Path, project: ProjectId) -> Result<(), String> {
        crate::store::replace(&directory.join(Self::filename(project)), &encode(self)).map_err(said)
    }
}

struct View {
    identity: Option<lithium_protocol::SendId>,
    here: Checkout,
    folder: String,
    repository: Option<String>,
    grouped: bool,
    folders: Vec<Checkout>,
    sharing: Sharing,
    local: Local,
}

impl View {
    fn choices(&self) -> EnvironmentChoices {
        EnvironmentChoices { shared: self.sharing.plan.clone(), local: self.local.paths.clone() }
    }

    fn shares(&self, file: &str) -> bool {
        let plan = &self.sharing.plan;
        plan.participants.contains(&self.here.id()) && plan.files.contains(file) && !self.local.paths.contains(file)
    }

    fn verify(&self, machines: &Machines) -> Result<(), String> {
        let projects = machines.project_view.get().and_then(std::sync::Weak::upgrade).ok_or(CHANGED)?;
        let current = projects.get(self.here.project).ok_or(CHANGED)?;
        if self.folder != current.folder || self.identity != current.identity {
            return Err(CHANGED.into());
        }
        Ok(())
    }
}

impl Machines {
    fn current_environment(&self, project: ProjectId) -> Result<(View, Roster), String> {
        let here = Checkout { owner: self.key()?.public(), project };
        // Registration writes the roster and then adopts the group's project identity.
        // Read both on the same side of that change and release the lock before syncing.
        let _writing = lock(&self.writing);
        let roster = self.roster()?;
        let view = self.environment_at(here, &roster)?;
        view.verify(self)?;
        Ok((view, roster))
    }

    fn environment_view(&self, project: ProjectId, roster: &Roster) -> Result<View, String> {
        self.environment_at(Checkout { owner: self.key()?.public(), project }, roster)
    }

    fn environment_at(&self, here: Checkout, roster: &Roster) -> Result<View, String> {
        let project = here.project;
        let projects = self.project_view.get().and_then(std::sync::Weak::upgrade).ok_or("Projects unavailable.")?;
        let project_here = projects.get(project).ok_or_else(|| no_such_project(project))?;
        let identity = project_here.identity;
        let folder = project_here.folder;
        let definition = roster
            .authority
            .as_ref()
            .and_then(|authority| authority.projects.0.iter().find(|d| d.folders.contains(&here)));
        let local = Local::read(&self.directory, project)?;
        Ok(View {
            identity,
            here,
            folder,
            local,
            grouped: definition.is_some(),
            repository: definition.and_then(|d| d.repository.clone()),
            folders: definition.map_or_else(|| vec![here], |d| d.folders.clone()),
            sharing: definition.map(|d| d.environment.clone()).unwrap_or_default(),
        })
    }

    fn checkouts(&self, view: &View, roster: &Roster) -> Vec<EnvironmentCheckout> {
        view.folders
            .iter()
            .filter_map(|at| {
                let id = at.id();
                if at.owner == view.here.owner {
                    return Some(EnvironmentCheckout { id, machine: None, available: self.standing().runs_agents() });
                }
                let kept = roster.of(&at.owner)?;
                let local = kept.here.as_ref()?;
                Some(EnvironmentCheckout {
                    id,
                    machine: Some(local.name.clone()),
                    available: !local.off && kept.entry.access.runs_agents(),
                })
            })
            .collect()
    }

    async fn select_files(
        &self,
        view: &mut View,
        expected: EnvironmentChoices,
        choices: EnvironmentChoices,
    ) -> Result<(), String> {
        if expected != view.choices() {
            return Err(CHANGED.into());
        }
        validate(&choices.local)?;
        validate(&choices.shared.files)?;
        let project = view.here.project;
        let git = &self.environments.git;
        let here = view.here.id();
        let before = expected.files(&here);
        for file in choices.files(&here).difference(&before) {
            private_files::read(git, Path::new(&view.folder), file).await?;
        }
        if choices.shared != expected.shared {
            if !view.grouped {
                return Err("Connect this checkout to the hub before sharing files.".into());
            }
            let available = self.checkouts(view, &self.roster()?);
            if choices
                .shared
                .participants
                .difference(&expected.shared.participants)
                .any(|id| !available.iter().any(|at| at.available && at.id == *id))
            {
                return Err("Choose an enabled machine that can host work.".into());
            }
            let change = Change::Select {
                source: here,
                repository: view.repository.clone(),
                expected: expected.shared,
                plan: choices.shared,
            };
            let roster = self.administer(hub::Change::Environment(Box::new(change))).await?;
            *view = self.environment_view(project, &roster)?;
        }
        if choices.local != view.local.paths {
            view.local.paths = choices.local;
            view.local.save(&self.directory, project)?;
        }
        self.environments.changed.notify_one();
        Ok(())
    }

    pub(crate) async fn environment(
        self: &Arc<Self>,
        project: ProjectId,
        action: EnvironmentAction,
    ) -> Result<ProjectEnvironment, String> {
        let _guard = self.environments.editing(project).await;
        let (mut view, _) = self.current_environment(project)?;
        let git = &self.environments.git;
        match action {
            EnvironmentAction::Inspect => {}
            EnvironmentAction::Save { expected, choices } => self.select_files(&mut view, expected, choices).await?,
            EnvironmentAction::Secret { checkout, expected, file, name, value } => {
                if checkout != view.here.id() {
                    return Err(CHANGED.into());
                }
                self.set_secret(&mut view, expected, &file, &name, &value.0, None).await?;
            }
        }
        let paths = view.choices().files(&view.here.id());
        let status = self.reconcile(&mut view, paths).await;
        let (fresh, roster) = self.current_environment(project)?;
        let candidates = private_files::candidates(git, Path::new(&fresh.folder)).await?;
        let mut source = git.source(Path::new(&fresh.folder)).await.unwrap_or_else(|| ProjectSource {
            identity: None,
            remote: String::new(),
            within: None,
            folder: format!("~/{}", crate::projects::title_of(&fresh.folder)),
        });
        source.identity = fresh.identity;
        Ok(ProjectEnvironment {
            here: fresh.here.id(),
            grouped: fresh.grouped,
            choices: fresh.choices(),
            checkouts: self.checkouts(&fresh, &roster),
            folder: fresh.folder,
            candidates,
            status,
            source: Some(source),
        })
    }

    pub(crate) async fn destination_status(
        self: &Arc<Self>,
        target: &EnvironmentCheckout,
        source: &ProjectEnvironment,
    ) -> Result<BTreeMap<String, String>, String> {
        use peer::{Answer, Request};
        let machine = target.machine.as_deref().ok_or(CHANGED)?;
        let (key, _) = self.settings_target(machine)?;
        let expected = self.environment_view(source.here.project, &self.roster()?)?.sharing;
        if key.member_id() != target.id.member
            || expected.plan != source.choices.shared
            || !expected.plan.participants.contains(&target.id)
        {
            return Err(CHANGED.into());
        }
        let request = Request::EnvironmentStatus { project: target.id.project, expected: Box::new(expected) };
        let Ok(Answer::EnvironmentStatus { result }) = self.ask_project(key, &request).await else {
            return Err("No reply from that checkout. Check again before running setup.".into());
        };
        result
    }

    pub(in crate::machines) async fn shared_status(
        self: &Arc<Self>,
        project: ProjectId,
        expected: &Sharing,
    ) -> Result<BTreeMap<String, String>, String> {
        let _guard = self.environments.editing(project).await;
        let mut view = self.environment_view(project, &self.roster()?)?;
        if &view.sharing != expected || !expected.plan.participants.contains(&view.here.id()) {
            return Err("That checkout is still waiting for the hub. Check again before running setup.".into());
        }
        view.verify(self)?;
        let status = self.reconcile(&mut view, expected.plan.files.clone()).await;
        if &view.sharing != expected {
            return Err("That checkout published a new revision. Check again before running setup.".into());
        }
        Ok(status)
    }

    pub(crate) async fn forget_environment(&self, project: ProjectId) -> Result<(), String> {
        let _guard = self.environments.editing(project).await;
        lock(&self.environments.writing).remove(&project);
        self.environments.changed.notify_one();
        if let Err(error) = std::fs::remove_file(self.directory.join(Local::filename(project)))
            && error.kind() != std::io::ErrorKind::NotFound
        {
            return Err(format!("Project removed. Could not remove its local environment settings. {error}"));
        }
        Ok(())
    }

    /// Even paths selected only for another checkout must stay out of ordinary project transfers.
    pub(crate) fn private_paths(&self, project: ProjectId) -> Result<Vec<String>, String> {
        let roster = self.roster()?;
        let mut paths = Local::read(&self.directory, project)?.paths;
        if roster.authority.is_some() {
            paths.extend(self.environment_view(project, &roster)?.sharing.plan.files);
        }
        Ok(paths.into_iter().collect())
    }

    pub(crate) async fn prepare_worktree(&self, project: ProjectId, target: &Path) -> Result<(), String> {
        let _guard = self.environments.editing(project).await;
        let roster = self.roster()?;
        if roster.authority.is_none() && Local::read(&self.directory, project)?.paths.is_empty() {
            return Ok(());
        }
        let view = self.environment_view(project, &roster)?;
        let paths = view.choices().files(&view.here.id());
        if paths.is_empty() {
            return Ok(());
        }
        let git = &self.environments.git;
        view.verify(self)?;
        for name in paths {
            let bytes = private_files::read(git, Path::new(&view.folder), &name).await?.ok_or_else(|| {
                format!("Missing {name}. Check the project environment in Settings before starting a worktree.")
            })?;
            private_files::write(git, target, &name, None, &bytes)
                .await
                .map_err(|why| format!("Cannot prepare {name} in this worktree. {why}"))?;
        }
        Ok(())
    }
}

impl Machines {
    pub(crate) async fn supply_secret(
        self: &Arc<Self>,
        project: ProjectId,
        expected: EnvironmentChoices,
        file: &str,
        name: &str,
        value: &str,
        worktree: Option<&Path>,
    ) -> Result<(), String> {
        let _guard = self.environments.editing(project).await;
        let mut view = self.environment_view(project, &self.roster()?)?;
        view.verify(self)?;
        self.set_secret(&mut view, expected, file, name, value, worktree).await?;
        if view.shares(file) {
            // Saving succeeds offline. The watcher retries a publication the hub cannot accept yet.
            let _ = self.reconcile_file(&mut view, file, &mut BTreeSet::new()).await;
        }
        Ok(())
    }

    async fn set_secret(
        &self,
        view: &mut View,
        expected: EnvironmentChoices,
        file: &str,
        name: &str,
        value: &str,
        worktree: Option<&Path>,
    ) -> Result<(), String> {
        if expected != view.choices() {
            return Err(CHANGED.into());
        }
        private_files::validate_secret(file, name)?;
        let git = &self.environments.git;
        let root = Path::new(&view.folder);
        if let Some(target) = worktree {
            private_files::read(git, target, file).await?;
        }
        let local = !view.shares(file) && !view.local.paths.contains(file);
        if local {
            view.local.paths.insert(file.to_owned());
            validate(&view.local.paths)?;
        }
        private_files::save_secret(git, root, file, name, value).await?;
        if local {
            view.local
                .save(&self.directory, view.here.project)
                .map_err(|_| "Saved in the checkout. Could not remember the file for new worktrees.")?;
        }
        self.environments.changed.notify_one();
        if let Some(target) = worktree {
            private_files::save_secret(git, target, file, name, value)
                .await
                .map_err(|why| format!("Saved in the checkout. Could not update the current worktree. {why}"))?;
        }
        Ok(())
    }
}
