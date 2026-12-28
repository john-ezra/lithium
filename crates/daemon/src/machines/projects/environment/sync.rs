use super::peer::{Answer, Request};
use super::{CHANGED, Change, Checkout, Machines, PublicKey, Revision, View, hub, private_files, said};
use crate::machines::noise::random_id;
use lithium_protocol::{Bytes, ProjectId};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// What the checkout holds is what the group has, already or as of now.
pub(super) const CURRENT: &str = "Current";
pub(super) const PUBLISHED: &str = "Published";
pub(super) const CONFLICT: &str = "Conflict. Local changes preserved. Keep local or reconcile the copies.";

// Save the proposed mark before contacting the hub. Losing the reply cannot turn a successful publication
// into an unknown revision or make the next local edit look like a concurrent one.
#[derive(Default, Serialize, Deserialize)]
pub(super) struct Copy {
    base: Option<Mark>,
    pending: Option<Mark>,
}

#[derive(Serialize, Deserialize)]
struct Mark {
    token: [u8; 16],
    digest: [u8; 32],
}

impl Copy {
    fn at(&self, token: [u8; 16]) -> Option<&Mark> {
        self.pending.iter().chain(&self.base).find(|mark| mark.token == token)
    }
}

fn digest(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

#[derive(Serialize, Deserialize)]
pub(in crate::machines) struct Transfer {
    group: [u8; 16],
    from: ProjectId,
    to: ProjectId,
    file: String,
    token: [u8; 16],
}

impl Machines {
    fn source(&self, caller: PublicKey, request: &Transfer) -> Result<View, String> {
        let roster = self.roster()?;
        if roster.group_id() != Some(request.group) || !self.standing().takes_work() {
            return Err(CHANGED.into());
        }
        let view = self.environment_view(request.from, &roster)?;
        let to = Checkout { owner: caller, project: request.to };
        if !roster.full(view.here.owner)
            || (view.here.owner != caller && !roster.enabled(caller))
            || !view.shares(&request.file)
            || !view.sharing.plan.participants.contains(&to.id())
            || view.sharing.versions.get(&request.file).map(|r| r.token) != Some(request.token)
        {
            return Err(CHANGED.into());
        }
        Ok(view)
    }

    pub(in crate::machines) async fn private_file(
        &self,
        caller: PublicKey,
        request: Transfer,
    ) -> Result<Bytes, String> {
        let view = self.source(caller, &request)?;
        let mark = view.local.copies.get(&request.file).and_then(|copy| copy.at(request.token)).ok_or(CHANGED)?;
        let git = &self.environments.git;
        view.verify(git).await?;
        let bytes = private_files::read(git, Path::new(&view.folder), &request.file).await?.ok_or(CHANGED)?;
        if mark.digest != digest(&bytes) {
            return Err(CHANGED.into());
        }
        self.source(caller, &request)?;
        Ok(Bytes(bytes))
    }

    async fn fetch_private(
        self: &Arc<Self>,
        view: &View,
        file: &str,
        revision: &Revision,
        offline: &mut BTreeSet<PublicKey>,
    ) -> Result<Vec<u8>, String> {
        let roster = self.roster()?;
        let group = roster.group_id().ok_or(CHANGED)?;
        let mut sources = view.folders.clone();
        sources.sort_by_key(|at| at.id() != revision.writer);
        for at in sources {
            if at == view.here
                || !roster.full(at.owner)
                || offline.contains(&at.owner)
                || !view.sharing.plan.participants.contains(&at.id())
            {
                continue;
            }
            let request =
                Transfer { group, from: at.project, to: view.here.project, file: file.into(), token: revision.token };
            let bytes = if at.owner == view.here.owner {
                self.private_file(at.owner, request).await.ok()
            } else {
                if !roster.enabled(at.owner) {
                    continue;
                }
                let ask = Request::PrivateFile { request: Box::new(request) };
                match self.ask_project(at.owner, &ask).await {
                    Ok(Answer::PrivateFile { bytes }) => bytes,
                    _ => {
                        offline.insert(at.owner);
                        None
                    }
                }
            };
            if let Some(Bytes(bytes)) = bytes {
                let roster = self.roster()?;
                let now = self.environment_view(view.here.project, &roster)?;
                if !roster.full(at.owner)
                    || (at.owner != view.here.owner && !roster.enabled(at.owner))
                    || !now.shares(file)
                    || !now.sharing.plan.participants.contains(&at.id())
                    || now.sharing.versions.get(file) != Some(revision)
                {
                    return Err(CHANGED.into());
                }
                return Ok(bytes);
            }
        }
        Err("Waiting for a checkout with the current copy.".into())
    }

    async fn publish_file(
        &self,
        view: &mut View,
        file: &str,
        digest: [u8; 32],
        expected: Option<[u8; 16]>,
    ) -> Result<(), String> {
        let project = view.here.project;
        let token = random_id().map_err(said)?;
        view.local.copies.entry(file.into()).or_default().pending = Some(Mark { token, digest });
        view.local.save(&self.directory, project)?;
        let change = Change::Publish { project, file: file.to_owned(), token, expected };
        self.administer(hub::Change::Environment(Box::new(change))).await?;
        view.sharing.versions.insert(file.into(), Revision { token, writer: view.here.id() });
        let copy = view.local.copies.get_mut(file).unwrap();
        copy.base = copy.pending.take();
        view.local.save(&self.directory, project)
    }

    pub(super) async fn reconcile_file(
        self: &Arc<Self>,
        view: &mut View,
        file: &str,
        offline: &mut BTreeSet<PublicKey>,
    ) -> Result<(&'static str, Option<private_files::Stamp>), String> {
        let git = &self.environments.git;
        let root = Path::new(&view.folder);
        let bytes = private_files::read(git, root, file).await?;
        if !view.shares(file) {
            return bytes.is_some().then_some(("Local only", None)).ok_or_else(|| "Missing local file".into());
        }
        self.standing().require_work()?;
        let revision = view.sharing.versions.get(file);
        let token = revision.map(|r| r.token);
        // A matching hub revision also confirms a publish whose reply was lost.
        if let Some(copy) = view.local.copies.get_mut(file)
            && copy.pending.as_ref().is_some_and(|mark| Some(mark.token) == token)
        {
            copy.base = copy.pending.take();
            view.local.save(&self.directory, view.here.project)?;
        }
        let copy = view.local.copies.get(file);
        let local = bytes.as_deref().map(digest);
        let known = revision.and_then(|r| copy?.at(r.token));
        if let Some(hash) = local {
            if known.is_some_and(|mark| mark.digest == hash) {
                return Ok((CURRENT, None));
            }
            if (revision.is_none() || known.is_some()) && self.roster()?.full(view.here.owner) {
                self.publish_file(view, file, hash, token).await?;
                return Ok((PUBLISHED, None));
            }
        }
        let revision = revision.ok_or("Missing. Waiting for the first copy.")?;
        let incoming = self.fetch_private(view, file, revision, offline).await?;
        let mut written = None;
        if bytes.as_ref() != Some(&incoming) {
            if local.is_some_and(|hash| copy.and_then(|held| held.base.as_ref()).is_none_or(|base| base.digest != hash))
            {
                return Ok((CONFLICT, None));
            }
            view.verify(git).await?;
            written = Some(private_files::write(git, root, file, bytes.as_deref(), &incoming).await?);
        }
        let base = Mark { token: revision.token, digest: digest(&incoming) };
        view.local.copies.insert(file.into(), Copy { base: Some(base), pending: None });
        view.local.save(&self.directory, view.here.project)?;
        Ok((CURRENT, written))
    }

    pub(super) async fn reconcile(
        self: &Arc<Self>,
        view: &mut View,
        paths: BTreeSet<String>,
    ) -> BTreeMap<String, String> {
        let mut offline = BTreeSet::new();
        let mut status = BTreeMap::new();
        for file in paths {
            let result = self.reconcile_file(view, &file, &mut offline).await;
            status.insert(file, result.map(|(state, _)| state.to_owned()).unwrap_or_else(|reason| reason));
        }
        status
    }

    fn participating(&self) -> Result<BTreeMap<ProjectId, Arc<Watch>>, String> {
        let mut watches = BTreeMap::new();
        let roster = self.roster()?;
        let Some(group) = roster.authority.as_ref() else { return Ok(watches) };
        let Some(key) = self.existing_public().map_err(said)? else { return Ok(watches) };
        let projects = self.project_view.get().and_then(std::sync::Weak::upgrade).ok_or(CHANGED)?;
        let own = key.member_id();
        for definition in &group.projects.0 {
            let sharing = &definition.environment;
            if sharing.plan.files.is_empty() {
                continue;
            }
            for at in &sharing.plan.participants {
                if at.member != own {
                    continue;
                }
                let Some(project) = projects.get(at.project) else { continue };
                let local = super::Local::read(&self.directory, at.project)?;
                let paths: BTreeMap<_, _> = sharing
                    .plan
                    .files
                    .difference(&local.paths)
                    .map(|file| (file.clone(), sharing.versions.get(file).map(|r| r.token)))
                    .collect();
                if !paths.is_empty() {
                    watches.insert(at.project, Arc::new(Watch { folder: project.folder, paths }));
                }
            }
        }
        Ok(watches)
    }

    pub(crate) async fn watch_environments(self: Arc<Self>) {
        let mut watches = BTreeMap::new();
        let mut observed = BTreeMap::new();
        let mut reload = true;
        loop {
            if reload {
                let daemon = self.clone();
                if let Ok(Ok(next)) = tokio::task::spawn_blocking(move || daemon.participating()).await {
                    watches = next;
                    observed.retain(|id, _| watches.contains_key(id));
                    reload = false;
                }
            }
            for (&id, watch) in &watches {
                let _ = self.sync_changes(id, watch.clone(), observed.entry(id).or_default()).await;
            }
            tokio::select! {
                _ = self.environments.changed.notified() => reload = true,
                _ = tokio::time::sleep(Duration::from_secs(3)), if reload || !watches.is_empty() => {}
            }
        }
    }

    // The idle pass checks metadata only. Recheck the current sharing choices under the project lock before I/O.
    async fn sync_changes(
        self: &Arc<Self>,
        id: ProjectId,
        watch: Arc<Watch>,
        before: &mut BTreeMap<String, Observed>,
    ) -> Result<(), String> {
        before.retain(|path, _| watch.paths.contains_key(path));
        let (watch, stamps) = tokio::task::spawn_blocking(move || {
            let stamps = private_files::stamps(Path::new(&watch.folder), watch.paths.keys());
            (watch, stamps)
        })
        .await
        .map_err(|_| CHANGED)?;
        let mut dirty = Vec::new();
        for ((file, &token), stamp) in watch.paths.iter().zip(stamps) {
            if before.get(file).is_none_or(|old| {
                old.token != token || old.stamp != stamp || old.retry.is_some_and(|due| due <= Instant::now())
            }) {
                dirty.push((file, Observed { token, stamp, retry: None }));
            }
        }
        if dirty.is_empty() {
            return Ok(());
        }
        let _guard = self.environments.editing(id).await;
        let mut view = self.environment_view(id, &*self.roster()?)?;
        let verified = view.verify(&self.environments.git).await.is_ok();
        let mut offline = BTreeSet::new();
        for (file, mut observed) in dirty {
            if !view.shares(file) {
                continue;
            }
            if verified && let Ok((_, written)) = self.reconcile_file(&mut view, file, &mut offline).await {
                observed.token = view.sharing.versions.get(file).map(|r| r.token);
                observed.stamp = written.or(observed.stamp);
            } else {
                observed.retry = Some(Instant::now() + Duration::from_secs(30));
            }
            before.insert(file.clone(), observed);
        }
        Ok(())
    }
}

struct Watch {
    folder: String,
    paths: BTreeMap<String, Option<[u8; 16]>>,
}

struct Observed {
    stamp: Option<private_files::Stamp>,
    token: Option<[u8; 16]>,
    retry: Option<Instant>,
}
