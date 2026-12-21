use super::{Install, InstructionChange as Change, InstructionPlan, LinkId, Managed, Profiles, replacement, source};
use lithium_protocol::configuration::Harness;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::os::unix::fs::{DirBuilderExt, symlink};
use std::path::{Path, PathBuf};

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct GlobalLink {
    target: PathBuf,
    id: LinkId,
}

impl Profiles {
    pub(super) fn locations(&self, harness: Harness) -> (PathBuf, &'static [&'static str]) {
        match harness {
            Harness::Codex => (self.codex.clone(), &["AGENTS.md", "AGENTS.override.md"]),
            Harness::Claude => (self.claude.clone(), &["CLAUDE.md"]),
            // Antigravity combines all four files. Adding a second link would deliver the instructions twice.
            Harness::Antigravity => {
                (self.home.join(".gemini"), &["GEMINI.md", "AGENTS.md", "config/GEMINI.md", "config/AGENTS.md"])
            }
        }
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

    pub(super) fn instruction_plan(
        &self,
        harness: Harness,
        private: &Path,
        managed: Option<&GlobalLink>,
        selected: Option<PathBuf>,
        included: bool,
    ) -> InstructionPlan {
        let (profile, names) = self.locations(harness);
        let mut plan = InstructionPlan {
            included,
            source: selected.as_ref().map(|p| p.display().to_string()),
            destination: profile.join(names[0]).display().to_string(),
            other_files: Vec::new(),
            change: Change::Unchanged,
        };
        let mut inspect = || -> io::Result<Change> {
            let profile = source::projected(&profile)?;
            let path = profile.join(names[0]);
            plan.destination = path.to_str().ok_or_else(|| io::Error::other("Use a UTF-8 harness path."))?.into();
            let owned = managed.filter(|link| link.id.owns(&path, &link.target));
            if !included && owned.is_none() {
                return Ok(Change::Unchanged);
            }
            if self.reserved(&profile) || profile.starts_with(private.canonicalize()?) {
                return Err(io::Error::other("Keep native links outside private data and plugin folders."));
            }
            let present = |path: &Path| match path.symlink_metadata() {
                Ok(_) => Ok(true),
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
                Err(e) => Err(e),
            };
            for name in &names[1..] {
                let other = profile.join(name);
                if present(&other)? {
                    plan.other_files.push(other.display().to_string());
                }
            }
            // An override may prevent sharing while still allowing independent withdrawal.
            if !included && let Some(link) = owned {
                self.check_independent(harness, &profile, &path)?;
                plan.source = Some(link.target.display().to_string());
                return Ok(Change::Remove);
            }
            let target = selected.as_ref().ok_or_else(|| io::Error::other("Choose a global file in the library."))?;
            let exists = present(&path)?;
            let same = |file: &Path| file.canonicalize().is_ok_and(|p| p == *target);
            if let Some(other) = plan.other_files.first() {
                if !exists && plan.other_files.len() == 1 && same(Path::new(other)) {
                    return Ok(Change::Existing(other.clone()));
                }
                return Err(io::Error::other("Another native file takes precedence or could load instructions twice."));
            }
            if let Some(link) = owned {
                if link.target == *target {
                    return Ok(Change::Linked);
                }
                self.check_independent(harness, &profile, &path)?;
                return Ok(Change::Switch(link.target.display().to_string()));
            }
            if exists {
                return if same(&path) {
                    Ok(Change::Existing(plan.destination.clone()))
                } else if path.is_symlink() || path.is_file() {
                    self.check_independent(harness, &profile, &path)?;
                    Ok(Change::Conflict(replacement::conflict(&path, &profile)?))
                } else {
                    Err(io::Error::other("A directory or special file occupies the global file location."))
                };
            }
            self.check_independent(harness, &profile, &path)?;
            Ok(Change::Link)
        };
        plan.change = inspect().unwrap_or_else(|err| Change::Blocked(err.to_string()));
        plan
    }
}

impl Managed {
    pub(super) fn install_instructions(
        &mut self,
        plan: &InstructionPlan,
        mode: Install,
        notices: &mut Vec<String>,
    ) -> io::Result<()> {
        let path = Path::new(&plan.destination);
        if matches!(plan.change, Change::Remove | Change::Switch(_))
            && !self.global.as_ref().is_some_and(|link| link.id.owns(path, &link.target))
        {
            return Err(io::Error::other("The global link changed. Review again."));
        }
        match &plan.change {
            Change::Remove => {
                fs::remove_file(path)?;
                self.global = None;
            }
            Change::Conflict(_) if mode != Install::Overwrite => {}
            Change::Link | Change::Switch(_) | Change::Conflict(_) => {
                let target = Path::new(plan.source.as_ref().unwrap());
                let parent = path.parent().unwrap();
                fs::DirBuilder::new().recursive(true).mode(0o700).create(parent)?;
                if parent.canonicalize()? != parent || target.canonicalize()? != target || !target.is_file() {
                    return Err(io::Error::other("A global file location changed. Review again."));
                }
                if let Change::Conflict(original) = &plan.change {
                    replacement::exchange(path, target, original, notices)?;
                } else if matches!(plan.change, Change::Switch(_)) {
                    // A failed switch must leave the old link working.
                    let id = u128::from_le_bytes(crate::machines::noise::random_id()?);
                    let temp = path.with_file_name(format!(".instructions-{id:032x}"));
                    symlink(target, &temp)?;
                    if let Err(error) = fs::rename(&temp, path) {
                        let _ = fs::remove_file(temp);
                        return Err(error);
                    }
                } else {
                    symlink(target, path)?;
                }
                self.global = Some(GlobalLink { target: target.to_owned(), id: LinkId::at(path, target)? });
            }
            Change::Existing(_) | Change::Unchanged => self.global = None,
            Change::Linked | Change::Blocked(_) => {}
        }
        Ok(())
    }
}
