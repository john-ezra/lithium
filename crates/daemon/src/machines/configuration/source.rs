use crate::machines::configuration::personal_skills;
use lithium_protocol::configuration::AgentFolder;
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

const GLOBAL_FILES: [&str; 4] = ["GLOBAL-AGENTS.md", "AGENTS.md", "CLAUDE.md", "GEMINI.md"];

pub(super) fn check_create(path: &Path, home: &Path) -> io::Result<()> {
    let default = path == home.canonicalize()?;
    if !default && path.try_exists()? && fs::read_dir(path)?.next().is_some() {
        return Err(io::Error::other("Choose an empty folder or use the existing library."));
    }
    if default {
        // The daemon already has data here. Only initialize missing guidance files.
        for name in ["skills", "docs"] {
            if path.join(name).symlink_metadata().is_ok_and(|meta| !meta.is_dir()) {
                return Err(io::Error::other(format!("Expected a directory at {}", path.join(name).display())));
            }
        }
    }
    Ok(())
}

pub(super) fn create(path: &Path, home: &Path) -> io::Result<bool> {
    check_create(path, home)?;
    fs::DirBuilder::new().mode(0o700).recursive(true).create(path)?;
    for name in ["skills", "docs"] {
        fs::DirBuilder::new().mode(0o700).recursive(true).create(path.join(name))?;
    }
    if GLOBAL_FILES.iter().any(|name| path.join(name).symlink_metadata().is_ok()) {
        return Ok(false);
    }
    fs::OpenOptions::new().create_new(true).write(true).mode(0o600).open(path.join("AGENTS.md"))?;
    Ok(true)
}

fn expand(input: &str) -> io::Result<PathBuf> {
    let mut path = PathBuf::from(input);
    if let Ok(relative) = path.strip_prefix("~") {
        path =
            PathBuf::from(std::env::var_os("HOME").ok_or_else(|| io::Error::other("HOME is not set"))?).join(relative);
    }
    if !path.is_absolute() {
        return Err(io::Error::other("Use an absolute path or start with ~/"));
    }
    Ok(path)
}

