//! Git supplies a detached HEAD and index. The task's snapshot supplies the files, including local edits.
//! All commands here use the daemon's offline Git environment with hooks disabled.

use super::{Git, PRINTED, Purpose, actions::Scratch, actions::ran, refused};
use std::fs::{self, File};
use std::path::Path;

pub(crate) const PACK_LIMIT: usize = 256 * 1024 * 1024;

fn object_format(commit: &str) -> Result<&'static str, String> {
    if commit.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        match commit.len() {
            40 => return Ok("sha1"),
            64 => return Ok("sha256"),
            _ => {}
        }
    }
    Err("A working copy needs a full Git commit ID.".into())
}

fn empty_destination(destination: &Path) -> Result<(), String> {
    if !destination.is_absolute() {
        return Err("A working copy needs an absolute path.".into());
    }
    if let Err(error) = fs::create_dir_all(destination) {
        return Err(error.to_string());
    }
    if !destination.symlink_metadata().is_ok_and(|meta| meta.is_dir())
        || fs::read_dir(destination).map_err(|error| error.to_string())?.next().is_some()
    {
        return Err("Choose an empty folder for the working copy.".into());
    }
    Ok(())
}

impl Git {
    pub(crate) async fn copy_git_available(&self, path: &Path) -> bool {
        self.run(path, Purpose::Read, PRINTED, ["--version"]).await.is_ok_and(|ran| ran.code == Some(0))
    }

    pub(crate) async fn is_shallow(&self, folder: &Path) -> Result<bool, String> {
        let _reading = self.reading.acquire().await.expect("the reads are never closed");
        let args = ["rev-parse", "--is-shallow-repository"];
        let state =
            self.run(folder, Purpose::Read, PRINTED, args).await?.succeeded("Git could not check the history")?;
        Ok(state.value() == "true")
    }

    pub(crate) async fn has_copy_commit(&self, folder: &Path, commit: &str) -> bool {
        if object_format(commit).is_err() || !folder.join(".git").exists() {
            return false;
        }
        let name = format!("{commit}^{{commit}}");
        let args = ["--no-replace-objects", "rev-parse", "--verify", "--quiet", "--end-of-options", &name];
        self.run(folder, Purpose::Read, PRINTED, args)
            .await
            .is_ok_and(|read| read.code == Some(0) && read.value().eq_ignore_ascii_case(commit))
    }

    /// Send only objects reachable from the selected commit. A peer can name an unrelated commit, or
    /// one we have never seen, so only use its proposed base once we know it is an ancestor.
    pub(crate) async fn copy_pack(&self, source: &Path, commit: &str, have: Option<&str>) -> Result<Vec<u8>, String> {
        if !self.has_copy_commit(source, commit).await {
            return Err("The selected commit is unavailable in the source repository.".into());
        }
        let mut revisions = format!("{commit}\n");
        if let Some(base) = have {
            object_format(base)?;
            let ancestor = ["--no-replace-objects", "merge-base", "--is-ancestor", base, commit];
            if self.run(source, Purpose::Draft, PRINTED, ancestor).await?.code == Some(0) {
                revisions.push_str(&format!("^{base}\n"));
            }
        }
        let scratch = Scratch::new().map_err(|error| error.to_string())?;
        let file = scratch.0.join("revisions");
        let input = fs::write(&file, revisions).and_then(|()| File::open(file)).map_err(|error| error.to_string())?;
        let args = ["--no-replace-objects", "pack-objects", "--quiet", "--revs", "--stdout"];
        let pack = self.output_fed(source, Purpose::Draft, PACK_LIMIT, args, &[], Some(input)).await?;
        if pack.cut {
            return Err("The Git objects for this copy exceed 256 MiB.".into());
        }
        if !pack.status.success() {
            return Err(refused(&String::from_utf8_lossy(&pack.stderr), "Git could not pack the selected commit"));
        }
        Ok(pack.stdout)
    }

    pub(crate) async fn copy_worktree(&self, source: &Path, destination: &Path, commit: &str) -> Result<(), String> {
        self.receive_copy(Some(source), destination, commit, None).await
    }

    /// A pack carries no refs or settings. Import it into the existing repository's object store when
    /// possible. Only a new repository needs an explicit HEAD update.
    pub(crate) async fn receive_copy(
        &self,
        existing: Option<&Path>,
        destination: &Path,
        commit: &str,
        pack: Option<&Path>,
    ) -> Result<(), String> {
        let format = object_format(commit)?;
        if let Some(source) = existing {
            let root = lithium_protocol::canonical(source).map_err(|error| error.to_string())?;
            if self.top(source).await.as_deref() != Some(&root) {
                return Err("The existing folder is not a Git checkout root.".into());
            }
        } else if pack.is_none() {
            return Err("A new repository needs the selected commit's Git objects.".into());
        }
        empty_destination(destination)?;
        if existing.is_none() {
            let format = format!("--object-format={format}");
            let init = ["init", "--quiet", "--template=", &format];
            self.run(destination, Purpose::Draft, PRINTED, init)
                .await?
                .succeeded("Git could not create a repository")?;
        }
        let repository = existing.unwrap_or(destination);
        if let Some(file) = pack {
            let input = lithium_protocol::unfollowed(File::options().read(true))
                .open(file)
                .map_err(|error| error.to_string())?;
            let metadata = input.metadata().map_err(|error| error.to_string())?;
            if !metadata.is_file() || metadata.len() > PACK_LIMIT as u64 {
                return Err("Expected a Git pack of at most 256 MiB.".into());
            }
            let unpack = ["--no-replace-objects", "index-pack", "--stdin", "--strict"];
            let output = self.output_fed(repository, Purpose::Draft, PRINTED, unpack, &[], Some(input)).await?;
            ran(output).succeeded("Git could not import the selected commit")?;
        }
        if !self.has_copy_commit(repository, commit).await {
            return Err("The selected commit is missing from this machine.".into());
        }
        if let Some(source) = existing {
            let path = destination.to_str().ok_or("The working copy needs a UTF-8 path.")?;
            let add =
                ["--no-replace-objects", "worktree", "add", "--quiet", "--no-checkout", "--detach", "--", path, commit];
            self.run(source, Purpose::Draft, PRINTED, add).await?.succeeded("Git could not create the worktree")?;
        } else {
            let update = ["--no-replace-objects", "update-ref", "--no-deref", "HEAD", commit];
            self.run(destination, Purpose::Draft, PRINTED, update).await?.succeeded("Git could not set HEAD")?;
        }
        let read = ["--no-replace-objects", "read-tree", "--no-sparse-checkout", commit];
        self.run(destination, Purpose::Draft, PRINTED, read).await?.succeeded("Git could not prepare the index")?;
        Ok(())
    }
}
