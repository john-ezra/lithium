//! A permanent copy travels on a dedicated connection. Only after every file is in place
//! is the new folder made visible. Registration, private files and setup then run as usual.

use super::{Snapshot, blocking, capture, files, fresh, problem};
use crate::daemon::Daemon;
use crate::delegation::remote::RemoteDaemon;
use crate::git::actions::Scratch;
use crate::projects::resolve_folder;
use lithium_protocol::request::{CopyAction, CopyPiece, CopyReply, WorkingCopy};
use lithium_protocol::{Bytes, ProjectId, SendId};
use std::collections::BTreeSet;
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use tokio::sync::Mutex;

const CHUNK: usize = 512 * 1024;
const LOST: &str = "The working copy connection dropped.";
const WRONG: &str = "Unexpected response while transferring a working copy.";

async fn call(far: &mut RemoteDaemon, name: SendId, action: CopyAction) -> Result<CopyReply, String> {
    far.ask(WorkingCopy { name, action }).await.map_err(|_| LOST.to_owned())?.map_err(|failure| failure.message)
}

async fn upload(
    far: &mut RemoteDaemon,
    name: SendId,
    blobs: impl IntoIterator<Item = (String, Vec<u8>)>,
) -> Result<(), String> {
    let mut batch = Vec::new();
    let mut sent = 0;
    for (hash, body) in blobs {
        let mut offset = 0;
        loop {
            let end = body.len().min(offset + CHUNK);
            let bytes = Bytes(body[offset..end].to_owned());
            sent += end - offset;
            batch.push(CopyPiece { hash: hash.clone(), offset: offset as u64, bytes, end: end == body.len() });
            if sent >= CHUNK || batch.len() == 256 {
                let action = CopyAction::Upload(std::mem::take(&mut batch));
                if call(far, name, action).await? != CopyReply::Received {
                    return Err(WRONG.into());
                }
                sent = 0;
            }
            if end == body.len() {
                break;
            }
            offset = end;
        }
    }
    if !batch.is_empty() && call(far, name, CopyAction::Upload(batch)).await? != CopyReply::Received {
        return Err(WRONG.into());
    }
    Ok(())
}

// A Git pack does not carry shallow boundaries. Keep the files without requiring
// the sender to fetch missing history or the receiver to accept an incomplete pack.
async fn manifest(daemon: &Daemon, root: &Path, snapshot: &mut Snapshot) -> Result<serde_json::Value, String> {
    for (path, commit) in std::mem::take(&mut snapshot.repositories) {
        if !daemon.git().is_shallow(&root.join(&path)).await? {
            snapshot.repositories.insert(path, commit);
        }
    }
    serde_json::to_value(snapshot).map_err(problem)
}

pub(crate) async fn add(
    daemon: &Daemon,
    far: &mut RemoteDaemon,
    project: ProjectId,
    folder: &str,
    identity: SendId,
) -> Result<String, String> {
    if !far.offers(lithium_protocol::DIRECT_COPY) || !far.offers(lithium_protocol::PROJECT_IDENTITY) {
        return Err("Update Lithium on the destination before copying current files.".into());
    }
    let source = daemon
        .project(project)
        .filter(|p| p.identity == Some(identity))
        .ok_or("The project changed before it could be copied.")?;
    let root = Path::new(&source.folder);
    let (mut snapshot, mut blobs) = capture(daemon, project, root).await?;
    let id = SendId::new().map_err(problem)?;
    let offer = CopyAction::Offer { manifest: manifest(daemon, root, &mut snapshot).await?, install: folder.into() };
    let CopyReply::Need { files, repositories } = call(far, id, offer).await? else {
        return Err(WRONG.into());
    };
    blobs.retain(|hash, _| files.contains(hash));
    upload(far, id, blobs).await?;
    for (path, have) in repositories {
        let commit = snapshot.repositories.get(&path).ok_or(WRONG)?;
        let pack = daemon.git().copy_pack(&root.join(&path), commit, have.as_deref()).await?;
        upload(far, id, [(pack_key(&path), pack)]).await?;
    }
    let CopyReply::Ready(folder) = call(far, id, CopyAction::Prepare).await? else {
        return Err(WRONG.into());
    };
    Ok(folder)
}

fn pack_key(path: &str) -> String {
    format!("pack-{}", files::digest(path.as_bytes()))
}

/// One incoming transfer per connection. A disconnect, cancellation or failed upload drops
/// the private staging directory, including every unfinished file and Git pack.
#[derive(Default)]
pub(crate) struct Receiving(Mutex<Option<Transfer>>);

struct Transfer {
    name: SendId,
    snapshot: Snapshot,
    destination: PathBuf,
    staging: Scratch,
    needed: BTreeSet<String>,
    remaining: usize,
}

