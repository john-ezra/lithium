use super::{AgentFolder, Configuration, OwnedLink, Profiles, Settings};
use crate::machines::configuration::personal_skills::LibraryFiles;
use lithium_protocol::Home;
use std::io;
use std::path::{Path, PathBuf};

pub(crate) struct UninstallLibrary {
    pub(crate) skills: usize,
    pub(crate) instructions: usize,
    pub(crate) documents: usize,
    pub(crate) bytes: u64,
    pub(crate) destination: PathBuf,
    pub(crate) agents: Vec<String>,
    root: PathBuf,
    files: LibraryFiles,
    links: Vec<(PathBuf, OwnedLink)>,
}

impl UninstallLibrary {
    pub(crate) fn inspect(home: &Home) -> Result<Option<Self>, String> {
        Profiles::current().and_then(|profiles| Self::review(home, &profiles)).map_err(|e| e.to_string())
    }

    pub(super) fn review(home: &Home, profiles: &Profiles) -> io::Result<Option<Self>> {
        match home.path().symlink_metadata() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
            Ok(meta) if !meta.is_dir() => return Err(io::Error::other("Expected a real Lithium home directory.")),
            Ok(_) => {}
        }
        let root = home.path().canonicalize()?;
        let configuration = Configuration::new(home);
        if home.userdata().is_symlink() || configuration.file.symlink_metadata().is_ok_and(|m| !m.is_file()) {
            return Err(io::Error::other("Cannot safely read the agent configuration."));
        }
        let settings = configuration.read()?;
        if settings.source.as_ref().is_some_and(|source| *source != root) {
            return Ok(None);
        }
        let (files, folder) = LibraryFiles::read(&root)?;
        if folder.skills.is_empty() && folder.documents.is_empty() && files.documents == 0 {
            return Ok(None);
        }
        let mut review = Self {
            skills: folder.skills.len(),
            instructions: folder.documents.len(),
            documents: files.documents,
            bytes: files.bytes,
            destination: destination(&profiles.home)?,
            agents: Vec::new(),
            root,
            files,
            links: Vec::new(),
        };
        review.owned_links(profiles, &folder, settings);
        Ok(Some(review))
    }

    fn owned_links(&mut self, profiles: &Profiles, folder: &AgentFolder, settings: Settings) {
        for (harness, managed) in settings.native_skills {
            let before = self.links.len();
            let (primary, names) = profiles.locations(harness);
            for (profile, managed) in std::iter::once((primary, managed.primary)).chain(managed.profiles) {
                for (name, id) in managed.links {
                    if !folder.skills.contains(&name) {
                        continue;
                    }
                    let target = self.root.join("skills").join(&name);
                    let path = managed.destination.join(name);
                    if id.owns(&path, &target) {
                        self.links.push((path, OwnedLink { target, id }));
                    }
                }
                if let Some(global) = managed.global
                    && folder.documents.iter().any(|name| self.root.join(name) == global.target)
                {
                    let path = profile.join(names[0]);
                    if global.id.owns(&path, &global.target) {
                        self.links.push((path, global));
                    }
                }
            }
            if self.links.len() != before {
                self.agents.push(format!("{harness:?}"));
            }
        }
    }

    pub(crate) fn validate(&self) -> Result<(), String> {
        self.files.validate(&self.root).map_err(|e| e.to_string())
    }

    pub(crate) fn export(&self, update_links: bool) -> Result<(), String> {
        if update_links
            && let Some((path, _)) = self.links.iter().find(|(path, link)| !link.id.owns(path, &link.target))
        {
            return Err(format!("Cannot update the link at {}. It changed after review.", path.display()));
        }
        self.files
            .export(&self.root, &self.destination)
            .map_err(|e| format!("Cannot export the agent library to {}. {e}", self.destination.display()))?;
        if update_links {
            for (path, link) in &self.links {
                let target = self.destination.join(link.target.strip_prefix(&self.root).unwrap());
                link.switch(path, &target).map_err(|e| {
                    format!("Exported to {}. Cannot update {}. {e}", self.destination.display(), path.display())
                })?;
            }
        }
        Ok(())
    }

    pub(crate) fn remove(&self) -> Result<(), String> {
        self.files.remove(&self.root).map_err(|e| format!("Cannot remove the agent library. {e}"))
    }
}

fn destination(home: &Path) -> io::Result<PathBuf> {
    let mut path = home.join("Lithium-Config");
    for n in 2.. {
        match path.symlink_metadata() {
            Ok(_) => path = home.join(format!("Lithium-Config-{n}")),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(path),
            Err(e) => return Err(e),
        }
    }
    unreachable!()
}
