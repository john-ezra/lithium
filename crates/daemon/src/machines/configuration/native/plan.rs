use super::{
    AgentFolder, Harness, Links, Profiles, Settings, SkillChange, SkillPlan, SkillSelection, replacement, source,
};
use crate::machines::configuration::personal_skills::{Discovery, header, provider_synced};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

impl Settings {
    pub(super) fn skill_plan(
        &self,
        profiles: &Profiles,
        folder: &AgentFolder,
        home: &Path,
        harness: Harness,
        selection: SkillSelection,
        include_instructions: bool,
    ) -> io::Result<SkillPlan> {
        let links = self.native_skills.get(&harness).map(|managed| &managed.primary);
        self.skill_plan_including(profiles, folder, home, harness, (selection, include_instructions, links), None)
    }

    pub(super) fn skill_plan_including(
        &self,
        profiles: &Profiles,
        folder: &AgentFolder,
        home: &Path,
        harness: Harness,
        (selection, include_instructions, managed): (SkillSelection, bool, Option<&Links>),
        extra: Option<(&str, &Path)>,
    ) -> io::Result<SkillPlan> {
        let library = Path::new(&folder.path);
        source::resolve(&folder.path, home)?;
        let index = profiles.discover(harness);
        let destination = source::projected(&index.destination)?;
        if destination.try_exists()? && !destination.is_dir() {
            return Err(io::Error::other(format!("Expected a skill folder at {}", destination.display())));
        }
        if managed.is_some_and(|old| old.destination != destination) {
            return Err(io::Error::other(
                "The harness location changed. Stop managing it and review the new location.",
            ));
        }
        let skills = library.join("skills");
        let private = home.canonicalize()?;
        let paths = source::NativePaths::at(&destination)?;
        let destination_key = paths.key(&destination);
        let shared = index.shared_paths(&paths, &destination_key)?;
        let restriction = if profiles.reserved(&destination) {
            Some("The harness location belongs to a plugin or a built-in or synced collection.".into())
        } else if destination.starts_with(&private)
            || destination.starts_with(&skills)
            || destination.starts_with(library.join("docs"))
            || library.starts_with(&destination)
        {
            Some("The native location overlaps the library or Lithium’s private files.".to_owned())
        } else {
            shared.get(&destination_key).cloned()
        };
        let disabled = if harness == Harness::Codex { disabled_skills(&profiles.codex)? } else { Vec::new() };
        let mut changes = BTreeMap::new();
        let mut names = BTreeMap::<String, Vec<String>>::new();
        // An owned link can outlive a temporarily missing package. Deselecting it must
        // still withdraw the link before a restored package becomes visible again.
        let mut packages: BTreeSet<_> = folder.skills.iter().collect();
        if let Some(managed) = managed {
            packages.extend(managed.links.keys());
        }
        if let SkillSelection::Selected(selected) = &selection {
            packages.extend(selected);
        }
        for name in packages {
            if selection.includes(name) && folder.skills.binary_search(name).is_err() {
                changes.insert(name.clone(), SkillChange::Blocked("Missing from the library.".into()));
                continue;
            }
            let target = skills.join(name);
            let owned = managed.is_some_and(|s| s.owns(name, &target));
            let link = destination.join(name);
            let native_path = index.destination.join(name);
            let restricted = restriction.as_ref().or_else(|| shared.get(&paths.key(&link)));
            if !selection.includes(name) {
                if owned {
                    let change = match restricted {
                        Some(reason) => SkillChange::Blocked(reason.clone()),
                        None => SkillChange::Remove,
                    };
                    changes.insert(name.clone(), change);
                } else if let Some(entry) = index.entries.iter().find(|e| e.root == target) {
                    changes.insert(name.clone(), SkillChange::Existing(entry.path.display().to_string()));
                }
                continue;
            }
            if !owned && !self.includes_skill(name) {
                let change = match index.entries.iter().find(|e| e.root == target) {
                    Some(existing) => SkillChange::Existing(existing.path.display().to_string()),
                    None => SkillChange::Blocked("Excluded from peer updates.".into()),
                };
                changes.insert(name.clone(), change);
                continue;
            }
            let mut change = || -> io::Result<SkillChange> {
                let package = extra.filter(|(key, _)| name == key).map_or(target.as_path(), |(_, path)| path);
                let native = index.validate(package, name, &target, &link, &disabled)?;
                if let Some(other) = index
                    .entries
                    .iter()
                    .find(|e| e.root != target && e.path != native_path && e.name.eq_ignore_ascii_case(&native))
                {
                    return Err(io::Error::other(format!("Another skill uses this name at {}", other.path.display())));
                }
                if !owned && let Some(existing) = index.entries.iter().find(|e| e.root == target) {
                    return Ok(SkillChange::Existing(existing.path.display().to_string()));
                }
                if let Some(reason) = restricted {
                    return Err(io::Error::other(reason.clone()));
                }
                if !owned {
                    match link.symlink_metadata() {
                        Ok(_)
                            if index
                                .entries
                                .iter()
                                .any(|e| e.path == native_path && e.name.eq_ignore_ascii_case(&native)) =>
                        {
                            let conflict = replacement::conflict(&link, destination.parent().unwrap())?;
                            names.entry(native.to_lowercase()).or_default().push(name.clone());
                            return Ok(SkillChange::Conflict(conflict));
                        }
                        Ok(_) => {
                            return Err(io::Error::other(format!("Already in use or broken · {}", link.display())));
                        }
                        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                        Err(e) => return Err(e),
                    }
                }
                names.entry(native.to_lowercase()).or_default().push(name.clone());
                Ok(if owned { SkillChange::Linked } else { SkillChange::Link })
            };
            let change = change().unwrap_or_else(|err| SkillChange::Blocked(err.to_string()));
            changes.insert(name.clone(), change);
        }
        for group in names.into_values().filter(|g| g.len() > 1) {
            for name in group {
                changes.insert(name, SkillChange::Blocked("More than one selected package declares this name.".into()));
            }
        }
        let destination = destination.to_str().ok_or_else(|| io::Error::other("Use a UTF-8 harness path."))?.to_owned();
        let selected =
            self.instructions.as_ref().filter(|name| folder.documents.contains(name)).map(|name| library.join(name));
        let instructions = profiles.instruction_plan(
            harness,
            home,
            managed.and_then(|m| m.global.as_ref()),
            selected,
            include_instructions,
        );
        Ok(SkillPlan {
            harness,
            selection,
            instructions,
            library: folder.path.clone(),
            destination,
            changes,
            problem: None,
        })
    }
}

