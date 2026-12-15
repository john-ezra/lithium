use lithium_protocol::configuration::AgentFolder;
use std::fs;
use std::io;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

pub(super) fn create(path: &Path) -> io::Result<()> {
    directory(path)?;
    for name in ["skills", "docs"] {
        directory(&path.join(name))?;
    }
    let instructions = path.join("AGENTS.md");
    if !instructions.try_exists()? {
        fs::OpenOptions::new().create_new(true).write(true).mode(0o600).open(instructions)?;
    }
    Ok(())
}

fn directory(path: &Path) -> io::Result<()> {
    match fs::DirBuilder::new().mode(0o700).create(path) {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists && path.symlink_metadata()?.is_dir() => Ok(()),
        result => result,
    }
}

pub(super) fn resolve(input: &str) -> io::Result<PathBuf> {
    let mut path = PathBuf::from(input);
    if let Ok(relative) = path.strip_prefix("~") {
        path =
            PathBuf::from(std::env::var_os("HOME").ok_or_else(|| io::Error::other("HOME is not set"))?).join(relative);
    }
    if !path.is_absolute() {
        return Err(io::Error::other("Use an absolute path or start with ~/"));
    }
    path.canonicalize()
}

pub(super) fn inspect(path: &Path) -> io::Result<AgentFolder> {
    let mut folder = AgentFolder {
        path: path.to_str().ok_or_else(|| io::Error::other("Use a UTF-8 path"))?.to_owned(),
        instructions: None,
        documents: Vec::new(),
        skills: Vec::new(),
    };
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let Ok(name) = entry.file_name().into_string() else { continue };
        if name.starts_with('.') {
            continue;
        }
        if name.ends_with(".md") && entry.file_type()?.is_file() {
            folder.documents.push(name);
        } else if name == "skills" && entry.file_type()?.is_dir() {
            for skill in fs::read_dir(entry.path())? {
                let skill = skill?;
                let Ok(name) = skill.file_name().into_string() else { continue };
                if !name.starts_with('.')
                    && skill.file_type()?.is_dir()
                    && skill.path().join("SKILL.md").symlink_metadata().is_ok_and(|m| m.is_file())
                {
                    folder.skills.push(name);
                }
            }
        }
    }
    folder.documents.sort();
    folder.skills.sort();
    Ok(folder)
}