pub(super) fn resolve(input: &str, home: &Path) -> io::Result<PathBuf> {
    let path = expand(input)?;
    let resolved = projected(&path)?;
    if personal_skills::Profiles::current()?.reserved(&resolved) {
        return Err(io::Error::other("Choose a personal folder outside plugins, built-ins and synced skills."));
    }
    let explicit_home = path == home;
    let home = home.canonicalize()?;
    if resolved == home && (explicit_home || path == home) {
        return Ok(resolved);
    }
    if resolved.starts_with(&home)
        || home.starts_with(resolved.join("docs"))
        || home.starts_with(resolved.join("skills"))
    {
        return Err(io::Error::other("Choose the Lithium home itself or a folder outside its private data."));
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

// A registration can be missing at review time. Compare its spelling using the destination
// volume's rules, but always use the original paths to create or remove entries.
pub(super) struct NativePaths {
    insensitive: bool,
}

impl NativePaths {
    #[cfg(target_os = "macos")]
    pub fn at(directory: &Path) -> io::Result<Self> {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let parent = existing_parent(directory)?;
        let path = CString::new(parent.as_os_str().as_bytes())?;
        // SAFETY: path remains a valid NUL-terminated string throughout pathconf.
        let sensitive = unsafe { libc::pathconf(path.as_ptr(), libc::_PC_CASE_SENSITIVE) };
        Ok(Self { insensitive: sensitive != 1 })
    }

    #[cfg(not(target_os = "macos"))]
    pub fn at(_directory: &Path) -> io::Result<Self> {
        Ok(Self { insensitive: false })
    }

    pub fn key(&self, path: &Path) -> PathBuf {
        use unicode_normalization::UnicodeNormalization;
        if self.insensitive
            && let Some(text) = path.to_str()
        {
            return PathBuf::from(text.to_lowercase().nfd().collect::<String>());
        }
        path.to_owned()
    }

    pub fn aliases<'a>(&self, paths: impl Iterator<Item = &'a Path>) -> BTreeMap<PathBuf, PathBuf> {
        let mut aliases = BTreeMap::new();
        if self.insensitive {
            let mut seen = BTreeMap::new();
            for path in paths {
                let first = *seen.entry(self.key(path)).or_insert(path);
                if first != path {
                    aliases.insert(path.to_owned(), first.to_owned());
                }
            }
        }
        aliases
    }

    // Follow dangling aliases but stop at the entry being changed, even if it is a working link.
    pub fn future_key(&self, path: &Path, changing: &Path) -> io::Result<PathBuf> {
        let mut path = path.to_owned();
        for _ in 0..40 {
            let ancestor = existing_parent(&path)?;
            if !ancestor.is_symlink() {
                return Ok(self.key(&projected(&path)?));
            }
            let parent = ancestor.parent().unwrap();
            if ancestor == path {
                let entry = self.key(&projected(parent)?.join(ancestor.file_name().unwrap()));
                if entry.starts_with(changing) {
                    return Ok(entry);
                }
            }
            let target = parent.join(fs::read_link(ancestor)?);
            path = if ancestor == path { target } else { target.join(path.strip_prefix(ancestor).unwrap()) };
        }
        Err(io::Error::other("Cannot resolve the harness search path."))
    }
}

pub(super) fn inspect(path: &Path, home: &Path) -> io::Result<AgentFolder> {
    let home = home.canonicalize()?;
    if path.canonicalize()? != path || (path != home && path.starts_with(&home)) {
        return Err(io::Error::other("The library path now points elsewhere. Choose the folder again."));
    }
    if personal_skills::plugin(path)? {
        return Err(io::Error::other("Choose a personal library outside the plugin."));
    }
    let mut folder = empty(path)?;
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let Ok(name) = entry.file_name().into_string() else { continue };
        if name.starts_with('.') {
            continue;
        }
        if name.ends_with(".md")
            && (path != home || GLOBAL_FILES.contains(&name.as_str()))
            && entry.file_type()?.is_file()
        {
            folder.documents.push(name);
        } else if name == "skills" && entry.file_type()?.is_dir() {
            for skill in fs::read_dir(entry.path())? {
                let skill = skill?;
                let Ok(name) = skill.file_name().into_string() else { continue };
                if !name.starts_with('.')
                    && skill.file_type()?.is_dir()
                    && skill.path().join("SKILL.md").symlink_metadata().is_ok_and(|m| m.is_file())
                    && !personal_skills::plugin(&skill.path())?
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

pub(super) fn empty(path: &Path) -> io::Result<AgentFolder> {
    Ok(AgentFolder {
        unavailable: false,
        path: path.to_str().ok_or_else(|| io::Error::other("Use a UTF-8 path"))?.to_owned(),
        instructions: None,
        documents: Vec::new(),
        skills: Vec::new(),
    })
}

pub(super) fn default_document(folder: &AgentFolder) -> Option<String> {
    GLOBAL_FILES.iter().find_map(|name| folder.documents.iter().find(|doc| doc == name).cloned())
}

pub(super) fn has_documents(root: &Path) -> io::Result<bool> {
    let docs = root.join("docs");
    match docs.symlink_metadata() {
        Ok(meta) => Ok(!meta.is_dir() || fs::read_dir(docs)?.next().is_some()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// Accept either the library or its skills/ directory. Recheck the parent independently
/// so a path into a permitted child cannot select a reserved library.
pub(super) fn library(input: &str, home: &Path) -> io::Result<PathBuf> {
    let path = expand(input)?;
    if path.file_name().is_some_and(|name| name == "skills")
        && !path.join("skills").is_dir()
        && let Some(parent) = path.parent()
        && path.symlink_metadata().is_ok_and(|m| m.is_dir())
    {
        return resolve(&parent.display().to_string(), home);
    }
    let path = resolve(input, home)?;
    if !path.join("skills").is_dir() && fs::read_dir(&path)?.flatten().any(|e| e.path().join("SKILL.md").is_file()) {
        return Err(io::Error::other("Choose a library with packages under skills/, or its skills/ directory."));
    }
    Ok(path)
}
