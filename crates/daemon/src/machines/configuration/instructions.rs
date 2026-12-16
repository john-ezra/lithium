//! The harnesses read these links themselves. Selecting a different document or disconnecting a library never
//! changes a native file. Only a fresh preview, approved for one harness, can do that.

use super::{Settings, source};
use lithium_protocol::configuration::{AgentFolder, Harness, InstructionPreview, InstructionState};
use serde::{Deserialize, Serialize};
use std::fs::{self, DirBuilder};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, symlink};
use std::path::{Path, PathBuf};

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Link {
    location: String,
    document: String,
    device: u64,
    inode: u64,
    changed: (i64, i64),
}

impl Link {
    fn owns(&self, path: &Path) -> bool {
        Path::new(&self.location) == path && Self::at(path, &self.document).as_ref().ok() == Some(self)
    }

    // A user may replace a link with one of their own even when both happen to point at the same document.
    fn at(path: &Path, document: &str) -> io::Result<Self> {
        let meta = path.symlink_metadata()?;
        if !meta.is_symlink() || !points_to(path, Path::new(document)) {
            return Err(io::Error::other("The instructions link has changed."));
        }
        Ok(Self {
            location: utf8(path)?.into(),
            document: document.to_owned(),
            device: meta.dev(),
            inode: meta.ino(),
            changed: (meta.ctime(), meta.ctime_nsec()),
        })
    }
}

fn points_to(path: &Path, document: &Path) -> bool {
    fs::read_link(path).is_ok_and(|target| target == document)
        || path.canonicalize().is_ok_and(|target| target == document)
}

fn utf8(path: &Path) -> io::Result<&str> {
    path.to_str().ok_or_else(|| io::Error::other("Use a UTF-8 path for the harness profile."))
}

pub(super) struct Profiles {
    home: PathBuf,
    codex: PathBuf,
    claude: PathBuf,
}

impl Profiles {
    pub(super) fn local() -> Self {
        let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
        let profile = |key, name| std::env::var_os(key).map(PathBuf::from).unwrap_or_else(|| home.join(name));
        Self { codex: profile("CODEX_HOME", ".codex"), claude: profile("CLAUDE_CONFIG_DIR", ".claude"), home }
    }

