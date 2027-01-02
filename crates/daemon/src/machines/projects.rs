//! An owner's initial reports seed a project, including edits made before it learned
//! registration succeeded. Once shared or edited at the hub, owner reports change only folders.

pub(super) mod environment;

use super::hub::Change;
use super::noise::PublicKey;
use super::roster::Roster;
use super::{Machines, NOT_A_MEMBER, files};
use crate::projects::{ProjectSettings, Projects, SharedProject};
use crate::workflows::Workflows;
use lithium_protocol::machines::MachineAccess;
use lithium_protocol::request::{EditProject, ProjectChange};
use lithium_protocol::{MemberId, Project, ProjectId, ProjectRepository, SendId};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Definitions(Vec<Definition>);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Checkout {
    owner: PublicKey,
    project: ProjectId,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Definition {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    identity: Option<SendId>,
    // Only an initial hint when independently added Git checkouts first meet.
    repository: Option<String>,
    folders: Vec<Checkout>,
    preferred: Option<Checkout>,
    // Only the original owner can supply pending edits. A checkout can report
    // before the machine that holds the settings.
    accepting_initial_settings: bool,
    settings: ProjectSettings,
    #[serde(default, skip_serializing_if = "environment::Sharing::empty")]
    environment: environment::Sharing,
}

impl Definitions {
    pub(super) fn forget(&mut self, owner: PublicKey) {
        self.retain(|at| at.owner != owner);
    }

    fn retain(&mut self, keep: impl Fn(&Checkout) -> bool) {
        self.0.retain_mut(|definition| {
            definition.folders.retain(&keep);
            definition.environment.retain(&definition.folders);
            if definition.preferred.as_ref().is_some_and(|at| !keep(at)) {
                definition.preferred = None;
                definition.accepting_initial_settings = false;
            }
            !definition.folders.is_empty()
        });
    }

    fn identities(&self, owner: PublicKey) -> impl Iterator<Item = (ProjectId, SendId)> + '_ {
        self.0.iter().flat_map(move |definition| {
            definition
                .folders
                .iter()
                .filter(move |at| at.owner == owner)
                .filter_map(|at| definition.identity.map(|identity| (at.project, identity)))
        })
    }

    pub(super) fn register(&mut self, owner: PublicKey, projects: &[Project], repositories: &[ProjectRepository]) {
        self.retain(|at| at.owner != owner || projects.iter().any(|project| project.id == at.project));
        for project in projects {
            let at = Checkout { owner, project: project.id };
            let repository = repositories
                .iter()
                .find(|entry| entry.project == project.id)
                .and_then(|entry| entry.repository.as_deref());
            // A cached listing can precede this machine's upgrade. The first live owner of an old
            // definition supplies the ID, and all of its other owners adopt that one.
            if let Some(known) = self.0.iter_mut().find(|d| d.folders.contains(&at)) {
                known.identity = known.identity.or(project.identity);
                known.adopt(at, project);
                continue;
            }
            let by_identity = project.identity.and_then(|id| self.0.iter().position(|d| d.identity == Some(id)));
            let first = || {
                let remote = repository.filter(|_| !project.linked)?;
                let mut candidates = self.0.iter().enumerate().filter(|(_, d)| d.repository.as_deref() == Some(remote));
                let (index, _) = candidates.next()?;
                candidates.next().is_none().then_some(index)
            };
            if let Some(index) = by_identity.or_else(first) {
                let held = &mut self.0[index];
                held.identity = held.identity.or(project.identity);
                held.folders.push(at);
                held.adopt(at, project);
            } else {
                self.0.push(Definition {
                    identity: project.identity,
                    repository: repository.map(str::to_owned),
                    folders: vec![at],
                    preferred: (!project.checkout).then_some(at),
                    accepting_initial_settings: true,
                    settings: ProjectSettings::from_project(project),
                    environment: environment::Sharing::default(),
                });
            }
        }
    }

    pub(super) fn edit(&mut self, owner: PublicKey, project: ProjectId, change: ProjectChange) -> Result<(), String> {
        let at = Checkout { owner, project };
        let project = self
            .0
            .iter_mut()
            .find(|definition| definition.folders.contains(&at))
            .ok_or("This checkout has not registered with the hub. Reconnect the machine and try again.")?;
        if change == ProjectChange::Prefer {
            project.preferred = Some(at);
        }
        project.accepting_initial_settings = false;
        project.settings.edit(change)
    }
}

impl Definition {
    fn adopt(&mut self, at: Checkout, project: &Project) {
        if !self.accepting_initial_settings {
            return;
        }
        if !project.checkout && self.preferred.is_none_or(|preferred| preferred == at) {
            self.preferred = Some(at);
            self.settings = ProjectSettings::from_project(project);
        }
        if self.folders.len() > 1 && self.preferred.is_some() {
            self.accepting_initial_settings = false;
        }
    }
}

impl Machines {
    /// Limited members receive no catalogue. Use this machine's group record to recognize their checkouts.
    pub(crate) fn matching_folders(&self, project: ProjectId, member: &MemberId) -> Vec<ProjectId> {
        let (Ok(roster), Ok(key)) = (self.roster(), self.key()) else { return Vec::new() };
        let Some(group) = roster.authority else { return Vec::new() };
        let here = Checkout { owner: key.public(), project };
        group
            .projects
            .0
            .iter()
            .filter(|d| d.folders.contains(&here))
            .flat_map(|d| &d.folders)
            .filter(|at| at.owner.member_id() == *member)
            .map(|at| at.project)
            .collect()
    }

