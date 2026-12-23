//! Work is offered for removal one checkout or scratch folder at a time. Git alone removes a
//! linked checkout, so its branch survives and its registration does not.

use super::inventory::Snapshot;
use crate::Git;
use lithium_protocol::{Home, canonical};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub(super) struct Work {
    pub(super) path: PathBuf,
    pub(super) worktree: bool,
    pub(super) bytes: u64,
    pub(super) changes: Option<usize>,
    contents: Snapshot,
    // A staged edit can change only the index, outside the linked checkout.
    registration: Option<(PathBuf, Snapshot)>,
}

impl Work {
    pub(super) fn inspect(home: &Home) -> Result<Vec<Self>, String> {
        let worktrees = home.worktrees();
        let mut folders = directories(&home.scratch())?;
        for repository in directories(&worktrees)? {
            folders.extend(directories(&repository)?);
        }
        folders.sort_unstable();

        let git = Git::installed();
        let runtime = runtime()?;
        let mut work = Vec::new();
        for path in folders {
            let linked_only = path.starts_with(&worktrees);
            let marker = path.join(".git");
            if linked_only && !marker.symlink_metadata().is_ok_and(|meta| meta.is_file()) {
                continue;
            }
            let contents = Snapshot::of(&path)?;
            if contents.is_empty() || contents.nested_checkout() {
                continue;
            }
            let mut registration = None;
            let changes = match marker.symlink_metadata() {
                Err(error) if !linked_only && error.kind() == io::ErrorKind::NotFound => None,
                Ok(meta) => {
                    if meta.is_file() {
                        let Some(directory) = runtime.block_on(git.worktree_registration(&path)) else { continue };
                        if !absent(&directory.join("locked")) {
                            continue;
                        }
                        let before = Snapshot::of(&directory)?;
                        registration = Some((directory, before));
                    } else if linked_only || !meta.is_dir() || !absent(&marker.join("worktrees")) {
                        // Removing the repository would strand any checkouts it owns elsewhere.
                        continue;
                    }
                    let Some(count) = runtime.block_on(git.uncommitted_files(&path)) else { continue };
                    Some(count)
                }
                _ => continue,
            };
            work.push(Self {
                path,
                worktree: registration.is_some(),
                bytes: contents.bytes(),
                changes,
                contents,
                registration,
            });
        }
        Ok(work)
    }

    pub(super) fn contains_repository(&self) -> bool {
        self.contents.repository
    }

    pub(super) fn validate(&self) -> Result<(), String> {
        let unchanged = |path: &Path, before: &Snapshot| {
            canonical(path).is_ok_and(|real| real == path) && Snapshot::of(path).is_ok_and(|now| now == *before)
        };
        if !unchanged(&self.path, &self.contents)
            || self.registration.as_ref().is_some_and(|(path, before)| !unchanged(path, before))
        {
            return Err(format!("{} changed since you reviewed it. Cleanup stopped.", self.path.display()));
        }
        Ok(())
    }

    pub(super) fn remove(&self) -> Result<(), String> {
        self.validate()?;
        let removed = if self.worktree {
            runtime()?.block_on(Git::installed().remove_linked_checkout(&self.path))
        } else {
            fs::remove_dir_all(&self.path).map_err(|error| error.to_string())
        };
        removed.map_err(|error| format!("Cannot remove {}: {error}", self.path.display()))
    }
}

pub(super) fn remove_empty_parents(home: &Home) -> Result<(), String> {
    for root in [home.scratch(), home.worktrees()] {
        for folder in directories(&root)? {
            super::cleanup::remove_empty(&folder)?;
        }
    }
    Ok(())
}

fn runtime() -> Result<tokio::runtime::Runtime, String> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| format!("Cannot run Git: {error}"))
}

fn absent(path: &Path) -> bool {
    path.symlink_metadata().is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
}

fn directories(root: &Path) -> Result<Vec<PathBuf>, String> {
    let cannot = |error| format!("Cannot inspect {}: {error}", root.display());
    let mut folders = Vec::new();
    if root.symlink_metadata().is_ok_and(|meta| meta.is_dir()) {
        for entry in fs::read_dir(root).map_err(cannot)? {
            let entry = entry.map_err(cannot)?;
            if entry.file_type().map_err(cannot)?.is_dir() {
                folders.push(entry.path());
            }
        }
    }
    Ok(folders)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::tests::git;
    use crate::store::tests::TestDirectory;

    #[test]
    fn an_edit_inside_a_reviewed_scratch_folder_prevents_its_removal() {
        let directory = TestDirectory::new();
        let home = Home::at(&directory.0);
        let drafts = home.scratch().join("thread/drafts");
        fs::create_dir_all(&drafts).unwrap();
        let draft = drafts.join("idea");
        fs::write(&draft, "first").unwrap();
        let reviewed = Work::inspect(&home).unwrap().pop().unwrap();

        fs::write(&draft, "a later edit").unwrap();
        assert!(reviewed.remove().is_err());
        assert_eq!(fs::read_to_string(draft).unwrap(), "a later edit");
    }

    #[test]
    fn removing_one_checkout_frees_its_branch_and_keeps_the_other_checkout() {
        let directory = TestDirectory::new();
        let home = Home::at(&directory.0);
        let project = directory.beside("project");
        fs::create_dir(&project).unwrap();
        git(&project, &["init", "-b", "main"]);
        let identity = ["-c", "user.name=Test", "-c", "user.email=test@example.com"];
        git(&project, &[&identity[..], &["commit", "--allow-empty", "-m", "First"]].concat());
        let selected = home.worktrees().join("project/selected");
        let kept = home.worktrees().join("project/kept");
        for path in [&selected, &kept] {
            git(&project, &["worktree", "add", path.to_str().unwrap()]);
            fs::write(path.join("draft"), "unfinished").unwrap();
        }

        let work = Work::inspect(&home).unwrap();
        work.iter().find(|item| item.path == selected).unwrap().remove().unwrap();

        assert!(!selected.exists());
        git(&project, &["switch", "selected"]);
        assert_eq!(fs::read_to_string(kept.join("draft")).unwrap(), "unfinished");
    }
}