    fn locations(&self, harness: Harness) -> (PathBuf, &'static [&'static str]) {
        match harness {
            Harness::Codex => (self.codex.clone(), &["AGENTS.md", "AGENTS.override.md"]),
            Harness::Claude => (self.claude.clone(), &["CLAUDE.md"]),
            // Antigravity combines all four files. Adding a second link would deliver the instructions twice.
            Harness::Antigravity => {
                (self.home.join(".gemini"), &["GEMINI.md", "AGENTS.md", "config/GEMINI.md", "config/AGENTS.md"])
            }
        }
    }

    pub(super) fn links(
        &self,
        settings: &mut Settings,
        folder: Option<&AgentFolder>,
        private: &Path,
        change: Option<(Box<InstructionPreview>, bool)>,
    ) -> io::Result<Vec<InstructionPreview>> {
        let Some(folder) = folder.filter(|f| !f.unavailable) else {
            return if change.is_none() { Ok(Vec::new()) } else { Err(io::Error::other("Library unavailable.")) };
        };
        let selected =
            folder.instructions.as_ref().map(|name| Path::new(&folder.path).join(name).display().to_string());
        let inspect = |settings: &Settings, harness| {
            let state = self
                .inspect(harness, settings, folder, private, selected.as_deref())
                .unwrap_or_else(|error| InstructionState::Blocked(error.to_string()));
            InstructionPreview { harness, selected: selected.clone(), state }
        };
        if let Some((approved, enabled)) = change {
            let current = inspect(settings, approved.harness);
            if current != *approved {
                return Err(io::Error::other("Instructions changed. Refresh and review the link again."));
            }
            settings.change_link(current, enabled)?;
        }
        Ok(Harness::ALL.into_iter().map(|harness| inspect(settings, harness)).collect())
    }

    fn check_independent(&self, harness: Harness, selected_profile: &Path, location: &Path) -> io::Result<()> {
        let parent = location.parent().unwrap();
        let paths = source::NativePaths::at(parent)?;
        let entry = paths.key(&source::projected(parent)?.join(location.file_name().unwrap()));
        for other in Harness::ALL {
            let (profile, files) = self.locations(other);
            let profile = if other == harness { selected_profile } else { &profile };
            if !profile.is_absolute() {
                continue;
            }
            for file in files {
                let path = profile.join(file);
                if other == harness && path == location {
                    continue;
                }
                if paths.future_key(&path, &entry).is_ok_and(|target| target == entry) {
                    return Err(io::Error::other(format!(
                        "Changing {} would also affect {}. Separate these locations and refresh.",
                        location.display(),
                        path.display()
                    )));
                }
            }
        }
        Ok(())
    }

    fn inspect(
        &self,
        harness: Harness,
        settings: &Settings,
        folder: &AgentFolder,
        private: &Path,
        selected: Option<&str>,
    ) -> io::Result<InstructionState> {
        if Path::new(&folder.path).starts_with(private.canonicalize()?) {
            return Err(io::Error::other("Move the library outside Lithium’s private home before linking."));
        }
        let (profile, files) = self.locations(harness);
        if !profile.is_absolute() {
            return Err(io::Error::other("Use an absolute path for the harness profile."));
        }
        let profile = source::resolve(utf8(&profile)?, private)?;
        let mut found = Vec::new();
        for file in files {
            let path = profile.join(file);
            match path.symlink_metadata() {
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
                Ok(_) => found.push(path),
            }
        }
        // Another native file can block sharing without taking away ownership of our link.
        if let Some(link) = settings.native_instructions.get(&harness)
            && let Some(path) = found.iter().find(|p| link.owns(p))
        {
            self.check_independent(harness, &profile, path)?;
            let blocked_by = found.iter().find(|p| *p != path).map(|p| p.display().to_string());
            return Ok(InstructionState::Managed {
                location: link.location.clone(),
                document: link.document.clone(),
                blocked_by,
            });
        }
        let path = match found.as_slice() {
            [] => {
                let path = profile.join(files[0]);
                self.check_independent(harness, &profile, &path)?;
                return Ok(InstructionState::Available { location: utf8(&path)?.to_owned() });
            }
            [path] => path,
            [first, second, ..] => {
                return Err(io::Error::other(format!(
                    "Check the native files at {} and {}.",
                    first.display(),
                    second.display()
                )));
            }
        };
        if !path.is_symlink() {
            return Err(io::Error::other(format!(
                "A file already exists at {}. To share instructions, move it aside and refresh.",
                path.display()
            )));
        }
        self.check_independent(harness, &profile, path)?;
        let location = utf8(path)?.to_owned();
        if selected.is_some_and(|document| points_to(path, Path::new(document))) {
            return Ok(InstructionState::Existing { location });
        }
        Err(io::Error::other(format!("A different link already exists at {location}. Check it before linking.")))
    }
}

