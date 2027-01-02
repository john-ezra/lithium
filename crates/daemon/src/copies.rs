//! Capture a project's current files for a new thread or a direct copy to a linked machine.
mod files;
mod transfer;
pub(crate) use transfer::{Receiving, add};

use crate::daemon::Daemon;
use crate::setup::AskedBy;
use lithium_protocol::{ProjectId, SendId};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

fn problem(error: impl std::fmt::Display) -> String {
    format!("Could not prepare the working copy. {error}")
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(f).await.map_err(problem)?
}

#[derive(Serialize, Deserialize)]
struct Snapshot {
    files: files::Manifest,
    /// Relative checkout root to HEAD, including nested repositories and submodules.
    repositories: BTreeMap<String, String>,
}

async fn capture(daemon: &Daemon, project: ProjectId, folder: &Path) -> Result<(Snapshot, files::Blobs), String> {
    let private = daemon.machines.private_paths(project)?;
    let root = folder.to_owned();
    let git = daemon.git().clone();
    let (files, blobs, roots) = blocking(move || files::capture(&git, &root, &private)).await?;
    let mut repositories = BTreeMap::new();
    for root in roots {
        if let Some(commit) = daemon.git().commit(&folder.join(&root)).await {
            repositories.insert(root, commit);
        }
    }
    Ok((Snapshot { files, repositories }, blobs))
}

fn fresh(folder: &Path) -> Result<(), String> {
    let parent = folder.parent().ok_or("A working copy needs a parent folder.")?;
    fs::create_dir_all(parent).map_err(problem)?;
    fs::create_dir(folder).map_err(problem)
}

/// Only the start that made this directory can undo it, until the thread owns it.
pub(crate) struct Prepared {
    pub path: String,
    worktrees: Vec<PathBuf>,
}

impl Prepared {
    pub(crate) async fn undo(&self, daemon: &Daemon, why: String) -> String {
        // Remove inner worktrees before their parents, so each Git registration can be removed too.
        #[cfg(unix)]
        for path in self.worktrees.iter().rev() {
            if let Err(error) = daemon.git().remove_linked_checkout(path).await {
                return format!("{why} {error}. The unfinished copy is at {}.", self.path);
            }
        }
        #[cfg(windows)]
        let _ = daemon;
        let path = self.path.clone();
        let removed = tokio::task::spawn_blocking(move || fs::remove_dir_all(path)).await;
        match removed.map_err(std::io::Error::other).flatten() {
            Ok(()) => why,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => why,
            Err(e) => format!("{why} Could not remove the unfinished copy at {}. {e}", self.path),
        }
    }
}

pub(crate) async fn local(
    daemon: &Daemon,
    project: ProjectId,
    folder: &Path,
    id: SendId,
    asked_by: AskedBy,
) -> Result<Prepared, String> {
    let (snapshot, blobs) = capture(daemon, project, folder).await?;
    let target = daemon.store().home().worktrees().join(format!("copy-{id}"));
    let path = target.to_str().ok_or("The working copy needs a UTF-8 path.")?.to_owned();
    fresh(&target)?;
    let mut copy = Prepared { path, worktrees: Vec::new() };
    let prepare = async {
        for (relative, commit) in &snapshot.repositories {
            let source = folder.join(relative);
            let checkout = target.join(relative);
            if !relative.is_empty() {
                fresh(&checkout)?;
            }
            let made = daemon.git().copy_worktree(&source, &checkout, commit).await;
            // Git can have registered the worktree even if preparing the index failed.
            if checkout.join(".git").is_file() {
                copy.worktrees.push(checkout);
            }
            made?;
        }
        let destination = target.clone();
        blocking(move || files::materialize(&destination, &snapshot.files, &blobs)).await?;
        if asked_by.runs_setup() {
            daemon.machines.prepare_worktree(project, &target).await?;
        }
        Ok(())
    };
    match prepare.await {
        Ok(()) => Ok(copy),
        Err(why) => Err(copy.undo(daemon, why).await),
    }
}