impl Receiving {
    pub(crate) async fn receive(&self, daemon: &Daemon, request: WorkingCopy) -> Result<CopyReply, String> {
        daemon.machines.standing().require_agents()?;
        let mut active = self.0.lock().await;
        let name = request.name;
        match request.action {
            CopyAction::Offer { manifest, install } => {
                if active.is_some() {
                    return Err(WRONG.into());
                }
                let snapshot = serde_json::from_value(manifest).map_err(problem)?;
                let (transfer, need) = offer(daemon, name, snapshot, &install).await?;
                *active = Some(transfer);
                Ok(need)
            }
            CopyAction::Upload(pieces) => {
                let mut transfer = active.take().filter(|t| t.name == name).ok_or(WRONG)?;
                *active = Some(
                    blocking(move || {
                        for piece in pieces {
                            transfer.accept_piece(piece)?;
                        }
                        Ok(transfer)
                    })
                    .await?,
                );
                Ok(CopyReply::Received)
            }
            CopyAction::Prepare => {
                let transfer = active.take().filter(|t| t.name == name).ok_or(WRONG)?;
                transfer.install(daemon).await
            }
        }
    }
}

async fn offer(
    daemon: &Daemon,
    name: SendId,
    mut snapshot: Snapshot,
    install: &str,
) -> Result<(Transfer, CopyReply), String> {
    files::validate_paths(&snapshot.files, &[])?;
    let destination = permanent_path(install)?;
    available(daemon, &destination)?;
    let files: BTreeSet<_> = snapshot.files.values().map(|e| e.hash.clone()).collect();
    if !snapshot.repositories.is_empty() && !daemon.git().copy_git_available(&daemon.store().home().userdata()).await {
        snapshot.repositories.clear();
    }
    let mut needed = files.clone();
    for relative in snapshot.repositories.keys() {
        if !relative.is_empty() {
            crate::private_files::validate(relative)?;
        }
        needed.insert(pack_key(relative));
    }
    let repositories = snapshot.repositories.keys().map(|path| (path.clone(), None)).collect();
    let staging = destination.with_file_name(format!(".lithium-copy-{name}"));
    lithium_protocol::private_folder().create(&staging).map_err(problem)?;
    let transfer = Transfer { name, snapshot, destination, staging: Scratch(staging), needed, remaining: files::LIMIT };
    Ok((transfer, CopyReply::Need { files, repositories }))
}

fn permanent_path(typed: &str) -> Result<PathBuf, String> {
    let path = PathBuf::from(crate::projects::typed_folder(typed)?);
    let parent = path.parent().ok_or("Choose a folder below a directory.")?;
    fs::create_dir_all(parent).map_err(problem)?;
    let parent = lithium_protocol::canonical(parent).map_err(problem)?;
    Ok(parent.join(path.file_name().ok_or("Choose a project folder.")?))
}

fn available(daemon: &Daemon, path: &Path) -> Result<(), String> {
    if daemon.projects().knows_folder(path) {
        return Err("That folder is already a project. Choose a new folder for the copy.".into());
    }
    match path.symlink_metadata() {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(problem(error)),
        Ok(info) if info.is_dir() && fs::read_dir(path).map_err(problem)?.next().is_none() => Ok(()),
        _ => Err("Choose an empty folder or link the existing folder instead.".into()),
    }
}

impl Transfer {
    fn accept_piece(&mut self, piece: CopyPiece) -> Result<(), String> {
        if !self.needed.contains(&piece.hash) || piece.bytes.0.len() > CHUNK {
            return Err(WRONG.into());
        }
        if piece.hash.starts_with("pack-") {
            if piece.offset.saturating_add(piece.bytes.0.len() as u64) > crate::git::PACK_LIMIT as u64 {
                return Err("A Git pack exceeds the limit for a working copy.".into());
            }
        } else {
            self.remaining = self.remaining.checked_sub(piece.bytes.0.len()).ok_or(WRONG)?;
        }
        let path = self.staging.0.join(&piece.hash);
        let mut options = fs::File::options();
        options.append(true).create_new(piece.offset == 0);
        let mut file = lithium_protocol::unfollowed(&mut options).open(path).map_err(problem)?;
        if file.metadata().map_err(problem)?.len() != piece.offset {
            return Err(WRONG.into());
        }
        file.write_all(&piece.bytes.0).map_err(problem)?;
        if piece.end {
            self.needed.remove(&piece.hash);
        }
        Ok(())
    }

    async fn install(self, daemon: &Daemon) -> Result<CopyReply, String> {
        if !self.needed.is_empty() {
            return Err("Some project files have not arrived. Copy the project again.".into());
        }
        let root = self.staging.0.join("project");
        fresh(&root)?;
        for (relative, commit) in &self.snapshot.repositories {
            let pack = self.staging.0.join(pack_key(relative));
            daemon.git().receive_copy(None, &root.join(relative), commit, Some(&pack)).await?;
        }
        let (copy, root) = blocking(move || {
            let mut blobs = files::Blobs::new();
            for entry in self.snapshot.files.values() {
                if !blobs.contains_key(&entry.hash) {
                    let bytes = fs::read(self.staging.0.join(&entry.hash)).map_err(problem)?;
                    blobs.insert(entry.hash.clone(), bytes);
                }
            }
            files::materialize(&root, &self.snapshot.files, &blobs)?;
            Ok((self, root))
        })
        .await?;
        // Recheck after the upload. A concurrent save also makes the rename fail.
        available(daemon, &copy.destination)?;
        let path = copy.destination.to_str().ok_or("The destination needs a UTF-8 name.")?;
        fs::rename(&root, &copy.destination).map_err(problem)?;
        Ok(CopyReply::Ready(resolve_folder(path)?))
    }
}
