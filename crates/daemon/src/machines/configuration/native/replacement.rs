// Exchange the original and a staged link on the native filesystem. Even an
// interrupted setup leaves a usable native entry and keeps the user's files.
use super::source;
use lithium_protocol::configuration::NativeConflict;
use rustix::fs::{CWD, RenameFlags, renameat_with};
use std::fs;
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, symlink};
use std::path::Path;

fn revision(path: &Path) -> io::Result<String> {
    let stamp = |m: fs::Metadata| format!("{}-{}-{}-{}", m.dev(), m.ino(), m.ctime(), m.ctime_nsec());
    let meta = path.symlink_metadata()?;
    let manifest = if meta.is_dir() { stamp(path.join("SKILL.md").symlink_metadata()?) } else { String::new() };
    Ok(format!("{}-{manifest}", stamp(meta)))
}

pub(super) fn review(path: &Path, profile: &Path) -> io::Result<NativeConflict> {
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
                return Ok(NativeConflict { backup: backup.display().to_string(), revision: revision(path)? });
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
        || revision(path)? != original.revision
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