impl Settings {
    fn change_link(&mut self, preview: InstructionPreview, enabled: bool) -> io::Result<()> {
        let InstructionPreview { harness, selected, state } = preview;
        if !enabled {
            let location = match state {
                InstructionState::Managed { location, .. } => location,
                InstructionState::Blocked(reason) => return Err(io::Error::other(reason)),
                _ => return Err(io::Error::other("Only a managed link can be removed.")),
            };
            fs::remove_file(location)?;
            self.native_instructions.remove(&harness);
            return Ok(());
        }
        let document = selected.ok_or_else(|| io::Error::other("Select an instructions file first."))?;
        let location = match state {
            InstructionState::Available { location } => {
                let parent = Path::new(&location).parent().unwrap();
                DirBuilder::new().recursive(true).mode(0o700).create(parent)?;
                symlink(&document, &location)?;
                location
            }
            InstructionState::Existing { location } => location,
            InstructionState::Managed { location, document: previous, blocked_by } => {
                if let Some(path) = blocked_by {
                    return Err(io::Error::other(format!(
                        "Check the other native file at {path} before changing the link."
                    )));
                }
                if previous != document {
                    // Leave the old link usable if creating the new one fails.
                    let id = u128::from_le_bytes(super::super::noise::random_id()?);
                    let temp = Path::new(&location).with_file_name(format!(".instructions-{id:032x}"));
                    symlink(&document, &temp)?;
                    if let Err(error) = fs::rename(&temp, &location) {
                        let _ = fs::remove_file(temp);
                        return Err(error);
                    }
                }
                location
            }
            InstructionState::Blocked(reason) => return Err(io::Error::other(reason)),
        };
        self.native_instructions.insert(harness, Link::at(Path::new(&location), &document)?);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lithium_testing::TestFolder;

    fn setup(home: &Path) -> (Profiles, AgentFolder, PathBuf) {
        let profiles = Profiles { home: home.to_owned(), codex: home.join(".codex"), claude: home.join(".claude") };
        let private = home.join(".lithium");
        let library = home.join("library");
        fs::create_dir(&private).unwrap();
        source::create(&library).unwrap();
        fs::write(library.join("other.md"), "second").unwrap();
        let mut folder = source::inspect(&library.canonicalize().unwrap(), &private).unwrap();
        folder.instructions = Some("AGENTS.md".into());
        (profiles, folder, private)
    }

    fn codex(previews: Vec<InstructionPreview>) -> Box<InstructionPreview> {
        Box::new(previews.into_iter().find(|entry| entry.harness == Harness::Codex).unwrap())
    }

    #[test]
    fn switching_documents_preserves_a_file_that_replaced_the_link_since_review() {
        let temp = TestFolder::new("instructions", 0);
        let (profiles, mut folder, private) = setup(temp.path());
        let mut settings = Settings::default();
        let first = codex(profiles.links(&mut settings, Some(&folder), &private, None).unwrap());
        profiles.links(&mut settings, Some(&folder), &private, Some((first, true))).unwrap();
        folder.instructions = Some("other.md".into());
        let switch = codex(profiles.links(&mut settings, Some(&folder), &private, None).unwrap());
        let native = profiles.codex.join("AGENTS.md");
        fs::remove_file(&native).unwrap();
        fs::write(&native, "my local edits").unwrap();

        let result = profiles.links(&mut settings, Some(&folder), &private, Some((switch, true)));
        assert_eq!(fs::read_to_string(native).unwrap(), "my local edits");
        assert!(result.is_err());
    }

    #[test]
    fn linking_codex_cannot_also_enable_an_unselected_harness() {
        let temp = TestFolder::new("instructions", 0);
        let (profiles, folder, private) = setup(temp.path());
        fs::create_dir(&profiles.claude).unwrap();
        let alias = profiles.claude.join("CLAUDE.md");
        symlink("../.codex/AGENTS.md", &alias).unwrap();

        let mut settings = Settings::default();
        let plan = codex(profiles.links(&mut settings, Some(&folder), &private, None).unwrap());
        let result = profiles.links(&mut settings, Some(&folder), &private, Some((plan, true)));
        assert!(!alias.try_exists().unwrap());
        assert!(result.is_err());
    }

    #[test]
    fn a_codex_override_blocks_an_otherwise_working_link() {
        let temp = TestFolder::new("instructions", 0);
        let (profiles, folder, private) = setup(temp.path());
        fs::create_dir(&profiles.codex).unwrap();
        symlink("../library/AGENTS.md", profiles.codex.join("AGENTS.md")).unwrap();
        fs::write(profiles.codex.join("AGENTS.override.md"), "use my own instructions").unwrap();

        let previews = profiles.links(&mut Settings::default(), Some(&folder), &private, None).unwrap();
        assert!(matches!(codex(previews).state, InstructionState::Blocked(_)));
    }
}
