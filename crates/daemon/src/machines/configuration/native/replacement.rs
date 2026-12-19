// Exchange the original and a staged link on the native filesystem. Even an
// interrupted setup leaves a usable native entry and keeps the user's files.
use super::source;
use crate::machines::configuration::personal_skills::Package;
use lithium_protocol::configuration::{NativeConflict, SkillChange, SkillPlan};
use rustix::fs::{CWD, RenameFlags, renameat_with};
use std::fs;
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, symlink};
use std::path::Path;

pub(super) fn revision(path: &Path, skill: bool) -> io::Result<String> {
    let m = path.symlink_metadata()?;
    let id = format!("{}-{}-{}-{}", m.dev(), m.ino(), m.ctime(), m.ctime_nsec());
    if !skill {
        return Ok(id);
    }
    let package = Package::read(&path.canonicalize()?)?;
    Ok(format!("{id}-{}", package.revision()))
}

// Only an explicit review can authorize replacing a skill. Status and automatic
// registration need the conflict location but never the package contents.
pub(super) fn review(mut plan: SkillPlan) -> SkillPlan {
    for (name, change) in &mut plan.changes {
        if let SkillChange::Conflict(original) = change {
            match revision(&Path::new(&plan.destination).join(name), true) {
                Ok(id) => original.revision = id,
                Err(error) => *change = SkillChange::Blocked(error.to_string()),
            }
        }
    }
    plan
}

pub(super) fn conflict(path: &Path, profile: &Path) -> io::Result<NativeConflict> {
    let folder = profile.join(".lithium-originals");
    if source::projected(&folder)? != folder {
        return Err(io::Error::other("The originals folder points elsewhere."));
    }
    let name = path.file_name().unwrap().to_string_lossy();
    for n in 1.. {
        let backup = folder.join(format!("{name}-{n}"));
        match backup.symlink_metadata() {
            Ok(_) => continue,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Ok(NativeConflict { backup: backup.display().to_string(), revision: revision(path, false)? });
            }
            Err(e) => return Err(e),
        }
    }
    unreachable!()
}

pub(super) fn exchange(
    path: &Path,
    target: &Path,
    original: &NativeConflict,
    notices: &mut Vec<String>,
) -> io::Result<()> {
    let backup = Path::new(&original.backup);
    let folder = backup.parent().unwrap();
    fs::DirBuilder::new().mode(0o700).recursive(true).create(folder)?;
    let parent = path.parent().unwrap();
    if folder.canonicalize()? != folder
        || parent.canonicalize()? != parent
        || target.canonicalize()? != target
        || revision(path, target.is_dir())? != original.revision
    {
        return Err(io::Error::other("The native files changed. Review them again."));
    }
    symlink(target, backup)?;
    if let Err(error) = renameat_with(CWD, backup, CWD, path, RenameFlags::EXCHANGE) {
        let _ = fs::remove_file(backup);
        return Err(error.into());
    }
    notices.push(format!("Original saved at {}", backup.display()));
    Ok(())
}
