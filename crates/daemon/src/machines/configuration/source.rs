use lithium_protocol::configuration::AgentFolder;
use std::fs;
use std::io;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

pub(super) fn create(path: &Path) -> io::Result<()> {
    if path.try_exists()? && fs::read_dir(path)?.next().is_some() {
        return Err(io::Error::other("Choose an empty folder or use the existing library."));
    }
    fs::DirBuilder::new().mode(0o700).recursive(true).create(path)?;
    for name in ["skills", "docs"] {
        fs::DirBuilder::new().mode(0o700).create(path.join(name))?;
    }
    fs::OpenOptions::new().create_new(true).write(true).mode(0o600).open(path.join("AGENTS.md"))?;
    Ok(())
}

pub(super) fn resolve(input: &str, home: &Path) -> io::Result<PathBuf> {
    let mut path = PathBuf::from(input);
    if let Ok(relative) = path.strip_prefix("~") {
        path =
            PathBuf::from(std::env::var_os("HOME").ok_or_else(|| io::Error::other("HOME is not set"))?).join(relative);
    }
    if !path.is_absolute() {
        return Err(io::Error::other("Use an absolute path or start with ~/"));
    }
    let resolved = projected(&path)?;
    let home = home.canonicalize()?;
    if resolved.starts_with(&home)
        || home.starts_with(resolved.join("docs"))
        || home.starts_with(resolved.join("skills"))
    {
        return Err(io::Error::other("Keep the library and Lithium’s private data separate."));
    }
    Ok(resolved)
}

pub(super) fn projected(path: &Path) -> io::Result<PathBuf> {
    // Resolve existing parents before creating anything. A link can lead back into disposable application data.
    let ancestor = existing_parent(path)?;
    if ancestor != path && !ancestor.metadata()?.is_dir() {
        return Err(io::Error::other("A file is in the way of this folder."));
    }
    let suffix = path.strip_prefix(ancestor).unwrap();
    if suffix.components().any(|part| part == std::path::Component::ParentDir) {
        return Err(io::Error::other("Use a direct path for a new folder."));
    }
    let mut resolved = ancestor.canonicalize()?;
    if ancestor != path {
        resolved.push(suffix);
    }
    Ok(resolved)
}

fn existing_parent(path: &Path) -> io::Result<&Path> {
    let mut ancestor = path;
    while ancestor.symlink_metadata().is_err_and(|e| e.kind() == io::ErrorKind::NotFound) {
        ancestor = ancestor.parent().ok_or_else(|| io::Error::other("Cannot find the parent folder."))?;
    }
    Ok(ancestor)
}

// Compare directory entries without resolving the link that might be changed.
pub(super) fn entry_path(path: &Path) -> io::Result<PathBuf> {
    let name = path.file_name().ok_or_else(|| io::Error::other("Expected a native filename."))?;
    Ok(projected(path.parent().unwrap())?.join(name))
}

// For comparison only. A dangling link may become usable after creation. An existing link about to change
// must be treated as the end of the chain, even when its current target is shared.
pub(super) fn future_path(path: &Path, changing: Option<&Path>) -> io::Result<PathBuf> {
    let mut path = path.to_owned();
    for _ in 0..40 {
        let ancestor = existing_parent(&path)?;
        if !ancestor.is_symlink() {
            return projected(&path);
        }
        if let Some(link) = changing
            && ancestor == path
            && let entry = entry_path(ancestor)?
            && entry.starts_with(link)
        {
            return Ok(entry);
        }
        let target = ancestor.parent().unwrap().join(fs::read_link(ancestor)?);
        path = if ancestor == path { target } else { target.join(path.strip_prefix(ancestor).unwrap()) };
    }
    Err(io::Error::other("Cannot resolve the harness search path."))
}

pub(super) fn inspect(path: &Path, home: &Path) -> io::Result<AgentFolder> {
    // Chosen folders are saved resolved. Legacy defaults and replicas kept the spelling of LITHIUM_HOME.
    let expected = match path.strip_prefix(home) {
        Ok(relative) => home.canonicalize()?.join(relative),
        Err(_) => path.to_owned(),
    };
    let path = path.canonicalize()?;
    if path != expected {
        return Err(io::Error::other("The library path now points elsewhere. Choose the folder again."));
    }
    let mut folder = AgentFolder {
        unavailable: false,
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
