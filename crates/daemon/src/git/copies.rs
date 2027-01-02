//! Git supplies a detached HEAD and index. The task's snapshot supplies the files, including local edits.
//! All commands here use the daemon's offline Git environment with hooks disabled.

use super::{Git, PRINTED, Purpose};
use std::fs;
use std::path::Path;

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
    pub(crate) async fn copy_worktree(&self, source: &Path, destination: &Path, commit: &str) -> Result<(), String> {
        let root = lithium_protocol::canonical(source).map_err(|error| error.to_string())?;
        if self.top(source).await.as_deref() != Some(&root) {
            return Err("The existing folder is not a Git checkout root.".into());
        }
        empty_destination(destination)?;
        let path = destination.to_str().ok_or("The working copy needs a UTF-8 path.")?;
        let add =
            ["--no-replace-objects", "worktree", "add", "--quiet", "--no-checkout", "--detach", "--", path, commit];
        self.run(source, Purpose::Draft, PRINTED, add).await?.succeeded("Git could not create the worktree")?;
        let read = ["--no-replace-objects", "read-tree", "--no-sparse-checkout", commit];
        self.run(destination, Purpose::Draft, PRINTED, read).await?.succeeded("Git could not prepare the index")?;
        Ok(())
    }
}