impl Discovery {
    pub(super) fn validate(
        &self,
        package: &Path,
        name: &str,
        target: &Path,
        link: &Path,
        disabled: &[PathBuf],
    ) -> io::Result<String> {
        let (declared, described) = header(package)?;
        let native = declared.as_deref().unwrap_or(name);
        if native.contains(char::is_control) || name.contains(char::is_control) {
            return Err(io::Error::other("Use a printable skill name."));
        }
        if self.harness == Harness::Claude && provider_synced(name) {
            return Err(io::Error::other("Reserved for provider-synchronized skills."));
        }
        if self.harness != Harness::Claude && (!described || native.chars().count() > 64) {
            return Err(io::Error::other("Check the name and description in SKILL.md frontmatter."));
        }
        if let Some(reason) = self.exclusion(name, target, link, disabled) {
            return Err(io::Error::other(reason));
        }
        Ok(native.to_owned())
    }

    pub(super) fn exclusion(
        &self,
        name: &str,
        target: &Path,
        link: &Path,
        disabled: &[PathBuf],
    ) -> Option<&'static str> {
        if self.harness == Harness::Antigravity && self.hidden.iter().any(|n| n == name) {
            Some("Excluded by Antigravity’s skills.json.")
        } else if disabled_at(disabled, target, link) {
            Some("Disabled in Codex settings.")
        } else {
            None
        }
    }

    // A shared path can activate another harness on creation or break it on removal.
    pub(super) fn shared_paths(
        &self,
        paths: &source::NativePaths,
        destination: &Path,
    ) -> io::Result<BTreeMap<PathBuf, String>> {
        let mut shared = BTreeMap::new();
        if let Some(error) = &self.manifest_error {
            shared.insert(destination.to_owned(), error.clone());
        }
        for other in &self.other_roots {
            let root = paths.future_key(other, destination)?;
            if destination.starts_with(&root) || root.starts_with(destination) {
                shared.insert(destination.to_owned(), format!("Shared search path · {}", other.display()));
                continue;
            }
            if !other.try_exists()? || !other.is_dir() || other.join("SKILL.md").symlink_metadata().is_ok() {
                continue;
            }
            for entry in fs::read_dir(other)? {
                let entry = entry?;
                if !entry.file_type()?.is_symlink() {
                    continue;
                }
                let path = paths.future_key(&entry.path(), destination)?;
                if path.starts_with(destination) {
                    shared.insert(path, format!("Also linked from {}", entry.path().display()));
                }
            }
        }
        Ok(shared)
    }
}

fn disabled_at(disabled: &[PathBuf], target: &Path, link: &Path) -> bool {
    disabled.iter().any(|p| p == target || p == link || p.canonicalize().is_ok_and(|p| p == target))
}

// Codex can disable a skill by the manifest path in either the profile or the library.
pub(super) fn disabled_skills(profile: &Path) -> io::Result<Vec<PathBuf>> {
    #[derive(Deserialize)]
    struct Config {
        skills: Option<Skills>,
    }
    #[derive(Deserialize)]
    struct Skills {
        #[serde(default)]
        config: Vec<Rule>,
    }
    #[derive(Deserialize)]
    struct Rule {
        path: Option<PathBuf>,
        enabled: Option<bool>,
    }
    let path = profile.join("config.toml");
    if !path.try_exists()? {
        return Ok(Vec::new());
    }
    if !path.metadata()?.is_file() {
        return Err(io::Error::other("Expected a regular Codex config.toml."));
    }
    let input = fs::read_to_string(path)?;
    let config: Config =
        toml::from_str(&input).map_err(|_| io::Error::other("Cannot check skill exclusions in Codex config.toml."))?;
    Ok(config
        .skills
        .into_iter()
        .flat_map(|s| s.config)
        .filter(|r| r.enabled == Some(false))
        .filter_map(|r| r.path)
        .map(|mut path| {
            if path.ends_with("SKILL.md") {
                path.pop();
            }
            path
        })
        .collect())
}
