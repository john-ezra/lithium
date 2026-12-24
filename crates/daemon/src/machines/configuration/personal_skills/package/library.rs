use super::{Item, Package};
use crate::machines::configuration::source;
use crate::machines::noise::random_id;
use lithium_protocol::configuration::AgentFolder;
use rustix::fs::{CWD, RenameFlags, renameat_with};
use std::collections::BTreeMap;
use std::fs::{self, File, Permissions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

#[derive(PartialEq, Eq)]
pub(in crate::machines::configuration) struct LibraryFiles {
    package: Package,
    modes: BTreeMap<PathBuf, u32>,
    pub bytes: u64,
    pub documents: usize,
}

fn directory(path: &Path) -> io::Result<File> {
    File::options().read(true).custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW).open(path)
}

impl LibraryFiles {
    // The library root is also Lithium's private home. Only descend into recognized entries.
    pub fn read(root: &Path) -> io::Result<(Self, AgentFolder)> {
        let folder = source::inspect(root, root)?;
        let mut package = Package::default();
        let parent = directory(root)?;
        for name in &folder.documents {
            package.item(&parent, name.as_ref(), Path::new(name), 0)?;
        }
        if root.join("docs").symlink_metadata().is_ok_and(|m| m.is_dir()) {
            package.item(&parent, "docs".as_ref(), Path::new("docs"), 0)?;
        }
        let skills = root.join("skills");
        if skills.symlink_metadata().is_ok_and(|m| m.is_dir()) {
            let parent = directory(&skills)?;
            package.items.insert("skills".into(), Item::Directory);
            for name in &folder.skills {
                package.item(&parent, name.as_ref(), &Path::new("skills").join(name), 1)?;
            }
        }
        if let Some(problem) = package.problems.first() {
            return Err(io::Error::other(problem.clone()));
        }
        let mut modes = BTreeMap::new();
        let mut bytes = 0;
        let mut documents = 0;
        for (path, item) in &package.items {
            if !matches!(item, Item::Directory) && path.starts_with("docs") {
                documents += 1;
            }
            if !matches!(item, Item::Link(_)) {
                let metadata = root.join(path).symlink_metadata()?;
                modes.insert(path.clone(), metadata.permissions().mode() & 0o777);
                if metadata.is_file() {
                    bytes += metadata.len();
                }
            }
        }
        Ok((Self { package, modes, bytes, documents }, folder))
    }

    pub fn validate(&self, root: &Path) -> io::Result<()> {
        if Self::read(root)?.0 != *self {
            return Err(io::Error::other("The agent library changed. Review it again before removing it."));
        }
        Ok(())
    }

    pub fn export(&self, root: &Path, destination: &Path) -> io::Result<()> {
        if let Some(problem) = self.package.link_problems(root).into_iter().next() {
            return Err(io::Error::other(problem));
        }
        let portable = self.package.portable(root);
        let stage = destination.with_file_name(format!(".lithium-export-{:032x}", u128::from_le_bytes(random_id()?)));
        fs::DirBuilder::new().mode(0o700).create(&stage)?;
        let publish = || -> io::Result<()> {
            portable.copy_files(root, &stage)?;
            for (path, mode) in self.modes.iter().rev() {
                if self.package.items[path] == Item::Directory {
                    fs::set_permissions(stage.join(path), Permissions::from_mode(*mode))?;
                }
            }
            let (copy, _) = Self::read(&stage)?;
            if copy.package != portable || copy.modes != self.modes {
                return Err(io::Error::other("The exported library differs from the reviewed files."));
            }
            renameat_with(CWD, &stage, CWD, destination, RenameFlags::NOREPLACE)?;
            Ok(())
        };
        let result = publish();
        if result.is_err() {
            let _ = fs::remove_dir_all(stage);
        }
        result
    }

    pub fn remove(&self, root: &Path) -> io::Result<()> {
        self.validate(root)?;
        for (path, item) in self.package.items.iter().rev() {
            let path = root.join(path);
            if matches!(item, Item::Directory) {
                // A .git directory or another unreviewed entry protects its parents, too.
                if let Err(error) = fs::remove_dir(path)
                    && error.kind() != io::ErrorKind::DirectoryNotEmpty
                {
                    return Err(error);
                }
            } else {
                fs::remove_file(path)?;
            }
        }
        Ok(())
    }
}
