use super::{CHANGED, Change, Checkout, Machines, PublicKey, Revision, View, files, hub, private_files, said};
use crate::machines::{
    exchange::{Answer, Request},
    noise::random_id,
};
use lithium_protocol::{Bytes, ProjectId};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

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
        if (view.here.owner != caller && !roster.enabled(caller))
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
        &self,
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
            if at == view.here || offline.contains(&at.owner) || !view.sharing.plan.participants.contains(&at.id()) {
                continue;
            }
            let request =
                Transfer { group, from: at.project, to: view.here.project, file: file.into(), token: revision.token };
            let bytes = if at.owner == view.here.owner {
                self.private_file(at.owner, request).await.ok()
            } else {
                let Some(entry) = roster.of(&at.owner).filter(|_| roster.enabled(at.owner)) else { continue };
                let ask = Request::PrivateFile { request: Box::new(request) };
                match self.ask(&at.owner, entry.entry.dialed_at(), &ask).await {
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
                if (at.owner != view.here.owner && !roster.enabled(at.owner))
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
        let copy = view.local.copies.entry(file.into()).or_default();
        if copy.pending.as_ref().is_some_and(|mark| Some(mark.token) == expected) {
            copy.base = copy.pending.take();
        }
        copy.pending = Some(Mark { token, digest });
        view.local.save(&self.directory, project)?;
        let change = Change::Publish { project, file: file.to_owned(), token, expected };
        self.administer(hub::Change::Environment(Box::new(change))).await?;
        let copy = view.local.copies.get_mut(file).unwrap();
        copy.base = copy.pending.take();
        view.local.save(&self.directory, project)
    }

    async fn reconcile_file(
        &self,
        view: &mut View,
        file: &str,
        offline: &mut BTreeSet<PublicKey>,
    ) -> Result<&'static str, String> {
        let git = &self.environments.git;
        let root = Path::new(&view.folder);
        let bytes = private_files::read(git, root, file).await?;
        if !view.shares(file) {
            return bytes.is_some().then_some("Local only").ok_or_else(|| "Missing local file".into());
        }
        self.standing().require_work()?;
        let revision = view.sharing.versions.get(file);
        let copy = view.local.copies.get(file);
        let local = bytes.as_deref().map(digest);
        let known = revision.and_then(|r| copy?.at(r.token));
        if let Some(hash) = local {
            if known.is_some_and(|mark| mark.digest == hash) {
                return Ok("Current");
            }
            if revision.is_none() || known.is_some() {
                self.publish_file(view, file, hash, revision.map(|r| r.token)).await?;
                return Ok("Published");
            }
        }
        let revision = revision.ok_or("Missing. Waiting for the first copy.")?;
        let incoming = self.fetch_private(view, file, revision, offline).await?;
        if bytes.as_ref() != Some(&incoming) {
            if local.is_some_and(|hash| copy.and_then(|held| held.base.as_ref()).is_none_or(|base| base.digest != hash))
            {
                return Ok("Conflict. Local changes preserved. Keep local or reconcile the copies.");
            }
            view.verify(git).await?;
            private_files::write(git, root, file, bytes.as_deref(), &incoming).await?;
        }
        let base = Mark { token: revision.token, digest: digest(&incoming) };
        view.local.copies.insert(file.into(), Copy { base: Some(base), pending: None });
        view.local.save(&self.directory, view.here.project)?;
        Ok("Current")
    }

    pub(super) async fn reconcile(&self, view: &mut View) -> BTreeMap<String, String> {
        let mut offline = BTreeSet::new();
        let mut status = BTreeMap::new();
        for file in view.choices().files(&view.here.id()) {
            let result = self.reconcile_file(view, &file, &mut offline).await;
            status.insert(file, result.map(str::to_owned).unwrap_or_else(|reason| reason));
        }
        status
    }

    fn participating(&self) -> Result<Vec<ProjectId>, String> {
        let roster = self.roster()?;
        let Some(group) = roster.authority else { return Ok(Vec::new()) };
        let Some(key) = files::read_key(&self.directory).map_err(said)? else { return Ok(Vec::new()) };
        let own = key.public().member_id();
        Ok(group
            .projects
            .0
            .iter()
            .filter(|d| !d.environment.plan.files.is_empty())
            .flat_map(|d| &d.environment.plan.participants)
            .filter(|at| at.member == own)
            .map(|at| at.project)
            .collect())
    }

    pub(crate) async fn watch_environments(self: Arc<Self>) {
        let mut watching = BTreeMap::new();
        loop {
            if let Ok(ids) = self.participating() {
                watching.retain(|id, _| ids.contains(id));
                for id in ids {
                    let _ = self.sync_changes(id, watching.entry(id).or_default()).await;
                }
            }
            tokio::select! {
                _ = self.environments.changed.notified() => {},
                _ = tokio::time::sleep(Duration::from_secs(3)), if !watching.is_empty() => {}
            }
        }
    }

    // Never run Git or contact another machine for a file whose local metadata and published revision are unchanged.
    async fn sync_changes(&self, id: ProjectId, before: &mut BTreeMap<String, Observed>) -> Result<(), String> {
        let view = self.environment_view(id, &self.roster()?)?;
        let paths = view.sharing.plan.files.difference(&view.local.paths).cloned().collect::<Vec<_>>();
        before.retain(|path, _| view.shares(path));
        if paths.is_empty() {
            return Ok(());
        }
        let folder = view.folder;
        let (paths, stamps) = tokio::task::spawn_blocking(move || {
            let stamps = private_files::stamps(Path::new(&folder), &paths);
            (paths, stamps)
        })
        .await
        .map_err(|_| CHANGED)?;
        let mut dirty = Vec::new();
        for (file, stamp) in paths.into_iter().zip(stamps) {
            let token = view.sharing.versions.get(&file).map(|rev| rev.token);
            if before.get(&file).is_none_or(|old| {
                old.token != token || old.stamp != stamp || old.retry.is_some_and(|due| due <= Instant::now())
            }) {
                dirty.push((file, Observed { token, stamp, retry: None }));
            }
        }
        if dirty.is_empty() {
            return Ok(());
        }
        let _guard = self.environments.editing(id).await;
        let mut view = self.environment_view(id, &self.roster()?)?;
        let verified = view.verify(&self.environments.git).await.is_ok();
        let mut offline = BTreeSet::new();
        for (file, mut observed) in dirty {
            if !view.shares(&file) {
                continue;
            }
            if !verified || self.reconcile_file(&mut view, &file, &mut offline).await.is_err() {
                observed.retry = Some(Instant::now() + Duration::from_secs(30));
            }
            before.insert(file, observed);
        }
        Ok(())
    }
}

struct Observed {
    stamp: Option<(u64, i64, i64)>,
    token: Option<[u8; 16]>,
    retry: Option<Instant>,
}
