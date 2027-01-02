//! A machine with full access can join its own checkout to a project's shared files. One with limited access waits
//! for a machine with full access to assign
//! their checkout, and never publish a copy they already have.

use super::{CHANGED, Change, EnvironmentAction, Machines, View, hub};
use crate::private_files;
use lithium_protocol::environment::{CheckoutId, SharedFiles};
use lithium_protocol::{MemberId, ProjectId};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;

/// For the hub to hear of the checkout, and then for each file to be published and fetched, on machines that are up.
const WITHIN: Duration = Duration::from_secs(60);

const LOOKED_AGAIN: Duration = Duration::from_millis(500);

/// Another member changing the project's sharing at the same moment is met again, but not for ever.
const TRIES: usize = 5;

impl Machines {
    /// A user can copy a project to any machine that takes work. Only a full member can send the project.
    pub(crate) fn copy_destination(&self, source: &MemberId, target: &MemberId) -> Result<(String, bool), String> {
        let own = self.key()?.public();
        let roster = self.roster()?;
        if !roster.full(own) || own.member_id() != *source || source == target {
            return Err(CHANGED.into());
        }
        roster
            .members()
            .find(|(entry, local)| !local.off && entry.key.member_id() == *target && entry.access.runs_agents())
            .map(|(entry, local)| (local.name.clone(), roster.limited(entry.key)))
            .ok_or(CHANGED.into())
    }

    pub(crate) fn limited_name(&self, member: &MemberId) -> Result<String, String> {
        let roster = self.roster()?;
        roster
            .members()
            .find(|(entry, local)| !local.off && entry.key.member_id() == *member && roster.limited(entry.key))
            .map(|(_, local)| local.name.clone())
            .ok_or(CHANGED.into())
    }

    /// The daemon with full access waits for both checkouts to be registered under the same project before asking
    /// the hub.
    pub(crate) async fn assign_files(
        &self,
        from: &CheckoutId,
        to: &CheckoutId,
        files: BTreeSet<String>,
    ) -> Result<(), String> {
        let own = self.key()?.public();
        let waited = Instant::now() + WITHIN;
        loop {
            let roster = self.roster()?;
            let group = roster.authority.as_ref().ok_or(CHANGED)?;
            let source = std::iter::once(own)
                .chain(roster.member_keys())
                .find(|key| key.member_id() == from.member)
                .ok_or(CHANGED)?;
            if !roster.full(own) || !roster.full(source) || (own != source && !roster.enabled(source)) {
                return Err(CHANGED.into());
            }
            self.limited_name(&to.member)?;
            if let Some(definition) = group.projects.0.iter().find(|definition| {
                definition.identity.is_some()
                    && [from, to].iter().all(|id| definition.folders.iter().any(|at| at.id() == **id))
            }) {
                let expected = definition.environment.plan.clone();
                let mut plan = expected.clone();
                if !files.is_empty() {
                    plan.files.extend(files);
                    plan.participants.insert(from.clone());
                }
                if plan.files.is_empty() {
                    return Err(CHANGED.into());
                }
                plan.participants.insert(to.clone());
                if plan != expected {
                    let change = Change::Select {
                        source: from.clone(),
                        repository: definition.repository.clone(),
                        expected,
                        plan,
                    };
                    self.administer(hub::Change::Environment(Box::new(change))).await?;
                }
                return Ok(());
            }
            if Instant::now() >= waited {
                return Err(
                    "The hub has not registered both checkouts. Check the project's environment before running setup."
                        .into(),
                );
            }
            tokio::time::sleep(LOOKED_AGAIN).await;
        }
    }