    pub(crate) fn attach_projects(&self, projects: &Arc<Projects>, workflows: &Arc<Workflows>) {
        let _ = self.project_view.set(Arc::downgrade(projects));
        let _ = self.workflows.set(workflows.clone());
        if let Ok(roster) = self.roster() {
            self.apply_projects(&roster);
            if let Ok(Some(key)) = files::read_key(&self.directory) {
                self.apply_workflows(&roster, key.public());
            }
        }
    }

    /// Called under the roster write lock, as [`Self::apply_projects`] is.
    pub(super) fn apply_workflows(&self, roster: &Roster, own: PublicKey) {
        let Some(workflows) = self.workflows.get() else { return };
        if roster.limited(own) {
            return workflows.withdraw();
        }
        let Some(projects) = self.project_view.get().and_then(std::sync::Weak::upgrade) else { return };
        let Some(authority) = &roster.authority else { return };
        let known = authority.projects.identities(own).filter(|(project, _)| projects.get(*project).is_some());
        if workflows.know(known.map(|(project, identity)| (project, identity.to_string())).collect()) {
            self.share_changes();
        }
    }

    // Called under the roster write lock, so use the already persisted key without acquiring it again.
    pub(super) fn apply_projects(&self, roster: &Roster) {
        let Some(projects) = self.project_view.get().and_then(std::sync::Weak::upgrade) else { return };
        let mut shared = std::collections::BTreeMap::new();
        if let Some(authority) = &roster.authority {
            let Ok(Some(key)) = files::read_key(&self.directory) else { return };
            let own = key.public();
            for definition in &authority.projects.0 {
                if definition.accepting_initial_settings && definition.preferred.is_none() {
                    continue;
                }
                for &at in definition.folders.iter().filter(|at| at.owner == own) {
                    let preferred = definition.preferred == Some(at);
                    let settings = definition.settings.clone();
                    shared.insert(at.project, SharedProject { identity: definition.identity, settings, preferred });
                }
            }
        }
        if self.standing().access.has_full_access() {
            let changes = shared
                .iter()
                .filter_map(|(id, known)| {
                    let previous = projects.get(*id)?.identity?;
                    let identity = known.identity?;
                    (previous != identity).then_some((previous, identity))
                })
                .collect::<Vec<_>>();
            if !changes.is_empty() {
                match self.linear.adopt(&changes) {
                    Ok(true) => self.linear_changed(),
                    Ok(false) => {}
                    Err(why) => eprintln!("lithiumd: cannot associate the project's Linear teams: {why}"),
                }
            }
        }
        projects.apply(shared);
        self.environments.changed.notify_one();
    }

    pub(super) fn projected_projects(roster: &Roster, owner: PublicKey, projects: &mut [Project]) {
        let Some(authority) = &roster.authority else { return };
        let eligible = roster.access_of(owner).is_some_and(MachineAccess::runs_threads);
        for project in projects {
            let at = Checkout { owner, project: project.id };
            if let Some(definition) = authority.projects.0.iter().find(|entry| entry.folders.contains(&at)) {
                definition.settings.apply_to(project);
                project.identity = definition.identity.or(project.identity);
                project.linked |= definition.identity.is_some();
                project.checkout = !eligible || definition.preferred != Some(at);
            }
        }
    }

    pub(super) fn register_projects(
        &self,
        owner: PublicKey,
        projects: &[Project],
        repositories: &[ProjectRepository],
    ) -> Result<(), String> {
        let own = self.key()?.public();
        let local = self.project_view.get().filter(|_| owner == own).and_then(std::sync::Weak::upgrade);
        let current = local.as_ref().map(|local| local.for_registration(projects));
        let projects = current.as_ref().map_or(projects, |(_, current)| current.as_slice());
        self.rewrite(|roster| {
            if roster.hub() != Some(own) || !roster.full(own) || (owner != own && !roster.enabled(owner)) {
                return Ok(());
            }
            if !roster.full(owner)
                && projects.iter().any(|p| !p.checkout || !p.actions.is_empty() || !p.defaults.is_empty())
            {
                return Err("The project owner's access changed during registration.".into());
            }
            roster.authority_mut(own)?.projects.register(owner, projects, repositories);
            Ok(())
        })?;
        Ok(())
    }

    pub(crate) async fn edit_project(&self, projects: &Arc<Projects>, request: EditProject) -> Result<u64, String> {
        let EditProject { machine, project, change } = request;
        let roster = self.roster()?;
        if roster.hub().is_none() {
            if machine.is_some() {
                return Err("Choose the group's hub before editing another machine's project.".into());
            }
            return projects.edit_local(project, change).await;
        }
        let own = self.key()?.public();
        let owner = match machine {
            None => own,
            Some(name) => roster.member(&name).filter(|(_, local)| !local.off).ok_or(NOT_A_MEMBER)?.0.key,
        };
        // A new folder belongs to its owner until the first group definition arrives.
        // A preference always requires the hub to confirm the selected checkout.
        if owner == own
            && change != ProjectChange::Prefer
            && let Some(authority) = &roster.authority
            && !authority.projects.0.iter().any(|record| record.folders.contains(&Checkout { owner, project }))
        {
            return projects.edit_local(project, change).await;
        }
        self.administer(Change::Project { owner, project, change }).await?;
        Ok(self.list.count())
    }
}
