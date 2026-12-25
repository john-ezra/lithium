//! A new checkout joins the private files the project shares, as adding a project to a machine asks. The checkout joins
//! by itself, through the hub, so that it does not matter who asked or whether they are still there. It joins last: the
//! folder may be an older checkout with copies of its own, and the first copy published is the one the others take.

use super::{CHANGED, EnvironmentAction, Machines, View};
use crate::private_files;
use lithium_protocol::ProjectId;
use lithium_protocol::environment::{CheckoutId, SharedFiles};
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
    /// Takes part in the files the checkout `from` shares, with `files` of its own shared too. Returns once they are
    /// here, or with what kept each of the rest.
    pub(crate) async fn join_environment(
        self: &Arc<Self>,
        project: ProjectId,
        from: &CheckoutId,
        files: &BTreeSet<String>,
    ) -> Result<BTreeMap<String, String>, String> {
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
        view.verify(&self.environments.git).await?;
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