    /// Takes part in the files the checkout `from` shares, with `files` of its own shared too. Returns once they are
    /// here, or with what kept each of the rest.
    pub(crate) async fn join_environment(
        self: &Arc<Self>,
        project: ProjectId,
        from: &CheckoutId,
        files: &BTreeSet<String>,
    ) -> Result<BTreeMap<String, String>, String> {
        if self.roster()?.limited(self.key()?.public()) {
            self.until(project, |view| {
                let plan = &view.sharing.plan;
                let assigned = plan.participants.contains(&view.here.id()) && files.is_subset(&plan.files);
                (!assigned)
                    .then(|| "A machine with full access to the group must assign these files to this one.".to_owned())
            })
            .await?;
            return self.wait_for_files(project, BTreeMap::new()).await;
        }
        self.until(project, |view| {
            let grouped = view.folders.iter().any(|at| at.id() == *from);
            (!grouped).then(|| "The hub has not connected this checkout with the one it was added from.".to_owned())
        })
        .await?;
        let mut kept = BTreeMap::new();
        let mut accepted = BTreeSet::new();
        let mut held = BTreeSet::new();
        let View { here, folder, .. } = self.environment_view(project, &self.roster()?)?;
        for file in files {
            // Ignored where it comes from by a rule of that machine's own, a file could be committed here.
            match private_files::read(&self.environments.git, Path::new(&folder), file).await {
                Ok(copy) => {
                    accepted.insert(file.clone());
                    held.extend(copy.map(|_| file.clone()));
                }
                Err(why) => drop(kept.insert(file.clone(), why)),
            }
        }
        if !accepted.is_empty() {
            self.share(project, |shared| {
                shared.files.extend(accepted.iter().cloned());
                shared.participants.insert(from.clone());
            })
            .await?;
        }
        self.until(project, |view| {
            let file = held.iter().find(|file| !view.sharing.versions.contains_key(*file))?;
            Some(format!(
                "{file} is in this folder already, and the machine the project was added from has not shared its own \
                 copy to compare."
            ))
        })
        .await?;
        self.share(project, |shared| {
            if !shared.files.is_empty() {
                shared.participants.insert(here.id());
            }
        })
        .await?;
        self.wait_for_files(project, kept).await
    }

    async fn wait_for_files(
        self: &Arc<Self>,
        project: ProjectId,
        mut kept: BTreeMap<String, String>,
    ) -> Result<BTreeMap<String, String>, String> {
        let waited = Instant::now() + WITHIN;
        loop {
            let missing = self.missing(project).await?;
            // Which of two copies to keep is for the user to say, so no waiting settles it.
            if missing.values().all(|why| why == super::sync::CONFLICT) || Instant::now() >= waited {
                kept.extend(missing);
                return Ok(kept);
            }
            tokio::time::sleep(LOOKED_AGAIN).await;
        }
    }

    /// Returns once nothing is left to wait for, or with what still is.
    async fn until(&self, project: ProjectId, waiting: impl Fn(&View) -> Option<String>) -> Result<(), String> {
        let waited = Instant::now() + WITHIN;
        while let Some(why) = waiting(&self.environment_view(project, &self.roster()?)?) {
            if Instant::now() >= waited {
                return Err(why);
            }
            tokio::time::sleep(LOOKED_AGAIN).await;
        }
        Ok(())
    }

    async fn share(self: &Arc<Self>, project: ProjectId, change: impl Fn(&mut SharedFiles)) -> Result<(), String> {
        for _ in 0..TRIES {
            let expected = self.environment_view(project, &self.roster()?)?.choices();
            let mut choices = expected.clone();
            change(&mut choices.shared);
            if choices == expected {
                return Ok(());
            }
            match self.environment(project, EnvironmentAction::Save { expected, choices }).await {
                Err(why) if why == CHANGED => tokio::time::sleep(LOOKED_AGAIN).await,
                saved => return saved.map(drop),
            }
        }
        Err(CHANGED.into())
    }

    /// Each shared file that is not here in its current copy, with why.
    async fn missing(self: &Arc<Self>, project: ProjectId) -> Result<BTreeMap<String, String>, String> {
        let _guard = self.environments.editing(project).await;
        let mut view = self.environment_view(project, &self.roster()?)?;
        view.verify(self)?;
        let mut offline = BTreeSet::new();
        let mut missing = BTreeMap::new();
        for file in view.sharing.plan.files.clone() {
            if !view.shares(&file) {
                continue;
            }
            match self.reconcile_file(&mut view, &file, &mut offline).await {
                Ok((state, _)) if [super::sync::CURRENT, super::sync::PUBLISHED].contains(&state) => {}
                Ok((state, _)) => drop(missing.insert(file, state.to_owned())),
                Err(why) => drop(missing.insert(file, why)),
            }
        }
        Ok(missing)
    }
}
